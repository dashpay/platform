//! Real proved and signed split-form transitions of every kind whose only authorization is
//! its shielded bundles, decoded back and verified the way a node verifies them: the Orchard
//! bundle is rebuilt from the decoded fields and its proof and every RedPallas signature are
//! checked over the split sighash of its slot.

use super::split_form_batch_tests::batch_bundle;
use super::test_helpers::{test_orchard_address, test_spendable_note, TestProver};
use super::*;
use crate::address_funds::PlatformAddress;
use crate::fee::archive_fee::{archive_fee, ArchiveBytes};
use crate::fee::Credits;
use crate::identity::core_script::CoreScript;
use crate::serialization::PlatformSerializable;
use crate::serialization::Signable;
use crate::shielded::{
    compute_minimum_shielded_fee, compute_private_document_create_from_shielded_pool_fee,
    compute_private_document_create_targets_fee, compute_shielded_identity_top_up_fee,
    compute_shielded_unshield_fee, compute_shielded_withdrawal_fee,
    compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, max_shielded_actions_per_transition,
    shielded_transition_archive_fee,
};
use crate::shielded::{
    compute_platform_sighash, split_bundle_sighash, token_pool_fee_bundle_extra_sighash_data,
    token_pool_paid_fee_binding_extra_sighash_data,
    token_shielded_transfer_with_shielded_fee_extra_sighash_data, unshield_extra_sighash_data,
    TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE,
};
use crate::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use crate::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use crate::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use crate::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use crate::state_transition::split_form::StateTransitionForm;
use crate::state_transition::split_form::{
    split_bundle_sighashes, split_signed_part, DecodedStateTransition, RawStateTransition,
    SlotDeclaration, SplitStateTransition, SplitStateTransitionV0,
};
use crate::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use crate::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use crate::state_transition::unshield_transition::UnshieldTransition;
use crate::state_transition::StateTransition;
use crate::withdrawal::Pooling;
use grovedb_commitment_tree::{
    redpallas, Action, BatchValidator, ExtractedNoteCommitment, NoteBytesData, Nullifier, Proof,
    ProofSizeEnforcement, SpendingKey, TransmittedNoteCiphertext, ValueCommitment, VerifyingKey,
};
use nonempty::NonEmpty;
use platform_value::{BinaryData, Identifier};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_version::version::PlatformVersion;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// Orchard flags of a bundle whose spends are real.
pub(super) const SPENDS_AND_OUTPUTS: u8 = 0x03;
/// Orchard flags of a bundle that only adds notes.
pub(super) const OUTPUTS_ONLY: u8 = 0x02;

pub(super) fn platform_version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V8
}

pub(super) fn verifying_key() -> &'static VerifyingKey {
    static KEY: OnceLock<VerifyingKey> = OnceLock::new();
    KEY.get_or_init(VerifyingKey::build)
}

pub(super) fn keys() -> (FullViewingKey, SpendAuthorizingKey) {
    let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
    (FullViewingKey::from(&sk), SpendAuthorizingKey::from(&sk))
}

/// A funded note and the anchor its Merkle path proves it under.
pub(super) fn spend(value: u64) -> (SpendableNote, Anchor) {
    let spend = test_spendable_note(value);
    let anchor = spend
        .merkle_path
        .root(ExtractedNoteCommitment::from(spend.note.commitment()));
    (spend, anchor)
}

const TOKEN_ID: [u8; 32] = [0x71; 32];
const CONTRACT_ID: [u8; 32] = [0x72; 32];

/// One shielded bundle of a decoded transition, with the flags and the value balance the
/// verifier derives from the kind and the slot.
#[derive(Clone)]
pub(super) struct BundleFields {
    pub(super) actions: Vec<SerializedAction>,
    pub(super) flags: u8,
    pub(super) value_balance: i64,
    pub(super) anchor: [u8; 32],
    pub(super) proof: Vec<u8>,
    pub(super) binding_signature: [u8; 64],
}

