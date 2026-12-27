use std::fmt;

#[derive(Debug)]
pub enum AgentError {
    UnknownProvider(String),
    EmptyPrompt,
    /// The provider program could not be started.
    Spawn(std::io::Error),
    Cancelled,
    TimedOut,
    /// The provider reported a failure or exited without a result.
    Failed(String),
    /// The provider sent output this adapter cannot accept.
    Protocol(String),
    /// The event receiver returned an error.
    Sink(anyhow::Error),
}

impl fmt::Display for AgentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProvider(name) => write!(formatter, "unknown provider: {name}"),
            Self::EmptyPrompt => formatter.write_str("prompt is empty"),
            Self::Spawn(error) => write!(formatter, "could not start provider: {error}"),
            Self::Cancelled => formatter.write_str("run cancelled"),
            Self::TimedOut => formatter.write_str("run timed out"),
            Self::Failed(message) => write!(formatter, "provider failed: {message}"),
            Self::Protocol(message) => write!(formatter, "invalid provider output: {message}"),
            Self::Sink(error) => write!(formatter, "event receiver failed: {error}"),
        }
    }
}

impl std::error::Error for AgentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) => Some(error),
            Self::Sink(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
