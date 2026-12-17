use crate::drive::identity::contract_info::ContractInfoStructure::IdentityContractNonceKey;
use crate::drive::identity::identity_contract_info_group_path;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::{
    validate_identity_contract_nonce_against_stored, IDENTITY_NONCE_VALUE_FILTER,
    IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
};
use dpp::identity::Identity;
use dpp::version::PlatformVersion;
use grovedb::Element;

#[test]
fn should_match_the_contract_nonce_merge_for_every_window_position() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let identity = Identity::random_identity(5, Some(12345), version).unwrap();
    let id = identity.id();
    let owner = id.to_buffer();
    let contract = [1; 32];
    let block = BlockInfo::default();
    let tx = drive.grove.start_transaction();
    drive
        .add_new_identity(identity, false, &block, true, Some(&tx), version)
        .unwrap();

    // Build the operations without applying them so every candidate sees the same state.
    let check = |stored: Option<u64>, candidate| {
        let (merged, _) = drive
            .merge_identity_contract_nonce_operations_v0(
                owner,
                contract,
                candidate,
                &block,
                &mut None,
                Some(&tx),
                version,
            )
            .unwrap();
        let valid = validate_identity_contract_nonce_against_stored(stored, candidate, id);
        match valid.errors.as_slice() {
            [] => assert!(
                !merged.is_error(),
                "stored={stored:?}, candidate={candidate}, {merged:?}"
            ),
            [ConsensusError::StateError(StateError::InvalidIdentityNonceError(error))] => {
                assert_eq!(
                    error.error, merged,
                    "stored={stored:?}, candidate={candidate}"
                );
            }
            errors => panic!("unexpected validation errors: {errors:?}"),
        }
    };
    let max = IDENTITY_NONCE_VALUE_FILTER;
    for candidate in (0..=56).chain([max, max + 1, u64::MAX]) {
        check(None, candidate);
    }
    drive
        .merge_identity_contract_nonce(
            owner,
            contract,
            1,
            &block,
            true,
            Some(&tx),
            &mut vec![],
            version,
        )
        .unwrap();
    for tip in (0..=30).chain([max - 25, max - 24, max - 1, max]) {
        // Positions 24 and 25 fall outside the 24-bit bitmap. Include the empty and full maps.
        for bitmap in (0..=25).map(|bit| 1u64 << bit).chain([u64::MAX]) {
            let stored = tip | (bitmap << IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES);
            drive
                .grove
                .insert(
                    identity_contract_info_group_path(&owner, &contract).as_slice(),
                    &[IdentityContractNonceKey as u8],
                    Element::new_item(stored.to_be_bytes().to_vec()),
                    None,
                    Some(&tx),
                    &version.drive.grove_version,
                )
                .unwrap()
                .unwrap();
            for candidate in
                (0..=56)
                    .chain(tip.saturating_sub(26)..=tip + 26)
                    .chain([max, max + 1, u64::MAX])
            {
                check(Some(stored), candidate);
            }
        }
    }
}
