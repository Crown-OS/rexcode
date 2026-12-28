//! The terminal page's client: one attachment to a `rexcode-terminal` session.
//!
//! It performs no drawing and never blocks the caller. Every request runs on a
//! worker thread, and [`Terminal::poll`] applies what has arrived. Nothing
//! contacts the server or starts a program until the user asks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::Instant;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use anyhow::{Context, bail};
use crownui::ext::{Key, Modifiers, NamedKey};
use rexcode_terminal::{
    Client, Exit, MAX_INPUT_BYTES, Request, Response, SessionInfo, Size, SpawnSpec, runtime_dir,
};

const SCROLLBACK_LINES: usize = 2000;
/// How long one read waits for output, and so how soon a detach is noticed.
const POLL_MS: u64 = 200;
/// Events held for the view before the reader waits.
const EVENTS: usize = 16;
const INPUTS: usize = 64;
/// Output applied per [`Terminal::poll`], to keep the window responsive.
const POLL_BYTES: usize = 512 << 10;

/// Where requests go. [`Client`] in the application.
pub trait Backend: Send + Sync + 'static {
    fn request(&self, request: &Request) -> anyhow::Result<Response>;
}

impl Backend for Client {
    fn request(&self, request: &Request) -> anyhow::Result<Response> {
        Client::request(self, request)
    }
}

/// The user's shell in the application's working directory.
pub fn shell_spec(size: Size) -> anyhow::Result<SpawnSpec> {
    Ok(SpawnSpec {
        command: vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())],
        cwd: std::env::current_dir().context("cannot find the current directory")?,
        env: Vec::new(),
        size,
    })
}

/// What a key press means on the terminal.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Send(Vec<u8>),
    Detach,
    Paste,
    /// Pages of scrollback; positive goes back in time.
    Page(i32),
    Ignore,
}

/// Encodes a key press the way an xterm does. `typed` is the text the press
/// produces, if the platform reports any.
pub fn key_action(
    key: Key,
    held: Modifiers,
    typed: Option<&str>,
    application_cursor: bool,
) -> Action {
    if held.meta_key {
        return Action::Ignore;
    }
    let mut bytes = match key {
        Key::Character(character) if held.ctrl_key => {
            if held.shift_key && character.eq_ignore_ascii_case(&'v') {
                return Action::Paste;
            }
            let code = match character.to_ascii_lowercase() {
                ']' => return Action::Detach,
                letter @ 'a'..='z' => letter as u8 - b'a' + 1,
                ' ' | '@' => 0,
                '[' => 0x1b,
                '\\' => 0x1c,
                '^' => 0x1e,
                '_' | '/' => 0x1f,
                '?' => 0x7f,
                _ => return Action::Ignore,
            };
            vec![code]
        }
        Key::Character(character) => match typed {
            Some(text) if !text.is_empty() => text.as_bytes().to_vec(),
            _ => character.to_string().into_bytes(),
        },
        Key::Named(named) => {
            let shift = held.shift_key;
            match named {
                NamedKey::PageUp if shift => return Action::Page(1),
                NamedKey::PageDown if shift => return Action::Page(-1),
                NamedKey::Insert if shift => return Action::Paste,
                _ => {}
            }
            // The xterm parameter for held modifiers; 1 means none.
            let modifier =
                1 + u8::from(shift) + 2 * u8::from(held.alt_key) + 4 * u8::from(held.ctrl_key);
            let cursor = |last: char, application: bool| match modifier {
                1 if application => format!("\x1bO{last}").into_bytes(),
                1 => format!("\x1b[{last}").into_bytes(),
                _ => format!("\x1b[1;{modifier}{last}").into_bytes(),
            };
            let tilde = |number: u8| match modifier {
                1 => format!("\x1b[{number}~").into_bytes(),
                _ => format!("\x1b[{number};{modifier}~").into_bytes(),
            };
            // These carry their modifiers already, so Alt adds no prefix.
            let sequence = match named {
                NamedKey::ArrowUp => cursor('A', application_cursor),
                NamedKey::ArrowDown => cursor('B', application_cursor),
                NamedKey::ArrowRight => cursor('C', application_cursor),
                NamedKey::ArrowLeft => cursor('D', application_cursor),
                NamedKey::Home => cursor('H', application_cursor),
                NamedKey::End => cursor('F', application_cursor),
                NamedKey::Insert => tilde(2),
                NamedKey::Delete => tilde(3),
                NamedKey::PageUp => tilde(5),
                NamedKey::PageDown => tilde(6),
                NamedKey::F(number @ 1..=4) => cursor(char::from(b'P' + number - 1), true),
                NamedKey::F(number @ 5..=12) => {
                    const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
                    tilde(CODES[usize::from(number - 5)])
                }
                _ => Vec::new(),
            };
            if !sequence.is_empty() {
                return Action::Send(sequence);
            }
            match named {
                NamedKey::Enter => vec![b'\r'],
                NamedKey::Tab if shift => b"\x1b[Z".to_vec(),
                NamedKey::Tab => vec![b'\t'],
                NamedKey::Space if held.ctrl_key => vec![0],
                NamedKey::Space => vec![b' '],
                NamedKey::Backspace if held.ctrl_key => vec![0x08],
                NamedKey::Backspace => vec![0x7f],
                NamedKey::Escape => vec![0x1b],
                _ => return Action::Ignore,
            }
        }
        Key::Unidentified => return Action::Ignore,
    };
    if held.alt_key {
        bytes.insert(0, 0x1b);
    }
    Action::Send(bytes)
}

