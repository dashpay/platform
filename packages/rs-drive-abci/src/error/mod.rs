use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::serialization::SerializationError;
use crate::logging;
use dpp::bls::BlsError;
use dpp::dashcore_rpc::Error as CoreRpcError;
use dpp::data_contract::errors::DataContractError;
use dpp::platform_value::Error as ValueError;
use dpp::version::PlatformVersionError;
use drive::dpp::ProtocolError;
use drive::error::Error as DriveError;
use tenderdash_abci::proto::abci::ResponseException;

/// Execution errors module
pub mod execution;
/// Query errors module
pub mod query;
/// Serialization errors module
pub mod serialization;

// @append_only
/// Errors
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// ABCI Server Error
    #[error("abci: {0}")]
    Abci(#[from] AbciError),
    /// Drive Error
    #[error("storage: {0}")]
    Drive(#[from] DriveError),
    /// Protocol Error
    #[error("protocol: {0}")]
    Protocol(#[from] ProtocolError),
    /// Execution Error
    #[error("execution: {0}")]
    Execution(#[from] ExecutionError),
    /// Core RPC Error
    #[error("core rpc error: {0}")]
    CoreRpc(#[from] CoreRpcError),
    /// BLS Error
    #[error("BLS error: {0}")]
    BLSError(#[from] BlsError),
    /// Serialization Error
    #[error("serialization: {0}")]
    Serialization(#[from] SerializationError),
    /// Configuration Error
    #[error("configuration: {0}")]
    Configuration(#[from] envy::Error),
    /// Logging error
    #[error("logging: {0}")]
    Logging(#[from] logging::Error),
    /// Error from metrics subsystem
    #[error("metrics: {0}")]
    Metrics(#[from] crate::metrics::Error),
}

impl Error {
    /// Whether something around this node failed, so that another node may get through with the
    /// same input: Dash Core or the disk. Whatever else goes wrong follows from the input and the
    /// state, and goes wrong everywhere.
    pub fn is_local_failure(&self) -> bool {
        match self {
            // A transaction that Dash Core gives and Drive cannot decode is no such failure: the next
            // node cannot either.
            Self::CoreRpc(_)
            | Self::Abci(AbciError::ChainLockedBlockNotKnownByCore(_))
            | Self::Execution(ExecutionError::DashCoreBadResponseError(_)) => true,
            Self::Drive(DriveError::GroveDB(error)) => {
                matches!(error.as_ref(), drive::grovedb::Error::StorageError(_))
            }
            _ => false,
        }
    }
}

impl From<PlatformVersionError> for Error {
    fn from(value: PlatformVersionError) -> Self {
        let platform_error: ProtocolError = value.into();
        platform_error.into()
    }
}

impl From<DataContractError> for Error {
    fn from(value: DataContractError) -> Self {
        Self::Protocol(ProtocolError::DataContractError(value))
    }
}

impl From<ValueError> for Error {
    fn from(value: ValueError) -> Self {
        let platform_error: ProtocolError = value.into();
        platform_error.into()
    }
}

impl From<drive::grovedb::Error> for Error {
    fn from(value: drive::grovedb::Error) -> Self {
        let drive_error: DriveError = value.into();
        drive_error.into()
    }
}

impl From<Error> for ResponseException {
    fn from(value: Error) -> Self {
        Self {
            error: value.to_string(),
        }
    }
}
