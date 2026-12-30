use crate::error::PlatformVersionError;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::DriveVersion;
use crate::version::fee::FeeVersion;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v10_test::TEST_PLATFORM_V10;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v11_test::TEST_PLATFORM_V11;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v12_test::TEST_PLATFORM_V12;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v13_test::TEST_PLATFORM_V13;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v2_test::TEST_PLATFORM_V2;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v3_test::TEST_PLATFORM_V3;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v4_test::TEST_PLATFORM_V4;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v6_test::TEST_PLATFORM_V6;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v8_test::TEST_PLATFORM_V8;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::v9_test::TEST_PLATFORM_V9;
#[cfg(feature = "mock-versions")]
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::system_data_contract_versions::SystemDataContractVersions;
#[cfg(feature = "mock-versions")]
use std::sync::OnceLock;

use crate::version::consensus_versions::ConsensusVersions;
use crate::version::system_limits::SystemLimits;

use crate::version::v1::PLATFORM_V1;
use crate::version::v10::PLATFORM_V10;
use crate::version::v11::PLATFORM_V11;
use crate::version::v12::PLATFORM_V12;
use crate::version::v13::PLATFORM_V13;
use crate::version::v14::PLATFORM_V14;
use crate::version::v15::PLATFORM_V15;
use crate::version::v16::PLATFORM_V16;
use crate::version::v17::PLATFORM_V17;
use crate::version::v18::PLATFORM_V18;
use crate::version::v2::PLATFORM_V2;
use crate::version::v3::PLATFORM_V3;
use crate::version::v4::PLATFORM_V4;
use crate::version::v5::PLATFORM_V5;
use crate::version::v6::PLATFORM_V6;
use crate::version::v7::PLATFORM_V7;
use crate::version::v8::PLATFORM_V8;
use crate::version::v9::PLATFORM_V9;

use crate::version::ProtocolVersion;
pub use versioned_feature_core::*;

#[derive(Clone, Debug)]
pub struct PlatformVersion {
    pub protocol_version: ProtocolVersion,
    pub dpp: DPPVersion,
    pub drive: DriveVersion,
    pub drive_abci: DriveAbciVersion,
    pub consensus: ConsensusVersions,
    pub fee_version: FeeVersion,
    pub system_data_contracts: SystemDataContractVersions,
    pub system_limits: SystemLimits,
}

pub const PLATFORM_VERSIONS: &[PlatformVersion] = &[
    PLATFORM_V1,
    PLATFORM_V2,
    PLATFORM_V3,
    PLATFORM_V4,
    PLATFORM_V5,
    PLATFORM_V6,
    PLATFORM_V7,
    PLATFORM_V8,
    PLATFORM_V9,
    PLATFORM_V10,
    PLATFORM_V11,
    PLATFORM_V12,
    PLATFORM_V13,
    PLATFORM_V14,
    PLATFORM_V15,
    PLATFORM_V16,
    PLATFORM_V17,
    PLATFORM_V18,
];

#[cfg(feature = "mock-versions")]
// We use OnceLock to be able to modify the version mocks
pub static PLATFORM_TEST_VERSIONS: OnceLock<Vec<PlatformVersion>> = OnceLock::new();
#[cfg(feature = "mock-versions")]
pub(super) const DEFAULT_PLATFORM_TEST_VERSIONS: &[PlatformVersion] = &[
    TEST_PLATFORM_V2,
    TEST_PLATFORM_V3,
    TEST_PLATFORM_V4,
    TEST_PLATFORM_V6,
    TEST_PLATFORM_V7,
    TEST_PLATFORM_V8,
    TEST_PLATFORM_V9,
    TEST_PLATFORM_V10,
    TEST_PLATFORM_V11,
    TEST_PLATFORM_V12,
    TEST_PLATFORM_V13,
];

pub const LATEST_PLATFORM_VERSION: &PlatformVersion = &PLATFORM_V18;

pub const DESIRED_PLATFORM_VERSION: &PlatformVersion = LATEST_PLATFORM_VERSION;

