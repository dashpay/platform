//! Real proved and signed split-form batches that carry a shielded bundle: every token
//! transition type with a bundle, a document with a shielded token payment, and a pool mint and
//! burn proposed and confirmed as group actions. Each pair is decoded and verified the way a
//! node verifies it: the Orchard bundle is rebuilt from the decoded fields, its proof and every
//! RedPallas signature are checked over the sighash of its slot (the split sighash, or the
//! group sighash for a group action's bundle), and the identity signature is checked over the
//! signed part.

use super::split_form_tests::{
    assert_signatures_fail, assert_verifies, checked_positions, decode, keys, platform_version,
    reconstruct, signatures_over, spend, verifying_key, BundleFields, OUTPUTS_ONLY,
    SPENDS_AND_OUTPUTS,
};
use super::test_helpers::{test_orchard_address, DummyIdentitySigner, TestProver};
use super::*;
use crate::address_funds::AddressWitness;
use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use crate::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use crate::serialization::Signable;
use crate::shielded::{
    compute_platform_sighash, serialized_actions_digest, split_bundle_sighash, split_group_bundle_sighash,
    token_pool_output_only_extra_sighash_data, token_shielded_transfer_extra_sighash_data,
    OrchardBundleParams,
};
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use crate::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use crate::state_transition::batch_transition::document_delete_transition::{
    DocumentDeleteTransition, DocumentDeleteTransitionV0,
};
use crate::state_transition::batch_transition::token_base_transition::token_base_transition_accessors::TokenBaseTransitionAccessors;
use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use crate::state_transition::batch_transition::token_burn_from_pool_transition::v0::v0_methods::TokenBurnFromPoolTransitionV0Methods;
use crate::state_transition::batch_transition::token_burn_from_pool_transition::{
    TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0,
};
use crate::state_transition::batch_transition::token_claim_to_pool_transition::TokenClaimToPoolTransition;
use crate::state_transition::batch_transition::token_mint_to_pool_transition::v0::v0_methods::TokenMintToPoolTransitionV0Methods;
use crate::state_transition::batch_transition::token_direct_purchase_to_pool_transition::TokenDirectPurchaseToPoolTransition;
use crate::state_transition::batch_transition::token_mint_to_pool_transition::{
    TokenMintToPoolTransition, TokenMintToPoolTransitionV0,
};
use crate::state_transition::batch_transition::token_shield_transition::TokenShieldTransition;
use crate::state_transition::batch_transition::token_shielded_transfer_transition::TokenShieldedTransferTransition;
use crate::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransition;
use crate::state_transition::batch_transition::BatchTransition;
use crate::state_transition::split_form::{
    split_bundle_sighashes, split_signed_part, RawStateTransition, SlotDeclaration,
    SplitStateTransitionV0, StateTransitionForm,
};
use crate::state_transition::{
    GetDataContractSecurityLevelRequirementFn, StateTransition, StateTransitionSigningOptions,
};
use crate::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use grovedb_commitment_tree::{redpallas, ProvingKey};
use platform_value::{BinaryData, Identifier};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::sync::OnceLock;

const TOKEN_ID: [u8; 32] = [0x71; 32];
const CONTRACT_ID: [u8; 32] = [0x72; 32];
const PROPOSER: [u8; 32] = [0x73; 32];
const CONFIRMER: [u8; 32] = [0x74; 32];
const NOTE_VALUE: u64 = 1_000_000;

/// A change of a decoded transition.
type TransitionChange = fn(&mut StateTransition);

/// A change of one byte of an action field: the action and the byte's position.
type ActionChange = fn(&mut SerializedAction, usize);

/// Signs with the private key of an ECDSA identity key, as a wallet does.
#[derive(Debug)]
struct KeySigner {
    private_key: [u8; 32],
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for KeySigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Ok(dashcore::signer::sign(data, &self.private_key)?
            .to_vec()
            .into())
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::ShieldedBuildError(
            "identity signer never creates address witnesses".to_string(),
        ))
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

/// A critical authentication key and its signer.
fn identity(key_id: KeyID, seed: u64) -> (IdentityPublicKey, KeySigner) {
    let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
        key_id,
        &mut StdRng::seed_from_u64(seed),
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
        None,
        PlatformVersion::latest(),
    )
    .expect("authentication key");
    (key, KeySigner { private_key })
}

fn proposer_identity() -> (IdentityPublicKey, KeySigner) {
    identity(2, 1)
}

fn confirmer_identity() -> (IdentityPublicKey, KeySigner) {
    identity(3, 2)
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn identity_signature_verifies(
    transition: &StateTransition,
    signed_part: &[u8],
    key: &IdentityPublicKey,
) -> bool {
    let signature = transition.signature().expect("an identity-signed batch");
    dashcore::signer::verify_data_signature(
        signed_part,
        signature.as_slice(),
        key.data().as_slice(),
    )
    .is_ok()
}

fn fields(
    actions: &[SerializedAction],
    flags: u8,
    value_balance: i64,
    anchor: &[u8; 32],
    proof: &[u8],
    binding_signature: &[u8; 64],
) -> BundleFields {
    BundleFields {
        actions: actions.to_vec(),
        flags,
        value_balance,
        anchor: *anchor,
        proof: proof.to_vec(),
        binding_signature: *binding_signature,
    }
}

/// The bundle of a one-transition batch, with the flags and value balance the verifier derives
/// from the sub-transition's type.
fn batch_bundle(transition: &StateTransition) -> BundleFields {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a batch of version 1")
    };
    let [item] = &batch.transitions[..] else {
        panic!("expected one sub-transition")
    };
    match item {
        BatchedTransition::Document(doc) => {
            let DocumentBaseTransition::V1(base) = doc.base() else {
                panic!("expected a document base of version 1")
            };
            let Some(TokenPaymentInfo::V1(info)) = &base.token_payment_info else {
                panic!("expected a shielded payment")
            };
            let p = &info.shielded_payment;
            fields(
                &p.actions,
                SPENDS_AND_OUTPUTS,
                p.amount as i64,
                &p.anchor,
                &p.proof,
                &p.binding_signature,
            )
        }
        BatchedTransition::Token(token) => match token {
            TokenTransition::Shield(t) => {
                let TokenShieldTransition::V0(t) = t;
                fields(
                    &t.actions,
                    OUTPUTS_ONLY,
                    -(t.amount as i64),
                    &t.anchor,
                    &t.proof,
                    &t.binding_signature,
                )
            }
            TokenTransition::Unshield(t) => {
                let TokenUnshieldTransition::V0(t) = t;
                fields(
                    &t.actions,
                    SPENDS_AND_OUTPUTS,
                    t.amount as i64,
                    &t.anchor,
                    &t.proof,
                    &t.binding_signature,
                )
            }
            TokenTransition::ShieldedTransfer(t) => {
                let TokenShieldedTransferTransition::V0(t) = t;
                fields(
                    &t.actions,
                    SPENDS_AND_OUTPUTS,
                    0,
                    &t.anchor,
                    &t.proof,
                    &t.binding_signature,
                )
            }
            TokenTransition::DirectPurchaseToPool(t) => {
                let TokenDirectPurchaseToPoolTransition::V0(t) = t;
                fields(
                    &t.actions,
                    OUTPUTS_ONLY,
                    -(t.token_count as i64),
                    &t.anchor,
                    &t.proof,
                    &t.binding_signature,
                )
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(t)) => fields(
                &t.actions,
                OUTPUTS_ONLY,
                -(t.amount as i64),
                &t.anchor,
                &t.proof,
                &t.binding_signature,
            ),
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => fields(
                &t.actions,
                OUTPUTS_ONLY,
                -(t.amount as i64),
                &t.anchor,
                &t.proof,
                &t.binding_signature,
            ),
            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => fields(
                &t.actions,
                SPENDS_AND_OUTPUTS,
                t.amount as i64,
                &t.anchor,
                &t.proof,
                &t.binding_signature,
            ),
            other => panic!("no bundle in {other:?}"),
        },
    }
}

