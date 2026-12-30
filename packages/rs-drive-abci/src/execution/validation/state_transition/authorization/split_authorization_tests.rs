mod addresses;
pub(in crate::execution::validation::state_transition) mod check_tx;
mod mixed_shielded;
mod orders;
pub(in crate::execution::validation::state_transition) mod proposals;

use super::batch_shielded_bundle::{batch_bundles, batch_bundles_mut};
use super::shielded_bundle::clear_split_bundle_witnesses;
use super::shielded_bundle_tests::transitions_with_a_bundle;
use super::tests::{transitions_with_a_moved_signature, WitnessOmitted};
use super::{
    AssetLockSignatureAuthorization, AssetLockTransitionRef, BatchBundleToCheck,
    BatchShieldedBundleAuthorization, ExecutionInput, IdentitySignatureAuthorization,
    ProofOfPossessionAuthorization, SplitStateTransitionAuthorization,
    StateTransitionAuthorization,
};
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::{
    sha256_block_count, signature_verification_operation::SignatureVerificationOperation,
    OperationLike, ValidationOperation,
};
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::ValidateStateTransitionIdentitySignature;
use crate::execution::validation::state_transition::identity_credit_withdrawal::tests::{
    assert_script_asset_unlock, script_owner_withdrawal,
};
use crate::execution::validation::state_transition::identity_top_up::StateTransitionIdentityTopUpTransitionActionTransformer;
use crate::execution::validation::state_transition::processor::v1::{
    address_witness_and_proof_tests::{
        identity_create_with_keys, identity_with_keys, update_adding, with_tampered_proof,
    },
    execute_state_transition,
    tests::{
        asset_lock, contract_create, note_contract, note_create, platform, sender, state_at,
        top_up, transfer,
    },
};
use crate::execution::validation::state_transition::shielded_common::FLAGS_OUTPUTS_ONLY;
use crate::execution::validation::state_transition::test_helpers::create_dummy_serialized_action;
use crate::execution::validation::state_transition::tests::setup_add_key_to_identity;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::asset_lock::reduced_asset_lock_value::{AssetLockValue, AssetLockValueGettersV0};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::dashcore::signer;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::fee::fee_result::FeeResult;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{Bytes32, Bytes36, Identifier, Value};
use dpp::prelude::AssetLockProof;
use dpp::serialization::Signable;
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0,
    batched_transition::{
        document_transition::DocumentTransitionV0Methods, BatchedTransition,
        BatchedTransitionMutRef, TokenTransition,
    },
    token_shield_transition::{TokenShieldTransition, TokenShieldTransitionV0},
    BatchTransition, BatchTransitionV1, TokenClaimToPoolTransition, TokenMintTransition,
};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::split_form::{
    slot_message, split_signed_part, AddressSlot, DecodedStateTransition, RawStateTransition,
    SlotDeclaration, SplitStateTransition, SplitStateTransitionV0,
};
use dpp::state_transition::StateTransition;
use dpp::util::{ecdsa_p384, hash::hash_double, ml_dsa_65_ecdsa_p384};
use dpp::version::DefaultForPlatformVersion;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::util::batch::{DriveOperation, SystemOperationType};
use grovedb_commitment_tree::Proof;
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;

const VERSION: &PlatformVersion = &TEST_PLATFORM_V8;
type Platform = TempPlatform<MockCoreRPCLike>;

pub(in crate::execution::validation::state_transition) fn decode(
    raw: &RawStateTransition,
) -> SplitStateTransitionV0 {
    let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
        raw.decode(None, VERSION).unwrap()
    else {
        panic!("expected split form")
    };
    split
}

fn input(split: &SplitStateTransitionV0) -> ExecutionInput {
    ExecutionInput::from_split_form(split, VERSION).unwrap()
}

fn pair(transition: &StateTransition) -> (SplitStateTransitionV0, SplitStateTransitionV0) {
    let mut raw = RawStateTransition::split(transition, None, VERSION).unwrap();
    let complete = decode(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    assert_eq!(input(&complete), input(&pruned));
    assert!(input(&complete)
        .state_transition()
        .signature()
        .unwrap()
        .is_empty());
    (complete, pruned)
}

pub(in crate::execution) async fn sign(
    mut st: StateTransition,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) -> StateTransition {
    st.set_signature_public_key_id(key.id());
    let bytes = split_signed_part(&st, VERSION).unwrap();
    st.set_signature(
        signer
            .sign(key, &slot_message(&bytes, 0).unwrap())
            .await
            .unwrap(),
    );
    st
}

fn root(platform: &Platform, version: &PlatformVersion) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(None, &version.drive.grove_version)
        .unwrap()
        .unwrap()
}

fn nonce(platform: &Platform, owner: Identifier) -> u64 {
    platform
        .drive
        .fetch_identity_nonce(owner.to_buffer(), true, None, VERSION)
        .unwrap()
        .unwrap_or_default()
}

type Applied = (Option<FeeResult>, FeeResult, [u8; 32], Vec<ConsensusError>);

// Commit the actual event so the comparison includes settlement and nonce writes.
pub(in crate::execution::validation::state_transition) fn apply(
    platform: &Platform,
    split: &SplitStateTransitionV0,
    authorization: &dyn StateTransitionAuthorization,
    expect_success: bool,
    version: &PlatformVersion,
) -> Result<Applied, ConsensusError> {
    apply_checked(
        platform,
        &ExecutionInput::from_split_form(split, version).unwrap(),
        authorization,
        expect_success,
        |_, _| {},
        version,
    )
}

pub(in crate::execution::validation::state_transition) fn apply_checked(
    platform: &Platform,
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    expect_success: bool,
    inspect: impl FnOnce(&ExecutionEvent, &[ConsensusError]),
    version: &PlatformVersion,
) -> Result<Applied, ConsensusError> {
    execute_checked(
        platform,
        input,
        authorization,
        expect_success,
        true,
        inspect,
        version,
    )
}

