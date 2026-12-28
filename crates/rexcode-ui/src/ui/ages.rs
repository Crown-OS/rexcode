//! How long ago each chat was last seen to change, for the sidebar.
//!
//! The protocol carries no timestamps, so a time is recorded only when this
//! desktop watches a chat advance. History that was loaded or caught up on has
//! no known time, and shows no age. [`Ledger`] is that rule as plain state.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crownui::prelude::{Runtime, Signal};
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use crate::Controller;
use crate::index::Index;

/// The sidecar of the chat list that keeps the records.
const EXTENSION: &str = "ages";
/// Changes are gathered this long, so that a streaming reply is not a stream of
/// writes.
const WRITE_DELAY: Duration = Duration::from_secs(1);
/// How long closing the window waits for the records to be written.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// A compact age: `now`, `3m`, `2h`, `5d` or `6w`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    Now,
    Minutes(u64),
    Hours(u64),
    Days(u64),
    Weeks(u64),
}

impl fmt::Display for Age {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Now => f.write_str("now"),
            Self::Minutes(n) => write!(f, "{n}m"),
            Self::Hours(n) => write!(f, "{n}h"),
            Self::Days(n) => write!(f, "{n}d"),
            Self::Weeks(n) => write!(f, "{n}w"),
        }
    }
}

/// The age of something that happened `seconds` ago, in whole units.
pub fn time_ago(seconds: u64) -> Age {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    match seconds {
        0..MINUTE => Age::Now,
        MINUTE..HOUR => Age::Minutes(seconds / MINUTE),
        HOUR..DAY => Age::Hours(seconds / HOUR),
        DAY..WEEK => Age::Days(seconds / DAY),
        _ => Age::Weeks(seconds / WEEK),
    }
}

/// What is kept for one chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The last event sequence seen.
    pub through: u64,
    /// Unix seconds at which the chat was watched reaching `through`.
    pub seen: Option<u64>,
}

/// The records, and what this run has watched so far.
#[derive(Debug, Default)]
pub struct Ledger {
    records: BTreeMap<ConversationId, Record>,
    /// Chats whose history has been seen during this run.
    known: BTreeSet<ConversationId>,
    /// Chats seen before they had any history.
    fresh: BTreeSet<ConversationId>,
}

impl Ledger {
    pub fn new(records: BTreeMap<ConversationId, Record>) -> Self {
        Self {
            records,
            ..Self::default()
        }
    }

    /// Notes that a chat has no history yet, so its first event is new.
    pub fn empty(&mut self, id: ConversationId) {
        if !self.known.contains(&id) {
            self.fresh.insert(id);
        }
    }

    /// Takes in the history of a chat up to `through`. `watched` says that the
    /// chat was being followed all along, rather than catching up. Returns the
    /// record if it changed.
    pub fn observe(
        &mut self,
        id: ConversationId,
        through: u64,
        watched: bool,
        now: u64,
    ) -> Option<Record> {
        if through == 0 {
            self.empty(id);
            return None;
        }
        let first = self.known.insert(id);
        let fresh = self.fresh.remove(&id);
        if self.records.get(&id).is_some_and(|r| r.through == through) {
            return None;
        }
        // Anything else happened at a time this desktop does not know.
        let record = Record {
            through,
            seen: (fresh || (!first && watched)).then_some(now),
        };
        self.records.insert(id, record);
        Some(record)
    }

    /// The ages to show. A clock that went backwards reads as `now`.
    pub fn ages(&self, now: u64) -> BTreeMap<ConversationId, Age> {
        self.records
            .iter()
            .filter_map(|(id, record)| Some((*id, time_ago(now.saturating_sub(record.seen?)))))
            .collect()
    }
}

type Records = BTreeMap<ConversationId, Record>;

/// Keeps what other windows have seen more of.
fn merge(stored: &mut Records, changes: Records) {
    for (id, record) in changes {
        let kept = stored.entry(id).or_insert(record);
        if (record.through, record.seen) > (kept.through, kept.seen) {
            *kept = record;
        }
    }
}

enum Message {
    Save(Records),
    Flush(Sender<()>),
}

/// One thread that writes records away from the UI thread. Dropping it writes
/// what is left.
struct Writer {
    jobs: Option<Sender<Message>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    fn start(index: Index) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("chat-ages".into())
            .spawn(move || {
                while let Ok(first) = queue.recv() {
                    let deadline = Instant::now() + WRITE_DELAY;
                    let mut changes = Records::new();
                    let mut waiting = Vec::new();
                    let mut next = Some(first);
                    while let Some(message) = next {
                        match message {
                            Message::Save(records) => changes.extend(records),
                            Message::Flush(done) => waiting.push(done),
                        }
                        next = if waiting.is_empty() {
                            let left = deadline.saturating_duration_since(Instant::now());
                            queue.recv_timeout(left).ok()
                        } else {
                            queue.try_recv().ok()
                        };
                    }
                    if !changes.is_empty() {
                        // A lost age is only an age not shown.
                        let _ = index.update_sidecar(EXTENSION, |stored| merge(stored, changes));
                    }
                    for done in waiting {
                        let _ = done.send(());
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    fn send(&self, message: Message) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(message);
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct State {
    ledger: Ledger,
    writer: Option<Writer>,
}

/// The ledger of one window.
#[derive(Clone, Default)]
pub(super) struct Tracker(Rc<RefCell<State>>);

impl Tracker {
    /// Reads the saved records. A damaged file is left as it is.
    pub(super) fn restore(&self, controller: &Controller) {
        let Some(index) = controller.index() else {
            return;
        };
        let Ok(records) = index.load_sidecar::<Records>(EXTENSION) else {
            return;
        };
        *self.0.borrow_mut() = State {
            ledger: Ledger::new(records),
            writer: Writer::start(index.clone()).ok(),
        };
    }

    /// Records what has changed and publishes the ages. One call covers every
    /// row, so rows need no timers of their own.
    pub(super) fn update(
        &self,
        runtime: &mut Runtime,
        shown: Signal<BTreeMap<ConversationId, Age>>,
        controller: &Controller,
    ) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let ages = {
            let state = &mut *self.0.borrow_mut();
            let model = controller.model();
            let mut changes = Records::new();
            for id in model.conversation_ids() {
                let Some(chat) = model.conversation(*id) else {
                    continue;
                };
                if chat.title().is_none() && chat.is_sending() {
                    // Being created here.
                    state.ledger.empty(*id);
                }
                if chat.loaded()
                    && let Some(record) =
                        state
                            .ledger
                            .observe(*id, chat.through(), chat.watched(), now)
                {
                    changes.insert(*id, record);
                }
            }
            if !changes.is_empty()
                && let Some(writer) = &state.writer
            {
                writer.send(Message::Save(changes));
            }
            state.ledger.ages(now)
        };
        super::set(runtime, shown, ages);
    }

    pub(super) fn flush(&self) {
        if let Some(writer) = &self.0.borrow().writer {
            let (done, finished) = mpsc::channel();
            writer.send(Message::Flush(done));
            let _ = finished.recv_timeout(FLUSH_TIMEOUT);
        }
    }
}
