use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::validator_set_rotation::ValidatorSetRotation;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::validator_set::v0::ValidatorSetV0Getters;
use dpp::dashcore::QuorumHash;

pub(super) fn decide_validator_set_rotation_v0(
    proposer_pro_tx_hash: [u8; 32],
    platform_state: &PlatformState,
    block_platform_state: &mut PlatformState,
) -> Result<ValidatorSetRotation, Error> {
    let rotation =
        validator_set_rotation(proposer_pro_tx_hash, platform_state, block_platform_state)?;
    if let ValidatorSetRotation::To(quorum_hash) = rotation {
        block_platform_state.set_next_validator_set_quorum_hash(Some(quorum_hash));
    }
    tracing::debug!(
        method = "decide_validator_set_rotation_v0",
        ?rotation,
        current_quorum_hash = %platform_state.current_validator_set_quorum_hash(),
        "decided which quorum the next block runs under",
    );
    Ok(rotation)
}

/// The decision of `validator_set_update` 2, on the same inputs.
fn validator_set_rotation(
    proposer_pro_tx_hash: [u8; 32],
    platform_state: &PlatformState,
    block_platform_state: &PlatformState,
) -> Result<ValidatorSetRotation, Error> {
    if !rotation_is_due(proposer_pro_tx_hash, platform_state, block_platform_state) {
        return Ok(ValidatorSetRotation::NotDue);
    }

    let current_quorum_hash = platform_state.current_validator_set_quorum_hash();
    let known_quorums = platform_state.validator_sets();
    let current_index = known_quorums
        .get_index_of(&current_quorum_hash)
        .ok_or_else(|| {
            Error::Execution(ExecutionError::CorruptedCachedState(format!(
                "the current quorum {current_quorum_hash} is not one of the committed state's \
                 validator sets, processing block {}",
                platform_state
                    .last_committed_block_height()
                    .saturating_add(1),
            )))
        })?;
    if known_quorums.len() == 1 {
        return Ok(ValidatorSetRotation::NoOtherQuorum);
    }
    // With many quorums, as on mainnet and testnet, the last two are about to cycle out
    let candidates = if known_quorums.len() > 10 {
        known_quorums.len() - 2
    } else {
        known_quorums.len()
    };

    // The next quorum in the committed order that the block's state still has, up to the one
    // before the current quorum
    let first = if current_index + 1 >= candidates {
        0
    } else {
        current_index + 1
    };
    let next = (0..candidates)
        .map(|step| (first + step) % candidates)
        .take_while(|index| *index != current_index)
        .find_map(|index| {
            let (quorum_hash, _) = known_quorums.get_index(index)?;
            block_platform_state
                .validator_sets()
                .contains_key(quorum_hash)
                .then_some(*quorum_hash)
        });
    // Otherwise every other quorum changed, and the first one the block's state has takes over
    let first_quorum_of_block = || -> Option<QuorumHash> {
        block_platform_state
            .validator_sets()
            .first()
            .map(|(quorum_hash, _)| *quorum_hash)
    };
    Ok(next.or_else(first_quorum_of_block).map_or(
        ValidatorSetRotation::NoOtherQuorum,
        ValidatorSetRotation::To,
    ))
}

/// Whether the current quorum is done: it is gone or empty in the block's state, its last member
/// proposes the block, or, among several quorums, the proposer comes before the last block's,
/// which means the quorum went through its members.
fn rotation_is_due(
    proposer_pro_tx_hash: [u8; 32],
    platform_state: &PlatformState,
    block_platform_state: &PlatformState,
) -> bool {
    let current_quorum_hash = platform_state.current_validator_set_quorum_hash();
    let Some((last_member_pro_tx_hash, _)) = block_platform_state
        .validator_sets()
        .get(&current_quorum_hash)
        .and_then(|validator_set| validator_set.members().last_key_value())
    else {
        return true;
    };
    let proposed_by_the_last_member =
        last_member_pro_tx_hash.as_byte_array() == &proposer_pro_tx_hash;
    let proposers_started_over = &platform_state.last_committed_quorum_hash()
        == current_quorum_hash.as_byte_array()
        && platform_state.last_committed_block_proposer_pro_tx_hash() > proposer_pro_tx_hash
        && platform_state.validator_sets().len() > 1;
    proposed_by_the_last_member || proposers_started_over
}
