use crate::version::consensus_versions::{
    ConsensusBlockParams, ConsensusOrderingParams, ConsensusVersions, OrderCosts,
};
use crate::version::dpp_versions::dpp_contract_versions::v10::CONTRACT_VERSIONS_V10;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::v14::DRIVE_ABCI_METHOD_VERSIONS_V14;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v13::DRIVE_ABCI_VALIDATION_VERSIONS_V13;
use crate::version::drive_abci_versions::drive_abci_withdrawal_constants::v4::DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V4;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v13::DRIVE_VERSION_V13;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_limits::v8::SYSTEM_LIMITS_V8;
use crate::version::v17::PLATFORM_V17;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_18: ProtocolVersion = 18;

/// Introduced as the activation gate for blocks that are ordered ahead of their execution.
///
/// Every table this version does not name is protocol version 17's (`..PLATFORM_V17`), so a
/// change made in place to an unreleased protocol version 17 table reaches this version too.
///
/// 1. **The epoch follows the block three heights below**. Validators order a block before the
///    two blocks below it have run, so what holds for a block has to follow from what the third
///    one settled. The epoch of a block is the one that the time of the block three heights
///    below falls into, and never an earlier one than that of the block before it. The protocol
///    version changes with the first block of an epoch, as before: an epoch never has two fee
///    versions. Drive records the times of the last blocks (`DRIVE_VERSION_V13`,
///    `DRIVE_ABCI_METHOD_VERSIONS_V14`).
/// 2. **Validators, consensus parameters and protocol version are settled three heights ahead**, in
///    an item of the state, for the same reason. The list of a quorum's members is fixed for its
///    term: banned ones vote and do not propose. A term ends by time and not after one pass
///    through the proposers, which takes less than a minute now.
/// 3. **Blocks are ordered ahead**: consensus version 5, with its pace and its smaller blocks
///    (`consensus`).
/// 4. **What was counted in blocks and means time follows the time of the blocks**, as they come
///    several times a second now. The state marks the first block of each ten minutes for two
///    days. The shielded anchors that these began with stay, beside those of the last 1,000 blocks
///    (`DRIVE_VERSION_V13`, `DRIVE_ABCI_VALIDATION_VERSIONS_V13`). What Platform holds is
///    recorded once in ten minutes for the daily withdrawal limit, which adds up one entry for all
///    that enters or leaves in between. Withdrawals are pooled every 6 seconds
///    (`DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V4`).
/// 5. **Which block takes no request for a random value** follows from the schedule: the last one
///    of a term, whose quorum does not sign the block after it (`decide_validator_set_rotation` 1).
///    The values are drawn as before (`PLATFORM_V17`, note 1), at the start of the next block that
///    is completed.
/// 6. **Expired time windows go in smaller parts**: at the end of each block as since protocol
///    version 16, but fewer in one block, more when they are late, and all in one batch
///    (`DRIVE_VERSION_V13`, `SYSTEM_LIMITS_V8`). Whoever creates what will expire counts the time of
///    its removal, and one state transition creates no more than one document can (`OrderCosts`).
/// 7. **Expired documents go in smaller parts too** (`SYSTEM_LIMITS_V8`), and whoever writes one
///    counts the time of its deletion (`OrderCosts`). A block deletes a document whole, so there is a
///    limit to what one may weigh whose type is new (`CONTRACT_VERSIONS_V10`).
pub const PLATFORM_V18: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_18,
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V10, // changed: what one document that expires may weigh (note 7)
        ..PLATFORM_V17.dpp
    },
    drive: DRIVE_VERSION_V13, // changed: the block schedule (note 1), marks of blocks and anchors by time (note 4), expired time windows (note 6)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V14, // changed: gather_epoch_info 1 (note 1), advance_block_schedule Some(0), block_protocol_version 1, decide_validator_set_rotation 1 (note 5), validator_set_update 4 and consensus_params_update 4 (note 2)
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V13, // changed: marks of blocks by time (note 4)
        withdrawal_constants: DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V4, // changed: withdrawals are pooled by time (note 4)
        ..PLATFORM_V17.drive_abci
    },
    system_limits: SYSTEM_LIMITS_V8, // changed: what goes of expired time windows and documents, and what may come (notes 6 and 7)
    // changed: blocks ordered ahead (note 3)
    consensus: ConsensusVersions {
        tenderdash_consensus_version: 5,
        block: Some(ConsensusBlockParams {
            max_bytes: 524_288,
            max_gas: 57_631_392_000,
        }),
        ordering: Some(ConsensusOrderingParams {
            is_ahead: true,
            validator_term_ms: 3_600_000,
            local_validator_term_ms: 60_000,
            block_interval_ms: 300,
            propose_ms: 600,
            propose_delta_ms: 200,
            vote_ms: 300,
            vote_delta_ms: 100,
            proposer_heartbeat_ms: 200,
            proposer_silence_ms: 600,
            message_delay_ms: 800,
            precision_ms: 100,
            batch_rewind_limit: 8,
            // Provisional. Measured on 4 cores at 2.6 GHz with 8 GB, where 95 of 100 full orders stay
            // within the limit while the state has 60,000 identities and 300,000 documents.
            costs: OrderCosts {
                limit: 150_000,
                rest_share: 8,
                longest: 8_000_000,
                transition: 1_640,
                kilobyte: 90,
                signature: 100,
                curve_signature: 1_500,
                hash_signature: 1_200,
                address: 400,
                identity_key: 450,
                batch_member: 3_050,
                index_level_written: 750,
                index_level_removed: 1_200,
                write_before_ranking_nanos: 750,
                reference: 600,
                contract_loaded: 900,
                contract_loaded_kilobyte: 30,
                contract_property_built: 2,
                contract_property_parsed: 6,
                contracts_kept: 5_000,
                candidate_compared: 20,
                pattern_steps: 7,
                document_kilobyte: 4,
                document_elements: 4,
                passes_of_a_change: 6,
                passes_of_a_creation: 8,
                passes_of_a_deletion: 3,
                group_member: 60,
                claimed_epoch: 110,
                expiring_tree: 600,
                expiring_weight: 600,
                expiring_drawn_level: 250,
                contract: 20_000,
                contract_kilobyte: 2_000,
                contract_unpacked_kilobyte: 600,
                bundle: 24_500,
                bundle_action: 9_400,
            },
        }),
        ..PLATFORM_V17.consensus
    },
    ..PLATFORM_V17
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_leave_no_room_for_evidence() {
        let evidence = PLATFORM_V18.consensus.evidence;
        assert_eq!(evidence.map(|evidence| evidence.max_bytes), Some(0));
    }
}