/// The only token transition of a one-transition batch.
fn token_of(transition: &StateTransition) -> &TokenTransition {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a batch of version 1")
    };
    let [BatchedTransition::Token(token)] = &batch.transitions[..] else {
        panic!("expected one token transition")
    };
    token
}

fn token_of_mut(transition: &mut StateTransition) -> &mut TokenTransition {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a batch of version 1")
    };
    let [BatchedTransition::Token(token)] = &mut batch.transitions[..] else {
        panic!("expected one token transition")
    };
    token
}

/// The bundle digest and the action id a group bundle signs for.
fn group_inputs(transition: &StateTransition) -> Option<([u8; 32], [u8; 32])> {
    let [BatchedTransition::Token(token)] = batch_items(transition) else {
        return None;
    };
    let info = token.base().using_group_info()?;
    let digest = match token {
        TokenTransition::MintToPool(t) => t.split_bundle_digest(),
        TokenTransition::BurnFromPool(t) => t.split_bundle_digest(),
        other => panic!("no group bundle in {other:?}"),
    }
    .expect("bundle digest");
    Some((digest, info.action_id.to_buffer()))
}

struct Built {
    label: &'static str,
    raw: RawStateTransition,
    key: IdentityPublicKey,
    group: bool,
}

fn token_spend() -> (SpendableNote, Anchor) {
    spend(NOTE_VALUE)
}

