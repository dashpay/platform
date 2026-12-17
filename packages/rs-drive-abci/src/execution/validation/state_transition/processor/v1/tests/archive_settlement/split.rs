use super::*;
use crate::execution::validation::state_transition::authorization::{
    split_authorization_tests::{apply, archive_pair, decode, sign},
    SplitStateTransitionAuthorization,
};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::shielded::builder::{
    build_split_identity_top_up_from_shielded_pool_transition,
    build_split_shielded_transfer_transition, build_split_shielded_withdrawal_transition,
    build_split_unshield_transition,
};
use dpp::state_transition::contract_fee_claim_transition::{
    v0::ContractFeeClaimTransitionV0, ContractFeeClaimTransition,
};
use dpp::state_transition::contract_user_moderation_transition::{
    v0::ContractUserModerationTransitionV0, ContractUserModerationTransition,
};
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::{
    v0::IdentityCreditTransferToAddressesTransitionV0, IdentityCreditTransferToAddressesTransition,
};
use dpp::state_transition::identity_key_limits_update_transition::{
    v0::IdentityKeyLimitsUpdateTransitionV0, IdentityKeyLimitsUpdateTransition,
};
use dpp::state_transition::split_form::{RawStateTransition, SlotDeclaration};
use platform_version::version::mocks::v11_test::TEST_PLATFORM_V11;

const VERSION: &PlatformVersion = &TEST_PLATFORM_V11;

fn bytes(raw: &RawStateTransition) -> ArchiveBytes {
    ArchiveBytes {
        tx_bytes: raw.transaction.len() as u64,
        declared_witness_bytes: raw.witness.as_ref().unwrap().len() as u64,
    }
}

fn archive(raw: &RawStateTransition) -> Credits {
    let bytes = bytes(raw);
    6_750 * bytes.tx_bytes + 844 * bytes.declared_witness_bytes
}

// The fee gate precedes proof verification. Re-encode each changed amount so its
// own transaction length determines the required fee.
fn refused(p: &TestPlatform, st: &StateTransition, expected_archive: Credits) -> ConsensusError {
    let raw = RawStateTransition::split(st, None, VERSION).unwrap();
    assert_eq!(archive(&raw), expected_archive);
    let split = decode(&raw);
    apply(
        p,
        &split,
        &SplitStateTransitionAuthorization::new(&split, VERSION),
        true,
        VERSION,
    )
    .unwrap_err()
}

