use crate::{
    CommandEnvelope, ConversationId, ConversationState, Event, EventEnvelope, PROTOCOL_VERSION,
    ProtocolError, Receipt, Replay, Sequence, Submission,
};

/// In-memory reference for the journal contract, for tests and mock hosts.
///
/// It is not durable. It checks command IDs within one conversation only; a
/// real host must also keep them unique across conversations.
#[derive(Clone, Debug)]
pub struct Journal {
    compacted: ConversationState,
    head: ConversationState,
    events: Vec<EventEnvelope>,
}

impl Journal {
    pub fn new(conversation: ConversationId) -> Self {
        let state = ConversationState::new(conversation);
        Self {
            compacted: state.clone(),
            head: state,
            events: Vec::new(),
        }
    }

    pub fn head(&self) -> &ConversationState {
        &self.head
    }

    pub fn append(&mut self, event: Event) -> Result<Sequence, ProtocolError> {
        let sequence = self.head.next_sequence()?;
        let envelope = EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: self.head.conversation(),
            sequence,
            event,
        };
        self.head.apply(&envelope)?;
        self.events.push(envelope);
        Ok(sequence)
    }

    /// Records a command once. Retrying the same ID and payload is harmless.
    pub fn submit(&mut self, envelope: CommandEnvelope) -> Result<Submission, ProtocolError> {
        envelope.version.check()?;
        if envelope.conversation != self.head.conversation() {
            return Err(ProtocolError::WrongConversation(envelope.conversation));
        }
        if let Some(record) = self.head.command(envelope.id) {
            if record.command != envelope.command {
                return Err(ProtocolError::CommandIdConflict(envelope.id));
            }
            return Ok(Submission::Duplicate(record.clone()));
        }
        let sequence = self.append(Event::CommandAccepted {
            command_id: envelope.id,
            command: envelope.command,
        })?;
        Ok(Submission::Accepted(Receipt {
            command_id: envelope.id,
            sequence,
        }))
    }

    /// Discards events up to and including `through`, keeping their state.
    pub fn compact(&mut self, through: Sequence) -> Result<(), ProtocolError> {
        self.check_cursor(through)?;
        let count = self.events.partition_point(|e| e.sequence <= through);
        let mut compacted = self.compacted.clone();
        for event in &self.events[..count] {
            compacted.apply(event)?;
        }
        self.compacted = compacted;
        self.events.drain(..count);
        Ok(())
    }

    pub fn replay_after(&self, after: Sequence) -> Result<Replay, ProtocolError> {
        self.check_cursor(after)?;
        if after < self.compacted.through() {
            return Ok(Replay::Snapshot {
                snapshot: self.compacted.snapshot(),
                events: self.events.clone(),
            });
        }
        let start = self.events.partition_point(|e| e.sequence <= after);
        Ok(Replay::Events(self.events[start..].to_vec()))
    }

    fn check_cursor(&self, requested: Sequence) -> Result<(), ProtocolError> {
        let head = self.head.through();
        if requested > head {
            return Err(ProtocolError::CursorAhead { head, requested });
        }
        Ok(())
    }
}