fn execute_checked(
    platform: &Platform,
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    expect_success: bool,
    commit: bool,
    inspect: impl FnOnce(&ExecutionEvent, &[ConsensusError]),
    version: &PlatformVersion,
) -> Result<Applied, ConsensusError> {
    let before = root(platform, version);
    let state = state_at(platform, version.protocol_version);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let block = BlockInfo::default();
    let tx = platform.drive.grove.start_transaction();
    let validation = execute_state_transition(
        &platform_ref,
        &block,
        input,
        authorization,
        Some(&tx),
        version,
    )
    .unwrap();
    let Some(event) = validation.data else {
        assert_eq!(
            before,
            platform
                .drive
                .grove
                .root_hash(Some(&tx), &version.drive.grove_version)
                .unwrap()
                .unwrap()
        );
        return Err(validation.errors.into_iter().next().unwrap());
    };
    inspect(&event, &validation.errors);
    let result = platform
        .platform
        .execute_event(event, validation.errors, &block, &tx, None, &mut 0, version)
        .unwrap();
    let (estimated, charged, errors) = match result {
        EventExecutionResult::SuccessfulPaidExecution(estimated, fee) if expect_success => {
            (estimated, fee, vec![])
        }
        EventExecutionResult::UnsuccessfulPaidExecution(estimated, fee, errors)
            if !expect_success =>
        {
            (estimated, fee, errors)
        }
        other => panic!("unexpected execution result {other:?}"),
    };
    assert!(charged.total_base_fee() > 0);
    let after = platform
        .drive
        .grove
        .root_hash(Some(&tx), &version.drive.grove_version)
        .unwrap()
        .unwrap();
    assert_ne!(before, after);
    if commit {
        platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .unwrap();
        assert_eq!(after, root(platform, version));
    } else {
        // Dropping the GroveDB transaction does not discard the block's contract writes.
        platform.drive.cache.data_contracts.clear_block_cache();
    }
    Ok((estimated, charged, after, errors))
}

// Run both authorizations in separate transactions over the same starting state.
// Only commit the replay when the caller needs to inspect the settled balances.
pub(in crate::execution::validation::state_transition) fn archive_pair(
    platform: &Platform,
    complete: &SplitStateTransitionV0,
    pruned: &SplitStateTransitionV0,
    expect_success: bool,
    commit: bool,
) -> Applied {
    let version = &TEST_PLATFORM_V8;
    let full = execute_checked(
        platform,
        &ExecutionInput::from_split_form(complete, version).unwrap(),
        &SplitStateTransitionAuthorization::new(complete, version),
        expect_success,
        false,
        |_, _| {},
        version,
    )
    .unwrap();
    let replay = execute_checked(
        platform,
        &ExecutionInput::from_split_form(pruned, version).unwrap(),
        &WitnessOmitted,
        expect_success,
        commit,
        |_, _| {},
        version,
    )
    .unwrap();
    assert_eq!(full, replay, "{}", complete.transition.name());
    let declared = match complete.slots.as_slice() {
        [SlotDeclaration::Address(AddressSlot::P2sh { .. })] => 1_671,
        [SlotDeclaration::Address(AddressSlot::P2pkh), SlotDeclaration::Address(AddressSlot::P2sh { .. })] => {
            66 + 1_671
        }
        [SlotDeclaration::ProofOfPossession { .. }, SlotDeclaration::ProofOfPossession { .. }, SlotDeclaration::Address(AddressSlot::P2sh { .. })] =>
        {
            // The proofs of a composite master key and of an ML-DSA-65 key
            3_408 + 3_312 + 1_671
        }
        _ => RawStateTransition::split(&complete.transition, None, version)
            .unwrap()
            .witness
            .unwrap()
            .len() as u64,
    };
    let tx_cost = 6_750 * complete.transaction_len() as u64;
    assert!(declared > 0);
    if matches!(complete.transition, StateTransition::MasternodeVote(_)) {
        assert_eq!(full.1.archive_fee, 0);
    } else {
        assert!(
            full.1.archive_fee > tx_cost,
            "{}",
            complete.transition.name()
        );
        assert_eq!(full.1.archive_fee, tx_cost + 844 * declared);
    }
    full
}

fn commit_both(platforms: &[Platform; 2], st: &StateTransition) {
    let (complete, pruned) = pair(st);
    commit_pair(platforms, &complete, &pruned, true);
}

fn commit_pair(
    platforms: &[Platform; 2],
    complete: &SplitStateTransitionV0,
    pruned: &SplitStateTransitionV0,
    expect_success: bool,
) -> FeeResult {
    archive_pair(&platforms[0], complete, pruned, expect_success, false);
    commit_pair_at_version(platforms, complete, pruned, expect_success, VERSION)
}

fn commit_pair_at_version(
    platforms: &[Platform; 2],
    complete: &SplitStateTransitionV0,
    pruned: &SplitStateTransitionV0,
    expect_success: bool,
    version: &PlatformVersion,
) -> FeeResult {
    let full = apply(
        &platforms[0],
        complete,
        &SplitStateTransitionAuthorization::new(complete, version),
        expect_success,
        version,
    )
    .unwrap();
    let replay = apply(
        &platforms[1],
        pruned,
        &WitnessOmitted,
        expect_success,
        version,
    )
    .unwrap();
    assert_eq!(full, replay);
    full.1
}

pub(in crate::execution::validation::state_transition) fn assert_unpaid(
    platform: &Platform,
    split: &SplitStateTransitionV0,
) -> ConsensusError {
    apply(
        platform,
        split,
        &SplitStateTransitionAuthorization::new(split, VERSION),
        true,
        VERSION,
    )
    .unwrap_err()
}