fn build_all() -> Vec<Built> {
    let version = platform_version();
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let (key, signer) = proposer_identity();
    let token_id = Identifier::from(TOKEN_ID);
    let contract_id = Identifier::from(CONTRACT_ID);
    let owner = Identifier::from(PROPOSER);
    let mut built = Vec::new();
    let mut push = |label, raw, group| {
        built.push(Built {
            label,
            raw,
            key: key.clone(),
            group,
        })
    };

    let raw = block_on(build_split_token_shield_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        500,
        [1u8; 36],
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token shield");
    push("TokenShield", raw, false);

    let (note, anchor) = token_spend();
    let raw = block_on(build_split_token_unshield_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![note],
        Identifier::from([0x75; 32]),
        600,
        &address,
        &fvk,
        &ask,
        anchor,
        [2u8; 36],
        &key,
        2,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token unshield");
    push("TokenUnshield", raw, false);

    let (note, anchor) = token_spend();
    let raw = block_on(build_split_token_shielded_transfer_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![note],
        &address,
        700,
        &address,
        &fvk,
        &ask,
        anchor,
        [3u8; 36],
        &key,
        3,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token shielded transfer");
    push("TokenShieldedTransfer", raw, false);

    let raw = block_on(build_split_token_direct_purchase_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        25,
        3_000_000,
        [4u8; 36],
        None,
        &key,
        4,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token direct purchase to pool");
    push("TokenDirectPurchaseToPool", raw, false);

    let raw = block_on(build_split_token_claim_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        800,
        TokenDistributionType::PreProgrammed,
        None,
        [5u8; 36],
        None,
        None,
        &key,
        5,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token claim to pool");
    push("TokenClaimToPool", raw, false);

    let raw = block_on(build_split_token_mint_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        900,
        [6u8; 36],
        None,
        Some("minted".to_string()),
        None,
        &key,
        6,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token mint to pool");
    push("TokenMintToPool", raw, false);

    let (note, anchor) = token_spend();
    let raw = block_on(build_split_token_burn_from_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![note],
        1_000,
        &address,
        &fvk,
        &ask,
        anchor,
        [7u8; 36],
        None,
        None,
        &key,
        7,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("token burn from pool");
    push("TokenBurnFromPool", raw, false);

    let (note, anchor) = token_spend();
    let document =
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: Identifier::from([0x76; 32]),
                identity_contract_nonce: 8,
                document_type_name: "note".to_string(),
                data_contract_id: Identifier::from([0x77; 32]),
                token_payment_info: None,
            }),
        }));
    let raw = block_on(build_split_document_shielded_token_payment_transition(
        owner,
        document,
        TokenPaymentInfoV0 {
            payment_token_contract_id: Some(contract_id),
            token_contract_position: 0,
            maximum_token_cost: Some(1_100),
            ..Default::default()
        },
        vec![note],
        1_100,
        &address,
        &fvk,
        &ask,
        anchor,
        [8u8; 36],
        SecurityLevel::HIGH,
        &key,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("document token payment");
    push("DocumentShieldedTokenPayment", raw, false);

    let raw = block_on(build_split_token_mint_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        1_200,
        [9u8; 36],
        None,
        Some("proposed".to_string()),
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
        &key,
        9,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("group token mint to pool");
    push("Group TokenMintToPool", raw, true);

    let (note, anchor) = token_spend();
    let raw = block_on(build_split_token_burn_from_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![note],
        1_300,
        &address,
        &fvk,
        &ask,
        anchor,
        [10u8; 36],
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
        &key,
        10,
        0,
        &signer,
        &TestProver,
        version,
    ))
    .expect("group token burn from pool");
    push("Group TokenBurnFromPool", raw, true);

    built
}

fn built() -> &'static [Built] {
    static BUILT: OnceLock<Vec<Built>> = OnceLock::new();
    BUILT.get_or_init(build_all)
}

fn built_by_label(label: &str) -> &'static Built {
    built()
        .iter()
        .find(|built| built.label == label)
        .expect("a built transition with that label")
}

#[test]
fn should_build_every_shielded_batch_in_the_split_form_and_verify_it() {
    let mut labels = Vec::new();
    for built in built() {
        let label = built.label;
        labels.push(label);
        let decoded = decode(&built.raw);
        assert!(decoded.witness_present, "{label}");
        let transition = &decoded.transition;
        assert_eq!(transition.signable_bytes().unwrap()[0], 2, "{label}");
        assert_eq!(
            RawStateTransition::split(transition, Some(built.key.key_type()), platform_version())
                .unwrap(),
            built.raw,
            "{label}"
        );
        assert_eq!(
            split_signed_part(transition, platform_version()).unwrap(),
            decoded.signed_part,
            "{label}"
        );
        assert_eq!(
            transition.signature_public_key_id(),
            Some(built.key.id()),
            "{label}"
        );
        assert!(
            identity_signature_verifies(transition, &decoded.signed_part, &built.key),
            "{label}: identity signature"
        );

        let pruned = decode(&RawStateTransition {
            transaction: built.raw.transaction.clone(),
            witness: None,
        });
        assert!(!pruned.witness_present, "{label}");
        let sighashes = decoded.bundle_sighashes().unwrap();
        assert_eq!(pruned.bundle_sighashes().unwrap(), sighashes, "{label}");
        assert_eq!(
            split_bundle_sighashes(transition, platform_version()).unwrap(),
            sighashes,
            "{label}"
        );
        let [sighash] = sighashes[..] else {
            panic!("{label}: expected one bundle")
        };

        let fields = batch_bundle(transition);
        let proof_hash: [u8; 32] = Sha256::digest(&fields.proof).into();
        assert!(decoded.slots.contains(&SlotDeclaration::ShieldedBundle {
            bundle_index: 0,
            proof_hash,
        }));
        let bundle = reconstruct(&fields);
        let commitment: [u8; 32] = bundle.commitment().into();
        match group_inputs(transition) {
            Some((digest, action_id)) => {
                assert!(built.group, "{label}");
                // The digest computed from the content is the Orchard commitment.
                assert_eq!(digest, commitment, "{label}");
                let mut preimage = b"DashPlatformSplitGroupSighash".to_vec();
                preimage.extend_from_slice(&commitment);
                preimage.extend_from_slice(&action_id);
                preimage.extend_from_slice(&proof_hash);
                assert_eq!(
                    sighash,
                    <[u8; 32]>::from(Sha256::digest(&preimage)),
                    "{label}"
                );
                // The proposer states the action id of the split formula.
                let owner = Identifier::from(PROPOSER);
                let split_action_id = match token_of(transition) {
                    TokenTransition::MintToPool(t) => t.calculate_split_action_id(owner),
                    TokenTransition::BurnFromPool(t) => t.calculate_split_action_id(owner),
                    _ => unreachable!(),
                }
                .unwrap();
                assert_eq!(split_action_id.to_buffer(), action_id, "{label}");
                let info = token_of(transition).base().using_group_info().unwrap();
                assert!(info.action_is_proposer, "{label}");
                assert_eq!(info.group_contract_position, 1, "{label}");
            }
            None => {
                assert!(!built.group, "{label}");
                let mut preimage = b"DashPlatformSplitSighash".to_vec();
                preimage.push(0);
                preimage.extend_from_slice(&Sha256::digest(&decoded.signed_part));
                assert_eq!(
                    sighash,
                    <[u8; 32]>::from(Sha256::digest(&preimage)),
                    "{label}"
                );
                if let BatchedTransition::Token(
                    TokenTransition::MintToPool(_) | TokenTransition::BurnFromPool(_),
                ) = &batch_items(transition)[0]
                {
                    // A direct mint or burn has the same digest, unused.
                    let token = token_of(transition);
                    let digest = match token {
                        TokenTransition::MintToPool(t) => t.split_bundle_digest(),
                        TokenTransition::BurnFromPool(t) => t.split_bundle_digest(),
                        _ => unreachable!(),
                    }
                    .unwrap();
                    assert_eq!(digest, commitment, "{label}");
                }
            }
        }
        assert_eq!(fields.proof.len(), 2720 + 2272 * fields.actions.len());
        assert_verifies(&bundle, &sighash, label);
    }
    assert_eq!(
        labels,
        [
            "TokenShield",
            "TokenUnshield",
            "TokenShieldedTransfer",
            "TokenDirectPurchaseToPool",
            "TokenClaimToPool",
            "TokenMintToPool",
            "TokenBurnFromPool",
            "DocumentShieldedTokenPayment",
            "Group TokenMintToPool",
            "Group TokenBurnFromPool",
        ]
    );
}

fn batch_items(transition: &StateTransition) -> &[BatchedTransition] {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a batch of version 1")
    };
    &batch.transitions
}

#[test]
fn should_state_what_each_batch_carries() {
    let claim = decode(&built_by_label("TokenClaimToPool").raw);
    let TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(claim)) =
        token_of(&claim.transition)
    else {
        panic!("a claim to pool in the split form is version 1")
    };
    assert_eq!(claim.amount, 800);
    let purchase = decode(&built_by_label("TokenDirectPurchaseToPool").raw);
    assert_eq!(batch_bundle(&purchase.transition).value_balance, -25);
    let payment = decode(&built_by_label("DocumentShieldedTokenPayment").raw);
    let [BatchedTransition::Document(doc)] = batch_items(&payment.transition) else {
        panic!("expected one document")
    };
    let DocumentBaseTransition::V1(base) = doc.base() else {
        panic!("expected a base of version 1")
    };
    let Some(TokenPaymentInfo::V1(info)) = &base.token_payment_info else {
        panic!("expected a shielded payment")
    };
    assert_eq!(info.shielded_payment.amount, 1_100);
    assert_eq!(info.maximum_token_cost, Some(1_100));
    assert_eq!(base.identity_contract_nonce, 8);
}

