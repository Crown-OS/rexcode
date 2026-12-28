//! Unsent per-chat drafts, kept across restarts in a private file beside the
//! chat list.
//!
//! The UI thread only compares and queues. One thread writes, once typing
//! pauses. It writes just the chats this window changed, so other windows'
//! drafts are kept; for one chat the last window to write wins, except that
//! clearing a draft never removes a different one written by another window.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use crate::index::Index;
use crate::model::{Model, Reference};

const EXTENSION: &str = "drafts";
/// How long typing has to pause before drafts are written.
const QUIET: Duration = Duration::from_millis(500);
/// The longest a change waits while typing goes on.
const MAX_DELAY: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Draft {
    #[serde(default)]
    text: String,
    #[serde(default)]
    attached: Vec<Reference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queued: Vec<String>,
}

type Stored = BTreeMap<ConversationId, Draft>;

enum Message {
    /// `None` removes the draft.
    Change(ConversationId, Option<Draft>),
    Flush(Sender<Result<(), String>>),
}

/// Dropping it writes what is still queued.
pub(crate) struct Drafts {
    /// What was last loaded or queued, to notice changes.
    seen: Stored,
    jobs: Option<Sender<Message>>,
    results: Receiver<Result<(), String>>,
    thread: Option<JoinHandle<()>>,
}

impl Drafts {
    /// Puts the saved drafts into `model` and starts the writer. A file that
    /// cannot be read is reported and never overwritten.
    pub(crate) fn recover(
        index: Index,
        model: &mut Model,
    ) -> anyhow::Result<(Self, Option<String>)> {
        let (stored, failure) = match index.load_sidecar::<Stored>(EXTENSION) {
            Ok(stored) => (stored, None),
            Err(error) => (
                Stored::new(),
                Some(format!("cannot recover drafts: {error:#}")),
            ),
        };
        for (&id, draft) in &stored {
            model.recover_draft(id, &draft.text, &draft.attached);
            if let Some(queue) = model.queue_mut(id) {
                for text in draft.queued.iter().take(crate::queue::MAX_QUEUED_MESSAGES) {
                    queue.push(text.clone());
                }
                queue.pause();
            }
        }
        let (jobs, queue) = mpsc::channel();
        let (sender, results) = mpsc::channel();
        let seen = stored.clone();
        let thread = thread::Builder::new()
            .name("chat-drafts".into())
            .spawn(move || write_changes(&index, stored, &queue, &sender))
            .context("cannot start the draft thread")?;
        let drafts = Self {
            seen,
            jobs: Some(jobs),
            results,
            thread: Some(thread),
        };
        Ok((drafts, failure))
    }

    /// Queues the draft of `id` if it differs from the last one seen.
    pub(crate) fn note(&mut self, model: &Model, id: ConversationId) {
        let current = model.conversation(id).filter(|chat| {
            !chat.draft().is_empty()
                || !chat.attached().is_empty()
                || !chat.queue().items().is_empty()
        });
        let unchanged = match (current, self.seen.get(&id)) {
            (None, None) => true,
            (Some(chat), Some(saved)) => {
                chat.draft() == saved.text
                    && chat.attached() == saved.attached
                    && chat
                        .queue()
                        .items()
                        .iter()
                        .map(|m| &m.text)
                        .eq(saved.queued.iter())
            }
            _ => false,
        };
        if unchanged {
            return;
        }
        let draft = current.map(|chat| Draft {
            text: chat.draft().to_owned(),
            attached: chat.attached().to_vec(),
            queued: chat
                .queue()
                .items()
                .iter()
                .map(|m| m.text.clone())
                .collect(),
        });
        match &draft {
            Some(draft) => self.seen.insert(id, draft.clone()),
            None => self.seen.remove(&id),
        };
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Message::Change(id, draft));
        }
    }

    /// The outcome of a finished write, if one is waiting.
    pub(crate) fn finished(&self) -> Option<Result<(), String>> {
        self.results.try_recv().ok()
    }

    /// Writes now and waits, for a bounded time.
    pub(crate) fn flush(&self) -> Result<(), String> {
        let (done, finished) = mpsc::channel();
        self.jobs
            .as_ref()
            .and_then(|jobs| jobs.send(Message::Flush(done)).ok())
            .ok_or("cannot save drafts")?;
        finished
            .recv_timeout(FLUSH_TIMEOUT)
            .map_err(|_| "saving drafts timed out".to_owned())?
    }
}

impl Drop for Drafts {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `base` is what this window last knew to be stored for each chat.
fn write_changes(
    index: &Index,
    mut base: Stored,
    queue: &Receiver<Message>,
    results: &Sender<Result<(), String>>,
) {
    let mut pending = BTreeMap::new();
    // When the oldest unwritten change arrived, and when to write.
    let mut first = None;
    let mut due: Option<Instant> = None;
    loop {
        let message = match due {
            Some(due) => queue.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let mut flush = None;
        let mut closed = false;
        match message {
            Ok(Message::Change(id, draft)) => {
                pending.insert(id, draft);
                let now = Instant::now();
                let oldest = *first.get_or_insert(now);
                due = Some((now + QUIET).min(oldest + MAX_DELAY));
                if due.is_some_and(|due| due > now) {
                    continue;
                }
            }
            Ok(Message::Flush(done)) => flush = Some(done),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => closed = true,
        }
        let result = write(index, &mut base, &pending);
        first = None;
        if result.is_ok() {
            pending.clear();
            due = None;
        } else {
            due = Some(Instant::now() + RETRY);
        }
        let _ = results.send(result.clone());
        if let Some(done) = flush {
            let _ = done.send(result);
        }
        if closed {
            return;
        }
    }
}

fn write(
    index: &Index,
    base: &mut Stored,
    pending: &BTreeMap<ConversationId, Option<Draft>>,
) -> Result<(), String> {
    if pending.is_empty() {
        return Ok(());
    }
    index
        .update_private_sidecar(EXTENSION, |stored: &mut Stored| {
            for (id, draft) in pending {
                match draft {
                    Some(draft) => {
                        stored.insert(*id, draft.clone());
                    }
                    None if stored.get(id) == base.get(id) => {
                        stored.remove(id);
                    }
                    None => {}
                }
            }
        })
        .map_err(|error| format!("cannot save drafts: {error:#}"))?;
    for (id, draft) in pending {
        match draft {
            Some(draft) => base.insert(*id, draft.clone()),
            None => base.remove(id),
        };
    }
    Ok(())
}