#[tokio::test]
async fn should_authorize_and_commit_transfers_for_each_signing_scheme() {
    let mut platforms = [platform(), platform()];
    let [mut owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 40, dash_to_credits!(50.0)));
    let [recipient, _] = platforms
        .each_mut()
        .map(|p| sender(p, 50, dash_to_credits!(1.0)).identity.id());
    let id = owner.identity.id();
    for (i, ty) in [
        KeyType::ECDSA_SECP256K1,
        KeyType::ECDSA_HASH160,
        KeyType::BLS12_381,
        KeyType::ECDSA_P384,
        KeyType::ML_DSA_44,
        KeyType::ML_DSA_65,
        KeyType::ML_DSA_65_HASH256,
        KeyType::SLH_DSA_SHA2_128S,
        KeyType::ML_DSA_65_ECDSA_P384,
        KeyType::ML_DSA_65_ECDSA_P384_HASH256,
    ]
    .into_iter()
    .enumerate()
    {
        let (public, secret) = match ty {
            KeyType::ECDSA_P384 => {
                let secret = [33; ecdsa_p384::PRIVATE_KEY_SIZE];
                (
                    ecdsa_p384::public_key_from_private_key(&secret).unwrap(),
                    secret.to_vec(),
                )
            }
            KeyType::ML_DSA_65_ECDSA_P384 => {
                let secret = [34; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
                (
                    ml_dsa_65_ecdsa_p384::public_key_from_private_key(&secret).unwrap(),
                    secret.to_vec(),
                )
            }
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                let secret = [35; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
                (
                    ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&secret)
                        .unwrap()
                        .to_vec(),
                    secret.to_vec(),
                )
            }
            _ => {
                let (public, secret) = ty
                    .random_public_and_private_key_data(
                        &mut StdRng::seed_from_u64(80 + i as u64),
                        VERSION,
                    )
                    .unwrap();
                (public, secret.to_vec())
            }
        };
        let mut key = owner.transfer_key.clone();
        key.set_id(10 + i as u32);
        key.set_key_type(ty);
        key.set_data(public.into());
        owner
            .signer
            .add_identity_public_key_with_private_key_bytes(key.clone(), secret);
        for p in &platforms {
            p.drive
                .add_new_unique_keys_to_identity(
                    id.to_buffer(),
                    vec![key.clone()],
                    &BlockInfo::default(),
                    true,
                    None,
                    VERSION,
                )
                .unwrap();
        }
        let n = 1 + i as u64;
        let st = transfer(id, recipient, 1_000_000, n, key.id(), &owner.signer, &key).await;
        let st = sign(st, &owner.signer, &key).await;
        let (mut complete, pruned) = pair(&st);
        assert_matches!(
            assert_unpaid(&platforms[0], &pruned),
            ConsensusError::SignatureError(SignatureError::InvalidStateTransitionSignatureError(_))
        );
        let mut signature = st.signature().unwrap().to_vec();
        signature[10] ^= 1;
        complete.transition.set_signature(signature.into());
        assert_matches!(
            assert_unpaid(&platforms[0], &complete),
            ConsensusError::SignatureError(SignatureError::InvalidStateTransitionSignatureError(_))
        );
        assert_eq!(nonce(&platforms[0], id), n - 1);
        commit_both(&platforms, &st);
        assert_eq!(nonce(&platforms[0], id), n);
    }
}

#[tokio::test]
async fn should_bind_the_identity_signature_to_the_input_and_refuse_non_signing_types() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(1.0));
    let key = &owner.transfer_key;
    let st = transfer(
        owner.identity.id(),
        [1; 32].into(),
        1_000_000,
        1,
        key.id(),
        &owner.signer,
        key,
    )
    .await;
    let st = sign(st, &owner.signer, key).await;
    let (mut complete, _) = pair(&st);
    let mut executed = input(&complete).state_transition().clone();
    let check = |split: &SplitStateTransitionV0, st: &StateTransition, k: &IdentityPublicKey| {
        SplitStateTransitionAuthorization::new(split, VERSION)
            .authorize_identity_signature(st, k, VERSION)
            .unwrap()
            .is_valid()
    };
    assert!(check(&complete, &executed, key));
    for ty in [KeyType::BIP13_SCRIPT_HASH, KeyType::EDDSA_25519_HASH160] {
        let mut invalid = key.clone();
        invalid.set_key_type(ty);
        invalid.set_data(vec![ty as u8; 20].into());
        assert!(!check(&complete, &executed, &invalid));
        invalid.set_id(10 + ty as u32);
        p.drive
            .add_new_unique_keys_to_identity(
                owner.identity.id().to_buffer(),
                vec![invalid.clone()],
                &BlockInfo::default(),
                true,
                None,
                VERSION,
            )
            .unwrap();
        let mut unsupported = st.clone();
        unsupported.set_signature_public_key_id(invalid.id());
        let (unsupported, _) = pair(&unsupported);
        assert_matches!(
            assert_unpaid(&p, &unsupported),
            ConsensusError::SignatureError(SignatureError::InvalidIdentityPublicKeyTypeError(_))
        );
    }
    let StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(transfer)) =
        &mut executed
    else {
        unreachable!()
    };
    transfer.amount += 1;
    assert!(!check(&complete, &executed, key));
    let mut changed = executed.clone();
    changed.set_signature(st.signature().unwrap().clone());
    let (changed, _) = pair(&changed);
    assert_matches!(
        assert_unpaid(&p, &changed),
        ConsensusError::SignatureError(SignatureError::InvalidStateTransitionSignatureError(_))
    );
    let mut executed = input(&complete).state_transition().clone();
    executed.set_signature_public_key_id(key.id() + 1);
    assert!(!check(&complete, &executed, key));
    complete.signed_part[2] ^= 1;
    assert_matches!(
        assert_unpaid(&p, &complete),
        ConsensusError::SignatureError(SignatureError::InvalidStateTransitionSignatureError(_))
    );
}