/// Each signature of `bundle` over `sighash`, without the proof: every spend authorization
/// signature and the binding signature.
fn any_signature_verifies(
    bundle: &Bundle<Authorized, i64, DashMemo>,
    binding_key: &redpallas::VerificationKey<redpallas::Binding>,
    sighash: &[u8; 32],
) -> bool {
    bundle
        .actions()
        .iter()
        .any(|action| action.rk().verify(sighash, action.authorization()).is_ok())
        || binding_key
            .verify(sighash, bundle.authorization().binding_signature())
            .is_ok()
}

#[test]
fn should_invalidate_every_bundle_signature_when_any_signed_byte_of_a_batch_changes() {
    let mut covered = 0;
    for built in built().iter().filter(|built| !built.group) {
        let decoded = decode(&built.raw);
        let bundle = reconstruct(&batch_bundle(&decoded.transition));
        let binding_key = bundle.binding_validating_key();
        let signed_part = &decoded.signed_part;
        let [sighash] = decoded.bundle_sighashes().unwrap()[..] else {
            panic!("expected one bundle")
        };
        // Every byte of the signed part: the sighash changes and no signature verifies over it.
        for position in 0..signed_part.len() {
            let mut changed = signed_part.clone();
            changed[position] ^= 0x01;
            let changed_sighash = split_bundle_sighash(&changed, 0);
            assert_ne!(changed_sighash, sighash, "{} at {position}", built.label);
            assert!(
                !any_signature_verifies(&bundle, &binding_key, &changed_sighash),
                "{} at {position}",
                built.label
            );
        }
        // Sampled bytes, every declaration byte included: the batch check fails as well.
        for position in checked_positions(signed_part, 1) {
            let mut changed = signed_part.clone();
            changed[position] ^= 0x01;
            assert_signatures_fail(
                &bundle,
                &split_bundle_sighash(&changed, 0),
                &format!("{} at {position}", built.label),
            );
        }
        covered += 1;
    }
    assert_eq!(covered, 8);
}

#[test]
fn should_not_verify_a_split_batch_bundle_under_the_legacy_sighash_or_the_reverse() {
    let version = platform_version();
    // A split-form bundle under the legacy sighash of its kind.
    for (label, kind) in [
        ("TokenShield", TokenTransitionActionType::Shield),
        ("TokenMintToPool", TokenTransitionActionType::MintToPool),
        (
            "Group TokenMintToPool",
            TokenTransitionActionType::MintToPool,
        ),
    ] {
        let decoded = decode(&built_by_label(label).raw);
        let bundle = reconstruct(&batch_bundle(&decoded.transition));
        let commitment: [u8; 32] = bundle.commitment().into();
        let extra =
            token_pool_output_only_extra_sighash_data(kind, &TOKEN_ID, &PROPOSER, version).unwrap();
        assert_signatures_fail(
            &bundle,
            &compute_platform_sighash(&commitment, &extra),
            label,
        );
    }

    // A legacy-form bundle under the split sighash of the same batch.
    let (key, _) = proposer_identity();
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let (note, anchor) = token_spend();
    let legacy = block_on(build_token_shielded_transfer_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(PROPOSER),
        Identifier::from(CONTRACT_ID),
        0,
        vec![note],
        &address,
        700,
        &address,
        &fvk,
        &ask,
        anchor,
        [3u8; 36],
        &key,
        3,
        0,
        &DummyIdentitySigner,
        &TestProver,
        version,
    ))
    .unwrap();
    let bundle = reconstruct(&batch_bundle(&legacy));
    let commitment: [u8; 32] = bundle.commitment().into();
    // The refactored legacy builder still signs the legacy sighash.
    let extra = token_shielded_transfer_extra_sighash_data(&TOKEN_ID, &PROPOSER, version).unwrap();
    assert_verifies(
        &bundle,
        &compute_platform_sighash(&commitment, &extra),
        "legacy token shielded transfer",
    );
    let split = split_bundle_sighashes(&legacy, version).unwrap();
    assert_signatures_fail(
        &bundle,
        &split[0],
        "legacy token shielded transfer as split",
    );
}

/// The proposer's pair, decoded, and the proposer's bundle as a confirming signer receives it.
fn proposal(label: &str) -> (SplitStateTransitionV0, OrchardBundleParams, TokenTransition) {
    let decoded = decode(&built_by_label(label).raw);
    let token = token_of(&decoded.transition).clone();
    let fields = batch_bundle(&decoded.transition);
    let bundle = OrchardBundleParams {
        actions: fields.actions,
        anchor: fields.anchor,
        proof: fields.proof,
        binding_signature: fields.binding_signature,
    };
    (decoded, bundle, token)
}

fn confirm(label: &str) -> RawStateTransition {
    let (_, bundle, token) = proposal(label);
    let info = GroupStateTransitionInfo {
        action_is_proposer: false,
        ..token.base().using_group_info().unwrap()
    };
    let (key, signer) = confirmer_identity();
    let confirmer = Identifier::from(CONFIRMER);
    match token {
        TokenTransition::MintToPool(mint) => {
            block_on(build_split_token_mint_to_pool_group_confirmation(
                Identifier::from(TOKEN_ID),
                confirmer,
                Identifier::from(CONTRACT_ID),
                0,
                mint.amount(),
                bundle,
                info,
                &key,
                41,
                0,
                &signer,
                platform_version(),
            ))
        }
        TokenTransition::BurnFromPool(burn) => {
            block_on(build_split_token_burn_from_pool_group_confirmation(
                Identifier::from(TOKEN_ID),
                confirmer,
                Identifier::from(CONTRACT_ID),
                0,
                burn.amount(),
                bundle,
                info,
                &key,
                41,
                0,
                &signer,
                platform_version(),
            ))
        }
        other => panic!("not a group bundle: {other:?}"),
    }
    .expect("confirmation")
}