impl PlatformVersion {
    pub fn get<'a>(version: ProtocolVersion) -> Result<&'a Self, PlatformVersionError> {
        if version > 0 {
            #[cfg(feature = "mock-versions")]
            {
                if version >> TEST_PROTOCOL_VERSION_SHIFT_BYTES > 0 {
                    let test_version = version - (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES);

                    return Self::get_optional(version).ok_or_else(|| {
                        PlatformVersionError::UnknownVersionError(format!(
                            "no test platform version {test_version}"
                        ))
                    });
                }
            }
            PLATFORM_VERSIONS.get(version as usize - 1).ok_or_else(|| {
                PlatformVersionError::UnknownVersionError(format!("no platform version {version}"))
            })
        } else {
            Err(PlatformVersionError::UnknownVersionError(format!(
                "no platform version {version}"
            )))
        }
    }

    pub fn get_optional<'a>(version: ProtocolVersion) -> Option<&'a Self> {
        if version > 0 {
            #[cfg(feature = "mock-versions")]
            {
                if version >> TEST_PROTOCOL_VERSION_SHIFT_BYTES > 0 {
                    return PLATFORM_TEST_VERSIONS
                        .get_or_init(|| Vec::from(DEFAULT_PLATFORM_TEST_VERSIONS))
                        .iter()
                        .find(|mock| mock.protocol_version == version);
                }
            }
            PLATFORM_VERSIONS.get(version as usize - 1)
        } else {
            None
        }
    }

    pub fn get_version_or_latest<'a>(
        version: Option<ProtocolVersion>,
    ) -> Result<&'a Self, PlatformVersionError> {
        match version {
            Some(version) => Self::get(version),
            None => Ok(Self::latest()),
        }
    }

    pub fn first<'a>() -> &'a Self {
        PLATFORM_VERSIONS
            .first()
            .expect("expected to have a platform version")
    }

    pub fn latest<'a>() -> &'a Self {
        PLATFORM_VERSIONS
            .last()
            .expect("expected to have a platform version")
    }

    pub fn desired<'a>() -> &'a Self {
        DESIRED_PLATFORM_VERSION
    }

    #[cfg(feature = "mock-versions")]
    /// Set mock versions for testing
    pub fn replace_test_versions(versions: Vec<PlatformVersion>) {
        PLATFORM_TEST_VERSIONS
            .set(versions)
            .expect("failed to set test versions")
    }
}

#[cfg(test)]
mod authorization_split_tests {
    use super::*;

    // Split CheckTx calls processor generation 1 directly for its pre-execution checks.
    #[test]
    fn should_pair_check_tx_generation_one_with_processor_generation_one() {
        let versions = PLATFORM_VERSIONS.iter();
        #[cfg(feature = "mock-versions")]
        let versions = versions.chain(DEFAULT_PLATFORM_TEST_VERSIONS.iter());
        for version in versions {
            if version.drive_abci.methods.engine.check_tx == 1 {
                assert_eq!(
                    version
                        .drive_abci
                        .validation_and_processing
                        .process_state_transition,
                    1,
                    "protocol version {}",
                    version.protocol_version
                );
            }
        }
    }

    /// Generation 0 of the block loop and of `check_tx` knows no batch of several items: it would
    /// run one as an ordinary transition, without the undo journal that makes it atomic.
    #[test]
    fn should_select_generation_one_of_the_block_loop_and_check_tx_where_batches_execute() {
        let versions = PLATFORM_VERSIONS.iter();
        #[cfg(feature = "mock-versions")]
        let versions = versions.chain(DEFAULT_PLATFORM_TEST_VERSIONS.iter());
        for version in versions {
            let methods = &version.drive_abci.methods;
            let processing = &methods.state_transition_processing;
            assert!(
                processing.process_batch.is_none()
                    || (processing.process_raw_state_transitions == 1
                        && methods.engine.check_tx == 1),
                "protocol version {}",
                version.protocol_version
            );
        }
    }