#[tokio::test]
async fn should_authorize_all_other_ordinary_identity_kinds_and_strip_their_signatures() {
    let (identity, signer) = identity_with_keys(51, KeyType::ECDSA_SECP256K1);
    let key = identity.get_public_key_by_id(1).unwrap();
    let mut kinds = Vec::new();
    for st in transitions_with_a_moved_signature() {
        let kind = st.state_transition_type() as u8;
        if !matches!(kind, 6 | 8 | 9 | 23..=25) {
            continue;
        }
        let st = sign(st, &signer, key).await;
        let (complete, pruned) = pair(&st);
        for split in [&complete, &pruned] {
            assert_eq!(
                SplitStateTransitionAuthorization::new(split, VERSION)
                    .authorize_identity_signature(input(split).state_transition(), key, VERSION)
                    .unwrap()
                    .is_valid(),
                split.witness_present
            );
        }
        kinds.push(kind);
    }
    kinds.sort_unstable();
    assert_eq!(kinds, [6, 8, 9, 23, 24, 25]);
}

#[tokio::test]
async fn should_bind_a_signed_document_containing_nan_by_its_bytes() {
    let mut p = platform();
    let owner = sender(&mut p, 400, dash_to_credits!(5.0));
    let id = owner.identity.id();
    let notes = note_contract(&mut p, id);
    let key = &owner.critical_key;
    let mut doc = note_create(&notes, id, key, &owner.signer, 1, 401).await;
    let StateTransition::Batch(batch) = &mut doc else {
        unreachable!()
    };
    let Some(BatchedTransitionMutRef::Document(member)) = batch.first_transition_mut() else {
        unreachable!()
    };
    member
        .data_mut()
        .unwrap()
        .insert("number".into(), Value::Float(f64::NAN));
    let signed = sign(doc, &owner.signer, key).await;
    let split = decode(&RawStateTransition::split(&signed, None, VERSION).unwrap());
    let authorization = SplitStateTransitionAuthorization::new(&split, VERSION);
    assert!(authorization
        .authorize_identity_signature(input(&split).state_transition(), key, VERSION)
        .unwrap()
        .is_valid());
}

#[tokio::test]
async fn should_commit_contracts_and_an_unshielded_document_batch() {
    let mut platforms = [platform(), platform()];
    let [owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 400, dash_to_credits!(5.0)));
    let id = owner.identity.id();
    let [mut notes, _] = platforms.each_mut().map(|p| note_contract(p, id));
    let key = &owner.critical_key;
    let signer = &owner.signer;
    let create = contract_create(&owner.identity, key, signer).await;
    commit_both(&platforms, &sign(create, signer, key).await);
    assert_eq!(nonce(&platforms[0], id), 1);
    let doc = note_create(&notes, id, key, signer, 1, 401).await;
    commit_both(&platforms, &sign(doc, signer, key).await);
    let contract_id = notes.id();
    let contract_nonce = || {
        platforms[0]
            .drive
            .fetch_identity_contract_nonce(
                id.to_buffer(),
                contract_id.to_buffer(),
                true,
                None,
                VERSION,
            )
            .unwrap()
    };
    assert_eq!(contract_nonce(), Some(1));
    notes.set_version(2);
    let update = DataContractUpdateTransition::new_from_data_contract(
        notes,
        &owner.identity.into_partial_identity_info(),
        key.id(),
        2,
        0,
        signer,
        VERSION,
        None,
    )
    .await
    .unwrap();
    commit_both(&platforms, &sign(update, signer, key).await);
    assert_eq!(contract_nonce(), Some(2));
}

// Compare actual settlement with the same pruned execution at a zero rate for
// the added keys. The signing key and the asset lock use different fee entries.
fn paid_refusal(platforms: &[Platform; 2], control: &Platform, st: &StateTransition) -> FeeResult {
    let (complete, pruned) = pair(st);
    let charged = commit_pair(platforms, &complete, &pruned, false);
    let mut free = VERSION.clone();
    let keys = match st {
        StateTransition::IdentityCreate(create) => {
            free.fee_version.signature.verify_signature_ecdsa_secp256k1 = 0;
            free.fee_version.signature.verify_signature_bls12_381 = 0;
            create.public_keys()
        }
        StateTransition::IdentityUpdate(update) => {
            free.fee_version.signature.verify_signature_ml_dsa_65 = 0;
            update.public_keys_to_add()
        }
        _ => unreachable!(),
    };
    let cost: u64 = complete
        .slots
        .iter()
        .filter_map(|slot| match slot {
            SlotDeclaration::ProofOfPossession { key_index } => Some(&keys[*key_index]),
            _ => None,
        })
        .map(|key| {
            SignatureVerificationOperation::for_proof_of_possession(key.key_type())
                .processing_cost(VERSION)
                .unwrap()
        })
        .sum();
    assert!(cost > 0);
    let (_, baseline, _, _) = apply(control, &pruned, &WitnessOmitted, false, &free).unwrap();
    assert_eq!(charged.processing_fee, baseline.processing_fee + cost);
    charged
}

