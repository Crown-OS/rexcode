use std::{fmt, path::PathBuf};

/// A failure to run a comparison. Differences between captures are not errors.
#[derive(Debug)]
pub enum CompareError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Png {
        path: PathBuf,
        source: png::DecodingError,
    },
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    InvalidImage(String),
    InvalidMetadata(String),
    Usage(String),
    Output(std::io::Error),
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Png { path, source } => {
                write!(f, "cannot decode {}: {source}", path.display())
            }
            Self::Json { path, source } => write!(f, "cannot parse {}: {source}", path.display()),
            Self::InvalidImage(reason) => write!(f, "invalid image: {reason}"),
            Self::InvalidMetadata(reason) => write!(f, "invalid metadata: {reason}"),
            Self::Usage(reason) => f.write_str(reason),
            Self::Output(source) => write!(f, "cannot write report: {source}"),
        }
    }
}

impl std::error::Error for CompareError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::Output(source) => Some(source),
            Self::Png { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::InvalidImage(_) | Self::InvalidMetadata(_) | Self::Usage(_) => None,
        }
    }
}
