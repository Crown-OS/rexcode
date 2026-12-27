use std::fmt;
use std::io;

use crate::printable;

#[derive(Debug)]
pub enum Error {
    /// The server process could not be started.
    Spawn(io::Error),
    Io(io::Error),
    /// A deadline passed before the server accepted or answered a message.
    Timeout,
    /// The server closed its pipes. Holds the end of its standard error.
    Closed {
        stderr: String,
    },
    /// A message or list exceeded its limit.
    TooLarge,
    Protocol(&'static str),
    /// The server answered with a JSON-RPC error.
    Server {
        code: i64,
        message: String,
    },
    /// The call was not approved and was never sent.
    Denied,
    /// Approval could not be obtained, so the call was never sent.
    Approval(io::Error),
    /// The call may have reached the server and taken effect. Check before
    /// repeating it.
    Unresolved(Box<Error>),
    /// An earlier failure left the connection unusable.
    Broken,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(_) => f.write_str("could not start the server"),
            Self::Io(_) => f.write_str("server communication failed"),
            Self::Timeout => f.write_str("server timed out"),
            Self::Closed { stderr } if stderr.is_empty() => {
                f.write_str("server closed the connection")
            }
            Self::Closed { stderr } => {
                write!(f, "server closed the connection: {}", printable(stderr))
            }
            Self::TooLarge => f.write_str("message exceeds the size limit"),
            Self::Protocol(reason) => write!(f, "protocol violation: {reason}"),
            Self::Server { code, message } => {
                write!(f, "server error {code}: {}", printable(message))
            }
            Self::Denied => f.write_str("call was not approved"),
            Self::Approval(_) => f.write_str("could not obtain approval"),
            Self::Unresolved(_) => {
                f.write_str("call outcome unknown; check its effects before repeating it")
            }
            Self::Broken => f.write_str("connection is unusable after an earlier failure"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) | Self::Io(error) | Self::Approval(error) => Some(error),
            Self::Unresolved(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