#[tokio::test]
async fn should_require_possession_before_committing_an_update_or_charging_a_wrong_revision() {
    for revision in [2, 1] {
        let mut platforms = [platform(), platform()];
        let [owner, _] = platforms
            .each_mut()
            .map(|p| sender(p, 800, dash_to_credits!(5.0)));
        let master = owner.identity.get_public_key_by_id(0).unwrap();
        let mut st = update_adding(&owner, KeyType::ML_DSA_65, revision, 1, 865).await;
        let message = split_signed_part(&st, VERSION).unwrap();
        let (key, secret) = IdentityPublicKey::random_key_with_known_attributes(
            10 + revision as u32,
            &mut StdRng::seed_from_u64(865),
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ML_DSA_65,
            None,
            VERSION,
        )
        .unwrap();
        let mut signer = SimpleSigner::default();
        signer.add_identity_public_key(key.clone(), secret);
        let StateTransition::IdentityUpdate(update) = &mut st else {
            unreachable!()
        };
        update.public_keys_to_add_mut()[0].set_signature(
            signer
                .sign(&key, &slot_message(&message, 1).unwrap())
                .await
                .unwrap(),
        );
        let st = sign(st, &owner.signer, master).await;
        let (invalid, _) = pair(&with_tampered_proof(st.clone()));
        assert_matches!(
            assert_unpaid(&platforms[0], &invalid),
            ConsensusError::SignatureError(SignatureError::BasicMLDSAError(_))
        );
        assert_eq!(nonce(&platforms[0], owner.identity.id()), 0);
        if revision == 1 {
            commit_both(&platforms, &st);
        } else {
            let mut control = platform();
            sender(&mut control, 800, dash_to_credits!(5.0));
            paid_refusal(&platforms, &control, &st);
        }
        for p in &platforms {
            assert_eq!(nonce(p, owner.identity.id()), 1);
        }
    }
}

async fn create(seed: u64, ty: KeyType) -> StateTransition {
    create_expiring_at(seed, ty, None).await
}

/// [`create`], whose key 1 expires at `expires_at`.
async fn create_expiring_at(seed: u64, ty: KeyType, expires_at: Option<u64>) -> StateTransition {
    let mut st = identity_create_with_keys(seed, ty).await;
    if expires_at.is_some() {
        let StateTransition::IdentityCreate(create) = &mut st else {
            unreachable!()
        };
        let key = &mut create.public_keys_mut()[1];
        let IdentityPublicKeyInCreation::V0(v0) = key.clone() else {
            unreachable!()
        };
        *key = IdentityPublicKeyInCreationV1::from_v0_with_limits(v0, None, expires_at).into();
    }
    let (identity, signer) = identity_with_keys(seed + 1, ty);
    let message = split_signed_part(&st, VERSION).unwrap();
    let StateTransition::IdentityCreate(create) = &mut st else {
        unreachable!()
    };
    for (index, key) in create.public_keys_mut().iter_mut().enumerate() {
        if key.key_type().is_unique_key_type() {
            let public = identity.get_public_key_by_id(key.id()).unwrap();
            key.set_signature(
                signer
                    .sign(public, &slot_message(&message, index + 1).unwrap())
                    .await
                    .unwrap(),
            );
        }
    }
    sign_lock(st, seed)
}

fn sign_lock(mut st: StateTransition, seed: u64) -> StateTransition {
    let message = split_signed_part(&st, VERSION).unwrap();
    let (_, private) = asset_lock(seed);
    st.set_signature(
        signer::sign(&slot_message(&message, 0).unwrap(), &private)
            .unwrap()
            .to_vec()
            .into(),
    );
    st
}

#[tokio::test]
async fn should_reject_a_changed_identity_create_fee_before_charging_for_possession() {
    let (complete, mut pruned) = pair(&create(904, KeyType::ML_DSA_65).await);
    // Supply the original witness separately from the altered execution input.
    pruned.transition.set_user_fee_increase(1);
    let p = platform();
    let state = state_at(&p, VERSION.protocol_version);
    let platform_ref = PlatformRef {
        drive: &p.drive,
        state: &state,
        config: &p.config,
        core_rpc: &p.core_rpc,
    };
    assert_matches!(
        execute_state_transition(
            &platform_ref,
            &BlockInfo::default(),
            &input(&pruned),
            &SplitStateTransitionAuthorization::new(&complete, VERSION),
            None,
            VERSION,
        )
        .map(|_| ()),
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
    );
}

#[tokio::test]
async fn should_reuse_the_bound_input_only_for_the_same_version_table() {
    let (complete, _) = pair(&create(905, KeyType::ECDSA_SECP256K1).await);
    let version = VERSION.clone();
    let auth = SplitStateTransitionAuthorization::new(&complete, &version);
    let bound = auth.try_bound_input(&version).unwrap().unwrap();
    let again = auth.try_bound_input(&version).unwrap().unwrap();
    assert!(std::ptr::eq(bound.as_ref(), again.as_ref()));
    let mut inactive = VERSION.clone();
    inactive
        .dpp
        .state_transition_serialization_versions
        .split_form = None;
    assert!(!matches!(auth.try_bound_input(&inactive), Ok(Some(_))));
}

#[test]
fn should_reject_a_different_top_up_recipient_with_the_same_asset_lock_and_replay_tag() {
    let mut platform = platform();
    let owner = sender(&mut platform, 901, dash_to_credits!(1.0));
    let other = sender(&mut platform, 950, dash_to_credits!(1.0));
    let (complete, _) = pair(&sign_lock(top_up(&owner.identity, 903), 903));
    let (changed, _) = pair(&sign_lock(top_up(&other.identity, 903), 903));
    let executed = input(&changed);
    let StateTransition::IdentityTopUp(top_up) = executed.state_transition() else {
        panic!("expected a top up")
    };
    let state = state_at(&platform, VERSION.protocol_version);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let auth = SplitStateTransitionAuthorization::new(&complete, VERSION);
    let result = top_up.transform_into_action_for_identity_top_up_transition(
        &platform_ref,
        input(&complete).asset_lock_signing_message().unwrap(),
        &auth,
        ValidationMode::Validator,
        &mut StateTransitionExecutionContext::default_for_platform_version(VERSION).unwrap(),
        None,
    );
    assert_matches!(
        result,
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
    );
}

