use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::consensus_params_update::{
    activation_consensus_params, network_timings,
};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::validator_set::v0::{validator_node_address, ValidatorSetV0Getters};
use crate::platform_types::validator_set::ValidatorSetExt;
use dpp::bls::PublicKey as BlsPublicKey;
use dpp::dashcore::{ProTxHash, QuorumHash};
use dpp::version::{PlatformVersion, ProtocolVersion};
use drive::drive::system::block_schedule::{
    BlockRulesV0, BlockSchedule, BlockScheduleV0, ValidatorTermV0,
};
use drive::grovedb::Transaction;
use std::collections::BTreeSet;
use tenderdash_abci::proto::abci::{ValidatorSetUpdate, ValidatorUpdate};
use tenderdash_abci::proto::crypto::{public_key::Sum::Bls12381, PublicKey};
use tenderdash_abci::proto::google::protobuf::Duration;
use tenderdash_abci::proto::types::{
    BlockParams, ConsensusParams, EvidenceParams, SynchronyParams, TimeoutParams, VersionParams,
};

const VOTING_POWER: i64 = 100;

/// What a block tells the consensus engine besides what Tenderdash knows of.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineRules {
    /// What the block changes three heights above it.
    pub announced: RulesChange,
    /// The parameters of the next block that Tenderdash does not know of.
    pub ordering: OrderingParams,
    /// The validators of the next block that do not propose.
    pub only_voters: BTreeSet<[u8; 32]>,
}

/// What changes from one height to the next.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RulesChange {
    /// All parameters, when one of them changes.
    pub params: Option<(ConsensusParams, OrderingParams)>,
    /// All validators and those of them that do not propose, when a new term starts. Who is in the
    /// list is the same on all nodes, keys and addresses are what this node knows.
    pub validators: Option<(ValidatorSetUpdate, BTreeSet<[u8; 32]>)>,
    /// The protocol version, when it changes.
    pub protocol_version: Option<ProtocolVersion>,
}

/// Consensus parameters that Tenderdash does not know of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrderingParams {
    /// The first height of the stretch of blocks that are ordered ahead, or 0.
    pub ordered_from: u64,
    /// The least time between a block and the next one.
    pub block_interval_ms: u32,
}

impl<C> Platform<C> {
    /// What a block that ran, and is not committed yet, tells the consensus engine. Nothing before
    /// protocol version 18.
    pub fn engine_rules(
        &self,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EngineRules>, Error> {
        let epoch = &platform_version.drive_abci.methods.epoch;
        if epoch.advance_block_schedule.is_none() {
            return Ok(None);
        }
        let schedule = self.required_block_schedule(transaction, platform_version)?;
        let [_, next, last, announced] = &schedule.rules;
        let validators = match last.term == announced.term {
            true => None,
            false => {
                let term = self.validator_term(announced.term, transaction, platform_version)?;
                Some((term_update(&term, block_platform_state), only_voters(&term)))
            }
        };
        let params = self.scheduled_params(last, announced, transaction, platform_version)?;
        let term = self.validator_term(next.term, transaction, platform_version)?;
        Ok(Some(EngineRules {
            announced: RulesChange {
                params: params
                    .map(|params| Ok::<_, Error>((params, ordering_params(announced)?)))
                    .transpose()?,
                validators,
                protocol_version: (last.protocol_version != announced.protocol_version)
                    .then_some(announced.protocol_version),
            },
            ordering: ordering_params(next)?,
            only_voters: only_voters(&term),
        }))
    }

    /// The validators of the block after the last committed one with their flags, for a node that
    /// begins with a snapshot. The schedule names those of a term, whatever Dash Core says of the
    /// quorum now. Before there is one it is the current quorum.
    pub fn next_validators(&self) -> Result<(ValidatorSetUpdate, BTreeSet<[u8; 32]>), Error> {
        let state = self.state.load();
        let platform_version = state.current_platform_version()?;
        let epoch = &platform_version.drive_abci.methods.epoch;
        let schedule = match epoch.advance_block_schedule {
            Some(_) => self.drive.fetch_block_schedule(None, platform_version)?,
            None => None,
        };
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            let validators = state.current_validator_set()?;
            return Ok((validators.to_update(), BTreeSet::new()));
        };
        let terms = self.drive.fetch_validator_terms(None, platform_version)?;
        let term = terms.and_then(|terms| terms.term(schedule.rules[1].term).cloned());
        let term =
            term.ok_or_else(|| corrupted("the validators of the next block are not in the state"))?;
        Ok((term_update(&term, &state), only_voters(&term)))
    }

