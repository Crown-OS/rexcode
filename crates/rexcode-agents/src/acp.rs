//! Agent Client Protocol adapter: newline-delimited JSON-RPC 2.0 over the
//! agent's stdio, one new session per run.
//!
//! The client advertises no filesystem or terminal access, passes no MCP
//! servers and rejects every permission request. This grants nothing, but it is
//! not a sandbox: what the agent does without asking is up to the agent.

mod process;
mod session;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io::{Error, ErrorKind};
use std::path::PathBuf;
use std::process::Command;

use crate::{AgentError, Capabilities, EventSink, PromptRequest, Provider, RunControl};

/// Names the agent executable as an absolute path. It is run directly, without
/// arguments, a shell or a `PATH` search.
const PROGRAM_VARIABLE: &str = "REXCODE_ACP_PROGRAM";

#[derive(Clone, Debug)]
pub struct AcpProvider {
    program: Option<PathBuf>,
    arguments: Vec<OsString>,
}

impl Default for AcpProvider {
    /// Reads `REXCODE_ACP_PROGRAM`. When it is unset, runs fail with
    /// [`AgentError::Spawn`].
    fn default() -> Self {
        Self::configured(std::env::var_os(PROGRAM_VARIABLE))
    }
}

impl AcpProvider {
    /// Uses the given executable and arguments, for agents that need a mode
    /// flag and for test doubles. `program` must be an absolute path.
    pub fn with_command(program: impl Into<PathBuf>, arguments: Vec<OsString>) -> Self {
        Self {
            program: Some(program.into()),
            arguments,
        }
    }

    fn configured(program: Option<OsString>) -> Self {
        Self {
            program: program.filter(|value| !value.is_empty()).map(PathBuf::from),
            arguments: Vec::new(),
        }
    }

    /// Returns the command and the absolute directory to open the session in.
    fn command(&self, request: &PromptRequest) -> Result<(Command, String), AgentError> {
        let Some(program) = &self.program else {
            return Err(spawn_error(
                ErrorKind::NotFound,
                format!("{PROGRAM_VARIABLE} is not set"),
            ));
        };
        if !program.is_absolute() {
            return Err(spawn_error(
                ErrorKind::InvalidInput,
                format!("{PROGRAM_VARIABLE} must be an absolute path"),
            ));
        }
        let directory = match &request.working_dir {
            Some(directory) => std::path::absolute(directory),
            None => std::env::current_dir(),
        }
        .map_err(AgentError::Spawn)?;
        let Some(cwd) = directory.to_str() else {
            return Err(spawn_error(
                ErrorKind::InvalidInput,
                "working directory is not UTF-8".to_owned(),
            ));
        };
        let mut command = Command::new(program);
        command.args(&self.arguments).current_dir(&directory);
        Ok((command, cwd.to_owned()))
    }
}

fn spawn_error(kind: ErrorKind, message: String) -> AgentError {
    AgentError::Spawn(Error::new(kind, message))
}

impl Provider for AcpProvider {
    fn id(&self) -> &'static str {
        "acp"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming_text: true,
            usage: false,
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
        let (command, cwd) = self.command(request)?;
        session::run(command, &cwd, &request.prompt, control, sink)
    }
}
