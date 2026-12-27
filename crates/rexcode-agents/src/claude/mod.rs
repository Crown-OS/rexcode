//! Claude Code adapter over `claude -p --output-format stream-json`.

mod decode;
mod process;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use crate::{AgentError, Capabilities, EventSink, PromptRequest, Provider, RunControl};

/// One text-only turn with no tools, MCP servers, hooks or saved session.
/// Project and local settings are not loaded. The prompt is sent on stdin so it
/// never appears in the process list.
const ARGUMENTS: [&str; 14] = [
    "-p",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--tools",
    "",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--no-session-persistence",
    "--setting-sources",
    "user",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

#[derive(Clone, Debug)]
pub struct ClaudeProvider {
    program: PathBuf,
    leading_arguments: Vec<OsString>,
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
        }
    }

    fn command(&self, request: &PromptRequest) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.leading_arguments).args(ARGUMENTS);
        if let Some(directory) = &request.working_dir {
            command.current_dir(directory);
        }
        command
    }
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
        process::run(self.command(request), &request.prompt, control, sink)
    }
}
