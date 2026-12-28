//! Codex adapter over the `codex app-server` JSON-RPC protocol on stdio.
//!
//! Each run starts its own server, one ephemeral thread and one turn. The
//! thread uses a read-only sandbox and every approval request is declined.
//! Codex may still run commands that it does not ask approval for, and it
//! loads the user's own configuration.

mod process;
mod session;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use crate::{AgentError, Capabilities, EventSink, PromptRequest, Provider, RunControl};

#[derive(Clone, Debug)]
pub struct CodexProvider {
    program: PathBuf,
    leading_arguments: Vec<OsString>,
    model: Option<String>,
}

impl Default for CodexProvider {
    /// Uses `codex` from `PATH`. Nothing is installed or updated.
    fn default() -> Self {
        Self::with_command("codex", Vec::new())
    }
}

impl CodexProvider {
    /// Uses another executable. `leading_arguments` precede the adapter's own,
    /// for wrappers and test doubles.
    pub fn with_command(program: impl Into<PathBuf>, leading_arguments: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            leading_arguments,
            model: None,
        }
    }

    /// Select the model when starting each ephemeral thread.
    pub fn with_model(mut self, model: String) -> Result<Self, AgentError> {
        crate::contract::check_model(&model)?;
        self.model = Some(model);
        Ok(self)
    }

    fn command(&self, request: &PromptRequest) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.leading_arguments).arg("app-server");
        // The server's own directory is the thread's default directory.
        if let Some(directory) = &request.working_dir {
            command.current_dir(directory);
        }
        command
    }
}

impl Provider for CodexProvider {
    fn id(&self) -> &'static str {
        "codex"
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
        process::run(
            self.command(request),
            &request.prompt,
            self.model.as_deref(),
            control,
            sink,
        )
    }
}
