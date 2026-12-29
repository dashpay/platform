/// Errors returned by the context provider
#[derive(Debug, thiserror::Error)]
pub enum ContextProviderError {
    /// Generic Context provider error
    #[error("Context provider error: {0}")]
    Generic(String),

    /// The provider lacks masternode list history for this Core height.
    #[error("no masternode list history for Core height {0}")]
    QuorumHistoryNotCovered(u32),

    /// Configuration error
    #[error("Configuration error: {0}")]
    Config(String),

    /// Data contract is invalid or not found, or some error occurred during data contract retrieval
    #[error("cannot get data contract: {0}")]
    DataContractFailure(String),

    /// Token configuration is invalid or not found, or some error occurred during token configuration retrieval
    #[error("cannot get token configuration: {0}")]
    TokenConfigurationFailure(String),

    /// Provided quorum is invalid
    #[error("invalid quorum: {0}")]
    InvalidQuorum(String),

    /// The provider's trusted quorum source gave no answer about a quorum: it
    /// was unreachable, answered only in part, or was asked too recently to be
    /// asked again, or returned an unusable key. Says nothing about whether
    /// the quorum exists.
    #[error("quorum source unavailable: {0}")]
    QuorumSourceUnavailable(String),

    /// Core Fork Error
    #[error("activation fork error: {0}")]
    ActivationForkError(String),

    /// Async error, eg. when tokio runtime fails
    #[error("async error: {0}")]
    AsyncError(String),
}

impl From<dash_async::AsyncError> for ContextProviderError {
    fn from(error: dash_async::AsyncError) -> Self {
        ContextProviderError::AsyncError(error.to_string())
    }
}