struct Grid(Size);

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.0.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.0.cols)
    }
}

/// A local emulator fed with the session's output, which gives scrollback.
/// The server answers the program's queries, so replies are discarded here.
pub struct Emulator {
    term: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
    size: Size,
}

impl Emulator {
    pub fn new(size: Size) -> Self {
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Grid(size), VoidListener),
            parser: Processor::new(),
            size,
        }
    }

    pub fn advance(&mut self, data: &[u8]) {
        self.parser.advance(&mut self.term, data);
    }

    pub fn resize(&mut self, size: Size) {
        if size != self.size {
            self.term.resize(Grid(size));
            self.size = size;
        }
    }

    /// Positive `lines` go back into history.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_end(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Lines of history above the bottom that the view is scrolled to.
    pub fn scrolled(&self) -> usize {
        self.term.grid().display_offset()
    }

    fn mode(&self, mode: TermMode) -> bool {
        self.term.mode().contains(mode)
    }

    /// The visible rows as plain text. The cursor is a block on a blank cell
    /// and an underline otherwise.
    pub fn text(&mut self) -> String {
        // A program that never ends a synchronized update must not freeze this.
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
        let show_cursor = self.mode(TermMode::SHOW_CURSOR);
        let grid = self.term.grid();
        let cursor = grid.cursor.point;
        let offset = i32::try_from(grid.display_offset()).unwrap_or(0);
        let mut text = String::new();
        for row in 0..i32::from(self.size.rows) {
            if row > 0 {
                text.push('\n');
            }
            let line = Line(row - offset);
            let start = text.len();
            let mut keep = start;
            for column in 0..usize::from(self.size.cols) {
                let cell = &grid[line][Column(column)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let character = if cell.c == '\t' { ' ' } else { cell.c };
                let at_cursor =
                    show_cursor && line == cursor.line && Column(column) == cursor.column;
                if at_cursor && character == ' ' {
                    text.push('█');
                } else {
                    text.push(character);
                    text.extend(cell.zerowidth().into_iter().flatten());
                    if at_cursor {
                        text.push('\u{332}');
                    }
                }
                if at_cursor || character != ' ' {
                    keep = text.len();
                }
            }
            text.truncate(keep);
        }
        text
    }
}

enum Open {
    Spawn(SpawnSpec),
    Existing(String),
}

enum Event {
    Attached(Box<SessionInfo>, SyncSender<Request>),
    Output { data: Vec<u8>, truncated: bool },
    Warning(String),
    Exited(Exit),
    Removed,
    Lost(String),
}

