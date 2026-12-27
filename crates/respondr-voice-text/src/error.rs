use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("blocked: {0}")]
    Blocked(crate::gate::BlockReason),
    #[error("feature {0} is off")]
    FeatureOff(&'static str),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("upstream error: {0}")]
    Upstream(String),
    #[error("store error: {0}")]
    Store(String),
    /// Signed in, but this account's plan or role doesn't allow it.
    #[error("not allowed: {0}")]
    NotAllowed(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Error::Upstream(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Invalid(e.to_string())
    }
}