    /// The processor guard below also requires the asset lock transforms and
    /// advanced structure generations that consume split authorization.
    #[test]
    fn should_require_separate_authorization_for_every_split_version() {
        let versions = PLATFORM_VERSIONS.iter();
        #[cfg(feature = "mock-versions")]
        let versions = versions.chain(DEFAULT_PLATFORM_TEST_VERSIONS.iter());
        for version in versions {
            if version
                .dpp
                .state_transition_serialization_versions
                .split_form
                .is_some()
            {
                assert!(
                    version
                        .drive_abci
                        .validation_and_processing
                        .process_state_transition
                        >= 1,
                    "protocol version {}: split processing",
                    version.protocol_version
                );
            }
        }
    }

    /// Generation 1 of `process_state_transition` hands execution a transition without its
    /// identity signature, its asset lock signature, the witnesses of its address inputs, the
    /// proofs of possession of the keys it adds and the witness of the shielded bundles it
    /// carries, and only the generations that ask the authorization step for them
    /// verify them: generation 3 of the identity-signed check, generation 1 of the transforms of
    /// an identity create, an identity top up and an address funding from asset lock, generation
    /// 2 of the address witness check, generation 3 of the advanced structure of an identity
    /// create and 2 of an identity update and an identity create from addresses, generation 3 of
    /// the shielded proof check, and generation 3 of the transform of a shield from asset lock
    /// and 1 of a shield from identity. A version that selected the processing without them would refuse
    /// every such transition, or fail on it, so every version, the test versions included, that
    /// selects the processing selects them too.
    #[test]
    fn should_select_the_generations_that_verify_what_the_processing_takes_out() {
        let versions = PLATFORM_VERSIONS.iter();
        #[cfg(feature = "mock-versions")]
        let versions = versions.chain(DEFAULT_PLATFORM_TEST_VERSIONS.iter());
        for version in versions {
            let validation = &version.drive_abci.validation_and_processing;
            if validation.process_state_transition < 1 {
                continue;
            }
            let state_transitions = &validation.state_transitions;
            let batch = &state_transitions.batch_state_transition;
            let ops = &version
                .drive
                .methods
                .state_transitions
                .convert_to_high_level_operations;
            for generation in [
                version
                    .dpp
                    .state_transitions
                    .documents
                    .documents_batch_transition
                    .validation
                    .validate_base_structure,
                ops.token_mint_to_pool_transition,
                ops.token_burn_from_pool_transition,
                batch.basic_structure,
                batch.state,
                batch.token_shield_transition_state_validation,
                batch.token_unshield_transition_state_validation,
                batch.token_shielded_transfer_transition_state_validation,
                batch.token_mint_to_pool_transition_state_validation,
                batch.token_burn_from_pool_transition_state_validation,
                batch.token_claim_to_pool_transition_state_validation,
                batch.token_direct_purchase_to_pool_transition_state_validation,
            ] {
                assert!(
                    generation >= 1,
                    "protocol version {}: batch bundle authorization",
                    version.protocol_version
                );
            }
            assert!(
                state_transitions
                    .common_validation_methods
                    .validate_state_transition_identity_signed
                    >= 3,
                "protocol version {}: the identity-signed check",
                version.protocol_version
            );
            for (name, transform_into_action) in [
                (
                    "identity create",
                    state_transitions
                        .identity_create_state_transition
                        .transform_into_action,
                ),
                (
                    "identity top up",
                    state_transitions
                        .identity_top_up_state_transition
                        .transform_into_action,
                ),
                (
                    "address funding from asset lock",
                    state_transitions
                        .address_funds_from_asset_lock
                        .transform_into_action,
                ),
            ] {
                assert!(
                    transform_into_action >= 1,
                    "protocol version {}: the {name} transform",
                    version.protocol_version
                );
            }
            assert!(
                validation.validate_address_witnesses >= 2,
                "protocol version {}: the address witness check",
                version.protocol_version
            );
            for (name, advanced_structure, generation) in [
                (
                    "identity create",
                    state_transitions
                        .identity_create_state_transition
                        .advanced_structure,
                    3,
                ),
                (
                    "identity update",
                    state_transitions
                        .identity_update_state_transition
                        .advanced_structure,
                    2,
                ),
                (
                    "identity create from addresses",
                    state_transitions
                        .identity_create_from_addresses_state_transition
                        .advanced_structure,
                    2,
                ),
            ] {
                assert!(
                    advanced_structure >= Some(generation),
                    "protocol version {}: the {name} advanced structure",
                    version.protocol_version
                );
            }
            assert!(
                validation.validate_shielded_proof >= 3,
                "protocol version {}: the shielded proof check",
                version.protocol_version
            );
            for (name, transform_into_action, generation) in [
                (
                    "shield from asset lock",
                    state_transitions
                        .shield_from_asset_lock_state_transition
                        .transform_into_action,
                    3,
                ),
                (
                    "shield from identity",
                    state_transitions
                        .shield_from_identity_state_transition
                        .transform_into_action,
                    1,
                ),
            ] {
                assert!(
                    transform_into_action >= generation,
                    "protocol version {}: the {name} transform",
                    version.protocol_version
                );
            }
        }
    }
}

