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
use drive_contracts::Error as ContractError;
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
    /// This node could not run a contract
    #[error("smart contracts: {0}")]
    SmartContracts(ContractError),
}

impl From<ContractError> for Error {
    fn from(error: ContractError) -> Self {
        match error {
            ContractError::Drive(error) => Self::Drive(error),
            ContractError::Protocol(error) => Self::Protocol(*error),
            // An error of this crate that passed through a contract's session.
            ContractError::Native(error) => match error.downcast::<Error>() {
                Ok(error) => *error,
                Err(error) => Self::SmartContracts(ContractError::Native(error)),
            },
            error => Self::SmartContracts(error),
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