fn bundle_fields(transition: &StateTransition) -> Vec<BundleFields> {
    let single = |actions: &Vec<SerializedAction>,
                  flags,
                  value_balance: u64,
                  anchor: &[u8; 32],
                  proof: &Vec<u8>,
                  binding_signature: &[u8; 64]| {
        vec![BundleFields {
            actions: actions.clone(),
            flags,
            value_balance: value_balance as i64,
            anchor: *anchor,
            proof: proof.clone(),
            binding_signature: *binding_signature,
        }]
    };
    macro_rules! token_and_fee {
        ($st:expr, $token_flags:expr, $token_value_balance:expr) => {
            vec![
                BundleFields {
                    actions: $st.token_actions.clone(),
                    flags: $token_flags,
                    value_balance: $token_value_balance,
                    anchor: $st.token_anchor,
                    proof: $st.token_proof.clone(),
                    binding_signature: $st.token_binding_signature,
                },
                BundleFields {
                    actions: $st.fee_actions.clone(),
                    flags: SPENDS_AND_OUTPUTS,
                    value_balance: $st.credit_amount as i64,
                    anchor: $st.fee_anchor,
                    proof: $st.fee_proof.clone(),
                    binding_signature: $st.fee_binding_signature,
                },
            ]
        };
    }
    match transition {
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.value_balance,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::Unshield(UnshieldTransition::V0(st)) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.unshielding_amount,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(st)) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.unshielding_amount,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::IdentityTopUpFromShieldedPool(
            IdentityTopUpFromShieldedPoolTransition::V0(st),
        ) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.top_up_amount,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(st),
        ) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.value_balance,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(st),
        ) => single(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.value_balance,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::TokenShieldedTransferWithShieldedFee(
            TokenShieldedTransferWithShieldedFeeTransition::V0(st),
        ) => token_and_fee!(st, SPENDS_AND_OUTPUTS, 0),
        StateTransition::TokenUnshieldWithShieldedFee(
            TokenUnshieldWithShieldedFeeTransition::V0(st),
        ) => token_and_fee!(st, SPENDS_AND_OUTPUTS, st.amount as i64),
        StateTransition::TokenPurchaseFromShieldedPool(
            TokenPurchaseFromShieldedPoolTransition::V0(st),
        ) => token_and_fee!(st, OUTPUTS_ONLY, -(st.token_count as i64)),
        other => panic!("not a bundle-only shielded kind: {other:?}"),
    }
}

/// The Orchard bundle of decoded fields, rebuilt as a node rebuilds it.
pub(super) fn reconstruct(fields: &BundleFields) -> Bundle<Authorized, i64, DashMemo> {
    let actions = fields
        .actions
        .iter()
        .map(|action| {
            let note = &action.encrypted_note;
            Action::from_parts(
                Option::from(Nullifier::from_bytes(&action.nullifier)).expect("nullifier"),
                redpallas::VerificationKey::try_from(action.rk).expect("rk"),
                Option::from(ExtractedNoteCommitment::from_bytes(&action.cmx)).expect("cmx"),
                TransmittedNoteCiphertext::<DashMemo>::from_parts(
                    note[..32].try_into().expect("epk"),
                    NoteBytesData(note[32..136].try_into().expect("enc_ciphertext")),
                    note[136..].try_into().expect("out_ciphertext"),
                ),
                Option::from(ValueCommitment::from_bytes(&action.cv_net)).expect("cv_net"),
                redpallas::Signature::from(action.spend_auth_sig),
            )
            .expect("action")
        })
        .collect();
    Bundle::try_from_parts(
        NonEmpty::from_vec(actions).expect("actions"),
        OrchardFlags::from_byte(fields.flags).expect("flags"),
        fields.value_balance,
        Option::from(Anchor::from_bytes(fields.anchor)).expect("anchor"),
        Authorized::from_parts(
            Proof::new(fields.proof.clone()),
            redpallas::Signature::from(fields.binding_signature),
        ),
        ProofSizeEnforcement::Strict,
    )
    .expect("bundle")
}

/// Which parts of a bundle verify over `sighash`: each spend authorization signature, the
/// binding signature, and the batch check a node runs (proof and every signature together).
pub(super) struct Verdict {
    pub(super) spend_signatures: Vec<bool>,
    pub(super) binding_signature: bool,
    pub(super) batch: bool,
}

impl Verdict {
    fn all_signatures_fail(&self) -> bool {
        !self.binding_signature && self.spend_signatures.iter().all(|ok| !ok) && !self.batch
    }
}

pub(super) fn signatures_over(
    bundle: &Bundle<Authorized, i64, DashMemo>,
    sighash: &[u8; 32],
) -> Verdict {
    let spend_signatures = bundle
        .actions()
        .iter()
        .map(|action| action.rk().verify(sighash, action.authorization()).is_ok())
        .collect();
    let binding_signature = bundle
        .binding_validating_key()
        .verify(sighash, bundle.authorization().binding_signature())
        .is_ok();
    let mut batch = BatchValidator::new();
    batch.add_bundle(bundle, *sighash);
    Verdict {
        spend_signatures,
        binding_signature,
        batch: batch.validate(verifying_key(), OsRng),
    }
}

pub(super) fn assert_verifies(
    bundle: &Bundle<Authorized, i64, DashMemo>,
    sighash: &[u8; 32],
    label: &str,
) {
    bundle
        .verify_proof(verifying_key())
        .unwrap_or_else(|e| panic!("{label}: Halo 2 proof: {e:?}"));
    let verdict = signatures_over(bundle, sighash);
    assert!(
        verdict.spend_signatures.iter().all(|ok| *ok),
        "{label}: spend authorization signatures {:?}",
        verdict.spend_signatures
    );
    assert!(verdict.binding_signature, "{label}: binding signature");
    assert!(verdict.batch, "{label}: batch validation");
}

pub(super) fn assert_signatures_fail(
    bundle: &Bundle<Authorized, i64, DashMemo>,
    sighash: &[u8; 32],
    label: &str,
) {
    let verdict = signatures_over(bundle, sighash);
    assert!(
        verdict.all_signatures_fail(),
        "{label}: spend {:?}, binding {}, batch {}",
        verdict.spend_signatures,
        verdict.binding_signature,
        verdict.batch
    );
}