#[tokio::test]
async fn should_commit_identity_create_and_top_up_and_check_only_the_split_replay_tag() {
    let mut platforms = [platform(), platform()];
    let [owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 901, dash_to_credits!(1.0)));
    let create = create(902, KeyType::ML_DSA_65).await;
    let (bad_pop, _) = pair(&with_tampered_proof(create.clone()));
    assert_matches!(
        assert_unpaid(&platforms[0], &bad_pop),
        ConsensusError::SignatureError(SignatureError::BasicMLDSAECDSAP384Error(_))
    );
    let top_up = sign_lock(top_up(&owner.identity, 903), 903);
    for (st, seed) in [(create, 902), (top_up, 903)] {
        let (complete, pruned) = pair(&st);
        let replay_tag = Bytes32::new(hash_double(&complete.signed_part));
        let legacy = Bytes32::new(hash_double(st.signable_bytes().unwrap()));
        assert_ne!(legacy, replay_tag);
        assert_eq!(input(&complete).signable_bytes_hash(), Some(replay_tag));
        let (hasher, len) = input(&complete)
            .asset_lock_signing_message()
            .unwrap()
            .into_hasher_and_fee_length();
        assert_eq!(hasher.into_hashed_bytes(), replay_tag);
        assert_eq!(
            len,
            RawStateTransition::split(&st, None, VERSION)
                .unwrap()
                .transaction
                .len()
        );
        let (proof, _) = asset_lock(seed);
        let outpoint = Bytes36::new(proof.out_point().unwrap().into());
        let AssetLockProof::Instant(proof) = proof else {
            unreachable!()
        };
        let script = &proof.output().unwrap().script_pubkey;
        let key_hash = script.p2pkh_public_key_hash_bytes().unwrap();
        for (split, tag, key) in [
            (&complete, legacy, key_hash),
            (&pruned, replay_tag, key_hash),
            (&complete, replay_tag, &[0; 19][..]),
            (&complete, replay_tag, &[1; 20][..]),
        ] {
            let result = SplitStateTransitionAuthorization::new(split, VERSION)
                .authorize_asset_lock_signature(
                    AssetLockTransitionRef::from_transition(input(&complete).state_transition())
                        .unwrap(),
                    tag.as_slice(),
                    key,
                    VERSION,
                )
                .unwrap();
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::BasicECDSAError(_)
                )]
            );
        }
        let mut invalid = st.clone();
        invalid.set_signature(vec![0; 65].into());
        assert_matches!(
            assert_unpaid(&platforms[0], &pair(&invalid).0),
            ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
        );
        let mut used = platform();
        sender(&mut used, 901, dash_to_credits!(1.0));
        let amount = dash_to_credits!(1.0);
        let value = AssetLockValue::new(
            amount,
            script.0.clone(),
            amount - 1,
            vec![replay_tag],
            VERSION,
        )
        .unwrap();
        used.drive
            .apply_drive_operations(
                vec![DriveOperation::SystemOperation(
                    SystemOperationType::AddUsedAssetLock {
                        asset_lock_outpoint: outpoint,
                        asset_lock_value: value,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                VERSION,
            )
            .unwrap();
        assert_matches!(
            assert_unpaid(&used, &complete),
            ConsensusError::BasicError(BasicError::IdentityAssetLockStateTransitionReplayError(_))
        );
        assert_matches!(
            assert_unpaid(&platforms[0], &pruned),
            ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
        );
        commit_both(&platforms, &st);
        assert_matches!(
            platforms[0]
                .drive
                .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
                .unwrap(),
            StoredAssetLockInfo::FullyConsumed
        );
    }
}

#[tokio::test]
async fn should_store_the_signed_part_tag_on_a_paid_identity_create_and_refuse_its_replay() {
    let platforms = [platform(), platform()];
    // BLS12_381 keys: a classical type a new identity may no longer register, whose keys
    // carry proofs of possession. (An ECDSA_SECP256K1 key set is still taken.)
    let st = create(904, KeyType::BLS12_381).await;
    let (tampered, _) = pair(&with_tampered_proof(st.clone()));
    assert_matches!(
        assert_unpaid(&platforms[0], &tampered),
        ConsensusError::SignatureError(SignatureError::BasicBLSError(_))
    );
    let (complete, _) = pair(&st);
    let charged = paid_refusal(&platforms, &platform(), &st);
    for p in &platforms {
        let outpoint = Bytes36::new(asset_lock(904).0.out_point().unwrap().into());
        let StoredAssetLockInfo::PartiallyConsumed(value) = p
            .drive
            .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
            .unwrap()
        else {
            panic!("expected a partially used lock")
        };
        assert_eq!(
            value.initial_credit_value() - value.remaining_credit_value(),
            charged.total_base_fee()
        );
        assert_eq!(
            value.used_tags_ref(),
            &[Bytes32::new(hash_double(&complete.signed_part))]
        );
        // What a client computes from the bytes it sent.
        let sent = RawStateTransition::split(&st, None, VERSION).unwrap();
        assert_eq!(
            value.used_tags_ref(),
            &[sent.asset_lock_usage_tag(VERSION).unwrap().unwrap()]
        );
        assert_matches!(
            assert_unpaid(p, &complete),
            ConsensusError::BasicError(BasicError::IdentityAssetLockStateTransitionReplayError(_))
        );
    }
}

#[tokio::test]
async fn should_not_charge_a_hash_key_proof_on_a_paid_identity_create() {
    let platforms = [platform(), platform()];
    let seed = 906;
    let mut st = identity_create_with_keys(seed, KeyType::ECDSA_HASH160).await;
    let StateTransition::IdentityCreate(create) = &mut st else {
        unreachable!()
    };
    create.public_keys_mut().truncate(1);
    let st = sign_lock(st, seed);
    let (complete, pruned) = pair(&st);
    assert_eq!(complete.slots, [SlotDeclaration::AssetLockKey]);
    let charged = commit_pair(&platforms, &complete, &pruned, false);

    // The only signature is the asset lock signature. The two hashes cover
    // the transaction and the outpoint used to derive the identity ID.
    let tx_len = RawStateTransition::split(&st, None, VERSION)
        .unwrap()
        .transaction
        .len();
    let blocks = u64::from(sha256_block_count(tx_len, VERSION).unwrap()) + 1;
    let rates = &VERSION.fee_version;
    let expected = VERSION
        .drive_abci
        .validation_and_processing
        .penalties
        .validation_of_added_keys_structure_failure
        + rates.signature.verify_signature_ecdsa_hash160
        + 2 * rates.hashing.single_sha256_base
        + blocks * rates.hashing.sha256_per_block;
    let outpoint = Bytes36::new(asset_lock(seed).0.out_point().unwrap().into());
    for p in &platforms {
        let StoredAssetLockInfo::PartiallyConsumed(value) = p
            .drive
            .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
            .unwrap()
        else {
            panic!("expected a partially used lock")
        };
        assert_eq!(
            value.initial_credit_value() - value.remaining_credit_value(),
            expected + charged.archive_fee
        );
    }
    assert_eq!(charged.processing_fee, expected);
}

#[tokio::test]
async fn should_not_charge_a_hash_key_proof_on_a_wrong_identity_update_revision() {
    let mut platforms = [platform(), platform()];
    let [owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 800, dash_to_credits!(5.0)));
    let master = owner.identity.get_public_key_by_id(0).unwrap();
    assert_ne!(master.key_type(), KeyType::ECDSA_HASH160);
    let st = update_adding(&owner, KeyType::ECDSA_HASH160, 2, 1, 865).await;
    let st = sign(st, &owner.signer, master).await;
    let (complete, pruned) = pair(&st);
    assert_eq!(
        complete.slots,
        [SlotDeclaration::IdentityKey {
            signing_key_id: master.id()
        }]
    );
    // V8 rejects this key in basic structure, before the revision check.
    assert_matches!(
        assert_unpaid(&platforms[0], &complete),
        ConsensusError::BasicError(BasicError::ClassicalIdentityPublicKeyNotAllowedError(_))
    );
    // Allow the key only in this fixture to exercise the split fee path.
    let mut version = VERSION.clone();
    version
        .dpp
        .state_transition_method_versions
        .public_key_in_creation_methods
        .validate_identity_public_keys_structure = 1;
    let charged = commit_pair_at_version(&platforms, &complete, &pruned, false, &version);

    // Without a hash-key slot its verification rate must have no effect on settlement.
    let mut control = platform();
    sender(&mut control, 800, dash_to_credits!(5.0));
    let mut free = version;
    free.fee_version.signature.verify_signature_ecdsa_hash160 = 0;
    let (_, baseline, _, _) = apply(&control, &pruned, &WitnessOmitted, false, &free).unwrap();
    assert_eq!(charged.processing_fee, baseline.processing_fee);
    for p in &platforms {
        assert_eq!(nonce(p, owner.identity.id()), 1);
    }
}

