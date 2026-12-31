mod initial_platform_version;
mod v0;
mod v1;

use self::initial_platform_version::initial_platform_version;
use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::Network;
use drive::grovedb::Transaction;
use tenderdash_abci::proto::abci::{RequestInitChain, ResponseInitChain};
use tenderdash_abci::proto::types::version_params::ConsensusVersion;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Initialize the chain
    pub fn init_chain(
        &self,
        request: RequestInitChain,
        transaction: &Transaction,
    ) -> Result<ResponseInitChain, Error> {
        self.init_chain_for_network(request, transaction, self.config.network)
    }

    /// Whether the chain of `request` can start beside Core as it is now. `init_chain` waits
    /// for a Core that is not there yet, which a replay of recorded answers must not: its
    /// Core never changes.
    #[cfg(feature = "replay")]
    pub(crate) fn check_core_is_ready_for_genesis(
        &self,
        request: &RequestInitChain,
    ) -> Result<(), Error> {
        let platform_version =
            initial_platform_version(self.config.network, &request.app_state_bytes)?;
        let requested = Some(request.initial_core_height).filter(|height| *height > 0);
        self.initial_core_height_and_time(requested, platform_version)
            .map(|_| ())
    }

    pub(crate) fn init_chain_for_network(
        &self,
        request: RequestInitChain,
        transaction: &Transaction,
        genesis_network: Network,
    ) -> Result<ResponseInitChain, Error> {
        let platform_version = initial_platform_version(genesis_network, &request.app_state_bytes)?;

        // Shipped genesis requests have neither a full commitment nor witnesses.
        // Reject impossible combinations before versioned dispatch.
        if let Some(params) = &request.consensus_params {
            let version = params.version.map_or(0, |v| v.consensus_version);
            if !(0..=ConsensusVersion::ConsensusVersion3 as i32).contains(&version) {
                return Err(AbciError::BadRequest(format!(
                    "unknown genesis consensus version {version}"
                ))
                .into());
            }
            if !platform_version.consensus.segregated_witness_active
                && (version >= ConsensusVersion::ConsensusVersion3 as i32
                    || params
                        .block
                        .is_some_and(|b| b.max_witness_bytes > 0 || b.witness_retention > 0))
            {
                return Err(AbciError::BadRequest(
                    "genesis before activation requires consensus version below 3 and no positive witness parameters".into(),
                )
                .into());
            }
        }

        match platform_version.drive_abci.methods.engine.init_chain {
            0 => self.init_chain_v0(request, transaction, platform_version),
            1 => self.init_chain_v1(request, transaction, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "init_chain".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