#[test]
fn should_confirm_a_group_action_with_the_proposers_bundle_unchanged() {
    let (confirmer_key, _) = confirmer_identity();
    let (proposer_key, _) = proposer_identity();
    for label in ["Group TokenMintToPool", "Group TokenBurnFromPool"] {
        let (proposed, _, _) = proposal(label);
        let raw = confirm(label);
        let decoded = decode(&raw);
        let transition = &decoded.transition;
        assert_ne!(decoded.signed_part, proposed.signed_part, "{label}");
        let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
            panic!("expected a batch")
        };
        assert_eq!(batch.owner_id, Identifier::from(CONFIRMER));
        assert_eq!(token_of(transition).base().identity_contract_nonce(), 41);
        let info = token_of(transition).base().using_group_info().unwrap();
        assert!(!info.action_is_proposer);

        // The bundle's sighash and its witness entry are the proposer's, byte for byte: both
        // witnesses start with a 66-byte ECDSA identity entry.
        let sighashes = decoded.bundle_sighashes().unwrap();
        assert_eq!(sighashes, proposed.bundle_sighashes().unwrap(), "{label}");
        let proposer_witness = built_by_label(label).raw.witness.as_ref().unwrap();
        let witness = raw.witness.as_ref().unwrap();
        assert_eq!(witness[66..], proposer_witness[66..], "{label}");
        assert_eq!(decoded.slots[1..], proposed.slots[1..], "{label}");
        assert_eq!(
            decode(&RawStateTransition {
                transaction: raw.transaction.clone(),
                witness: None,
            })
            .bundle_sighashes()
            .unwrap(),
            sighashes
        );

        let bundle = reconstruct(&batch_bundle(transition));
        assert_verifies(&bundle, &sighashes[0], label);
        assert!(identity_signature_verifies(
            transition,
            &decoded.signed_part,
            &confirmer_key
        ));
        assert!(!identity_signature_verifies(
            transition,
            &decoded.signed_part,
            &proposer_key
        ));

        // The confirming signer's own nonce, owner or signing key id is covered by its identity
        // signature only: the same bundle entry still verifies.
        let changes: [(&str, TransitionChange); 3] = [
            ("nonce", |st| {
                let TokenBaseTransition::V0(base) = token_of_mut(st).base_mut();
                base.identity_contract_nonce += 1;
            }),
            ("owner", |st| {
                let StateTransition::Batch(BatchTransition::V1(batch)) = st else {
                    unreachable!()
                };
                batch.owner_id = Identifier::from([0x78; 32]);
            }),
            ("signing key id", |st| st.set_signature_public_key_id(4)),
        ];
        for (what, change) in changes {
            let mut changed = transition.clone();
            change(&mut changed);
            let signed_part = split_signed_part(&changed, platform_version()).unwrap();
            assert_ne!(signed_part, decoded.signed_part, "{label}: {what}");
            assert!(
                !identity_signature_verifies(&changed, &signed_part, &confirmer_key),
                "{label}: {what}"
            );
            let changed_sighashes = split_bundle_sighashes(&changed, platform_version()).unwrap();
            assert_eq!(changed_sighashes, sighashes, "{label}: {what}");
            let verdict = signatures_over(&bundle, &changed_sighashes[0]);
            assert!(
                verdict.binding_signature && verdict.spend_signatures.iter().all(|ok| *ok),
                "{label}: {what}"
            );
        }
    }
}

#[test]
fn should_invalidate_every_group_bundle_signature_when_the_action_or_the_bundle_changes() {
    for label in ["Group TokenMintToPool", "Group TokenBurnFromPool"] {
        let (proposed, _, _) = proposal(label);
        let original = &proposed.transition;
        let bundle = reconstruct(&batch_bundle(original));
        let [sighash] = proposed.bundle_sighashes().unwrap()[..] else {
            panic!("expected one bundle")
        };
        type Change = Box<dyn Fn(&mut TokenTransition)>;
        fn pool_fields(
            token: &mut TokenTransition,
        ) -> (
            &mut u64,
            &mut Vec<SerializedAction>,
            &mut [u8; 32],
            &mut Vec<u8>,
        ) {
            match token {
                TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => {
                    (&mut t.amount, &mut t.actions, &mut t.anchor, &mut t.proof)
                }
                TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => {
                    (&mut t.amount, &mut t.actions, &mut t.anchor, &mut t.proof)
                }
                _ => unreachable!(),
            }
        }
        let mut changes: Vec<(String, Change)> = vec![
            (
                "action id".to_string(),
                Box::new(|token: &mut TokenTransition| {
                    let TokenBaseTransition::V0(base) = token.base_mut();
                    let info = base.using_group_info.as_mut().unwrap();
                    let mut id = info.action_id.to_buffer();
                    id[0] ^= 1;
                    info.action_id = Identifier::from(id);
                }),
            ),
            (
                "amount (value balance)".to_string(),
                Box::new(|token: &mut TokenTransition| *pool_fields(token).0 += 1),
            ),
            (
                "anchor".to_string(),
                Box::new(|token: &mut TokenTransition| pool_fields(token).2[7] ^= 1),
            ),
            (
                "proof (declared hash)".to_string(),
                Box::new(|token: &mut TokenTransition| pool_fields(token).3[100] ^= 1),
            ),
            (
                "action order".to_string(),
                Box::new(|token: &mut TokenTransition| pool_fields(token).1.reverse()),
            ),
            (
                "flags (the same bundle as the other pool type)".to_string(),
                Box::new(|token: &mut TokenTransition| {
                    *token = match token.clone() {
                        TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => {
                            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(
                                TokenBurnFromPoolTransitionV0 {
                                    base: t.base,
                                    amount: t.amount,
                                    actions: t.actions,
                                    anchor: t.anchor,
                                    proof: t.proof,
                                    binding_signature: t.binding_signature,
                                    public_note: t.public_note,
                                },
                            ))
                        }
                        TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => {
                            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
                                TokenMintToPoolTransitionV0 {
                                    base: t.base,
                                    amount: t.amount,
                                    actions: t.actions,
                                    anchor: t.anchor,
                                    proof: t.proof,
                                    binding_signature: t.binding_signature,
                                    public_note: t.public_note,
                                },
                            ))
                        }
                        _ => unreachable!(),
                    }
                }),
            ),
        ];
        let action_count = batch_bundle(original).actions.len();
        for index in 0..action_count {
            for byte in [0usize, 31] {
                let field_changes: [(&str, ActionChange); 5] = [
                    ("nullifier", |a, b| a.nullifier[b] ^= 1),
                    ("rk", |a, b| a.rk[b] ^= 1),
                    ("cmx", |a, b| a.cmx[b] ^= 1),
                    ("cv_net", |a, b| a.cv_net[b] ^= 1),
                    ("encrypted note", |a, b| a.encrypted_note[b * 6] ^= 1),
                ];
                for (field, change) in field_changes {
                    changes.push((
                        format!("action {index} {field} byte {byte}"),
                        Box::new(move |token: &mut TokenTransition| {
                            change(&mut pool_fields(token).1[index], byte)
                        }),
                    ));
                }
            }
        }
        for (what, change) in changes {
            let mut changed = original.clone();
            change(token_of_mut(&mut changed));
            let [changed_sighash] =
                split_bundle_sighashes(&changed, platform_version()).unwrap()[..]
            else {
                panic!("expected one bundle")
            };
            assert_ne!(changed_sighash, sighash, "{label}: {what}");
            assert_signatures_fail(&bundle, &changed_sighash, &format!("{label}: {what}"));
        }
    }
}

