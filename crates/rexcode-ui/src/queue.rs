//! Follow-ups are restored paused. A restart never authorizes a send.
//!
//! One message goes out each time a turn succeeds. A turn that ends any other
//! way pauses the queue until the user resumes it.

use rexcode_protocol::{CommandId, Outcome};

/// The most messages waiting on one chat.
pub const MAX_QUEUED_MESSAGES: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    /// Unique within its chat.
    pub id: u64,
    /// Exactly what will be sent, attached chats included.
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Queue {
    items: Vec<QueuedMessage>,
    next: u64,
    paused: bool,
    /// A turn succeeded and nothing has been sent since.
    ready: bool,
    /// The turn started from the queue, until it is seen to end.
    awaiting: Option<CommandId>,
    /// The message being edited and its new body.
    editing: Option<(u64, String)>,
}

impl Queue {
    pub fn items(&self) -> &[QueuedMessage] {
        &self.items
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The message being edited. It is not sent until that ends.
    pub fn editing(&self) -> Option<u64> {
        self.editing.as_ref().map(|(id, _)| *id)
    }

    pub fn edit_body(&self) -> Option<&str> {
        self.editing.as_ref().map(|(_, body)| body.as_str())
    }

    /// Whether a new message has to wait its turn behind the queue.
    pub(crate) fn holds(&self) -> bool {
        self.awaiting.is_some() || (!self.paused && !self.items.is_empty())
    }

    pub(crate) fn awaiting(&self) -> Option<CommandId> {
        self.awaiting
    }

    pub(crate) fn full(&self) -> bool {
        self.items.len() >= MAX_QUEUED_MESSAGES
    }

    pub(crate) fn push(&mut self, text: String) {
        if self.items.is_empty() {
            self.paused = false;
            self.ready = false;
        }
        self.next += 1;
        self.items.push(QueuedMessage {
            id: self.next,
            text,
        });
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
        if self.editing() == Some(id) {
            self.editing = None;
        }
        if self.items.is_empty() {
            self.paused = false;
            self.ready = false;
        }
    }

    /// Starts editing a message, with `body` as the text to change.
    pub(crate) fn begin_edit(&mut self, id: u64, body: String) {
        self.editing = Some((id, body));
    }

    pub fn set_edit(&mut self, body: impl Into<String>) {
        if let Some((_, edit)) = &mut self.editing {
            *edit = body.into();
        }
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
    }

    /// Replaces the edited message with what `compose` makes of its old text
    /// and new body. An empty result keeps the edit open.
    pub(crate) fn save_edit(&mut self, compose: impl FnOnce(&str, &str) -> String) {
        let Some((id, body)) = &self.editing else {
            return;
        };
        let Some(item) = self.items.iter_mut().find(|item| item.id == *id) else {
            return;
        };
        let text = compose(&item.text, body);
        if !text.trim().is_empty() {
            item.text = text;
            self.editing = None;
        }
    }

    /// Stops automatic sending, if anything is waiting.
    pub(crate) fn pause(&mut self) {
        self.ready = false;
        self.paused |= !self.items.is_empty();
    }

    /// Lets the queue go on. With no turn running the next message is due now.
    pub(crate) fn resume(&mut self, idle: bool) {
        self.paused = false;
        self.ready = idle;
    }

    /// Returns whether `command` is the one sent from this queue.
    pub(crate) fn turn_started(&mut self, command: CommandId) -> bool {
        self.ready = false;
        self.awaiting == Some(command)
    }

    pub(crate) fn turn_ended(&mut self, command: CommandId, outcome: &Outcome) {
        if self.awaiting == Some(command) {
            self.awaiting = None;
        }
        if *outcome == Outcome::Succeeded {
            self.ready = !self.items.is_empty();
        } else {
            self.pause();
        }
    }

    /// The message to send now, if one is due.
    pub(crate) fn due(&self) -> Option<&QueuedMessage> {
        let front = self.items.first()?;
        let due = self.ready
            && !self.paused
            && self.awaiting.is_none()
            && self.editing() != Some(front.id);
        due.then_some(front)
    }

    /// Takes the due message, to be sent as `command`.
    pub(crate) fn take(&mut self, command: CommandId) -> Option<QueuedMessage> {
        self.due()?;
        self.ready = false;
        self.awaiting = Some(command);
        Some(self.items.remove(0))
    }

    /// Puts an unconfirmed message back at the front, paused.
    pub(crate) fn restore(&mut self, message: QueuedMessage) {
        self.items.insert(0, message);
        self.awaiting = None;
        self.pause();
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn command(n: u128) -> CommandId {
        CommandId::new(NonZeroU128::MIN.saturating_add(n))
    }

    fn texts(queue: &Queue) -> Vec<&str> {
        queue.items().iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn one_message_is_due_per_successful_turn() {
        let mut queue = Queue::default();
        queue.push("a".into());
        queue.push("b".into());
        assert!(queue.take(command(1)).is_none(), "no turn has succeeded");
        queue.turn_ended(command(0), &Outcome::Succeeded);
        assert_eq!(queue.take(command(1)).map(|m| m.text), Some("a".into()));
        assert!(queue.take(command(2)).is_none(), "still awaiting the first");
        queue.turn_ended(command(1), &Outcome::Succeeded);
        assert_eq!(queue.take(command(2)).map(|m| m.text), Some("b".into()));
    }

    #[test]
    fn failure_pauses_until_resumed() {
        let mut queue = Queue::default();
        queue.push("a".into());
        queue.turn_ended(command(0), &Outcome::Cancelled);
        queue.turn_ended(command(9), &Outcome::Succeeded);
        assert!(queue.paused() && queue.due().is_none() && !queue.holds());
        queue.resume(true);
        assert!(queue.due().is_some());
    }

    #[test]
    fn editing_holds_the_front_and_restoring_keeps_order() {
        let mut queue = Queue::default();
        queue.push("a".into());
        queue.push("b".into());
        queue.begin_edit(1, "a".into());
        queue.turn_ended(command(0), &Outcome::Succeeded);
        assert!(queue.due().is_none());
        queue.set_edit("  ");
        queue.save_edit(|_, body| body.into());
        assert_eq!(queue.editing(), Some(1), "an empty edit is not saved");
        queue.set_edit("A");
        queue.save_edit(|_, body| body.into());
        let sent = queue.take(command(1));
        assert_eq!(texts(&queue), ["b"]);
        if let Some(sent) = sent {
            queue.restore(sent);
        }
        assert_eq!(texts(&queue), ["A", "b"]);
        assert!(queue.paused() && queue.awaiting().is_none());
        queue.remove(1);
        queue.remove(2);
        assert!(!queue.paused());
    }
}