pub(super) fn decode(raw: &RawStateTransition) -> SplitStateTransitionV0 {
    match raw
        .decode(None, platform_version())
        .expect("the pair decodes")
    {
        DecodedStateTransition::Split(SplitStateTransition::V0(decoded)) => decoded,
        DecodedStateTransition::Legacy(_) => panic!("expected the split form"),
    }
}

struct Built {
    label: &'static str,
    kind: u8,
    raw: RawStateTransition,
    fee: Credits,
}

/// Reuse the fixture path for sizing, as in the legacy action-limit tests.
/// These bundles test the builder only and are never submitted to consensus.
pub(super) fn input_notes(value: u64, count: usize) -> (Vec<SpendableNote>, Anchor) {
    let (_, anchor) = spend(value);
    (
        (0..count).map(|_| test_spendable_note(value)).collect(),
        anchor,
    )
}

// Beside a full fee bundle, six token actions fit the pair size limit.
const MAX_TOKEN_ACTIONS_WITH_FULL_FEE_BUNDLE: usize = 6;

fn build_all(version: &PlatformVersion, count: usize) -> Vec<Built> {
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let note_value = 1_000_000_000_000;
    let mut built = Vec::new();

    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_shielded_transfer_transition(
        note,
        &address,
        5_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [1u8; 36],
        version,
    )
    .expect("shielded transfer");
    built.push(Built {
        label: "ShieldedTransfer",
        kind: 16,
        raw,
        fee,
    });

    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_unshield_transition(
        note,
        PlatformAddress::P2pkh([3u8; 20]),
        7_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [2u8; 36],
        version,
    )
    .expect("unshield");
    built.push(Built {
        label: "Unshield",
        kind: 17,
        raw,
        fee,
    });

    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_shielded_withdrawal_transition(
        note,
        200_000_000,
        CoreScript::new_p2pkh([4u8; 20]),
        1,
        Pooling::Never,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [3u8; 36],
        version,
    )
    .expect("shielded withdrawal");
    built.push(Built {
        label: "ShieldedWithdrawal",
        kind: 19,
        raw,
        fee,
    });

    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_identity_top_up_from_shielded_pool_transition(
        note,
        Identifier::from([5u8; 32]),
        9_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [4u8; 36],
        version,
    )
    .expect("identity top up");
    built.push(Built {
        label: "IdentityTopUpFromShieldedPool",
        kind: 22,
        raw,
        fee,
    });

    let (token_note, token_anchor) =
        input_notes(1_000, count.min(MAX_TOKEN_ACTIONS_WITH_FULL_FEE_BUNDLE));
    let (fee_note, fee_anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_token_shielded_transfer_with_shielded_fee_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(CONTRACT_ID),
        0,
        TokenPoolSpender {
            spends: token_note,
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: token_anchor,
        },
        &address,
        400,
        [5u8; 36],
        ShieldedFeePayer {
            spends: fee_note,
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: fee_anchor,
        },
        &TestProver,
        version,
    )
    .expect("token shielded transfer");
    built.push(Built {
        label: "TokenShieldedTransferWithShieldedFee",
        kind: 26,
        raw,
        fee,
    });

    let (token_note, token_anchor) =
        input_notes(1_000, count.min(MAX_TOKEN_ACTIONS_WITH_FULL_FEE_BUNDLE));
    let (fee_note, fee_anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_token_unshield_with_shielded_fee_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(CONTRACT_ID),
        0,
        TokenPoolSpender {
            spends: token_note,
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: token_anchor,
        },
        Identifier::from([6u8; 32]),
        300,
        [6u8; 36],
        ShieldedFeePayer {
            spends: fee_note,
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: fee_anchor,
        },
        &TestProver,
        version,
    )
    .expect("token unshield");
    built.push(Built {
        label: "TokenUnshieldWithShieldedFee",
        kind: 27,
        raw,
        fee,
    });

    let (fee_note, fee_anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_token_purchase_from_shielded_pool_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(CONTRACT_ID),
        0,
        &address,
        &fvk,
        25,
        3_000_000,
        [7u8; 36],
        ShieldedFeePayer {
            spends: fee_note,
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: fee_anchor,
        },
        &TestProver,
        version,
    )
    .expect("token purchase");
    built.push(Built {
        label: "TokenPurchaseFromShieldedPool",
        kind: 28,
        raw,
        fee,
    });

    let entries = vec![
        BinaryData::new(vec![8u8; 585]),
        BinaryData::new(vec![9u8; 585]),
    ];
    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_private_document_create_from_shielded_pool_transition(
        note,
        Identifier::from(CONTRACT_ID),
        "privateContactRequest".to_string(),
        entries.clone(),
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        version,
    )
    .expect("private document create");
    built.push(Built {
        label: "PrivateDocumentCreateFromShieldedPool V0",
        kind: 29,
        raw,
        fee,
    });

    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_private_document_create_from_shielded_pool_transition_in_bucket(
        note,
        Identifier::from(CONTRACT_ID),
        "privateContactRequest".to_string(),
        3,
        entries,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        version,
    )
    .expect("private document create in a bucket");
    built.push(Built {
        label: "PrivateDocumentCreateFromShieldedPool V1",
        kind: 29,
        raw,
        fee,
    });

    // Two stores under one bundle, of two contracts and two entry sizes
    let (note, anchor) = input_notes(note_value, count);
    let (raw, fee) = build_split_private_document_create_from_shielded_pool_transition_for_targets(
        note,
        two_targets(),
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        version,
    )
    .expect("private document create for two targets");
    built.push(Built {
        label: "PrivateDocumentCreateFromShieldedPool V1, two targets",
        kind: 29,
        raw,
        fee,
    });
    built
}

