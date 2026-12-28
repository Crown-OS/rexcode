use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::AgentError;

/// Validate a provider model identifier before accepting a new chat.
pub fn check_model(model: &str) -> Result<(), AgentError> {
    if model.len() > 128
        || !model
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
    {
        return Err(AgentError::Failed("invalid model name".to_owned()));
    }
    Ok(())
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptRequest {
    pub prompt: String,
    /// Directory the provider runs in. `None` inherits the host's.
    pub working_dir: Option<PathBuf>,
}

impl PromptRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            working_dir: None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), AgentError> {
        if self.prompt.trim().is_empty() {
            Err(AgentError::EmptyPrompt)
        } else {
            Ok(())
        }
    }
}

/// Token counts and cost. `None` means the provider did not report the value,
/// which is different from zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    /// Millionths of a US dollar.
    pub cost_micro_usd: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    Started {
        session_id: Option<String>,
        model: Option<String>,
    },
    TextDelta(String),
    /// Also reported for failed runs when the provider supplies it.
    Usage(Usage),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub streaming_text: bool,
    pub usage: bool,
    pub tools: bool,
}

/// Shared flag that stops a run. Clones refer to the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
pub struct RunControl {
    pub cancel: CancelToken,
    /// Limit for the whole run, not for the gap between events.
    pub timeout: Duration,
}

impl Default for RunControl {
    fn default() -> Self {
        Self {
            cancel: CancelToken::default(),
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl RunControl {
    /// `None` when the timeout is too large to represent as an instant.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        Instant::now().checked_add(self.timeout)
    }

    pub(crate) fn check(&self, deadline: Option<Instant>) -> Result<(), AgentError> {
        if self.cancel.is_cancelled() {
            Err(AgentError::Cancelled)
        } else if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            Err(AgentError::TimedOut)
        } else {
            Ok(())
        }
    }
}

/// Receives events in order. An error stops the run.
pub type EventSink<'a> = dyn FnMut(AgentEvent) -> anyhow::Result<()> + 'a;

pub trait Provider {
    fn id(&self) -> &'static str;

    fn capabilities(&self) -> Capabilities;

    fn run(
        &self,
        request: &PromptRequest,
        control: &RunControl,
        sink: &mut EventSink<'_>,
    ) -> Result<(), AgentError>;
}

#[test]
fn invalid_model_names_are_rejected_before_launch() {
    for name in ["", "-p", "--model", "two words", "x\ny", &"a".repeat(129)] {
        assert!(check_model(name).is_err());
    }
    assert!(check_model("group/name-v1.1:latest").is_ok());
}