fn settle(p: &TestPlatform, mut raw: RawStateTransition, flat: Credits, recipient: Credits) {
    let complete = decode(&raw);
    let expected = archive(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    let pool = || read_pool_total_balance(&p.drive, None, &mut vec![], VERSION).unwrap();
    let before = pool();
    let paid = archive_pair(p, &complete, &pruned, true, true).1;
    assert_eq!(paid.archive_fee, expected);
    assert_eq!(paid.storage_fee + paid.processing_fee, flat);
    assert_eq!(before - pool(), recipient + flat + expected);
}

pub(in crate::execution::validation::state_transition) fn assert_exact_spend(
    p: &TestPlatform,
    raw: RawStateTransition,
    flat: Credits,
    price: Credits,
) {
    let mut st = decode(&raw).transition;
    let archive = archive(&raw);
    let fee = flat + archive;
    assert_eq!(*exact_amount(&mut st), price + fee);
    *exact_amount(&mut st) -= 1;
    assert_matches!(
        refused(p, &st, archive),
        ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
    );
    *exact_amount(&mut st) += 2;
    assert_matches!(
        refused(p, &st, archive),
        ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
    );
    if price > 0 {
        *exact_amount(&mut st) = fee;
        assert_matches!(
            refused(p, &st, archive),
            ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
        );
    }
    settle(p, raw, flat, price);
}

#[test]
fn should_charge_exactly_the_split_transfer_fee() {
    let inputs = notes(1);
    let p = platform();
    inputs.record_in(&p);
    let (raw, _) = build_split_shielded_transfer_transition(
        vec![inputs.note(0)],
        &test_orchard_recipient(),
        1_000_000,
        &inputs.change_address(),
        &inputs.full_viewing_key,
        &inputs.spend_authorizing_key,
        inputs.anchor,
        &TestOrchardProver,
        [0; 36],
        VERSION,
    )
    .unwrap();
    assert_exact_spend(
        &p,
        raw,
        compute_minimum_shielded_fee(2, VERSION).unwrap(),
        0,
    );
}

#[test]
fn should_deliver_net_split_spends_and_enforce_the_net_bounds() {
    let inputs = notes(1);
    let change = inputs.change_address();
    let fvk = &inputs.full_viewing_key;
    let ask = &inputs.spend_authorizing_key;
    let address = create_p2pqkh_address(71);
    let initial = 1_000_000_000;
    for kind in 0..3 {
        let min = if kind == 2 {
            min_withdrawal_amount_with_core_fee(1, VERSION)
        } else {
            0
        };
        for net in [min, min + 1, 1_000_000_000] {
            let mut p = platform();
            inputs.record_in(&p);
            let id = sender(&mut p, 6134, initial).identity.id();
            let spend = vec![inputs.note(0)];
            let (built, flat) = match kind {
                0 => (
                    build_split_unshield_transition(
                        spend,
                        address,
                        net,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        VERSION,
                    ),
                    compute_shielded_unshield_fee(2, VERSION),
                ),
                1 => (
                    build_split_identity_top_up_from_shielded_pool_transition(
                        spend,
                        id,
                        net,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        VERSION,
                    ),
                    compute_shielded_identity_top_up_fee(2, VERSION),
                ),
                _ => (
                    build_split_shielded_withdrawal_transition(
                        spend,
                        net,
                        CoreScript::new_p2pkh([8; 20]),
                        1,
                        Pooling::Never,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        VERSION,
                    ),
                    compute_shielded_withdrawal_fee(2, VERSION),
                ),
            };
            let (raw, fee) = built.unwrap();
            let flat = flat.unwrap();
            assert_eq!(fee, flat + archive(&raw));
            let mut st = decode(&raw).transition;
            assert_eq!(*gross(&mut st), net + fee);
            if kind == 2 {
                assert_withdrawal(&p, &st, net, bytes(&raw), VERSION);
            }
            if net == min {
                *gross(&mut st) -= 1;
                let error = refused(&p, &st, archive(&raw));
                if kind == 2 {
                    assert_matches!(
                        error,
                        ConsensusError::BasicError(BasicError::WithdrawalBelowMinAmountError(_))
                    );
                    let max = max_withdrawal_amount_with_core_fee(1, VERSION).unwrap();
                    *gross(&mut st) = max + fee + 1;
                    let wide = archive(&RawStateTransition::split(&st, None, VERSION).unwrap());
                    *gross(&mut st) = max + flat + wide + 1;
                    assert_matches!(
                        refused(&p, &st, wide),
                        ConsensusError::BasicError(
                            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
                        )
                    );
                } else {
                    assert_matches!(
                        error,
                        ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
                    );
                }
            }
            settle(&p, raw, flat, net);
            if kind == 0 {
                assert_eq!(address_balance(&p, address), net);
            } else if kind == 1 {
                assert_eq!(balance(&p, id), initial + net);
            }
        }
    }
}

async fn signed_pair(
    p: &TestPlatform,
    st: StateTransition,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
    success: bool,
) -> FeeResult {
    let signed = sign(st, signer, key).await;
    let mut raw = RawStateTransition::split(&signed, None, VERSION).unwrap();
    let complete = decode(&raw);
    assert_matches!(
        complete.slots.as_slice(),
        [SlotDeclaration::IdentityKey { .. }]
    );
    raw.witness = None;
    archive_pair(p, &complete, &decode(&raw), success, true).1
}

#[tokio::test]
async fn should_charge_split_withdrawals_and_transfers_to_addresses() {
    let mut p = platform();
    let owner = sender(&mut p, 532, dash_to_credits!(5.0));
    let id = owner.identity.id();
    let key = &owner.transfer_key;
    let st = withdrawal(id, 1, &owner.signer, key).await;
    signed_pair(&p, st, &owner.signer, key, true).await;
    let st = IdentityCreditTransferToAddressesTransition::V0(
        IdentityCreditTransferToAddressesTransitionV0 {
            identity_id: id,
            recipient_addresses: BTreeMap::from([(
                create_p2pqkh_address(4),
                dash_to_credits!(0.1),
            )]),
            nonce: 2,
            ..Default::default()
        },
    );
    signed_pair(&p, st.into(), &owner.signer, key, true).await;
}

#[tokio::test]
async fn should_charge_split_key_and_contract_refusals() {
    let mut p = platform();
    let owner = sender(&mut p, 533, dash_to_credits!(5.0));
    let id = owner.identity.id();
    let contract = note_contract(&mut p, id);
    let limits = IdentityKeyLimitsUpdateTransition::V0(IdentityKeyLimitsUpdateTransitionV0 {
        identity_id: id,
        nonce: 1,
        key_id: 9,
        total_budget: Some(100_000_000),
        ..Default::default()
    });
    signed_pair(
        &p,
        limits.into(),
        &owner.signer,
        owner.identity.get_public_key_by_id(0).unwrap(),
        false,
    )
    .await;
    let moderation = ContractUserModerationTransition::V0(ContractUserModerationTransitionV0 {
        owner_id: id,
        data_contract_id: contract.id(),
        identity_contract_nonce: 1,
        ..Default::default()
    });
    signed_pair(
        &p,
        moderation.into(),
        &owner.signer,
        &owner.critical_key,
        false,
    )
    .await;
    let claim = ContractFeeClaimTransition::V0(ContractFeeClaimTransitionV0 {
        owner_id: id,
        data_contract_id: [8; 32].into(),
        identity_contract_nonce: 1,
        pot: ContractFeePot::Owner,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: Default::default(),
    });
    signed_pair(&p, claim.into(), &owner.signer, &owner.critical_key, false).await;
}

#[tokio::test]
async fn should_exempt_a_split_masternode_vote() {
    let mut p = platform();
    let v = voter(&mut p).await;
    let raw = serialized_dpns_name_vote(
        &v.dpns_contract,
        ResourceVoteChoice::TowardsIdentity(v.contender_id),
        "quantum",
        &v.signer,
        v.pro_tx_hash,
        &v.voting_key,
        1,
        VERSION,
    )
    .await;
    let st = StateTransition::deserialize_from_bytes_untrusted(&raw).unwrap();
    let paid = signed_pair(&p, st, &v.signer, &v.voting_key, true).await;
    assert_eq!(paid.archive_fee, 0);
}