/// Dropping it detaches: the threads end and the program keeps running.
struct Link {
    events: Receiver<Event>,
    input: Option<SyncSender<Request>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn follow(
    backend: Arc<dyn Backend>,
    open: Open,
    events: &SyncSender<Event>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let request = match open {
        Open::Spawn(spec) => Request::Spawn { spec },
        Open::Existing(id) => Request::Info { id },
    };
    let Response::Session(info) = backend.request(&request)? else {
        bail!("unexpected response");
    };
    let (input, queue) = mpsc::sync_channel::<Request>(INPUTS);
    let sender = Arc::clone(&backend);
    let failures = events.clone();
    // Separate from output so that typing is not delayed by a long poll.
    thread::Builder::new()
        .name("terminal-input".into())
        .spawn(move || {
            for request in queue {
                // Dropping a report is better than stalling input.
                match sender.request(&request) {
                    Err(error) => {
                        let _ = failures.try_send(Event::Warning(format!("{error:#}")));
                    }
                    Ok(_) if matches!(request, Request::Remove { .. }) => {
                        let _ = failures.try_send(Event::Removed);
                    }
                    Ok(_) => {}
                }
            }
        })?;
    let (id, epoch) = (info.id.clone(), info.epoch);
    if events.send(Event::Attached(Box::new(info), input)).is_err() {
        return Ok(());
    }
    let mut offset = 0;
    while !stop.load(Ordering::Relaxed) {
        let Response::Output(chunk) = backend.request(&Request::Read {
            id: id.clone(),
            from: offset,
            wait_ms: POLL_MS,
            attached: None,
        })?
        else {
            bail!("unexpected response");
        };
        if chunk.epoch != epoch {
            bail!("detached by another client");
        }
        offset = chunk.next();
        let drained = chunk.data.is_empty();
        if !drained
            && events
                .send(Event::Output {
                    data: chunk.data,
                    truncated: chunk.truncated,
                })
                .is_err()
        {
            break;
        }
        if drained
            && chunk.closed
            && let Some(exit) = chunk.exit
        {
            let _ = events.send(Event::Exited(exit));
            break;
        }
    }
    Ok(())
}

/// The state behind the terminal page. It outlives the page, so leaving and
/// returning keeps the attachment and its scrollback.
#[derive(Default)]
pub struct Terminal {
    backend: Option<Arc<dyn Backend>>,
    link: Option<Link>,
    info: Option<SessionInfo>,
    emulator: Option<Emulator>,
    /// The size of the page, once measured.
    size: Option<Size>,
    /// Output received, and where the replay of earlier output ends.
    received: u64,
    replayed: bool,
    status: String,
    sessions: Vec<SessionInfo>,
    listing: Option<Receiver<anyhow::Result<Vec<SessionInfo>>>>,
    ending: bool,
    /// Something changed outside [`Self::poll`] that needs drawing.
    dirty: bool,
}

impl Terminal {
    pub fn with_backend(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend: Some(backend),
            ..Self::default()
        }
    }