#[test]
fn should_refuse_another_proof_under_the_proposers_signatures() {
    let (proposed, _, _) = proposal("Group TokenMintToPool");
    let fields = batch_bundle(&proposed.transition);
    // A valid proof of another bundle with as many actions.
    let other = batch_bundle(&decode(&built_by_label("TokenMintToPool").raw).transition);
    assert_eq!(other.actions.len(), fields.actions.len());
    assert_ne!(other.proof, fields.proof);
    let mut changed = proposed.transition.clone();
    match token_of_mut(&mut changed) {
        TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => {
            t.proof = other.proof.clone()
        }
        _ => unreachable!(),
    }
    let [changed_sighash] = split_bundle_sighashes(&changed, platform_version()).unwrap()[..]
    else {
        panic!("expected one bundle")
    };
    let [sighash] = proposed.bundle_sighashes().unwrap()[..] else {
        panic!("expected one bundle")
    };
    assert_eq!(
        changed_sighash,
        split_group_bundle_sighash(
            &group_inputs(&changed).unwrap().0,
            &group_inputs(&changed).unwrap().1,
            &<[u8; 32]>::from(Sha256::digest(&other.proof)),
        )
    );
    assert_ne!(changed_sighash, sighash);
    // The proposer's signatures with the other proof: they sign the declared proof hash, and the
    // proof does not prove these actions.
    let swapped = reconstruct(&BundleFields {
        proof: other.proof,
        ..fields
    });
    assert_signatures_fail(&swapped, &changed_sighash, "another proof");
    assert!(swapped.verify_proof(verifying_key()).is_err());
}

#[test]
fn should_tell_a_split_proposal_from_a_legacy_one() {
    let version = platform_version();
    let (proposed, bundle, token) = proposal("Group TokenMintToPool");
    let TokenTransition::MintToPool(split_mint) = &token else {
        unreachable!()
    };
    let digests = split_mint.group_bundle_digests().unwrap();
    assert_eq!(digests.split, split_mint.split_bundle_digest().unwrap());
    assert_eq!(
        digests.form_of(&digests.split),
        Some(StateTransitionForm::Split)
    );

    // The same proposal in the legacy form stores the digest of the serialized actions and
    // states the legacy action id.
    let (key, _) = proposer_identity();
    let legacy = block_on(build_token_mint_to_pool_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(PROPOSER),
        Identifier::from(CONTRACT_ID),
        0,
        &test_orchard_address(),
        1_200,
        [9u8; 36],
        None,
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
        &key,
        9,
        0,
        &DummyIdentitySigner,
        &TestProver,
        version,
    ))
    .unwrap();
    let TokenTransition::MintToPool(legacy_mint) = token_of(&legacy) else {
        unreachable!()
    };
    let legacy_digests = legacy_mint.group_bundle_digests().unwrap();
    let legacy_stored = serialized_actions_digest(&batch_bundle(&legacy).actions);
    assert_eq!(legacy_digests.legacy, legacy_stored);
    assert_eq!(
        legacy_digests.form_of(&legacy_stored),
        Some(StateTransitionForm::Legacy)
    );
    // Neither proposal's digest names the other's bundle.
    assert_eq!(digests.form_of(&legacy_stored), None);
    assert_eq!(legacy_digests.form_of(&digests.split), None);
    // The legacy action id is not the split one.
    let legacy_action_id = legacy_mint.base().using_group_info().unwrap().action_id;
    assert_ne!(
        legacy_action_id,
        legacy_mint
            .calculate_split_action_id(Identifier::from(PROPOSER))
            .unwrap()
    );
    // The legacy proposer's signatures do not verify over the group sighash of the split form,
    // so a split-form confirmation of a legacy proposal is refused.
    let legacy_bundle = reconstruct(&batch_bundle(&legacy));
    let group = split_bundle_sighashes(&legacy, version).unwrap();
    assert_signatures_fail(&legacy_bundle, &group[0], "legacy proposal as split");
    // And the split proposer's signatures do not verify over the legacy sighash.
    let commitment: [u8; 32] = reconstruct(&batch_bundle(&proposed.transition))
        .commitment()
        .into();
    let extra = token_pool_output_only_extra_sighash_data(
        TokenTransitionActionType::MintToPool,
        &TOKEN_ID,
        &PROPOSER,
        version,
    )
    .unwrap();
    let split_bundle = reconstruct(&BundleFields {
        actions: bundle.actions,
        flags: OUTPUTS_ONLY,
        value_balance: -1_200,
        anchor: bundle.anchor,
        proof: bundle.proof,
        binding_signature: bundle.binding_signature,
    });
    assert_signatures_fail(
        &split_bundle,
        &compute_platform_sighash(&commitment, &extra),
        "split proposal as legacy",
    );
}

/// A prover whose key is never reached: the build must fail before proving.
struct UnreachableProver;

impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("the build must stop before proving")
    }
}

