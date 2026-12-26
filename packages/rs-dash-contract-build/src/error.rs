use std::path::PathBuf;
use thiserror::Error;

/// The outcome of a step of a build.
pub type Result<T> = std::result::Result<T, BuildError>;

/// Why a contract cannot be built.
#[derive(Debug, Error)]
pub enum BuildError {
    /// A file cannot be read or written.
    #[error("{path}: {error}")]
    File {
        /// The file.
        path: PathBuf,
        /// Why.
        error: std::io::Error,
    },
    /// A file does not hold what it should.
    #[error("{path}: {message}")]
    Content {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// Cargo or the compiler cannot be started.
    #[error("{program} cannot be started: {error}")]
    NotStarted {
        /// Which of them.
        program: String,
        /// Why.
        error: std::io::Error,
    },
    /// Cargo or the compiler failed. It said why.
    #[error("`{0}` failed")]
    Failed(String),
    /// The configuration is wrong.
    #[error("[workspace.metadata.dash-contract]: {0}")]
    Config(String),
    /// A module cannot say what it declares.
    #[error("module {module}: {message}")]
    Describe {
        /// The module.
        module: String,
        /// Why.
        message: String,
    },
    /// Two declarations contradict each other, or one makes no sense.
    #[error("{0}")]
    Declaration(String),
    /// A value is not of the type a method declares.
    #[error("{0}")]
    Value(String),
    /// The network would not admit the code or the manifest.
    #[error("the network would refuse this version: {0}")]
    Refused(#[from] dashvm::validation::BundleError),
    /// Platform would not accept the data contract.
    #[error("Platform would refuse the data contract: {0}")]
    Contract(#[from] Box<dpp::ProtocolError>),
    /// The protocol version has no smart contracts.
    #[error("protocol version {0} has no smart contracts")]
    NotActive(u32),
}

impl BuildError {
    pub(crate) fn file(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        |error| Self::File { path, error }
    }

    pub(crate) fn content(path: impl Into<PathBuf>, message: impl ToString) -> Self {
        Self::Content {
            path: path.into(),
            message: message.to_string(),
        }
    }
}