#[tokio::test]
async fn should_reject_an_extra_possession_on_a_hash_key() {
    let (mut split, _) = pair(&create(905, KeyType::ML_DSA_65_HASH256).await);
    let executed = input(&split);
    let StateTransition::IdentityCreate(stripped) = executed.state_transition() else {
        unreachable!()
    };
    let verify = |split: &SplitStateTransitionV0| {
        SplitStateTransitionAuthorization::new(split, VERSION)
            .authorize_proofs_of_possession(stripped.public_keys(), &split.signed_part, VERSION)
            .unwrap()
    };
    assert!(verify(&split).is_valid());
    let StateTransition::IdentityCreate(st) = &mut split.transition else {
        unreachable!()
    };
    st.public_keys_mut()[1].set_signature(vec![1; 65].into());
    assert_matches!(
        verify(&split).errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::SignatureShouldNotBePresentError(_)
        )]
    );
}

#[test]
fn should_support_mixed_shielded_kinds_even_when_pruned() {
    let transitions: Vec<_> = transitions_with_a_bundle()
        .into_iter()
        .filter(|st| {
            matches!(
                st,
                StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(_))
                    | StateTransition::Shield(_)
                    | StateTransition::ShieldFromIdentity(_)
            )
        })
        .collect();
    assert_eq!(transitions.len(), 3);
    for mut st in transitions {
        clear_split_bundle_witnesses(&mut st);
        let mut raw = RawStateTransition::split(&st, None, VERSION).unwrap();
        let full = input(&decode(&raw));
        raw.witness = None;
        assert_eq!(full, input(&decode(&raw)));
    }
}