#[cfg(test)]
mod shielded_pool_gating_tests {
    use super::PlatformVersion;

    // The shielded credit pool lives in GroveDB at
    // `[RootTree::ShieldedBalances (52), MAIN_SHIELDED_CREDIT_POOL_KEY ("M" = 0x4d)]`.
    // That subtree is created ONLY at the protocol v12 upgrade migration
    // (`transition_to_version_12`) or on a v12 genesis (`create_initial_state_structure_v3`).
    // It does not exist on a protocol-v11 state (v11 uses init structure v2).
    //
    // The block-end / recent-block-storage shielded methods below read that
    // subtree unconditionally every block. If they are active before v12 they
    // open `[52, "M"]` on a state where it was never created, producing the
    // consensus-breaking GroveDB error
    //   "path parent layer not found: could not get key 4d for parent [52]".
    //
    // These methods were inactive (`None`) through protocol v11 in the released
    // 3.0.1 line, then accidentally turned on for v11 when the four fields were
    // added as `Some(0)` to the SHARED `DRIVE_ABCI_METHOD_VERSIONS_V7` struct in
    // the Medusa shielded-pool PR (#3177) — V7 is referenced by both v11.rs and
    // v12.rs. These tests pin the invariant: shielded reads are gated to v12+.

    #[test]
    fn shielded_block_processing_methods_inactive_before_v12() {
        let v11 = PlatformVersion::get(11).expect("protocol version 11 must exist");
        let block_end = &v11.drive_abci.methods.block_end;

        assert_eq!(
            block_end.record_shielded_pool_anchor, None,
            "v11 must NOT record shielded pool anchors: the [52, \"M\"] subtree does not exist before v12"
        );
        assert_eq!(
            block_end.prune_shielded_pool_anchors, None,
            "v11 must NOT prune shielded pool anchors: the [52, \"M\"] subtree does not exist before v12"
        );
    }

    #[test]
    fn shielded_block_processing_methods_active_at_v12() {
        let v12 = PlatformVersion::get(12).expect("protocol version 12 must exist");
        let block_end = &v12.drive_abci.methods.block_end;

        // At v12 the shielded pool subtree is created by the upgrade migration,
        // so the same methods must be active.
        assert_eq!(block_end.record_shielded_pool_anchor, Some(0));
        assert_eq!(block_end.prune_shielded_pool_anchors, Some(0));
    }