    /// The schedule that every block writes from protocol version 18 on.
    pub(crate) fn required_block_schedule(
        &self,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<BlockScheduleV0, Error> {
        let schedule = self
            .drive
            .fetch_block_schedule(Some(transaction), platform_version)?;
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            return Err(corrupted("the block wrote no schedule"));
        };
        Ok(schedule)
    }

    /// The validators of a term that the last block or one of the next ones has.
    pub(crate) fn validator_term(
        &self,
        number: u64,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ValidatorTermV0, Error> {
        let terms = self
            .drive
            .fetch_validator_terms(Some(transaction), platform_version)?;
        let term = terms.and_then(|terms| terms.term(number).cloned());
        term.ok_or_else(|| corrupted("the validators of a term are not in the state"))
    }

    /// The key of a quorum whose term this block is in. None before protocol version 18.
    pub(crate) fn term_public_key(
        &self,
        quorum_hash: &[u8; 32],
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<BlsPublicKey>, Error> {
        if platform_version
            .drive
            .methods
            .platform_system
            .fetch_validator_terms
            .is_none()
        {
            return Ok(None);
        }
        let terms = self
            .drive
            .fetch_validator_terms(Some(transaction), platform_version)?;
        let term = terms
            .as_ref()
            .and_then(|terms| terms.term_of_quorum(quorum_hash));
        term.map(|term| {
            BlsPublicKey::try_from(term.threshold_public_key.as_slice())
                .map_err(|_| corrupted("the key of a term does not decode"))
        })
        .transpose()
    }

    /// The parameters of a height when they are not those of the one it is compared with. Whatever
    /// a chain has set for itself stays, unless the version changes it.
    pub(crate) fn scheduled_params(
        &self,
        from: &BlockRulesV0,
        to: &BlockRulesV0,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusParams>, Error> {
        if (from.params_version, from.ordered_from) == (to.params_version, to.ordered_from) {
            return Ok(None);
        }
        let record = self.fetch_consensus_params(Some(transaction), platform_version)?;
        let mut params = match record {
            Some(record) => record,
            None => activation_consensus_params(self.config.network, platform_version)?,
        };
        let earlier = match from.params_version {
            0 => None,
            version => Some(&PlatformVersion::get(version)?.consensus),
        };
        let next = &PlatformVersion::get(to.params_version)?.consensus;

        if let Some(policy) = next
            .block
            .filter(|policy| earlier.is_none_or(|earlier| earlier.block != Some(*policy)))
        {
            let block = params
                .block
                .ok_or_else(|| corrupted("the consensus parameters have no block group"))?;
            params.block = Some(BlockParams {
                max_bytes: policy.max_bytes,
                max_gas: policy.max_gas,
                ..block
            });
        }
        if let Some(policy) = next
            .evidence
            .filter(|policy| earlier.is_none_or(|earlier| earlier.evidence != Some(*policy)))
        {
            params.evidence = Some(EvidenceParams {
                max_age_num_blocks: policy.max_age_num_blocks,
                max_age_duration: Some(Duration {
                    seconds: policy.max_age_duration_seconds,
                    nanos: 0,
                }),
                max_bytes: policy.max_bytes,
            });
        }
        params.version = Some(VersionParams {
            consensus_version: i32::from(next.tenderdash_consensus_version),
        });

        if let Some(ordering) = next.ordering.filter(|_| to.ordered_from > 0) {
            params.synchrony = Some(SynchronyParams {
                message_delay: millis(ordering.message_delay_ms),
                precision: millis(ordering.precision_ms),
            });
            params.timeout = Some(TimeoutParams {
                propose: millis(ordering.propose_ms),
                propose_delta: millis(ordering.propose_delta_ms),
                vote: millis(ordering.vote_ms),
                vote_delta: millis(ordering.vote_delta_ms),
                proposer_heartbeat: millis(ordering.proposer_heartbeat_ms),
                proposer_silence: millis(ordering.proposer_silence_ms),
            });
        } else if from.ordered_from > 0 {
            let (synchrony, timeout) = network_timings(self.config.network);
            params.synchrony = Some(synchrony);
            params.timeout = Some(timeout);
        }
        Ok(Some(params))
    }
}

fn ordering_params(rules: &BlockRulesV0) -> Result<OrderingParams, Error> {
    let consensus = &PlatformVersion::get(rules.params_version)?.consensus;
    let ordering = consensus.ordering.filter(|_| rules.ordered_from > 0);
    Ok(OrderingParams {
        ordered_from: rules.ordered_from,
        block_interval_ms: ordering.map_or(0, |ordering| ordering.block_interval_ms),
    })
}

fn only_voters(term: &ValidatorTermV0) -> BTreeSet<[u8; 32]> {
    let members = term.members.iter().filter(|member| !member.proposes);
    members.map(|member| member.pro_tx_hash).collect()
}

/// The validators of a term, with the keys and addresses that this node has for them.
pub(crate) fn term_update(term: &ValidatorTermV0, state: &PlatformState) -> ValidatorSetUpdate {
    let quorum = state
        .validator_sets()
        .get(&QuorumHash::from_byte_array(term.quorum_hash));
    let key = |bytes: Vec<u8>| PublicKey {
        sum: Some(Bls12381(bytes)),
    };
    let validator_updates = term.members.iter().map(|member| {
        let pro_tx_hash = ProTxHash::from_byte_array(member.pro_tx_hash);
        let known = quorum.and_then(|quorum| quorum.members().get(&pro_tx_hash));
        let public_key = known.and_then(|known| known.public_key.as_ref());
        ValidatorUpdate {
            pub_key: public_key.map(|public_key| key(public_key.to_bytes().to_vec())),
            power: VOTING_POWER,
            pro_tx_hash: member.pro_tx_hash.to_vec(),
            node_address: known
                .map(|known| {
                    validator_node_address(&known.node_id, &known.node_ip, known.platform_p2p_port)
                })
                .unwrap_or_default(),
        }
    });
    ValidatorSetUpdate {
        validator_updates: validator_updates.collect(),
        threshold_public_key: Some(key(term.threshold_public_key.clone())),
        quorum_hash: term.quorum_hash.to_vec(),
    }
}

/// Whether an update has a key or an address that an earlier one of the same members lacks.
pub(crate) fn brings_news(update: &ValidatorSetUpdate, earlier: &ValidatorSetUpdate) -> bool {
    let members = update.validator_updates.iter();
    let mut members = members.zip(&earlier.validator_updates);
    members.any(|(new, old)| {
        new.pub_key.is_some() && new.pub_key != old.pub_key
            || !new.node_address.is_empty() && new.node_address != old.node_address
    })
}

fn millis(ms: u32) -> Option<Duration> {
    Some(Duration {
        seconds: i64::from(ms / 1000),
        nanos: (ms % 1000) as i32 * 1_000_000,
    })
}

fn corrupted(what: &str) -> Error {
    Error::Execution(ExecutionError::CorruptedDriveResponse(what.to_string()))
}
