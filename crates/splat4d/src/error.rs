//! The crate's error type.

/// Everything this crate can refuse.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The `.4dgs` library refused to read or write (boxed to keep `Result` small).
    #[error("4dgs: {0}")]
    Format(Box<fourdgs::Error>),
    /// An argument or a value inside the data is unusable (non-finite, out of range, inconsistent).
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// A size bound from [`crate::limits`] would be exceeded.
    #[error("limit exceeded: {0}")]
    Limit(String),
    /// An embedded payload (for example a WAV audio stream) is malformed.
    #[error("malformed payload: {0}")]
    Malformed(String),
    /// The progress callback asked to stop.
    #[error("cancelled")]
    Cancelled,
}

impl From<fourdgs::Error> for Error {
    fn from(error: fourdgs::Error) -> Self {
        Error::Format(Box::new(error))
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidInput(message.into())
}

pub(crate) fn limit(message: impl Into<String>) -> Error {
    Error::Limit(message.into())
}
