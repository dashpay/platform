use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::consensus_params_update::activation_consensus_params;
use crate::platform_types::cleaned_abci_messages::request_init_chain_cleaned_params::v0::RequestInitChainCleanedParams;
use crate::platform_types::platform::{validate_activation_params, Platform};
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::validator_set::ValidatorSetExt;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use drive::error;
use drive::grovedb::Transaction;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tenderdash_abci::proto::abci::{RequestInitChain, ResponseInitChain};
use tenderdash_abci::proto::google::protobuf::Timestamp;
use tenderdash_abci::proto::types::version_params::ConsensusVersion;
use tenderdash_abci::proto::FromMillis;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Start an active chain from a completed genesis or a full version-raising update.
    pub(super) fn init_chain_v1(
        &self,
        request: RequestInitChain,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ResponseInitChain, Error> {
        let genesis = request.consensus_params.as_ref().ok_or_else(|| {
            AbciError::BadRequest("consensus params are required in init chain".into())
        })?;
        // Only a legacy genesis needs the compiled activation set for this network.
        // A full genesis must supply the exact version required by the platform.
        let has_full_genesis = genesis
            .version
            .is_some_and(|v| v.consensus_version >= ConsensusVersion::ConsensusVersion3 as i32);
        let params = if has_full_genesis {
            validate_activation_params(genesis, platform_version).map_err(AbciError::BadRequest)?;
            genesis.clone()
        } else {
            let mut activation =
                activation_consensus_params(self.config.network, platform_version)?;
            // A local validator set can be smaller than the quorum default.
            // Keep its explicit threshold without importing other legacy fields.
            if self.config.network == Network::Regtest {
                if let (Some(validator), Some(threshold)) = (
                    activation.validator.as_mut(),
                    genesis
                        .validator
                        .as_ref()
                        .and_then(|v| v.voting_power_threshold)
                        .filter(|t| *t != 0),
                ) {
                    validator.voting_power_threshold = Some(threshold);
                    validate_activation_params(&activation, platform_version)
                        .map_err(AbciError::BadRequest)?;
                }
            }
            activation
        };
        let request = RequestInitChainCleanedParams::try_from(request)?;

        // Wait until we have an initial core height to start the chain
        let (core_height, genesis_time) = loop {
            match self.initial_core_height_and_time(request.initial_core_height, platform_version) {
                Ok(height) => break height,
                Err(e) => match e {
                    Error::Execution(ExecutionError::InitializationForkNotActive(_))
                    | Error::Execution(ExecutionError::InitializationHeightIsNotLocked {
                        ..
                    })
                    | Error::Execution(ExecutionError::InitializationGenesisTimeInFuture {
                        ..
                    }) => {
                        tracing::warn!(
                            error = ?e,
                            "Failed to obtain deterministic initial core height to start the chain. Retrying in 30 seconds.",
                        );

                        thread::sleep(Duration::from_secs(30));
                    }
                    e => return Err(e),
                },
            }
        };

        // Create genesis drive state
        self.create_genesis_state(
            core_height,
            genesis_time,
            Some(transaction),
            platform_version,
        )?;

        // Create platform execution state
        let mut initial_platform_state = PlatformState::default_with_protocol_versions(
            platform_version.protocol_version,
            platform_version.protocol_version,
            &self.config,
        )?;

        let genesis_block_info = BlockInfo {
            height: request.initial_height,
            core_height,
            time_ms: genesis_time,
            ..Default::default()
        };

        // The first block uses the quorums at the initial Core height.
        self.update_core_info(
            None,
            &mut initial_platform_state,
            core_height,
            true,
            &genesis_block_info,
            transaction,
            platform_version,
        )?;

        let (quorum_hash, validator_set) = {
            let validator_set_inner = initial_platform_state.validator_sets().first().ok_or(
                ExecutionError::InitializationError("we should have at least one quorum"),
            )?;

            (*validator_set_inner.0, validator_set_inner.1.to_update())
        };

        initial_platform_state.set_current_validator_set_quorum_hash(quorum_hash);

        initial_platform_state.set_genesis_block_info(Some(genesis_block_info));

        if tracing::enabled!(tracing::Level::TRACE) {
            tracing::trace!(
                platform_state_fingerprint = hex::encode(initial_platform_state.fingerprint()?),
                "platform runtime state",
            );
        }

        self.store_consensus_params(&params, transaction, platform_version)?;

        let app_hash = self
            .drive
            .grove
            .root_hash(Some(transaction), &platform_version.drive.grove_version)
            .value
            .map_err(error::Error::from)?;

        let response = ResponseInitChain {
            consensus_params: (!has_full_genesis).then_some(params),
            app_hash: app_hash.to_vec(),
            validator_set_update: Some(validator_set),
            next_core_chain_lock_update: None,
            initial_core_height: core_height,
            genesis_time: Some(Timestamp::from_millis(genesis_time).map_err(|e| {
                AbciError::InvalidChainLock(format!(
                    "chainlock contains invalid genesis time: {}",
                    e
                ))
            })?),
        };
        self.state.store(Arc::new(initial_platform_state));
        Ok(response)
    }
}

#[cfg(test)]
mod tests;