#[test]
fn should_keep_split_batch_proof_shape_without_witnesses() {
    let mut st = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        // The first bundle belongs to wire member one.
        transitions: vec![
            BatchedTransition::Token(TokenTransition::Mint(TokenMintTransition::default())),
            BatchedTransition::Token(TokenTransition::Shield(TokenShieldTransition::V0(
                TokenShieldTransitionV0 {
                    amount: 123,
                    actions: vec![create_dummy_serialized_action()],
                    ..Default::default()
                },
            ))),
        ],
        signature: vec![1; 65].into(),
        ..Default::default()
    }));
    clear_split_bundle_witnesses(&mut st);
    let StateTransition::Batch(batch) = &mut st else {
        unreachable!()
    };
    let witness = batch_bundles_mut(batch).remove(0);
    witness.actions[0].spend_auth_sig = [7; 64];
    witness.binding_signature.fill(8);
    witness.proof.fill(9);
    let (complete, pruned) = pair(&st);
    for mut split in [complete, pruned] {
        let execution = input(&split);
        let StateTransition::Batch(batch) = execution.state_transition() else {
            unreachable!()
        };
        let shape = batch_bundles(batch).remove(0);
        assert_eq!(shape.proof, vec![0; Proof::expected_proof_size(1)]);
        assert_eq!(shape.binding_signature, &[0; 64]);
        assert_eq!(shape.actions[0].spend_auth_sig, [0; 64]);
        let valid = || BatchBundleToCheck {
            index: 1,
            actions: shape.actions,
            flags: FLAGS_OUTPUTS_ONLY,
            value_balance: -123,
            anchor: &[0; 32],
            proof_len: shape.proof.len(),
            extra_sighash_data: &[],
        };
        assert_matches!(
            SplitStateTransitionAuthorization::new(&split, VERSION)
                .authorize_batch_shielded_bundle(valid()),
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
        );
        assert!(batch
            .authorize_batch_shielded_bundle(valid())
            .unwrap()
            .is_valid());
        for bad in [
            BatchBundleToCheck {
                index: 0,
                ..valid()
            },
            BatchBundleToCheck {
                index: 2,
                ..valid()
            },
            BatchBundleToCheck {
                actions: &[],
                ..valid()
            },
            BatchBundleToCheck {
                flags: 0,
                ..valid()
            },
            BatchBundleToCheck {
                value_balance: 123,
                ..valid()
            },
            BatchBundleToCheck {
                anchor: &[1; 32],
                ..valid()
            },
            BatchBundleToCheck {
                proof_len: 1,
                ..valid()
            },
        ] {
            assert_matches!(
                batch.authorize_batch_shielded_bundle(bad),
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
            );
        }
        for field in 0..6 {
            let mut actions = shape.actions.to_vec();
            let a = &mut actions[0];
            match field {
                0 => a.nullifier[0] ^= 1,
                1 => a.rk[0] ^= 1,
                2 => a.cmx[0] ^= 1,
                3 => a.encrypted_note[0] ^= 1,
                4 => a.cv_net[0] ^= 1,
                _ => a.spend_auth_sig[0] ^= 1,
            }
            assert_matches!(
                batch.authorize_batch_shielded_bundle(BatchBundleToCheck {
                    actions: &actions,
                    ..valid()
                }),
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
            );
        }
        // The wire codec already excludes version zero. Also reject a caller that
        // supplies a modified decoded transaction directly.
        let StateTransition::Batch(BatchTransition::V1(batch)) = &mut split.transition else {
            unreachable!()
        };
        batch.transitions[1] = BatchedTransition::Token(TokenTransition::ClaimToPool(
            TokenClaimToPoolTransition::default(),
        ));
        assert_matches!(
            ExecutionInput::from_split_form(&split, VERSION),
            Err(ProtocolError::ConsensusError(error)) if matches!(
                *error, ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_))
            )
        );
    }
}

#[tokio::test]
async fn should_bill_the_resolved_post_quantum_key_on_a_wrong_revision() {
    let mut platforms = [platform(), platform()];
    let [(owner, master), _] = platforms.each_mut().map(|p| {
        let mut owner = sender(p, 800, dash_to_credits!(5.0));
        let master = setup_add_key_to_identity(
            p,
            &mut owner.identity,
            &mut owner.signer,
            801,
            3,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            KeyType::ML_DSA_65,
            None,
        );
        (owner, master)
    });
    let st = update_adding(&owner, KeyType::ML_DSA_65_HASH256, 2, 1, 865).await;
    let st = sign(st, &owner.signer, &master).await;
    let (complete, pruned) = pair(&st);
    assert_eq!(
        complete.slots,
        [SlotDeclaration::IdentityKey {
            signing_key_id: master.id()
        }]
    );
    let full = apply(
        &platforms[0],
        &complete,
        &SplitStateTransitionAuthorization::new(&complete, &TEST_PLATFORM_V8),
        false,
        &TEST_PLATFORM_V8,
    )
    .unwrap();
    assert_eq!(
        full,
        apply(
            &platforms[1],
            &pruned,
            &WitnessOmitted,
            false,
            &TEST_PLATFORM_V8
        )
        .unwrap()
    );
    assert_matches!(
        full.3.as_slice(),
        [ConsensusError::StateError(
            StateError::InvalidIdentityRevisionError(_)
        )]
    );
    assert_eq!(
        full.1.archive_fee,
        6_750 * complete.transaction_len() as u64 + 844 * 3_312
    );
}

#[tokio::test]
async fn should_pay_a_script_for_an_owner_key_withdrawal_in_both_forms() {
    let mut platforms = [platform(), platform()];
    let amount = dash_to_credits!(0.1);
    let [(st, signer, owner), _] = platforms
        .each_mut()
        .map(|p| script_owner_withdrawal(p, amount, VERSION));
    let st = sign(st, &signer, &owner).await;
    commit_both(&platforms, &st);
    for p in &platforms {
        let tx = p.drive.grove.start_transaction();
        assert_script_asset_unlock(p, amount, &tx, VERSION);
    }
}

#[tokio::test]
async fn should_refuse_a_script_hash_signing_key_in_the_split_form_before_authorization() {
    let mut p = platform();
    let (st, signer, owner) = script_owner_withdrawal(&mut p, dash_to_credits!(0.1), VERSION);
    let mut st = sign(st, &signer, &owner).await;
    st.set_signature_public_key_id(0);
    let (full, _) = pair(&st);
    assert_matches!(
        assert_unpaid(&p, &full),
        ConsensusError::SignatureError(SignatureError::InvalidIdentityPublicKeyTypeError(_))
    );
    let mut context =
        StateTransitionExecutionContext::default_for_platform_version(VERSION).unwrap();
    let validation = input(&full)
        .state_transition()
        .validate_state_transition_identity_signed(
            &p.drive,
            true,
            false,
            &SplitStateTransitionAuthorization::new(&full, VERSION),
            Some(full.transaction_len()),
            None,
            &mut context,
            VERSION,
        )
        .unwrap();
    assert_matches!(
        validation.errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidIdentityPublicKeyTypeError(_)
        )]
    );
    assert!(!context
        .operations_slice()
        .iter()
        .any(|op| matches!(op, ValidationOperation::SignatureVerification(_))));
}
