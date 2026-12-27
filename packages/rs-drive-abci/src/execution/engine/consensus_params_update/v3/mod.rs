use super::v2::consensus_params_update_v2;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Getters, BlockExecutionContextV0Setters,
};
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::platform::{validate_consensus_params_record, Platform};
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use tenderdash_abci::proto::google::protobuf::Duration;
use tenderdash_abci::proto::types::version_params::ConsensusVersion;
use tenderdash_abci::proto::types::{BlockParams, ConsensusParams, EvidenceParams, VersionParams};

mod activation;
pub(crate) use activation::{activation_consensus_params, network_timings};

impl<C> Platform<C> {
    pub(super) fn consensus_params_update_v3(
        &self,
        original: &PlatformVersion,
        context: &mut BlockExecutionContext,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusParams>, Error> {
        let current = &original.consensus;
        let next = &platform_version.consensus;
        let version = i32::from(next.tenderdash_consensus_version);
        // From version 3 the block header commits to every parameter
        let full = ConsensusVersion::ConsensusVersion3 as i32;
        let latest = ConsensusVersion::ConsensusVersion4 as i32;
        if (!next.segregated_witness_active
            && (current.segregated_witness_active || version >= full))
            || (next.segregated_witness_active && !(full..=latest).contains(&version))
        {
            return Err(ExecutionError::CorruptedCodeExecution(
                "inconsistent consensus version and segregated witness activation",
            )
            .into());
        }
        if !next.segregated_witness_active {
            return Ok(consensus_params_update_v2(
                self.config.network,
                original,
                platform_version,
                context.epoch_info(),
            ));
        }
        if !current.segregated_witness_active {
            // No legacy parameter is authenticated by the full commitment. Even a
            // skipped upgrade must install the complete, chain-specific snapshot.
            let params = activation_consensus_params(self.config.network, platform_version)?;
            context.set_consensus_params_record(params.clone());
            return Ok(Some(params));
        }

        // A protocol upgrade alone does not change the parameters. In particular,
        // the version's witness defaults never overwrite chain-specific values.
        let block = next.block.filter(|_| current.block != next.block);
        let evidence = next.evidence.filter(|_| current.evidence != next.evidence);
        let version = (current.tenderdash_consensus_version != next.tenderdash_consensus_version)
            .then_some(VersionParams {
                consensus_version: version,
            });
        if block.is_none() && evidence.is_none() && version.is_none() {
            return Ok(None);
        }

        let mut record = self
            .fetch_consensus_params(Some(transaction), platform_version)?
            .ok_or_else(|| {
                ExecutionError::CorruptedCachedState(
                    "missing active consensus parameter record".into(),
                )
            })?;
        let effective_block = record.block.ok_or_else(|| {
            ExecutionError::CorruptedCachedState(
                "active consensus parameter record has no block group".into(),
            )
        })?;
        let update = ConsensusParams {
            block: block
                .map(|policy| BlockParams {
                    max_bytes: policy.max_bytes,
                    max_gas: policy.max_gas,
                    ..effective_block
                })
                .filter(|group| *group != effective_block),
            evidence: evidence
                .map(|policy| EvidenceParams {
                    max_age_num_blocks: policy.max_age_num_blocks,
                    max_age_duration: Some(Duration {
                        seconds: policy.max_age_duration_seconds,
                        nanos: 0,
                    }),
                    max_bytes: policy.max_bytes,
                })
                .filter(|group| Some(*group) != record.evidence),
            version: version.filter(|group| Some(*group) != record.version),
            ..Default::default()
        };
        if update == ConsensusParams::default() {
            return Ok(None);
        }
        merge_update(&mut record, &update);
        validate_consensus_params_record(&record).map_err(ExecutionError::CorruptedCachedState)?;
        context.set_consensus_params_record(record);
        Ok(Some(update))
    }
}

/// Apply a post-activation update. Scalars and lists replace their group values,
/// including zero and empty. Optional durations and the threshold retain presence.
fn merge_update(record: &mut ConsensusParams, update: &ConsensusParams) {
    record.block = update.block.or(record.block);
    record.evidence = update.evidence.or(record.evidence);
    record.version = update.version.or(record.version);
    record.abci = update.abci.or(record.abci);
    if let Some(validator) = &update.validator {
        let current = record.validator.get_or_insert_default();
        current.pub_key_types.clone_from(&validator.pub_key_types);
        current.voting_power_threshold = validator
            .voting_power_threshold
            .or(current.voting_power_threshold);
    }
    if let Some(synchrony) = update.synchrony {
        let current = record.synchrony.get_or_insert_default();
        current.message_delay = synchrony.message_delay.or(current.message_delay);
        current.precision = synchrony.precision.or(current.precision);
    }
    if let Some(timeout) = update.timeout {
        let current = record.timeout.get_or_insert_default();
        current.propose = timeout.propose.or(current.propose);
        current.propose_delta = timeout.propose_delta.or(current.propose_delta);
        current.vote = timeout.vote.or(current.vote);
        current.vote_delta = timeout.vote_delta.or(current.vote_delta);
        current.proposer_heartbeat = timeout.proposer_heartbeat.or(current.proposer_heartbeat);
        current.proposer_silence = timeout.proposer_silence.or(current.proposer_silence);
    }
}

#[cfg(test)]
mod tests;
