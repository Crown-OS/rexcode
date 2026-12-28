//! Provider contracts and adapters.
//!
//! A [`Provider`] turns one [`PromptRequest`] into ordered [`AgentEvent`]s and
//! ends with `Ok` or a typed [`AgentError`]. Calls block the current thread;
//! cancel from another thread through a [`CancelToken`].

mod acp;
pub use acp::AcpProvider;
mod claude;
mod codex;
mod guard;
pub use codex::CodexProvider;
mod contract;
mod error;
mod mock;

pub use claude::ClaudeProvider;
pub use contract::{
    AgentEvent, CancelToken, Capabilities, DEFAULT_TIMEOUT, EventSink, PromptRequest, Provider,
    RunControl, Usage, check_model,
};
pub use error::AgentError;
pub use mock::{MockEnding, MockProvider};

/// Runs one prompt on the `"mock"` or `"claude"` provider, reporting reply text
/// as it arrives. The run is limited to [`DEFAULT_TIMEOUT`].
///
/// An error returned by `on_delta` stops the run and is returned unchanged.
/// Use [`Provider::run`] for cancellation, usage and session events.
pub fn run(
    provider: &str,
    prompt: &str,
    mut on_delta: impl FnMut(&str) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let provider: Box<dyn Provider> = match provider {
        "mock" => Box::new(MockProvider::default()),
        "claude" => Box::new(ClaudeProvider::default()),
        "acp" => Box::new(AcpProvider::default()),
        "codex" => Box::new(CodexProvider::default()),
        other => return Err(AgentError::UnknownProvider(other.to_owned()).into()),
    };
    let outcome = provider.run(
        &PromptRequest::new(prompt),
        &RunControl::default(),
        &mut |event| match event {
            AgentEvent::TextDelta(text) => on_delta(&text),
            AgentEvent::Started { .. } | AgentEvent::Usage(_) => Ok(()),
        },
    );
    outcome.map_err(|error| match error {
        AgentError::Sink(source) => source,
        other => other.into(),
    })
}