    // The v13 recorded-set expansion of the recent per-block address-balance set changes the
    // committed state root, so it is gated to v13 via TWO method versions that both stay 0 before
    // v13 and become 1 at v13:
    //   - `record_added_balance_outputs`: v1 folds shielded-spend transparent credits (Unshield net
    //     output, ShieldFromAssetLock surplus, identity-create fallback);
    //   - `process_validation_result`: v1 records paid-invalid / unsuccessful-paid balance effects
    //     that _v0 drops.
    // Crucially the OUTER loop (`process_raw_state_transitions`) and the storage method
    // (`store_address_balances_to_recent_block_storage`) are NOT bumped — their _v0 implementations
    // did not change — so they stay 0 / Some(0) at BOTH versions.
    #[test]
    fn shielded_transparent_credit_recording_gated_to_v13() {
        let v12 = PlatformVersion::get(12).expect("protocol version 12 must exist");
        let v13 = PlatformVersion::get(13).expect("protocol version 13 must exist");
        let stp12 = &v12.drive_abci.methods.state_transition_processing;
        let stp13 = &v13.drive_abci.methods.state_transition_processing;

        // The recording method version: v0 before v13 (drops shielded-spend), v1 from v13 (records).
        assert_eq!(
            stp12.record_added_balance_outputs, 0,
            "v12 must use record_added_balance_outputs v0 (drops shielded-spend credits)"
        );
        assert_eq!(
            stp13.record_added_balance_outputs, 1,
            "v13 must use record_added_balance_outputs v1 (records shielded-spend credits)"
        );

        // The paid-invalid / unsuccessful-paid tracking version: v0 before v13 (drops those balance
        // effects), v1 from v13 (records them).
        assert_eq!(
            stp12.process_validation_result, 0,
            "v12 must use process_validation_result v0 (drops paid-invalid balance effects)"
        );
        assert_eq!(
            stp13.process_validation_result, 1,
            "v13 must use process_validation_result v1 (records paid-invalid balance effects)"
        );

        // The outer loop is UNCHANGED across the gate — its _v0 did not change, so it stays 0.
        assert_eq!(
            stp12.process_raw_state_transitions, 0,
            "v12 outer loop stays process_raw_state_transitions v0"
        );
        assert_eq!(
            stp13.process_raw_state_transitions, 0,
            "v13 must NOT bump the unchanged outer loop"
        );

        // The storage method is UNCHANGED across the gate — we must not bump a method whose _v0
        // implementation did not change. It stays Some(0) at both v12 and v13.
        assert_eq!(
            stp12.store_address_balances_to_recent_block_storage,
            Some(0),
            "v12 store method is Some(0)"
        );
        assert_eq!(
            stp13.store_address_balances_to_recent_block_storage,
            Some(0),
            "v13 must NOT bump the unchanged store method"
        );
        // Cleanup mechanics likewise unchanged.
        assert_eq!(stp13.cleanup_recent_block_storage_address_balances, Some(0));
    }
}

#[cfg(test)]
mod token_math_gating_tests {
    use super::*;

    // The token-reward evaluator switches from platform-libm `f64` math (v0, architecture
    // dependent on musl) to the pinned `libm` crate (v1) at v14. Both architectures must switch
    // at the same height, so the gate is a token feature version, not a binary default.
    #[test]
    fn distribution_function_evaluate_deterministic_math_gated_to_v14() {
        let v13 = PlatformVersion::get(13).expect("protocol version 13 must exist");
        let v14 = PlatformVersion::get(14).expect("protocol version 14 must exist");
        assert_eq!(
            v13.dpp
                .token_versions
                .distribution_function_evaluate_version,
            0,
            "v13 must keep the legacy platform-libm evaluator so old blocks replay unchanged"
        );
        assert_eq!(
            v14.dpp
                .token_versions
                .distribution_function_evaluate_version,
            1,
            "v14 must use the deterministic libm-crate evaluator"
        );
    }
}

#[cfg(test)]
mod yes_no_vote_poll_gating_tests {
    use super::*;
    use crate::version::feature_initial_protocol_versions::YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION;

