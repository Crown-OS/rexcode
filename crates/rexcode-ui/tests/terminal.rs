//! Key encoding, the local emulator, and the page's client against a real
//! terminal server in a temporary directory.

use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure};
use crownui::ext::{Key, Modifiers, NamedKey, Ui};
use crownui::prelude::Size as Viewport;
use rexcode_terminal::{Client, Manager, Request, Response, Server, Size, SpawnSpec};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::terminal::{Action, Emulator, Terminal, key_action};
use rexcode_ui::worker::Transport;
use semantics::UiAction;
use view::{TaskExecutor, TaskFuture, TaskId};

const CONTROL: Modifiers = Modifiers {
    ctrl_key: true,
    ..Modifiers::NONE
};

#[test]
fn encodes_keys_like_xterm() {
    let sent = |key, modifiers, application| key_action(key, modifiers, None, application);
    let none = Modifiers::NONE;
    assert_eq!(
        sent(Key::Character('é'), none, false),
        Action::Send("é".into())
    );
    assert_eq!(
        sent(Key::Character('c'), CONTROL, false),
        Action::Send(vec![3])
    );
    assert_eq!(sent(Key::Character(']'), CONTROL, false), Action::Detach);
    assert_eq!(
        sent(Key::Named(NamedKey::ArrowUp), none, false),
        Action::Send(b"\x1b[A".to_vec())
    );
    assert_eq!(
        sent(Key::Named(NamedKey::ArrowUp), none, true),
        Action::Send(b"\x1bOA".to_vec())
    );
    assert_eq!(
        sent(Key::Named(NamedKey::ArrowLeft), CONTROL, true),
        Action::Send(b"\x1b[1;5D".to_vec())
    );
    assert_eq!(
        sent(Key::Named(NamedKey::F(5)), none, false),
        Action::Send(b"\x1b[15~".to_vec())
    );
    assert_eq!(
        sent(Key::Named(NamedKey::Shift), none, false),
        Action::Ignore
    );
}

#[test]
fn emulator_keeps_scrollback() {
    let mut emulator = Emulator::new(Size { rows: 2, cols: 10 });
    emulator.advance(b"one\r\ntwo\r\nthree\x1b[?25l");
    assert_eq!(emulator.text(), "two\nthree");
    emulator.scroll(1);
    assert_eq!(emulator.scrolled(), 1);
    assert_eq!(emulator.text(), "one\ntwo");
    emulator.scroll_to_end();
    assert_eq!(emulator.text(), "two\nthree");
}

fn wait(terminal: &mut Terminal, done: impl Fn(&mut Terminal) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        terminal.poll();
        if done(terminal) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "timed out: {}",
            terminal.status()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

struct Offline;

impl Transport for Offline {
    fn send(
        &self,
        _request: &rexcode_protocol::Request,
    ) -> anyhow::Result<rexcode_protocol::Response> {
        anyhow::bail!("daemon offline")
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

/// Only opens the page: pressing its buttons would reach the user's server.
#[test]
fn the_page_opens_without_starting_anything() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(Offline, index, None),
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.complete_task(timers.try_recv()?, Box::new(()));

    let find = |ui: &mut Ui, width: f32, name: &str| {
        // Without frames, a resize is what marks the semantic tree stale.
        ui.set_viewport(Viewport::new(width, width));
        let tree = ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    };
    let nav = find(&mut ui, 1000.0, "Terminal").ok_or_else(|| anyhow!("no Terminal"))?;
    ui.perform(nav, &UiAction::Click)?;
    assert!(find(&mut ui, 1001.0, "Start shell").is_some());
    assert!(find(&mut ui, 1002.0, "Find sessions").is_some());
    assert!(find(&mut ui, 1003.0, "Terminal screen").is_some());
    Ok(())
}

#[test]
fn starts_types_detaches_reconnects_and_ends() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let runtime = directory.path().join("run");
    let server = Server::bind(&runtime, Manager::default())?;
    let serving = thread::spawn(move || server.serve());
    let client = Client::new(&runtime);

    let mut terminal = Terminal::with_backend(Arc::new(client.clone()));
    assert!(!terminal.poll());
    assert!(matches!(
        client.request(&Request::List)?,
        Response::Sessions(sessions) if sessions.is_empty()
    ));

    terminal.start(SpawnSpec {
        command: vec!["/bin/cat".into()],
        cwd: directory.path().to_path_buf(),
        env: Vec::new(),
        size: Size::default(),
    });
    wait(&mut terminal, |t| t.session().is_some())?;
    terminal.paste("hello\n");
    wait(&mut terminal, |t| t.text().contains("hello"))?;

    terminal.detach();
    assert!(!terminal.attached());
    terminal.refresh();
    wait(&mut terminal, |t| !t.sessions().is_empty())?;
    let id = terminal
        .sessions()
        .first()
        .map(|info| info.id.clone())
        .ok_or_else(|| anyhow!("no session"))?;

    terminal.attach(&id);
    wait(&mut terminal, |t| t.text().contains("hello"))?;
    terminal.resize(Size { rows: 10, cols: 40 });
    terminal.key(Key::Character('d'), CONTROL, None);
    wait(&mut terminal, |t| !t.active())?;
    assert!(
        terminal.status().contains("exited"),
        "{}",
        terminal.status()
    );

    terminal.end();
    wait(&mut terminal, |t| t.session().is_none())?;
    assert!(matches!(
        client.request(&Request::List)?,
        Response::Sessions(sessions) if sessions.is_empty()
    ));

    client.request(&Request::Shutdown)?;
    serving.join().map_err(|_| anyhow!("server panicked"))??;
    Ok(())
}