/// A key exchange and the first contact request under it: two targets of two contracts whose
/// entries differ in size.
fn two_targets() -> Vec<PrivateDocumentEntriesTarget> {
    vec![
        PrivateDocumentEntriesTarget {
            data_contract_id: Identifier::from(CONTRACT_ID),
            document_type_name: "keyExchange".to_string(),
            bucket: 201,
            entries: vec![BinaryData::new(vec![6u8; 1371])],
        },
        PrivateDocumentEntriesTarget {
            data_contract_id: Identifier::from([0x5A; 32]),
            document_type_name: "privateContactRequestV2".to_string(),
            bucket: 77,
            entries: vec![BinaryData::new(vec![7u8; 784])],
        },
    ]
}

/// Every split-form transition, built once and shared by the tests of this module.
fn built() -> &'static [Built] {
    static BUILT: OnceLock<Vec<Built>> = OnceLock::new();
    BUILT.get_or_init(|| build_all(platform_version(), 1))
}

#[test]
fn should_verify_every_shielded_wire_vector() {
    #[derive(serde::Deserialize)]
    struct Vector {
        name: String,
        transaction: String,
        witness: String,
    }
    let vectors: Vec<Vector> = serde_json::from_str(include_str!(
        "../../state_transition/split_form/vectors.json"
    ))
    .unwrap();
    let mut verified = 0;
    for vector in vectors {
        let decoded = decode(&RawStateTransition {
            transaction: hex::decode(vector.transaction).unwrap(),
            witness: Some(hex::decode(vector.witness).unwrap()),
        });
        let hashes = decoded.bundle_sighashes().unwrap();
        if hashes.is_empty() {
            continue;
        }
        let fields = match &decoded.transition {
            StateTransition::Batch(_) => vec![batch_bundle(&decoded.transition)],
            other => bundle_fields(other),
        };
        assert_eq!(fields.len(), hashes.len());
        for (bundle, hash) in fields.iter().zip(hashes) {
            assert_verifies(&reconstruct(bundle), &hash, &vector.name);
            verified += 1;
        }
    }
    assert_eq!(verified, 4);
}

#[test]
fn should_build_every_bundle_only_kind_in_the_split_form_and_verify_over_the_split_sighash() {
    let mut labels = Vec::new();
    for built in built() {
        let label = built.label;
        labels.push(label);
        let decoded = decode(&built.raw);
        assert!(decoded.witness_present, "{label}");
        let transition = &decoded.transition;
        assert_eq!(
            transition.signable_bytes().unwrap()[0],
            built.kind,
            "{label}"
        );

        // The pair round-trips: splitting the joined transition again gives the same bytes.
        assert_eq!(
            RawStateTransition::split(transition, None, platform_version()).unwrap(),
            built.raw,
            "{label}"
        );
        // The signed part is the transaction without the witness hash.
        let mut expected_signed_part = built.raw.transaction[..2].to_vec();
        expected_signed_part.extend_from_slice(&built.raw.transaction[34..]);
        assert_eq!(decoded.signed_part, expected_signed_part, "{label}");
        assert_eq!(
            split_signed_part(transition, platform_version()).unwrap(),
            decoded.signed_part,
            "{label}"
        );

        // A pruned transaction carries the same signed part, so the same sighashes.
        let pruned = decode(&RawStateTransition {
            transaction: built.raw.transaction.clone(),
            witness: None,
        });
        assert!(!pruned.witness_present, "{label}");
        assert_eq!(pruned.signed_part, decoded.signed_part, "{label}");
        assert_eq!(pruned.slots, decoded.slots, "{label}");

        let fields = bundle_fields(transition);
        let sighashes = decoded.bundle_sighashes().unwrap();
        assert_eq!(sighashes.len(), fields.len(), "{label}");
        assert_eq!(pruned.bundle_sighashes().unwrap(), sighashes, "{label}");
        assert_eq!(
            split_bundle_sighashes(transition, platform_version()).unwrap(),
            sighashes,
            "{label}"
        );
        let signed_part_hash = Sha256::digest(&decoded.signed_part);
        for (bundle_index, (fields, sighash)) in fields.iter().zip(&sighashes).enumerate() {
            let label = format!("{label}, bundle {bundle_index}");
            // The digest spelled out, independently of the implementation.
            let mut preimage = b"DashPlatformSplitSighashV0".to_vec();
            preimage.push(bundle_index as u8);
            preimage.extend_from_slice(&signed_part_hash);
            assert_eq!(
                *sighash,
                <[u8; 32]>::from(Sha256::digest(&preimage)),
                "{label}"
            );
            assert_eq!(
                *sighash,
                split_bundle_sighash(&decoded.signed_part, bundle_index as u8),
                "{label}"
            );
            // The declaration holds the hash of exactly this proof.
            assert!(decoded.slots.contains(&SlotDeclaration::ShieldedBundle {
                bundle_index,
                proof_hash: Sha256::digest(&fields.proof).into(),
            }));
            assert_eq!(
                fields.proof.len(),
                2720 + 2272 * fields.actions.len(),
                "{label}"
            );
            let bundle = reconstruct(fields);
            assert_verifies(&bundle, sighash, &label);
        }
        assert!(built.fee > 0, "{label}");
    }
    assert_eq!(
        labels,
        [
            "ShieldedTransfer",
            "Unshield",
            "ShieldedWithdrawal",
            "IdentityTopUpFromShieldedPool",
            "TokenShieldedTransferWithShieldedFee",
            "TokenUnshieldWithShieldedFee",
            "TokenPurchaseFromShieldedPool",
            "PrivateDocumentCreateFromShieldedPool V0",
            "PrivateDocumentCreateFromShieldedPool V1",
            "PrivateDocumentCreateFromShieldedPool V1, two targets",
        ]
    );
}