    // Every method of the yes/no poll kind is `None` (not active) before protocol version 15
    // and `Some(0)` from it, so a caller on an older version is refused at the method instead
    // of running the protocol 15 implementation.
    #[test]
    fn should_activate_every_yes_no_vote_poll_method_at_protocol_version_15() {
        for platform_version in PLATFORM_VERSIONS {
            let expected = (platform_version.protocol_version
                >= YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION)
                .then_some(0);
            let voting = &platform_version.dpp.voting_versions;
            let abci_voting = &platform_version.drive_abci.methods.voting;
            let drive_methods = &platform_version.drive.methods;
            let yes_no = &drive_methods.vote.yes_no;
            let slots = [
                (
                    "yes_no_vote_poll_stored_info_version",
                    voting.yes_no_vote_poll_stored_info_version,
                ),
                ("yes_no_vote_poll_id", voting.yes_no_vote_poll_id),
                (
                    "yes_no_vote_poll_parameters",
                    voting.yes_no_vote_poll_parameters,
                ),
                (
                    "yes_no_vote_poll_decision",
                    voting.yes_no_vote_poll_decision,
                ),
                (
                    "tally_votes_for_yes_no_vote_poll",
                    abci_voting.tally_votes_for_yes_no_vote_poll,
                ),
                (
                    "keep_record_of_finished_yes_no_vote_poll",
                    abci_voting.keep_record_of_finished_yes_no_vote_poll,
                ),
                (
                    "clean_up_after_yes_no_vote_polls_end",
                    abci_voting.clean_up_after_yes_no_vote_polls_end,
                ),
                (
                    "on_yes_no_vote_poll_finished",
                    abci_voting.on_yes_no_vote_poll_finished,
                ),
                (
                    "verify_yes_no_vote_poll_state_proof",
                    drive_methods
                        .verify
                        .voting
                        .verify_yes_no_vote_poll_state_proof,
                ),
                (
                    "verify_masternode_yes_no_vote",
                    drive_methods.verify.voting.verify_masternode_yes_no_vote,
                ),
                (
                    "verify_identity_yes_no_vote",
                    drive_methods.verify.voting.verify_identity_yes_no_vote,
                ),
                (
                    "remove_vote_poll_end_date_query_operations",
                    drive_methods
                        .vote
                        .cleanup
                        .remove_vote_poll_end_date_query_operations,
                ),
                ("open_yes_no_vote_poll", yes_no.open_yes_no_vote_poll),
                (
                    "register_yes_no_identity_vote",
                    yes_no.register_yes_no_identity_vote,
                ),
                (
                    "insert_stored_info_for_yes_no_vote_poll",
                    yes_no.insert_stored_info_for_yes_no_vote_poll,
                ),
                (
                    "fetch_yes_no_vote_poll_stored_info",
                    yes_no.fetch_yes_no_vote_poll_stored_info,
                ),
                (
                    "fetch_identity_yes_no_vote",
                    yes_no.fetch_identity_yes_no_vote,
                ),
                (
                    "fetch_identities_voting_in_yes_no_vote_poll",
                    yes_no.fetch_identities_voting_in_yes_no_vote_poll,
                ),
                (
                    "fetch_yes_no_vote_poll_state",
                    yes_no.fetch_yes_no_vote_poll_state,
                ),
                (
                    "prove_identity_yes_no_vote",
                    yes_no.prove_identity_yes_no_vote,
                ),
                (
                    "remove_yes_no_vote_poll_votes_operations",
                    yes_no.remove_yes_no_vote_poll_votes_operations,
                ),
                (
                    "remove_yes_no_vote_references_given_by_identity",
                    yes_no.remove_yes_no_vote_references_given_by_identity,
                ),
            ];
            for (method, version) in slots {
                assert_eq!(
                    version, expected,
                    "{method} at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    // Protocol version 15 tallies yes/no votes and share minimums with these weights, so they
    // cannot change in its table without changing how its blocks replay.
    #[test]
    fn should_weigh_yes_no_votes_one_for_a_masternode_and_four_for_an_evonode_at_protocol_version_15(
    ) {
        let limits = &PlatformVersion::get(YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION)
            .expect("expected protocol version 15")
            .system_limits;
        assert_eq!(limits.yes_no_vote_poll_masternode_vote_strength, 1);
        assert_eq!(limits.yes_no_vote_poll_evonode_vote_strength, 4);
    }
}
