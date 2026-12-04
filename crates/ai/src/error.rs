//! Every way a model job can fail, each with words a person can act on.

/// A model job's failure. The message is shown on the node and in the status bar.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    /// No card has this id.
    #[error("there is no model called {0}")]
    Unknown(String),
    /// The card's licence or terms are not ones WeaveCraft may offer.
    #[error("{label} is not offered: {why}")]
    Refused { label: String, why: String },
    /// The user has not agreed to download the model yet.
    #[error("{label} needs your agreement to download ({mb} MB, {licence}); open AI Models")]
    NeedsConsent { label: String, mb: u64, licence: String },
    /// The model's weight licence is restricted and the user has not accepted it yet.
    #[error("{label} has a restricted licence ({licence}); accept it in AI Models before it can download")]
    LicenceNotAccepted { label: String, licence: String },
    /// The model's files are not on this computer.
    #[error("{label} is not downloaded yet; open AI Models to fetch it")]
    Missing { label: String },
    /// No model folder is set (a headless run without one).
    #[error("no model folder is set, so {label} cannot be found")]
    NoStore { label: String },
    /// No engine in this build runs the model.
    #[error("this build has no engine for {label}")]
    NoEngine { label: String },
    /// The request does not carry what the model needs.
    #[error("{0}")]
    Input(String),
    /// Loading the weights failed.
    #[error("{label} could not be loaded: {why}")]
    Load { label: String, why: String },
    /// The run failed.
    #[error("{label} failed: {why}")]
    Run { label: String, why: String },
    /// Downloading failed; a retry resumes.
    #[error("downloading {label} failed: {why}")]
    Download { label: String, why: String },
    /// The disk refused a read or write.
    #[error("{0}")]
    Io(String),
    /// Cancelled on request.
    #[error("cancelled")]
    Cancelled,
}

impl AiError {
    /// An input error with this message.
    pub fn input(why: impl Into<String>) -> AiError {
        AiError::Input(why.into())
    }
}