#[test]
fn should_refuse_what_the_split_form_cannot_carry_before_proving() {
    let (key, signer) = proposer_identity();
    let address = test_orchard_address();
    let token_id = Identifier::from(TOKEN_ID);
    let contract_id = Identifier::from(CONTRACT_ID);
    let owner = Identifier::from(PROPOSER);

    // No split form at the latest network version.
    let error = block_on(build_split_token_shield_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        500,
        [1u8; 36],
        None,
        &key,
        1,
        0,
        &signer,
        &UnreachableProver,
        PlatformVersion::latest(),
    ))
    .expect_err("no split form");
    assert!(
        matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
        "{error}"
    );
    let error = block_on(build_split_token_mint_to_pool_group_confirmation(
        token_id,
        owner,
        contract_id,
        0,
        5,
        OrchardBundleParams {
            actions: vec![],
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        },
        GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: Identifier::from([1; 32]),
            action_is_proposer: false,
        },
        &key,
        1,
        0,
        &signer,
        PlatformVersion::latest(),
    ))
    .expect_err("no split form");
    assert!(
        matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
        "{error}"
    );

    // A protocol version that builds claims at version 0, which has no split form.
    let mut legacy_claims = TEST_PLATFORM_V8;
    legacy_claims
        .dpp
        .state_transition_serialization_versions
        .token_claim_to_pool_state_transition
        .default_current_version = 0;
    let error = block_on(build_split_token_claim_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        800,
        TokenDistributionType::PreProgrammed,
        None,
        [5u8; 36],
        None,
        None,
        &key,
        5,
        0,
        &signer,
        &UnreachableProver,
        &legacy_claims,
    ))
    .expect_err("a version 0 claim has no split form");
    assert!(error.to_string().contains("version 1"), "{error}");

    // Another signer of a group action does not build a bundle of its own, and a confirmation
    // is not a proposal.
    let other_signer = GroupStateTransitionInfo {
        group_contract_position: 1,
        action_id: Identifier::from([1; 32]),
        action_is_proposer: false,
    };
    let error = block_on(build_split_token_mint_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        500,
        [1u8; 36],
        None,
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(other_signer)),
        &key,
        1,
        0,
        &signer,
        &UnreachableProver,
        platform_version(),
    ))
    .expect_err("another signer confirms the proposer's bundle");
    assert!(
        error.to_string().contains("proven once by the proposer"),
        "{error}"
    );
    let (fvk, ask) = keys();
    let (note, anchor) = token_spend();
    let error = block_on(build_split_token_burn_from_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![note],
        100,
        &address,
        &fvk,
        &ask,
        anchor,
        [1u8; 36],
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(other_signer)),
        &key,
        1,
        0,
        &signer,
        &UnreachableProver,
        platform_version(),
    ))
    .expect_err("another signer confirms the proposer's bundle");
    assert!(
        error.to_string().contains("proven once by the proposer"),
        "{error}"
    );
    let (_, bundle, _) = proposal("Group TokenBurnFromPool");
    let error = block_on(build_split_token_burn_from_pool_group_confirmation(
        token_id,
        owner,
        contract_id,
        0,
        1_300,
        bundle,
        GroupStateTransitionInfo {
            action_is_proposer: true,
            ..other_signer
        },
        &key,
        1,
        0,
        &signer,
        platform_version(),
    ))
    .expect_err("a confirmation is not the proposal");
    assert!(error.to_string().contains("not the proposal"), "{error}");

    // A document whose base cannot carry a token payment.
    let (note, anchor) = token_spend();
    let error = block_on(build_split_document_shielded_token_payment_transition(
        owner,
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V0(Default::default()),
        })),
        TokenPaymentInfoV0::default(),
        vec![note],
        100,
        &address,
        &fvk,
        &ask,
        anchor,
        [1u8; 36],
        SecurityLevel::HIGH,
        &key,
        0,
        &signer,
        &UnreachableProver,
        platform_version(),
    ))
    .expect_err("a base of version 0 has no token payment");
    assert!(error.to_string().contains("version 0"), "{error}");
}

fn assert_send<T: Send>(_: T) {}

#[test]
fn should_return_send_futures_from_every_async_split_batch_builder() {
    // The futures are created and dropped, never polled: only their types are checked.
    let (key, signer) = proposer_identity();
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let token_id = Identifier::from(TOKEN_ID);
    let contract_id = Identifier::from(CONTRACT_ID);
    let owner = Identifier::from(PROPOSER);
    let version = platform_version();
    let note = || token_spend();
    let bundle = || OrchardBundleParams {
        actions: vec![],
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
    };
    let info = GroupStateTransitionInfo {
        group_contract_position: 1,
        action_id: Identifier::from([1; 32]),
        action_is_proposer: false,
    };
    assert_send(build_split_token_shield_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        1,
        [0; 36],
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    let (spend, anchor) = note();
    assert_send(build_split_token_unshield_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![spend],
        owner,
        1,
        &address,
        &fvk,
        &ask,
        anchor,
        [0; 36],
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    let (spend, anchor) = note();
    assert_send(build_split_token_shielded_transfer_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![spend],
        &address,
        1,
        &address,
        &fvk,
        &ask,
        anchor,
        [0; 36],
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    assert_send(build_split_token_direct_purchase_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        1,
        1,
        [0; 36],
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    assert_send(build_split_token_claim_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        1,
        TokenDistributionType::PreProgrammed,
        None,
        [0; 36],
        None,
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    assert_send(build_split_token_mint_to_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        &address,
        1,
        [0; 36],
        None,
        None,
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    let (spend, anchor) = note();
    assert_send(build_split_token_burn_from_pool_transition(
        token_id,
        owner,
        contract_id,
        0,
        vec![spend],
        1,
        &address,
        &fvk,
        &ask,
        anchor,
        [0; 36],
        None,
        None,
        &key,
        1,
        0,
        &signer,
        &TestProver,
        version,
    ));
    let (spend, anchor) = note();
    assert_send(build_split_document_shielded_token_payment_transition(
        owner,
        paid_document_action(),
        TokenPaymentInfoV0::default(),
        vec![spend],
        1,
        &address,
        &fvk,
        &ask,
        anchor,
        [0; 36],
        SecurityLevel::HIGH,
        &key,
        0,
        &signer,
        &TestProver,
        version,
    ));
    assert_send(build_split_token_mint_to_pool_group_confirmation(
        token_id,
        owner,
        contract_id,
        0,
        1,
        bundle(),
        info,
        &key,
        1,
        0,
        &signer,
        version,
    ));
    assert_send(build_split_token_burn_from_pool_group_confirmation(
        token_id,
        owner,
        contract_id,
        0,
        1,
        bundle(),
        info,
        &key,
        1,
        0,
        &signer,
        version,
    ));
}

fn paid_document_action() -> DocumentTransition {
    DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
        base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            id: Identifier::from([0x76; 32]),
            identity_contract_nonce: 8,
            document_type_name: "note".to_string(),
            data_contract_id: Identifier::from([0x77; 32]),
            token_payment_info: None,
        }),
    }))
}

#[test]
fn should_refuse_a_bundle_with_too_many_actions_before_proving() {
    // Every bundle these builders make has at least two actions.
    let mut one_action = TEST_PLATFORM_V8;
    one_action.system_limits.max_shielded_transition_actions = 1;
    let (key, signer) = proposer_identity();
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let error = block_on(build_split_token_shield_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(PROPOSER),
        Identifier::from(CONTRACT_ID),
        0,
        &address,
        500,
        [1u8; 36],
        None,
        &key,
        1,
        0,
        &signer,
        &UnreachableProver,
        &one_action,
    ))
    .expect_err("a batch bundle above the action limit");
    assert!(error.to_string().contains("action count"), "{error}");
    let (spend, anchor) = spend(1_000_000_000_000);
    let error = build_split_shielded_transfer_transition(
        vec![spend],
        &address,
        500,
        &address,
        &fvk,
        &ask,
        anchor,
        &UnreachableProver,
        [1u8; 36],
        &one_action,
    )
    .expect_err("a standalone bundle above the action limit");
    assert!(error.to_string().contains("action count"), "{error}");
}

