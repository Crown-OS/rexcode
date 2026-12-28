//! Claude Code adapter over `claude -p --output-format stream-json`.

mod decode;
mod process;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use crate::{AgentError, Capabilities, EventSink, PromptRequest, Provider, RunControl};

/// One text-only turn with no tools, MCP servers or hooks. Project and local
/// settings are not loaded. The prompt is sent on stdin so it never appears in
/// the process list. Claude Code saves the session so a later turn can resume it.
const ARGUMENTS: [&str; 13] = [
    "-p",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--tools",
    "",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--setting-sources",
    "user",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

const MAX_SESSION_ID_BYTES: usize = 128;

#[derive(Clone, Debug)]
pub struct ClaudeProvider {
    program: PathBuf,
    leading_arguments: Vec<OsString>,
    model: Option<String>,
    /// Session to continue. `None` starts a new one.
    session_id: Option<String>,
}

impl Default for ClaudeProvider {
    /// Uses `claude` from `PATH`. Nothing is installed or updated.
    fn default() -> Self {
        Self::with_command("claude", Vec::new())
    }
}

impl ClaudeProvider {
    /// Uses another executable. `leading_arguments` precede the adapter's own,
    /// for wrappers and test doubles.
    pub fn with_command(program: impl Into<PathBuf>, leading_arguments: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            leading_arguments,
            model: None,
            session_id: None,
        }
    }

    /// Continues the session reported by an earlier [`AgentEvent::Started`],
    /// using `claude` from `PATH`. Claude Code looks sessions up by directory,
    /// so the request needs the same working directory as the earlier turn.
    ///
    /// [`AgentEvent::Started`]: crate::AgentEvent::Started
    pub fn resume(session_id: String) -> Self {
        Self::default().with_session(session_id)
    }

    /// Like [`Self::resume`], keeping this provider's command.
    pub fn with_session(mut self, session_id: String) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// Select a model for this provider instance, including resumed sessions.
    pub fn with_model(mut self, model: String) -> Result<Self, AgentError> {
        crate::contract::check_model(&model)?;
        self.model = Some(model);
        Ok(self)
    }

    fn command(&self, request: &PromptRequest) -> Result<Command, AgentError> {
        let mut command = Command::new(&self.program);
        command.args(&self.leading_arguments).args(ARGUMENTS);
        if let Some(model) = &self.model {
            command.args(["--model", model]);
        }
        if let Some(session_id) = &self.session_id {
            if !is_session_id(session_id) {
                return Err(AgentError::Failed("invalid session id".to_owned()));
            }
            command.args(["--resume", session_id]);
        }
        if let Some(directory) = &request.working_dir {
            command.current_dir(directory);
        }
        Ok(command)
    }
}

/// Rejects values the command line could read as an option or a search term.
fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_BYTES
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl Provider for ClaudeProvider {
    fn id(&self) -> &'static str {
        "claude"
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
        process::run(self.command(request)?, &request.prompt, control, sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_adds_the_session_and_stays_text_only() -> anyhow::Result<()> {
        let provider = ClaudeProvider::resume("0b6c2f1e-session".to_owned());
        let command = provider.command(&PromptRequest::new("hello"))?;
        let arguments: Vec<_> = command.get_args().collect();

        assert_eq!(command.get_program(), "claude");
        assert_eq!(arguments[..ARGUMENTS.len()], ARGUMENTS);
        assert_eq!(
            arguments[ARGUMENTS.len()..],
            ["--resume", "0b6c2f1e-session"]
        );
        Ok(())
    }
}

#[test]
fn model_and_session_are_separate_arguments() -> anyhow::Result<()> {
    let provider = ClaudeProvider::resume("session-1".into()).with_model("sonnet".into())?;
    let command = provider.command(&PromptRequest::new("hi"))?;
    let args: Vec<_> = command.get_args().skip(ARGUMENTS.len()).collect();
    assert_eq!(args, ["--model", "sonnet", "--resume", "session-1"]);
    Ok(())
}
