//! A scripted MCP server written in POSIX shell. It logs every line it reads.

// Each test binary uses a different part of this module.
#![allow(dead_code)]

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

pub const INITIALIZED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}"#;
pub const ONE_TOOL: &str = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}"#;

const PRELUDE: &str = r#"
log="$1"
take() { IFS= read -r line || exit 0; printf '%s\n' "$line" >> "$log"; }
say() { printf '%s\n' "$1"; }
"#;

pub struct Server {
    directory: TempDir,
    script: String,
}

impl Server {
    /// `body` runs after the prelude. JSON in it must be single quoted.
    pub fn new(body: &str) -> std::io::Result<Self> {
        Ok(Self {
            directory: tempfile::tempdir()?,
            script: format!("{PRELUDE}{body}"),
        })
    }

    /// Completes the handshake and offers one tool, then runs `rest`.
    pub fn with_tool(rest: &str) -> std::io::Result<Self> {
        Self::new(&format!(
            "take; say '{INITIALIZED}'; take; take; say '{ONE_TOOL}'\n{rest}"
        ))
    }

    fn log_path(&self) -> PathBuf {
        self.directory.path().join("log")
    }

    /// The program and arguments that start the server.
    pub fn words(&self) -> Vec<OsString> {
        vec![
            "sh".into(),
            "-c".into(),
            self.script.clone().into(),
            "sh".into(),
            self.log_path().into(),
        ]
    }

    pub fn command(&self) -> Command {
        let words = self.words();
        let mut command = Command::new(&words[0]);
        command.args(&words[1..]);
        command
    }

    /// Everything the server read. Drop the client first.
    pub fn log(&self) -> std::io::Result<String> {
        fs::read_to_string(self.log_path())
    }
}
