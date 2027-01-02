use dashvm::NodeFault;
use dpp::ProtocolError;
use std::sync::Arc;
use thiserror::Error;

/// This node could not do what a block asked for. It never becomes the result of a call: another
/// node may well be able to.
#[derive(Debug, Error)]
pub enum Error {
    /// Drive failed.
    #[error(transparent)]
    Drive(#[from] drive::error::Error),
    /// A native type could not be used.
    #[error(transparent)]
    Protocol(Box<ProtocolError>),
    /// The engine failed.
    #[error(transparent)]
    Fault(#[from] NodeFault),
    /// A module could not be loaded or compiled, for everyone who waited for it.
    #[error(transparent)]
    Module(Arc<Error>),
    /// The rules of native transactions could not be applied by this node.
    #[error(transparent)]
    Native(Box<dyn std::error::Error + Send + Sync>),
    /// The state says something it never should.
    #[error("the state of smart contracts is corrupted: {0}")]
    Corrupted(String),
    /// The protocol version has no smart contracts.
    #[error("protocol version {0} has no smart contracts")]
    NotActive(u32),
}

impl Error {
    /// Whether another node may well not fail like this. What is left comes from the state and from
    /// what the call asked for, which are the same on every node.
    pub(crate) fn is_of_this_node(&self) -> bool {
        match self {
            Error::Drive(error) => error.is_storage_failure(),
            Error::Module(error) => error.is_of_this_node(),
            Error::Fault(_) | Error::Native(_) | Error::NotActive(_) => true,
            Error::Protocol(_) | Error::Corrupted(_) => false,
        }
    }
}

impl From<ProtocolError> for Error {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(Box::new(error))
    }
}
