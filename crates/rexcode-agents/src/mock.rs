use std::thread;
use std::time::Duration;

use crate::{
    AgentError, AgentEvent, Capabilities, EventSink, PromptRequest, Provider, RunControl, Usage,
};

const HANG_POLL: Duration = Duration::from_millis(5);

/// How a mock run ends after its reply has been streamed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MockEnding {
    #[default]
    Complete,
    Fail(String),
    /// Stay silent until cancelled or timed out.
    Hang,
}

/// Deterministic provider for tests and offline development.
///
/// Token counts are whitespace-separated word counts, not real tokens.
#[derive(Clone, Debug, Default)]
pub struct MockProvider {
    /// Chunks to stream. `None` echoes the prompt after `"Mock reply: "`.
    pub chunks: Option<Vec<String>>,
    pub ending: MockEnding,
}

impl MockProvider {
    fn reply(&self, prompt: &str) -> Vec<String> {
        match &self.chunks {
            Some(chunks) => chunks.clone(),
            None => format!("Mock reply: {prompt}")
                .split_inclusive(' ')
                .map(str::to_owned)
                .collect(),
        }
    }
}

fn word_count<'a>(texts: impl IntoIterator<Item = &'a str>) -> u64 {
    let joined: String = texts.into_iter().collect();
    joined.split_whitespace().count() as u64
}

impl Provider for MockProvider {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming_text: true,
            usage: true,
            tools: false,
        }
    }

    fn run(
        &self,
        request: &PromptRequest,
        control: &RunControl,
        sink: &mut EventSink<'_>,
    ) -> Result<(), AgentError> {
        request.check()?;
        let deadline = control.deadline();
        let mut emit = |event: AgentEvent| -> Result<(), AgentError> {
            control.check(deadline)?;
            sink(event).map_err(AgentError::Sink)
        };

        emit(AgentEvent::Started {
            session_id: Some("mock-session".to_owned()),
            model: Some("mock".to_owned()),
        })?;
        let chunks = self.reply(&request.prompt);
        for chunk in &chunks {
            emit(AgentEvent::TextDelta(chunk.clone()))?;
        }
        if self.ending == MockEnding::Hang {
            loop {
                control.check(deadline)?;
                thread::sleep(HANG_POLL);
            }
        }
        emit(AgentEvent::Usage(Usage {
            input_tokens: Some(word_count([request.prompt.as_str()])),
            output_tokens: Some(word_count(chunks.iter().map(String::as_str))),
            ..Usage::default()
        }))?;
        match &self.ending {
            MockEnding::Fail(message) => Err(AgentError::Failed(message.clone())),
            MockEnding::Complete | MockEnding::Hang => Ok(()),
        }
    }
}
