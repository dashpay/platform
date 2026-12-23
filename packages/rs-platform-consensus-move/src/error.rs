use std::fmt::Display;
use std::io;

use platform_consensus::ConsensusError;

/// Why nothing, or not everything, was moved.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    /// The data must not be moved as things are.
    #[error("{0}")]
    Refused(String),
    /// What is stored for a height is not what the chain needs there.
    #[error("height {height}: {reason}")]
    Damaged {
        /// The height.
        height: i64,
        /// What is wrong.
        reason: String,
    },
    /// A LevelDB database does not work.
    #[error("LevelDB: {0}")]
    Level(#[from] rusty_leveldb::Status),
    /// A file cannot be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl MoveError {
    pub(crate) fn refused(reason: impl Display) -> Self {
        Self::Refused(reason.to_string())
    }
}

/// Says at which height something is wrong.
pub(crate) fn at<E: Display>(height: i64) -> impl Fn(E) -> MoveError {
    move |reason| MoveError::Damaged {
        height,
        reason: reason.to_string(),
    }
}

/// Fails for a height unless something holds.
pub(crate) fn check(height: i64, holds: bool, what: &str) -> Result<(), MoveError> {
    match holds {
        true => Ok(()),
        false => Err(at(height)(what)),
    }
}

impl From<ConsensusError> for MoveError {
    fn from(error: ConsensusError) -> Self {
        Self::refused(error)
    }
}
