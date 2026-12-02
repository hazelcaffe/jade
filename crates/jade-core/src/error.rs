use crate::diag::Diagnostic;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid config")]
    Invalid(Vec<Diagnostic>),
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("{what} failed (exit {code}):\n{output}")]
    Command { what: String, code: i32, output: String },
    #[error("PVE API error: {0}")]
    Pve(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("{0}")]
    Other(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    pub fn other(msg: impl Into<String>) -> Self {
        Error::Other(msg.into())
    }
    /// A stable machine-readable code (used by the SDK).
    pub fn code(&self) -> &'static str {
        match self {
            Error::Invalid(_) => "invalid_config",
            Error::Connect(_) => "connect",
            Error::Command { .. } => "command",
            Error::Pve(_) => "pve",
            Error::Timeout(_) => "timeout",
            Error::Other(_) => "other",
            Error::Io(_) => "io",
        }
    }
}

impl From<ssh2::Error> for Error {
    fn from(e: ssh2::Error) -> Self {
        Error::Connect(e.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