#[test]
fn should_refuse_a_token_batch_at_a_batch_version_without_token_transitions() {
    let (key, signer) = proposer_identity();
    let address = test_orchard_address();
    for batch_version in [0, 2] {
        let mut version = TEST_PLATFORM_V8;
        version
            .dpp
            .state_transition_serialization_versions
            .batch_state_transition
            .default_current_version = batch_version;
        let error = block_on(build_split_token_shield_transition(
            Identifier::from(TOKEN_ID),
            Identifier::from(PROPOSER),
            Identifier::from(CONTRACT_ID),
            0,
            &address,
            500,
            [1u8; 36],
            None,
            &key,
            1,
            0,
            &signer,
            &UnreachableProver,
            &version,
        ))
        .expect_err("a token batch must be version 1");
        assert!(
            matches!(
                error,
                ProtocolError::UnknownVersionMismatch { received, .. } if received == batch_version
            ),
            "{error}"
        );
        let error = block_on(build_split_token_mint_to_pool_group_confirmation(
            Identifier::from(TOKEN_ID),
            Identifier::from(CONFIRMER),
            Identifier::from(CONTRACT_ID),
            0,
            5,
            OrchardBundleParams {
                actions: vec![],
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
            },
            GroupStateTransitionInfo {
                group_contract_position: 1,
                action_id: Identifier::from([1; 32]),
                action_is_proposer: false,
            },
            &key,
            1,
            0,
            &signer,
            &version,
        ))
        .expect_err("a token batch must be version 1");
        assert!(
            matches!(error, ProtocolError::UnknownVersionMismatch { .. }),
            "{error}"
        );
    }
}

#[test]
fn should_refuse_a_document_payment_outside_the_accepted_token_cost() {
    let (key, signer) = proposer_identity();
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    for payment_info in [
        TokenPaymentInfoV0 {
            maximum_token_cost: Some(99),
            ..Default::default()
        },
        TokenPaymentInfoV0 {
            minimum_token_cost: Some(101),
            ..Default::default()
        },
    ] {
        let (spend, anchor) = token_spend();
        let error = block_on(build_split_document_shielded_token_payment_transition(
            Identifier::from(PROPOSER),
            paid_document_action(),
            payment_info,
            vec![spend],
            100,
            &address,
            &fvk,
            &ask,
            anchor,
            [1u8; 36],
            SecurityLevel::HIGH,
            &key,
            0,
            &signer,
            &UnreachableProver,
            platform_version(),
        ))
        .expect_err("the amount is outside the accepted cost");
        assert!(error.to_string().contains("token cost range"), "{error}");
    }
}

/// A signer that always fails.
#[derive(Debug)]
struct FailingSigner;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for FailingSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::ExternalSignerError("refused".to_string()))
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::ExternalSignerError("refused".to_string()))
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

#[test]
fn should_leave_the_transition_unchanged_when_split_signing_fails() {
    // A decoded split-form batch carries its key id and signature; signing it again with
    // another key fails at the signer or at the encoding and must change neither.
    let original = decode(&built_by_label("TokenShield").raw).transition;
    let (other_key, other_signer) = confirmer_identity();
    assert_ne!(original.signature_public_key_id(), Some(other_key.id()));

    let mut transition = original.clone();
    let error = block_on(transition.sign_external_split(
        &other_key,
        &FailingSigner,
        None::<GetDataContractSecurityLevelRequirementFn>,
        StateTransitionSigningOptions::default(),
        platform_version(),
    ))
    .expect_err("the signer fails");
    assert!(
        matches!(error, ProtocolError::ExternalSignerError(_)),
        "{error}"
    );
    assert_eq!(transition, original);

    let error = block_on(transition.sign_external_split(
        &other_key,
        &other_signer,
        None::<GetDataContractSecurityLevelRequirementFn>,
        StateTransitionSigningOptions::default(),
        PlatformVersion::latest(),
    ))
    .expect_err("no split form to encode");
    assert!(
        matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
        "{error}"
    );
    assert_eq!(transition, original);

    // On success both change together, and the signature is over the new signed part.
    block_on(transition.sign_external_split(
        &other_key,
        &other_signer,
        None::<GetDataContractSecurityLevelRequirementFn>,
        StateTransitionSigningOptions::default(),
        platform_version(),
    ))
    .expect("signs");
    assert_eq!(transition.signature_public_key_id(), Some(other_key.id()));
    let signed_part = split_signed_part(&transition, platform_version()).unwrap();
    assert!(identity_signature_verifies(
        &transition,
        &signed_part,
        &other_key
    ));
}
