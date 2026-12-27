use std::process::{Command, Stdio};

use crate::{Error, Result};

pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn into_error(self, program: &str) -> Error {
        // Some hooks report their reason on standard output.
        let message = if self.stderr.is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        Error::Failed {
            program: program.to_string(),
            status: self.code,
            stderr: String::from_utf8_lossy(message).trim().to_string(),
        }
    }
}

pub(crate) fn run(program: &str, command: &mut Command) -> Result<Output> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|source| Error::Spawn {
            program: program.to_string(),
            source,
        })?;
    Ok(Output {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

pub(crate) fn success(program: &str, command: &mut Command) -> Result<Vec<u8>> {
    let output = run(program, command)?;
    if output.code == Some(0) {
        Ok(output.stdout)
    } else {
        Err(output.into_error(program))
    }
}

/// Decodes a single line of text output.
pub(crate) fn line(bytes: Vec<u8>) -> Result<String> {
    let mut text = text(bytes)?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

pub(crate) fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::Parse("output is not UTF-8".into()))
}