    fn backend(&mut self) -> anyhow::Result<Arc<dyn Backend>> {
        if let Some(backend) = &self.backend {
            return Ok(Arc::clone(backend));
        }
        let backend: Arc<dyn Backend> = Arc::new(Client::new(&runtime_dir()?));
        self.backend = Some(Arc::clone(&backend));
        Ok(backend)
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    /// Whether a session is open or being opened, even if its program ended.
    pub fn attached(&self) -> bool {
        self.link.is_some()
    }

    /// Whether the attached program may still be running.
    pub fn active(&self) -> bool {
        self.link.is_some() && self.info.as_ref().is_none_or(|info| info.exit.is_none())
    }

    /// Whether anything can still arrive.
    pub fn busy(&self) -> bool {
        self.link.is_some() || self.listing.is_some()
    }

    pub fn session(&self) -> Option<&SessionInfo> {
        self.info.as_ref()
    }

    /// The sessions found by the last [`Self::refresh`].
    pub fn sessions(&self) -> &[SessionInfo] {
        &self.sessions
    }

    pub fn text(&mut self) -> String {
        self.emulator
            .as_mut()
            .map(Emulator::text)
            .unwrap_or_default()
    }

    pub fn scrolled(&self) -> usize {
        self.emulator.as_ref().map_or(0, Emulator::scrolled)
    }

    /// Starts the user's shell in a new session.
    pub fn start_shell(&mut self) {
        match shell_spec(self.size.unwrap_or_default()) {
            Ok(spec) => self.start(spec),
            Err(error) => self.status = format!("{error:#}"),
        }
    }

    pub fn start(&mut self, spec: SpawnSpec) {
        self.open(Open::Spawn(spec), "Starting…");
    }

    pub fn attach(&mut self, id: &str) {
        self.open(Open::Existing(id.into()), "Connecting…");
    }

    fn open(&mut self, open: Open, status: &str) {
        self.close();
        self.info = None;
        self.emulator = None;
        let result = self.backend().and_then(|backend| {
            let (sender, events) = mpsc::sync_channel(EVENTS);
            let stop = Arc::new(AtomicBool::new(false));
            let stopping = Arc::clone(&stop);
            thread::Builder::new()
                .name("terminal-output".into())
                .spawn(move || {
                    if let Err(error) = follow(backend, open, &sender, &stopping) {
                        let _ = sender.send(Event::Lost(format!("{error:#}")));
                    }
                })?;
            Ok(Link {
                events,
                input: None,
                stop,
            })
        });
        match result {
            Ok(link) => {
                self.link = Some(link);
                self.status = status.into();
            }
            Err(error) => self.status = format!("{error:#}"),
        }
    }

    fn close(&mut self) {
        self.link = None;
        self.ending = false;
    }

    /// Stops following. The program keeps running and can be reattached.
    pub fn detach(&mut self) {
        if self.link.is_some() {
            self.close();
            self.status = "Detached. The program keeps running.".into();
        }
    }

    /// Ends the session's processes and discards it.
    pub fn end(&mut self) {
        if let Some(id) = self.info.as_ref().map(|info| info.id.clone())
            && self.send(Request::Remove { id })
        {
            self.ending = true;
            self.status = "Ending the session…".into();
        }
    }

    /// Asks for the sessions that can be reattached.
    pub fn refresh(&mut self) {
        let result = self.backend().and_then(|backend| {
            let (sender, listing) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("terminal-list".into())
                .spawn(move || {
                    let listed = backend.request(&Request::List).and_then(|response| {
                        let Response::Sessions(sessions) = response else {
                            bail!("unexpected response");
                        };
                        Ok(sessions)
                    });
                    let _ = sender.send(listed);
                })?;
            Ok(listing)
        });
        match result {
            Ok(listing) => self.listing = Some(listing),
            Err(error) => self.status = format!("{error:#}"),
        }
    }

    fn send(&mut self, request: Request) -> bool {
        let Some(input) = self.link.as_ref().and_then(|link| link.input.as_ref()) else {
            return false;
        };
        let sent = input.try_send(request).is_ok();
        if !sent {
            self.status = "Input was not delivered: the program is not reading it.".into();
        }
        sent
    }

    fn input(&mut self, data: &[u8]) {
        let running = self.info.as_ref().filter(|info| info.exit.is_none());
        let Some(id) = running.map(|info| info.id.clone()) else {
            return;
        };
        if let Some(emulator) = &mut self.emulator {
            emulator.scroll_to_end();
        }
        for part in data.chunks(MAX_INPUT_BYTES) {
            if !self.send(Request::Input {
                id: id.clone(),
                data: part.to_vec(),
            }) {
                break;
            }
        }
    }

    /// Handles a key press. [`Action::Paste`] is left to the caller, which
    /// has the clipboard.
    pub fn key(&mut self, key: Key, held: Modifiers, typed: Option<&str>) -> Action {
        let application = self
            .emulator
            .as_ref()
            .is_some_and(|emulator| emulator.mode(TermMode::APP_CURSOR));
        let action = key_action(key, held, typed, application);
        match &action {
            Action::Send(data) => self.input(data),
            Action::Detach => self.detach(),
            Action::Page(pages) => {
                let rows = self.emulator.as_ref().map_or(0, |e| i32::from(e.size.rows));
                self.scroll(pages.saturating_mul(rows.saturating_sub(1).max(1)));
            }
            Action::Paste | Action::Ignore => {}
        }
        action
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = self
            .emulator
            .as_ref()
            .is_some_and(|emulator| emulator.mode(TermMode::BRACKETED_PASTE));
        // Line endings arrive as the Enter key would send them.
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let data = if bracketed {
            // Pasted text must not be able to end the paste early.
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
        } else {
            text
        };
        self.input(data.as_bytes());
    }

    pub fn scroll(&mut self, lines: i32) {
        if let Some(emulator) = &mut self.emulator {
            emulator.scroll(lines);
        }
    }

    /// Follows the size of the page.
    pub fn resize(&mut self, size: Size) {
        if size.validate().is_err() || self.size == Some(size) {
            return;
        }
        self.size = Some(size);
        self.dirty = true;
        self.apply_size();
    }

    /// Fits the session to the page, after earlier output has been replayed at
    /// the size it was written for.
    fn apply_size(&mut self) {
        let (Some(size), Some(info), true) = (self.size, self.info.as_ref(), self.replayed) else {
            return;
        };
        if info.exit.is_some() {
            if let Some(emulator) = &mut self.emulator {
                emulator.resize(size);
            }
            return;
        }
        let id = info.id.clone();
        if let Some(emulator) = &mut self.emulator {
            emulator.resize(size);
        }
        self.send(Request::Resize { id, size });
    }

    /// Applies what has arrived, and returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = std::mem::take(&mut self.dirty);
        if let Some(listing) = &self.listing {
            let listed = match listing.try_recv() {
                Ok(listed) => Some(listed),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Ok(Vec::new())),
            };
            if let Some(listed) = listed {
                self.listing = None;
                changed = true;
                match listed {
                    Ok(sessions) => {
                        if sessions.is_empty() && self.link.is_none() {
                            self.status = "No sessions to reconnect.".into();
                        }
                        self.sessions = sessions;
                    }
                    Err(error) => self.status = format!("{error:#}"),
                }
            }
        }
        let mut applied = 0;
        while applied < POLL_BYTES {
            let Some(event) = self.link.as_ref().and_then(|l| l.events.try_recv().ok()) else {
                break;
            };
            changed = true;
            match event {
                Event::Attached(info, input) => {
                    if let Some(link) = &mut self.link {
                        link.input = Some(input);
                    }
                    self.emulator = Some(Emulator::new(info.size));
                    self.received = 0;
                    self.replayed = info.end == 0;
                    self.status = "Connected. Ctrl-] detaches.".into();
                    self.info = Some(*info);
                    self.apply_size();
                }
                Event::Output { data, truncated } => {
                    applied += data.len();
                    // A gap could start inside an escape sequence.
                    if truncated
                        && self.received > 0
                        && let Some(emulator) = &mut self.emulator
                    {
                        *emulator = Emulator::new(emulator.size);
                    }
                    if let Some(emulator) = &mut self.emulator {
                        emulator.advance(&data);
                    }
                    self.received += data.len() as u64;
                    let end = self.info.as_ref().map_or(0, |i| i.end - i.start);
                    if !self.replayed && self.received >= end {
                        self.replayed = true;
                        self.apply_size();
                    }
                }
                Event::Warning(message) => self.status = message,
                Event::Removed => self.forget(),
                // The link stays, so that the session can still be ended.
                Event::Exited(exit) => {
                    if let Some(info) = &mut self.info {
                        info.exit = Some(exit);
                    }
                    self.status = match (exit.code, exit.signal) {
                        (Some(code), _) => format!("The program exited with status {code}."),
                        (None, Some(signal)) => format!("The program ended by signal {signal}."),
                        (None, None) => "The program ended.".into(),
                    };
                }
                // Removing a session also detaches its clients.
                Event::Lost(_) if self.ending => self.forget(),
                Event::Lost(message) => {
                    self.status = message;
                    self.close();
                }
            }
        }
        changed
    }

    /// Clears the page after its session was discarded.
    fn forget(&mut self) {
        self.close();
        self.info = None;
        self.emulator = None;
        self.sessions.clear();
        self.status = "Session ended.".into();
    }
}
