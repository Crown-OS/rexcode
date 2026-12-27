//! Messages exchanged over the socket, one JSON line each way per connection.

use std::path::PathBuf;

use anyhow::ensure;
use serde::{Deserialize, Serialize};

/// Largest input accepted by one request.
pub const MAX_INPUT_BYTES: usize = 64 << 10;

/// Terminal dimensions in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { rows: 24, cols: 80 }
    }
}

impl Size {
    /// The emulator needs two columns for wide characters. The upper bound
    /// limits the memory one request can make the server allocate.
    pub fn validate(self) -> anyhow::Result<Self> {
        ensure!(
            (1..=1000).contains(&self.rows) && (2..=1000).contains(&self.cols),
            "size must be 1-1000 rows and 2-1000 columns"
        );
        Ok(self)
    }
}

/// A program to start in a new PTY.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpawnSpec {
    /// The program followed by its arguments.
    pub command: Vec<String>,
    /// An absolute path to an existing directory.
    pub cwd: PathBuf,
    /// Added to the server's environment.
    pub env: Vec<(String, String)>,
    pub size: Size,
}

/// How the session's first process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub command: Vec<String>,
    pub cwd: PathBuf,
    pub pid: i32,
    pub size: Size,
    pub exit: Option<Exit>,
    /// Offset of the oldest retained output byte.
    pub start: u64,
    /// Offset after the newest output byte.
    pub end: u64,
    /// Changes when attached clients are told to detach.
    pub epoch: u64,
}

/// A piece of the output stream.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chunk {
    /// Offset of the first byte of `data`.
    pub offset: u64,
    #[serde(with = "base64_bytes")]
    pub data: Vec<u8>,
    /// Requested bytes were already discarded, so `offset` skips ahead.
    pub truncated: bool,
    pub exit: Option<Exit>,
    /// No process holds the PTY open any more.
    pub closed: bool,
    pub epoch: u64,
}

impl Chunk {
    /// The offset to request next.
    pub fn next(&self) -> u64 {
        self.offset + self.data.len() as u64
    }
}

/// The visible screen as plain text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub size: Size,
    pub lines: Vec<String>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    /// Output offset to continue from.
    pub offset: u64,
    pub epoch: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Spawn {
        spec: SpawnSpec,
    },
    List,
    Info {
        id: String,
    },
    Input {
        id: String,
        #[serde(with = "base64_bytes")]
        data: Vec<u8>,
    },
    Resize {
        id: String,
        size: Size,
    },
    /// Returns output from `from`, waiting up to `wait_ms` for some to arrive.
    Read {
        id: String,
        from: u64,
        wait_ms: u64,
        /// Set by an interactive client to the epoch it attached in. Its
        /// terminal then answers terminal queries instead of the server.
        attached: Option<u64>,
    },
    Snapshot {
        id: String,
    },
    /// Tells every attached client to detach.
    Detach {
        id: String,
    },
    /// Ends the processes but keeps the session for replay.
    Kill {
        id: String,
    },
    /// Ends the processes and discards the session.
    Remove {
        id: String,
    },
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Done,
    Session(SessionInfo),
    Sessions(Vec<SessionInfo>),
    Output(Chunk),
    Screen(Snapshot),
    Error(String),
}

mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
}