#[test]
fn should_carry_the_fee_and_value_balance_each_kind_states() {
    for built in built() {
        assert_amounts(built);
    }
}

/// The split form of a transition appending to two stores carries both targets, each with
/// its own entries of its own size, through the transaction and its witness and back, and pays
/// one bundle and the two entries, with the archive charge of its bytes.
#[test]
fn should_carry_every_target_through_the_split_form() {
    let two = built()
        .iter()
        .find(|built| built.label == "PrivateDocumentCreateFromShieldedPool V1, two targets")
        .expect("the two target build");
    let decoded = decode(&two.raw);
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V1(v1),
    ) = &decoded.transition
    else {
        panic!("expected a private document create of version 1");
    };
    assert_eq!(v1.targets, two_targets());
    assert_eq!(v1.value_balance, two.fee);
    let flat = compute_private_document_create_targets_fee(
        v1.actions.len(),
        &[(1, 1371), (1, 784)],
        platform_version(),
    )
    .expect("flat fee");
    assert!(
        two.fee > flat,
        "{} is the flat fee {flat} and the archive charge",
        two.fee
    );
}

fn assert_amounts(built: &Built) {
    let decoded = decode(&built.raw);
    let fields = bundle_fields(&decoded.transition);
    match &decoded.transition {
        StateTransition::ShieldedTransfer(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
            assert_eq!(fields[0].value_balance as u64, built.fee, "{}", built.label)
        }
        StateTransition::Unshield(_) => {
            assert_eq!(fields[0].value_balance as u64, 7_000_000 + built.fee)
        }
        StateTransition::ShieldedWithdrawal(_) => {
            assert_eq!(fields[0].value_balance as u64, 200_000_000 + built.fee)
        }
        StateTransition::IdentityTopUpFromShieldedPool(_) => {
            assert_eq!(fields[0].value_balance as u64, 9_000_000 + built.fee)
        }
        StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_) => {
            assert_eq!(fields[1].value_balance as u64, built.fee, "{}", built.label)
        }
        StateTransition::TokenPurchaseFromShieldedPool(_) => {
            assert_eq!(fields[0].value_balance, -25);
            assert_eq!(fields[1].value_balance as u64, 3_000_000 + built.fee)
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn should_reject_a_whole_note_outside_the_core_range_before_proving() {
    use super::pricing::SpendAmount;
    let pv = PlatformVersion::latest();
    let (fvk, ask) = keys();
    for gross in [200_000_000, pv.system_limits.max_withdrawal_amount * 2] {
        let (note, anchor) = spend(gross);
        let error = build_shielded_withdrawal_transition(
            vec![note],
            SpendAmount::Gross(gross),
            CoreScript::new_p2pkh([8; 20]),
            1,
            Pooling::Never,
            &test_orchard_address(),
            &fvk,
            &ask,
            anchor,
            &TestProver,
            [0; 36],
            pv,
        )
        .unwrap_err();
        assert!(matches!(error, ProtocolError::ShieldedBuildError(_)));
    }
}

#[test]
fn should_price_archive_for_each_split_shielded_bundle_before_proving() {
    let pv = &TEST_PLATFORM_V8;
    let mut without_archive = TEST_PLATFORM_V8;
    without_archive.dpp.methods.archive_fee = None;
    for (open, closed) in built().iter().zip(build_all(&without_archive, 1)) {
        assert_amounts(open);
        let archive = assert_archive_lengths(&open.raw, pv);
        assert_eq!(open.fee, closed.fee + archive, "{}", open.label);
    }
}

#[test]
fn should_price_the_largest_split_shielded_bundles() {
    let pv = &TEST_PLATFORM_V8;
    let n = max_shielded_actions_per_transition(pv) as usize;
    for built in build_all(pv, n) {
        assert_amounts(&built);
        let archive = assert_archive_lengths(&built.raw, pv);
        let flat = match built.kind {
            16 => compute_minimum_shielded_fee(n, pv),
            17 => compute_shielded_unshield_fee(n, pv),
            19 => compute_shielded_withdrawal_fee(n, pv),
            22 => compute_shielded_identity_top_up_fee(n, pv),
            26 => compute_token_shielded_transfer_with_shielded_fee_fee(
                MAX_TOKEN_ACTIONS_WITH_FULL_FEE_BUNDLE,
                n,
                pv,
            ),
            27 => compute_token_unshield_with_shielded_fee_fee(
                MAX_TOKEN_ACTIONS_WITH_FULL_FEE_BUNDLE,
                n,
                pv,
            ),
            28 => compute_token_purchase_from_shielded_pool_fee(2, n, pv),
            // One bundle and each store's entries at their own size: two entries of 585 bytes
            // for the builds of one store, which is what version 0's formula gives them
            29 => {
                let sizes = private_document_fee_inputs(&built.raw);
                if sizes == [(2, 585)] {
                    assert_eq!(
                        compute_private_document_create_targets_fee(n, &sizes, pv).unwrap(),
                        compute_private_document_create_from_shielded_pool_fee(n, 2, 585, pv)
                            .unwrap(),
                        "{}",
                        built.label
                    );
                }
                compute_private_document_create_targets_fee(n, &sizes, pv)
            }
            _ => panic!(),
        }
        .unwrap();
        assert_eq!(built.fee, flat + archive, "{}", built.label);
    }
}

/// For each store a private document create appends to, how many entries and of what size.
fn private_document_fee_inputs(raw: &RawStateTransition) -> Vec<(usize, u32)> {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = decode(raw).transition
    else {
        panic!("expected a private document create");
    };
    transition
        .targets()
        .iter()
        .map(|target| (target.entries.len(), target.entries[0].len() as u32))
        .collect()
}

pub(super) fn assert_archive_lengths(raw: &RawStateTransition, pv: &PlatformVersion) -> Credits {
    let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
        raw.decode(None, pv).unwrap()
    else {
        panic!("expected split")
    };
    let bytes = ArchiveBytes {
        tx_bytes: raw.transaction.len() as u64,
        declared_witness_bytes: split
            .declared_witness_bytes(pv)
            .unwrap()
            .total(None)
            .unwrap(),
    };
    assert_eq!(
        bytes.declared_witness_bytes,
        raw.witness.as_ref().unwrap().len() as u64
    );
    let charged = archive_fee(bytes, pv).unwrap();
    assert_eq!(
        charged,
        shielded_transition_archive_fee(&split.transition, StateTransitionForm::Split, pv).unwrap()
    );
    let legacy = split.transition.serialize_to_bytes().unwrap();
    assert_eq!(
        shielded_transition_archive_fee(&split.transition, StateTransitionForm::Legacy, pv)
            .unwrap(),
        legacy.len() as u64 * 6750
    );
    assert!(charged < legacy.len() as u64 * 6750);
    charged
}

#[test]
fn should_refuse_a_swapped_bundle_index() {
    let mut two_bundle_kinds = 0;
    for built in built() {
        let decoded = decode(&built.raw);
        let fields = bundle_fields(&decoded.transition);
        let sighashes = decoded.bundle_sighashes().unwrap();
        for (bundle_index, fields) in fields.iter().enumerate() {
            let bundle = reconstruct(fields);
            let other_index = 1 - bundle_index as u8;
            let other = split_bundle_sighash(&decoded.signed_part, other_index);
            assert_ne!(other, sighashes[bundle_index]);
            assert_signatures_fail(
                &bundle,
                &other,
                &format!("{}, bundle {bundle_index} as {other_index}", built.label),
            );
        }
        if fields.len() == 2 {
            two_bundle_kinds += 1;
            // Each bundle under the other's sighash: the token bundle in the fee slot and the
            // fee bundle in the token slot.
            assert_signatures_fail(&reconstruct(&fields[0]), &sighashes[1], built.label);
            assert_signatures_fail(&reconstruct(&fields[1]), &sighashes[0], built.label);
        }
    }
    assert_eq!(two_bundle_kinds, 3);
}

/// Positions of the signed part whose change is checked against every signature: the envelope
/// and version bytes, the first and last content bytes, a sample of the content in between, and
/// every byte of every proof hash declaration.
pub(super) fn checked_positions(signed_part: &[u8], declarations: usize) -> Vec<usize> {
    let declarations_start = signed_part.len() - declarations * 33;
    let mut positions: Vec<usize> = vec![0, 1, 2, 3, declarations_start - 1];
    positions.extend((4..declarations_start - 1).step_by(61));
    positions.extend(declarations_start..signed_part.len());
    positions
}

#[test]
fn should_invalidate_every_bundle_signature_when_any_signed_byte_changes() {
    for built in built() {
        let decoded = decode(&built.raw);
        let fields = bundle_fields(&decoded.transition);
        let bundles: Vec<_> = fields.iter().map(reconstruct).collect();
        let signed_part = &decoded.signed_part;
        // Every position changes every sighash; sampled positions are checked against every
        // signature of every bundle.
        let sighashes = decoded.bundle_sighashes().unwrap();
        for position in 0..signed_part.len() {
            let mut changed = signed_part.clone();
            changed[position] ^= 0x01;
            for (bundle_index, sighash) in sighashes.iter().enumerate() {
                assert_ne!(
                    split_bundle_sighash(&changed, bundle_index as u8),
                    *sighash,
                    "{} at {position}",
                    built.label
                );
            }
        }
        for position in checked_positions(signed_part, bundles.len()) {
            let mut changed = signed_part.clone();
            changed[position] ^= 0x01;
            for (bundle_index, bundle) in bundles.iter().enumerate() {
                assert_signatures_fail(
                    bundle,
                    &split_bundle_sighash(&changed, bundle_index as u8),
                    &format!("{} at {position}, bundle {bundle_index}", built.label),
                );
            }
        }
    }
}

#[test]
fn should_refuse_a_changed_proof_or_declared_proof_hash_when_decoding() {
    for built in built() {
        let end = built.raw.transaction.len();
        // A changed declared hash no longer matches the proof in the witness.
        let mut declared = built.raw.clone();
        declared.transaction[end - 1] ^= 0x01;
        assert!(declared.decode(None, platform_version()).is_err());
        // A changed proof byte, with the witness hash updated, no longer matches its
        // declaration.
        let mut proof = built.raw.clone();
        let witness = proof.witness.as_mut().unwrap();
        witness[100] ^= 0x01;
        let witness_hash: [u8; 32] = Sha256::digest(&*witness).into();
        proof.transaction[2..34].copy_from_slice(&witness_hash);
        let error = proof.decode(None, platform_version()).unwrap_err();
        assert!(
            error.to_string().contains("proof hash mismatch"),
            "{}: {error}",
            built.label
        );
    }
}

#[test]
fn should_not_verify_a_split_form_bundle_under_another_kind() {
    // The unshield bundle, moved into a shielded transfer with the same actions, anchor, proof
    // and value balance, is a bundle for another signed part.
    let unshield = built().iter().find(|b| b.kind == 17).unwrap();
    let decoded = decode(&unshield.raw);
    let fields = bundle_fields(&decoded.transition).remove(0);
    let transfer: StateTransition = ShieldedTransferTransition::V0(ShieldedTransferTransitionV0 {
        actions: fields.actions.clone(),
        value_balance: fields.value_balance as u64,
        anchor: fields.anchor,
        proof: fields.proof.clone(),
        binding_signature: fields.binding_signature,
    })
    .into();
    let bundle = reconstruct(&fields);
    assert_verifies(&bundle, &decoded.bundle_sighashes().unwrap()[0], "unshield");
    let transfer_sighash = split_bundle_sighashes(&transfer, platform_version()).unwrap()[0];
    assert_signatures_fail(&bundle, &transfer_sighash, "unshield bundle as a transfer");
    // And the reverse: the transfer's bundle under an unshield with the same fields.
    let transfer_built = built().iter().find(|b| b.kind == 16).unwrap();
    let transfer_decoded = decode(&transfer_built.raw);
    let transfer_fields = bundle_fields(&transfer_decoded.transition).remove(0);
    let StateTransition::Unshield(UnshieldTransition::V0(mut as_unshield)) =
        decoded.transition.clone()
    else {
        panic!("expected an unshield")
    };
    as_unshield.actions = transfer_fields.actions.clone();
    as_unshield.unshielding_amount = transfer_fields.value_balance as u64;
    as_unshield.anchor = transfer_fields.anchor;
    as_unshield.proof = transfer_fields.proof.clone();
    as_unshield.binding_signature = transfer_fields.binding_signature;
    let as_unshield: StateTransition = UnshieldTransition::V0(as_unshield).into();
    assert_signatures_fail(
        &reconstruct(&transfer_fields),
        &split_bundle_sighashes(&as_unshield, platform_version()).unwrap()[0],
        "transfer bundle as an unshield",
    );
}

#[test]
fn should_not_verify_a_split_form_bundle_under_the_legacy_sighash() {
    for built in built().iter().filter(|b| matches!(b.kind, 16 | 17)) {
        let decoded = decode(&built.raw);
        let fields = bundle_fields(&decoded.transition).remove(0);
        let bundle = reconstruct(&fields);
        let commitment: [u8; 32] = bundle.commitment().into();
        let extra = match &decoded.transition {
            StateTransition::Unshield(UnshieldTransition::V0(st)) => unshield_extra_sighash_data(
                &st.output_address.to_bytes(),
                st.unshielding_amount,
                platform_version(),
            )
            .unwrap(),
            _ => vec![],
        };
        assert_signatures_fail(
            &bundle,
            &compute_platform_sighash(&commitment, &extra),
            built.label,
        );
    }
}

#[test]
fn should_keep_the_legacy_builders_signing_the_legacy_sighash() {
    let version = PlatformVersion::latest();
    let (fvk, ask) = keys();
    let address = test_orchard_address();

    // A shielded transfer: no extra data.
    let (note, anchor) = spend(1_000_000_000_000);
    let (transfer, _) = build_shielded_transfer_transition(
        vec![note],
        &address,
        5_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [1u8; 36],
        version,
    )
    .unwrap();
    let fields = bundle_fields(&transfer).remove(0);
    let bundle = reconstruct(&fields);
    let legacy = compute_platform_sighash(&bundle.commitment().into(), &[]);
    assert_verifies(&bundle, &legacy, "legacy shielded transfer");
    // The same transition in the split form signs another digest, so the legacy signatures do
    // not verify there.
    let split = RawStateTransition::split(&transfer, None, platform_version()).unwrap();
    let split_sighash = decode(&split).bundle_sighashes().unwrap()[0];
    assert_signatures_fail(&bundle, &split_sighash, "legacy transfer in the split form");

    // An unshield: the output address and the amount in the extra data.
    let (note, anchor) = spend(1_000_000_000_000);
    let output_address = PlatformAddress::P2pkh([3u8; 20]);
    let (unshield, _) = build_unshield_transition(
        vec![note],
        output_address,
        7_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        [2u8; 36],
        version,
    )
    .unwrap();
    let fields = bundle_fields(&unshield).remove(0);
    let bundle = reconstruct(&fields);
    let extra = unshield_extra_sighash_data(
        &output_address.to_bytes(),
        fields.value_balance as u64,
        version,
    )
    .unwrap();
    let legacy = compute_platform_sighash(&bundle.commitment().into(), &extra);
    assert_verifies(&bundle, &legacy, "legacy unshield");
    let split = RawStateTransition::split(&unshield, None, platform_version()).unwrap();
    assert_signatures_fail(
        &bundle,
        &decode(&split).bundle_sighashes().unwrap()[0],
        "legacy unshield in the split form",
    );

    // A token shielded transfer: the token bundle binds the fee bundle's commitment and the fee
    // bundle binds the token bundle's signed actions.
    let (token_note, token_anchor) = spend(1_000);
    let (fee_note, fee_anchor) = spend(1_000_000_000_000);
    let (token_transfer, _) = build_token_shielded_transfer_with_shielded_fee_transition(
        Identifier::from(TOKEN_ID),
        Identifier::from(CONTRACT_ID),
        0,
        TokenPoolSpender {
            spends: vec![token_note],
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: token_anchor,
        },
        &address,
        400,
        [5u8; 36],
        ShieldedFeePayer {
            spends: vec![fee_note],
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor: fee_anchor,
        },
        &TestProver,
        version,
    )
    .unwrap();
    let fields = bundle_fields(&token_transfer);
    let token_bundle = reconstruct(&fields[0]);
    let fee_bundle = reconstruct(&fields[1]);
    let fee_commitment: [u8; 32] = fee_bundle.commitment().into();
    let token_extra = token_pool_paid_fee_binding_extra_sighash_data(
        token_shielded_transfer_with_shielded_fee_extra_sighash_data(&TOKEN_ID, version).unwrap(),
        &fee_commitment,
        version,
    )
    .unwrap();
    let fee_extra = token_pool_fee_bundle_extra_sighash_data(
        TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE,
        &TOKEN_ID,
        &fields[0].actions,
        version,
    )
    .unwrap();
    assert_verifies(
        &token_bundle,
        &compute_platform_sighash(&token_bundle.commitment().into(), &token_extra),
        "legacy token bundle",
    );
    assert_verifies(
        &fee_bundle,
        &compute_platform_sighash(&fee_commitment, &fee_extra),
        "legacy fee bundle",
    );
    let split = RawStateTransition::split(&token_transfer, None, platform_version()).unwrap();
    let split_sighashes = decode(&split).bundle_sighashes().unwrap();
    assert_signatures_fail(
        &token_bundle,
        &split_sighashes[0],
        "legacy token bundle split",
    );
    assert_signatures_fail(&fee_bundle, &split_sighashes[1], "legacy fee bundle split");
}

#[test]
fn should_refuse_to_build_the_split_form_where_the_protocol_has_none() {
    // Protocol version 16 accepts only the legacy form, so the build stops before proving.
    struct UnreachableProver;
    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("the build must stop before proving")
        }
    }
    let (fvk, ask) = keys();
    let address = test_orchard_address();
    let (note, anchor) = spend(1_000_000_000_000);
    let error = build_split_shielded_transfer_transition(
        vec![note],
        &address,
        5_000_000,
        &address,
        &fvk,
        &ask,
        anchor,
        &UnreachableProver,
        [1u8; 36],
        PlatformVersion::get(15).unwrap(),
    )
    .expect_err("no split form at protocol version 15");
    assert!(
        matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
        "{error}"
    );
}
