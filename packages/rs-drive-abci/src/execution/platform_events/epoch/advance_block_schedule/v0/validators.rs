use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::validator_set::v0::ValidatorSetV0Getters;
use crate::platform_types::validator_set::ValidatorSet;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::sml::llmq_type::LLMQType;
use dpp::dashcore::{Network, QuorumHash};
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::{
    TermMemberV0, ValidatorTermV0, ValidatorTerms, BLOCK_SCHEDULE_LAG,
};
use drive::grovedb::Transaction;

/// With more quorums than this, the last ones are left alone: Dash Core is about to drop them.
const MANY_QUORUMS: usize = 10;
/// How many of them.
const EXPIRING_QUORUMS: usize = 2;

impl<C> Platform<C> {
    /// The size of a validator quorum and the number of members that decide.
    fn validator_quorum_params(&self) -> (usize, usize) {
        let quorum_type = LLMQType::from(self.config.validator_set.quorum_type as u8);
        let (size, threshold) = (
            quorum_type.size() as usize,
            quorum_type.threshold() as usize,
        );
        #[cfg(feature = "testing-config")]
        {
            let tested = usize::from(self.config.validator_set.quorum_size);
            if tested < size {
                return (tested, tested * 2 / 3 + 1);
            }
        }
        (size, threshold)
    }

    /// The first term of a chain, of the quorum that is there already.
    pub(super) fn first_validator_term(
        &self,
        number: u64,
        quorum: &ValidatorSet,
    ) -> ValidatorTermV0 {
        let (size, threshold) = self.validator_quorum_params();
        term_of(number, quorum, size, threshold)
    }

    /// The terms from the current one on and the number of a new one, when this block ends the
    /// current one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn next_validator_term(
        &self,
        number: u64,
        since_ms: u64,
        block_info: &BlockInfo,
        proposer: [u8; 32],
        last_committed_platform_state: &PlatformState,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(ValidatorTerms, u64)>, Error> {
        let terms = self
            .drive
            .fetch_validator_terms(Some(transaction), platform_version)?;
        let term = terms.as_ref().and_then(|terms| terms.term(number));
        let term = term.ok_or_else(|| {
            Error::Execution(ExecutionError::CorruptedDriveResponse(format!(
                "the validators of term {number} are not in the state"
            )))
        })?;
        let quorum_hash = QuorumHash::from_byte_array(term.quorum_hash);
        let is_known = block_platform_state
            .validator_sets()
            .contains_key(&quorum_hash);
        let age_ms = block_info.time_ms.saturating_sub(since_ms);
        let is_old = age_ms >= self.validator_term_ms(platform_version)?;
        let last_proposer = (last_committed_platform_state.last_committed_quorum_hash()
            == term.quorum_hash)
            .then(|| last_committed_platform_state.last_committed_block_proposer_pro_tx_hash());
        if is_known && !(is_old && ends_pass(term, proposer, last_proposer)) {
            return Ok(None);
        }

        let (size, threshold) = self.validator_quorum_params();
        let next = next_quorums(
            &quorum_hash,
            last_committed_platform_state,
            block_platform_state,
        )
        .find(|quorum| quorum.members().len() >= threshold);
        let Some(next) = next else {
            tracing::debug!(
                %quorum_hash,
                "no other quorum has enough members left, so the term goes on"
            );
            return Ok(None);
        };
        let number = number + 1;
        tracing::debug!(
            from = %quorum_hash,
            to = %next.quorum_hash(),
            first_height = block_info.height + BLOCK_SCHEDULE_LAG as u64,
            "a new term of validators is settled"
        );
        let next = term_of(number, next, size, threshold);
        Ok(Some((ValidatorTerms::V0(vec![term.clone(), next]), number)))
    }

    fn validator_term_ms(&self, platform_version: &PlatformVersion) -> Result<u64, Error> {
        let ordering = platform_version.consensus.ordering.ok_or_else(|| {
            Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a version with a block schedule must say how long a term is",
            ))
        })?;
        Ok(match self.config.network {
            Network::Regtest => ordering.local_validator_term_ms,
            _ => ordering.validator_term_ms,
        })
    }
}

/// The members of a quorum for a term. The banned ones vote and do not propose, unless the others
/// are so few that all of them could be missing while enough members are left to decide.
fn term_of(number: u64, quorum: &ValidatorSet, size: usize, threshold: usize) -> ValidatorTermV0 {
    let members = quorum.members();
    let active = members.values().filter(|member| !member.is_banned).count();
    let can_all_be_missing = active <= size - threshold;
    ValidatorTermV0 {
        number,
        quorum_hash: quorum.quorum_hash().to_byte_array(),
        threshold_public_key: quorum.threshold_public_key().to_bytes().to_vec(),
        members: members
            .iter()
            .map(|(pro_tx_hash, member)| TermMemberV0 {
                pro_tx_hash: pro_tx_hash.to_byte_array(),
                proposes: can_all_be_missing || !member.is_banned,
            })
            .collect(),
    }
}

/// Whether the last block before a change that is settled now also ends a pass through the proposers
/// of a term. Proposers can be passed over when rounds fail, so what counts is whether the place
/// from which that follows was reached or passed since the last block.
fn ends_pass(term: &ValidatorTermV0, proposer: [u8; 32], last_proposer: Option<[u8; 32]>) -> bool {
    let place = |member: &[u8; 32]| term.proposers().position(|other| other == member);
    let count = term.proposers().count();
    let Some(this) = place(&proposer) else {
        return false;
    };
    let steps = |from: usize, to: usize| match (to + count - from) % count {
        0 => count,
        steps => steps,
    };
    let last_place = (0..BLOCK_SCHEDULE_LAG).fold(0, |place, _| (place + count - 1) % count);
    match last_proposer.and_then(|last| place(&last)) {
        Some(last) => steps(last, last_place) <= steps(last, this),
        None => this == last_place,
    }
}

/// The quorums that can come after one, the best first. As before, the place of the current one is
/// looked up among the quorums of the last block, and the quorums of this block follow from there.
fn next_quorums<'a>(
    current: &QuorumHash,
    last_committed_platform_state: &'a PlatformState,
    block_platform_state: &'a PlatformState,
) -> impl Iterator<Item = &'a ValidatorSet> {
    let known = last_committed_platform_state.validator_sets();
    let count = match known.len() {
        count if count > MANY_QUORUMS => count - EXPIRING_QUORUMS,
        count => count,
    };
    let first = known.get_index_of(current).map_or(0, |index| index + 1);
    let current = *current;
    let later = known.keys().take(count).skip(first);
    let earlier = known.keys().take(count.min(first));
    let quorums = block_platform_state.validator_sets();
    // The others are new or about to go: better than none.
    let others = quorums.keys();
    let hashes = later.chain(earlier).chain(others);
    hashes
        .filter(move |quorum_hash| **quorum_hash != current)
        .filter_map(|quorum_hash| quorums.get(quorum_hash))
}
