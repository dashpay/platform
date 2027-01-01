//! Real proved and signed split-form transitions of every kind whose shielded bundle shares the
//! signed part with another authorization slot: `Shield` with its address inputs,
//! `ShieldFromAssetLock` with its asset lock key, `IdentityCreateFromShieldedPool` with the
//! proofs of possession of its keys, and `ShieldFromIdentity` with its identity key. Each pair
//! is decoded with and without its witness and verified the way a node verifies it: every
//! ordinary slot over the signed part, and the Orchard bundle, rebuilt from the decoded fields,
//! through its proof and every RedPallas signature over the split sighash of its slot.

use super::split_form_tests::{assert_archive_lengths, input_notes};
use super::split_form_tests::{
    assert_signatures_fail, assert_verifies, decode, keys, platform_version, reconstruct, spend,
    BundleFields, OUTPUTS_ONLY, SPENDS_AND_OUTPUTS,
};
use super::test_helpers::{test_orchard_address, TestProver};
use super::*;
use crate::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness,
    P2pqkhWitnessForm, P2pqshKeyWitness, PlatformAddress,
};
use crate::bls::native_bls::NativeBlsModule;
use crate::fee::Credits;
use crate::identity::accessors::IdentityGettersV0;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::signer::Signer;
use crate::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use crate::prelude::{AddressNonce, AssetLockProof};
use crate::serialization::PlatformMessageSignable;
use crate::shielded::split_bundle_sighash;
use crate::shielded::{compute_shielded_identity_create_fee, max_shielded_actions_per_transition};
use crate::state_transition::identity_create_from_shielded_pool_transition::{
    derive_identity_id_from_actions, IdentityCreateFromShieldedPoolTransition,
};
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use crate::state_transition::shield_transition::ShieldTransition;
use crate::state_transition::split_form::sign::AddressInput;
use crate::state_transition::split_form::{
    split_signed_part, verify_address_entry, verify_asset_lock_key_entry,
    verify_identity_key_entry, verify_proof_of_possession_entry, AddressSlot, RawStateTransition,
    SlotDeclaration, SplitStateTransitionV0,
};
use crate::state_transition::StateTransition;
use crate::tests::fixtures::instant_asset_lock_proof_fixture;
use crate::tests::utils::high_s_twin;
use crate::util::hash::{hash_single, ripemd160_sha256};
use dashcore::{Network, PrivateKey, ScriptBuf};
use dashcore_crypto::ecdsa::EcdsaSecretKey;
use grovedb_commitment_tree::ProvingKey;
use platform_value::{BinaryData, Bytes32};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::OnceLock;

const NOTE_VALUE: u64 = 1_000_000_000_000;
const SHIELD_AMOUNT: u64 = 5_000_000;
/// A denomination the test protocol version lets a shielded identity creation exit with.
const DENOMINATION: u64 = 3_000_000_000;
/// The private key of the asset lock's credit output.
const LOCK: [u8; 32] = [12; 32];
const P2PKH_KEY: [u8; 32] = [21; 32];
/// The three keys of the two-of-three P2SH script, which the first two sign.
const SCRIPT_KEYS: [[u8; 32]; 3] = [[22; 32], [23; 32], [24; 32]];
const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;
const ML: KeyType = KeyType::ML_DSA_65;
const SLH: KeyType = KeyType::SLH_DSA_SHA2_128S;

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn compressed(sk: &[u8; 32]) -> [u8; 33] {
    EcdsaSecretKey::from_bytes(sk)
        .expect("secp256k1 key")
        .public_key()
        .to_compressed()
}

fn p2pkh(sk: &[u8; 32]) -> PlatformAddress {
    PlatformAddress::P2pkh(ripemd160_sha256(&compressed(sk)))
}

/// An `m`-of-`n` multisig script of `secrets` and its address.
fn multisig(m: u8, secrets: &[[u8; 32]]) -> (PlatformAddress, BinaryData) {
    let mut bytes = vec![0x50 + m];
    for sk in secrets {
        bytes.push(33);
        bytes.extend(compressed(sk));
    }
    bytes.extend([0x50 + secrets.len() as u8, 0xae]);
    let hash = ScriptBuf::from_bytes(bytes.clone())
        .script_hash()
        .to_byte_array();
    (PlatformAddress::P2sh(hash), bytes.into())
}

/// The private keys of one input, from which the signer makes its witness.
#[derive(Debug, Clone)]
enum InputSecret {
    /// Returned with a high S, which the builder must normalize.
    P2pkh([u8; 32]),
    P2sh {
        redeem_script: BinaryData,
        signers: Vec<[u8; 32]>,
    },
    P2pqkh {
        key: AddressPublicKey,
        form: P2pqkhWitnessForm,
        private_key: Vec<u8>,
    },
    P2pqsh {
        set: AddressKeySet,
        signers: BTreeMap<usize, Vec<u8>>,
    },
}

/// Makes the witness of every input from its private keys, as a wallet does.
#[derive(Debug)]
struct InputSigner(BTreeMap<PlatformAddress, InputSecret>);

#[async_trait::async_trait]
impl Signer<PlatformAddress> for InputSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::ShieldedBuildError(
            "an input signer makes witnesses".to_string(),
        ))
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let secret = self
            .0
            .get(address)
            .ok_or_else(|| ProtocolError::ExternalSignerError("unknown input".to_string()))?;
        Ok(match secret {
            InputSecret::P2pkh(sk) => AddressWitness::P2pkh {
                signature: high_s_twin(&dashcore::signer::sign(data, sk)?).into(),
            },
            InputSecret::P2sh {
                redeem_script,
                signers,
            } => AddressWitness::P2sh {
                signatures: signers
                    .iter()
                    .map(|sk| Ok(dashcore::signer::sign(data, sk)?.to_vec().into()))
                    .collect::<Result<_, ProtocolError>>()?,
                redeem_script: redeem_script.clone(),
            },
            InputSecret::P2pqkh {
                key,
                form,
                private_key,
            } => {
                let signature =
                    AddressPublicKey::sign_witness(key.key_type(), private_key, *form, data)?
                        .into();
                match form {
                    P2pqkhWitnessForm::UsesStoredPublicKey => AddressWitness::P2pqkhStoredKey {
                        key_type: key.key_type(),
                        signature,
                    },
                    _ => AddressWitness::P2pqkh {
                        key_type: key.key_type(),
                        public_key: key.data().clone(),
                        signature,
                        store_public_key: *form == P2pqkhWitnessForm::CarriesPublicKeyToStore,
                    },
                }
            }
            InputSecret::P2pqsh { set, signers } => AddressWitness::P2pqsh {
                threshold: set.threshold(),
                keys: set
                    .keys()
                    .iter()
                    .enumerate()
                    .map(|(position, key)| match signers.get(&position) {
                        Some(sk) => Ok(P2pqshKeyWitness::Signature {
                            key_type: key.key_type,
                            public_key: AddressKeySet::public_key_from_private_key(
                                key.key_type,
                                sk,
                            )?
                            .into(),
                            signature: AddressKeySet::sign(key.key_type, sk, &set.hash(), data)?
                                .into(),
                        }),
                        None => Ok(P2pqshKeyWitness::Hash {
                            key_type: key.key_type,
                            key_hash: Bytes32::new(key.key_hash),
                        }),
                    })
                    .collect::<Result<_, ProtocolError>>()?,
            },
        })
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        self.0.contains_key(address)
    }
}

/// The address inputs of the `Shield`: one of every witness form, their signing choices and
/// their private keys, and the key the stored-key input uses.
struct ShieldInputs {
    choices: BTreeMap<PlatformAddress, AddressInput<()>>,
    signer: InputSigner,
    stored: AddressPublicKey,
    p2sh: PlatformAddress,
}

fn shield_inputs() -> ShieldInputs {
    let mut choices = BTreeMap::new();
    let mut secrets = BTreeMap::new();

    choices.insert(p2pkh(&P2PKH_KEY), AddressInput::P2pkh(()));
    secrets.insert(p2pkh(&P2PKH_KEY), InputSecret::P2pkh(P2PKH_KEY));

    // Two of three keys, signed by the first two: the minimal check bound is two, below the
    // script's three keys, so only the split form's declaration can carry it.
    let (p2sh, redeem_script) = multisig(2, &SCRIPT_KEYS);
    choices.insert(
        p2sh,
        AddressInput::P2sh {
            redeem_script: redeem_script.clone(),
            signers: BTreeMap::from([(0, ()), (1, ())]),
            checks: None,
        },
    );
    secrets.insert(
        p2sh,
        InputSecret::P2sh {
            redeem_script,
            signers: SCRIPT_KEYS[..2].to_vec(),
        },
    );

    let mut stored = None;
    for (seed, form) in [
        (2u8, P2pqkhWitnessForm::CarriesPublicKey),
        (3, P2pqkhWitnessForm::UsesStoredPublicKey),
        (4, P2pqkhWitnessForm::CarriesPublicKeyToStore),
    ] {
        let private_key = vec![seed; 80];
        let key = AddressPublicKey::from_private_key(COMPOSITE, &private_key).expect("key");
        if form == P2pqkhWitnessForm::UsesStoredPublicKey {
            stored = Some(key.clone());
        }
        choices.insert(
            key.address(),
            AddressInput::P2pqkh {
                key: key.clone(),
                form,
                signer: (),
            },
        );
        secrets.insert(
            key.address(),
            InputSecret::P2pqkh {
                key,
                form,
                private_key,
            },
        );
    }

    let set_keys = [
        (ML, vec![7u8; 32]),
        (ML, vec![8; 32]),
        (COMPOSITE, vec![9; 80]),
        (SLH, vec![10; 32]),
    ];
    let keys = set_keys
        .iter()
        .map(|(key_type, sk)| {
            let public = AddressKeySet::public_key_from_private_key(*key_type, sk).expect("key");
            AddressKeySetKey {
                key_type: *key_type,
                key_hash: AddressKeySet::key_hash(*key_type, &public).expect("key hash"),
            }
        })
        .collect();
    let set = AddressKeySet::new(2, keys, &TEST_PLATFORM_V8).expect("key set");
    choices.insert(
        set.address(),
        AddressInput::P2pqsh {
            set: set.clone(),
            signers: BTreeMap::from([(1, ()), (2, ())]),
        },
    );
    secrets.insert(
        set.address(),
        InputSecret::P2pqsh {
            set: set.clone(),
            signers: BTreeMap::from([(1, set_keys[1].1.clone()), (2, set_keys[2].1.clone())]),
        },
    );

    ShieldInputs {
        choices,
        signer: InputSigner(secrets),
        stored: stored.expect("a stored-key input"),
        p2sh,
    }
}

fn shield_funding(choices: &BTreeMap<PlatformAddress, AddressInput<()>>) -> ShieldFunding {
    choices
        .keys()
        .map(|address| (*address, (1, 1_000_000_000)))
        .collect()
}

type ShieldFunding = BTreeMap<PlatformAddress, (AddressNonce, Credits)>;

fn lock_proof() -> AssetLockProof {
    instant_asset_lock_proof_fixture(
        Some(PrivateKey::from_byte_array(&LOCK, Network::Testnet).expect("lock key")),
        None,
    )
}

/// Signs with the private key of each identity key it knows, as a wallet does. With `high_s`,
/// it returns the high-S twin of every ECDSA signature, which the builder must normalize.
#[derive(Debug)]
struct KeySigner {
    private_keys: BTreeMap<Vec<u8>, Vec<u8>>,
    high_s: bool,
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for KeySigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let private_key = self
            .private_keys
            .get(key.data().as_slice())
            .ok_or_else(|| ProtocolError::ExternalSignerError("unknown key".to_string()))?;
        let signature = data.sign_by_private_key(private_key, key.key_type(), &NativeBlsModule)?;
        Ok(if self.high_s {
            high_s_twin(&signature).into()
        } else {
            signature.into()
        })
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::ShieldedBuildError(
            "an identity signer makes no address witnesses".to_string(),
        ))
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.private_keys.contains_key(key.data().as_slice())
    }
}

/// The keys the new identity registers, in transition order, and their signer. Keys `0` and
/// `2` have a type unique to their identity and carry a proof of possession; key `1`, a hash,
/// has none.
fn identity_create_keys() -> (Vec<IdentityPublicKeyInCreation>, KeySigner) {
    let mut private_keys = BTreeMap::new();
    let keys = [
        (
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
        ),
        (
            KeyType::ECDSA_HASH160,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
        ),
        (
            KeyType::ECDSA_SECP256K1,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(id, (key_type, purpose, security_level))| {
        let private_key = vec![31 + id as u8; 32];
        let data = key_type
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("public key");
        private_keys.insert(data.clone(), private_key);
        IdentityPublicKeyInCreation::from(&IdentityPublicKey::from(IdentityPublicKeyV0 {
            id: id as u32,
            purpose,
            security_level,
            key_type,
            data: data.into(),
            ..Default::default()
        }))
    })
    .collect();
    (
        keys,
        KeySigner {
            private_keys,
            high_s: false,
        },
    )
}

/// An identity with two critical transfer keys, the second one, and a signer that holds only
/// that one and returns high-S signatures with it.
fn shielding_identity() -> (Identity, IdentityPublicKey, KeySigner) {
    let version = PlatformVersion::latest();
    let mut identity = Identity::random_identity(0, Some(1), version).expect("identity");
    let (not_held, _) = IdentityPublicKey::random_key_with_known_attributes(
        2,
        &mut StdRng::seed_from_u64(8),
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
        None,
        version,
    )
    .expect("transfer key");
    identity.add_public_key(not_held);
    let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
        3,
        &mut StdRng::seed_from_u64(7),
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
        None,
        version,
    )
    .expect("transfer key");
    identity.add_public_key(key.clone());
    let signer = KeySigner {
        private_keys: BTreeMap::from([(key.data().to_vec(), private_key.to_vec())]),
        high_s: true,
    };
    (identity, key, signer)
}

/// The bundle of a decoded transition of a mixed kind, with the flags and the value balance
/// the verifier derives from the kind.
fn bundle_of(transition: &StateTransition) -> BundleFields {
    let fields = |actions: &Vec<SerializedAction>,
                  flags,
                  value_balance,
                  anchor: &[u8; 32],
                  proof: &Vec<u8>,
                  binding_signature: &[u8; 64]| BundleFields {
        actions: actions.clone(),
        flags,
        value_balance,
        anchor: *anchor,
        proof: proof.clone(),
        binding_signature: *binding_signature,
    };
    match transition {
        StateTransition::Shield(ShieldTransition::V0(st)) => fields(
            &st.actions,
            OUTPUTS_ONLY,
            -(st.amount as i64),
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(st)) => fields(
            &st.actions,
            OUTPUTS_ONLY,
            -(st.value_balance as i64),
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => fields(
            &st.actions,
            OUTPUTS_ONLY,
            -(st.value_balance as i64),
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(st),
        ) => fields(
            &st.actions,
            SPENDS_AND_OUTPUTS,
            st.denomination as i64,
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => fields(
            &st.actions,
            OUTPUTS_ONLY,
            -(st.amount as i64),
            &st.anchor,
            &st.proof,
            &st.binding_signature,
        ),
        other => panic!("not a mixed shielded kind: {other:?}"),
    }
}

struct Built {
    label: &'static str,
    kind: u8,
    raw: RawStateTransition,
}

fn build_all() -> Vec<Built> {
    let version = platform_version();
    let address = test_orchard_address();
    let mut built = Vec::new();

    let inputs = shield_inputs();
    let raw = block_on(build_split_shield_transition(
        &address,
        SHIELD_AMOUNT,
        shield_funding(&inputs.choices),
        &inputs.choices,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &inputs.signer,
        0,
        &TestProver,
        [1u8; 36],
        None,
        version,
    ))
    .expect("shield");
    built.push(Built {
        label: "Shield",
        kind: 15,
        raw,
    });

    built.extend(build_pool_transitions(version, 1));
    let (identity, _, signer) = shielding_identity();
    let raw = block_on(build_split_shield_from_identity_transition(
        &identity,
        &address,
        SHIELD_AMOUNT,
        7,
        &signer,
        None,
        0,
        &TestProver,
        [4u8; 36],
        None,
        version,
    ))
    .expect("shield from identity");
    built.push(Built {
        label: "ShieldFromIdentity",
        kind: 21,
        raw,
    });

    built
}

/// Proving takes seconds, so every test reads the same four pairs.
fn built() -> &'static [Built] {
    static BUILT: OnceLock<Vec<Built>> = OnceLock::new();
    BUILT.get_or_init(build_all)
}

fn built_kind(kind: u8) -> &'static Built {
    built()
        .iter()
        .find(|built| built.kind == kind)
        .expect("a built kind")
}

/// The pair decoded with its witness, after checking that the pruned transaction decodes to
/// the same slots, signed part and bundle sighashes.
fn complete_and_pruned(raw: &RawStateTransition, label: &str) -> SplitStateTransitionV0 {
    let full = decode(raw);
    assert!(full.witness_present, "{label}");
    let pruned = decode(&RawStateTransition {
        transaction: raw.transaction.clone(),
        witness: None,
    });
    assert!(!pruned.witness_present, "{label}");
    assert_eq!(pruned.slots, full.slots, "{label}");
    assert_eq!(pruned.signed_part, full.signed_part, "{label}");
    assert_eq!(
        pruned.bundle_sighashes().expect("pruned sighashes"),
        full.bundle_sighashes().expect("sighashes"),
        "{label}"
    );
    full
}

/// Verifies every ordinary slot of `decoded` over `signed_part`.
fn ordinary_slots_verify(
    kind: u8,
    decoded: &SplitStateTransitionV0,
    signed_part: &[u8],
) -> Vec<bool> {
    let transition = &decoded.transition;
    match kind {
        15 => {
            let stored = shield_inputs().stored;
            let inputs = transition.inputs().expect("inputs");
            decoded
                .slots
                .iter()
                .filter_map(|slot| match slot {
                    SlotDeclaration::Address(slot) => Some(slot),
                    _ => None,
                })
                .zip(inputs.keys().zip(transition.address_witnesses()))
                .enumerate()
                .map(|(index, (slot, (address, witness)))| {
                    let stored = (*address == stored.address()).then_some(&stored);
                    verify_address_entry(
                        signed_part,
                        index,
                        address,
                        slot,
                        witness,
                        stored,
                        platform_version(),
                    )
                    .is_ok()
                })
                .collect()
        }
        18 => {
            let signature = transition.signature().expect("asset lock signature");
            vec![verify_asset_lock_key_entry(
                signed_part,
                &ripemd160_sha256(&compressed(&LOCK)),
                signature.as_slice(),
            )
            .is_ok()]
        }
        20 => {
            let StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(create),
            ) = transition
            else {
                panic!("expected an identity creation");
            };
            create
                .public_keys
                .iter()
                .filter(|key| key.key_type().is_unique_key_type())
                .enumerate()
                .map(|(index, key)| {
                    verify_proof_of_possession_entry(
                        signed_part,
                        index,
                        key.key_type(),
                        key.data().as_slice(),
                        key.signature().as_slice(),
                    )
                    .is_ok()
                })
                .collect()
        }
        21 => {
            let (_, key, _) = shielding_identity();
            vec![verify_identity_key_entry(
                signed_part,
                key.key_type(),
                key.data().as_slice(),
                transition
                    .signature()
                    .expect("identity signature")
                    .as_slice(),
            )
            .is_ok()]
        }
        _ => unreachable!(),
    }
}

#[test]
fn should_build_every_mixed_kind_in_the_split_form_and_verify_every_slot() {
    for built in built() {
        let label = built.label;
        let full = complete_and_pruned(&built.raw, label);
        assert_eq!(full.signed_part[3], built.kind, "{label}: kind");
        let kinds = full
            .slots
            .iter()
            .map(|slot| match slot {
                SlotDeclaration::IdentityKey { .. } => 0,
                SlotDeclaration::AssetLockKey => 1,
                SlotDeclaration::ProofOfPossession { .. } => 2,
                SlotDeclaration::Address(_) => 3,
                SlotDeclaration::ShieldedBundle { .. } => 9,
            })
            .collect::<Vec<_>>();
        let expected: &[u8] = match built.kind {
            15 => &[3, 3, 3, 3, 3, 3, 9],
            18 => &[1, 9],
            20 => &[2, 2, 9],
            21 => &[0, 9],
            _ => unreachable!(),
        };
        assert_eq!(kinds, expected, "{label}: slot order");

        let verified = ordinary_slots_verify(built.kind, &full, &full.signed_part);
        assert!(!verified.is_empty(), "{label}");
        assert!(
            verified.iter().all(|ok| *ok),
            "{label}: ordinary slots {verified:?}"
        );

        let sighashes = full.bundle_sighashes().expect("sighashes");
        assert_eq!(
            sighashes,
            [split_bundle_sighash(&full.signed_part, 0)],
            "{label}"
        );
        let bundle = reconstruct(&bundle_of(&full.transition));
        assert_verifies(&bundle, &sighashes[0], label);
    }
}

#[test]
fn should_invalidate_every_slot_of_a_mixed_kind_when_a_content_byte_changes() {
    for built in built() {
        let label = built.label;
        let full = complete_and_pruned(&built.raw, label);
        // The envelope tags, the form version and the kind precede the content.
        let mut changed = full.signed_part.clone();
        changed[5] ^= 1;
        let verified = ordinary_slots_verify(built.kind, &full, &changed);
        assert!(
            verified.iter().all(|ok| !ok),
            "{label}: ordinary slots {verified:?}"
        );
        let bundle = reconstruct(&bundle_of(&full.transition));
        assert_signatures_fail(&bundle, &split_bundle_sighash(&changed, 0), label);
    }
}

#[test]
fn should_declare_a_p2sh_check_bound_below_the_key_count_in_a_shield() {
    let full = complete_and_pruned(&built_kind(15).raw, "Shield");
    let inputs = shield_inputs();
    let StateTransition::Shield(ShieldTransition::V0(shield)) = &full.transition else {
        panic!("expected a shield");
    };
    let mut forms = Vec::new();
    let mut p2sh = None;
    for (index, ((address, witness), slot)) in shield
        .inputs
        .keys()
        .zip(&shield.input_witnesses)
        .zip(&full.slots)
        .enumerate()
    {
        let SlotDeclaration::Address(slot) = slot else {
            panic!("expected an address slot");
        };
        forms.push(slot_kind(slot));
        if *address == inputs.p2sh {
            // The first two of three keys sign: the bound is their last position, two.
            assert_eq!(*slot, AddressSlot::P2sh { checks: 2 });
            p2sh = Some((index, address, witness));
        }
    }
    forms.sort();
    assert_eq!(forms, [3, 4, 5, 6, 7, 8], "every witness form");
    // The decoded content cannot hold the bound, so encoding it again declares the script's
    // three keys instead: another signed part, over which the P2SH signatures do not verify.
    let (index, address, witness) = p2sh.expect("the P2SH input");
    let widened = split_signed_part(&full.transition, platform_version()).expect("encoded");
    assert_ne!(widened, full.signed_part);
    assert_eq!(widened.len(), full.signed_part.len());
    assert!(verify_address_entry(
        &widened,
        index,
        address,
        &AddressSlot::P2sh { checks: 3 },
        witness,
        None,
        platform_version(),
    )
    .is_err());
}

fn slot_kind(slot: &AddressSlot) -> u8 {
    match slot {
        AddressSlot::P2pkh => 3,
        AddressSlot::P2sh { .. } => 4,
        AddressSlot::P2pqkh {
            public_key_to_store: None,
            ..
        } => 5,
        AddressSlot::P2pqkhStoredKey { .. } => 6,
        AddressSlot::P2pqkh {
            public_key_to_store: Some(_),
            ..
        } => 7,
        AddressSlot::P2pqsh { .. } => 8,
    }
}

#[test]
fn should_sign_a_shield_from_asset_lock_with_the_credit_output_key() {
    let full = complete_and_pruned(&built_kind(18).raw, "ShieldFromAssetLock");
    assert_eq!(
        full.slots,
        [
            SlotDeclaration::AssetLockKey,
            SlotDeclaration::ShieldedBundle {
                bundle_index: 0,
                proof_hash: hash_single(&bundle_of(&full.transition).proof),
            },
        ]
    );
    let other_key = ripemd160_sha256(&compressed(&[13; 32]));
    let signature = full.transition.signature().expect("asset lock signature");
    assert!(
        verify_asset_lock_key_entry(&full.signed_part, &other_key, signature.as_slice()).is_err()
    );
    let StateTransition::ShieldFromAssetLock(shield) = &full.transition else {
        panic!("expected a shield from asset lock");
    };
    assert_eq!(
        shield.surplus_output(),
        Some(&PlatformAddress::P2pkh([9u8; 20]))
    );
}

#[test]
fn should_prove_possession_of_every_unique_key_of_a_shielded_identity_creation() {
    let full = complete_and_pruned(&built_kind(20).raw, "IdentityCreateFromShieldedPool");
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(create),
    ) = &full.transition
    else {
        panic!("expected an identity creation");
    };
    assert_eq!(
        create.identity_id,
        derive_identity_id_from_actions(&create.actions)
    );
    assert_eq!(create.denomination, DENOMINATION);
    let (expected_keys, _) = identity_create_keys();
    assert_eq!(create.public_keys.len(), expected_keys.len());
    assert_eq!(
        full.slots[..2],
        [
            SlotDeclaration::ProofOfPossession { key_index: 0 },
            SlotDeclaration::ProofOfPossession { key_index: 2 },
        ]
    );
    let mut slot_index = 0;
    for (key, expected) in create.public_keys.iter().zip(&expected_keys) {
        assert_eq!(key.data(), expected.data());
        if key.key_type().is_unique_key_type() {
            verify_proof_of_possession_entry(
                &full.signed_part,
                slot_index,
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            )
            .expect("proof of possession");
            slot_index += 1;
        } else {
            assert!(key.signature().is_empty(), "a hash key has no proof");
        }
    }
}

#[test]
fn should_sign_a_shield_from_identity_with_the_first_transfer_key_the_signer_holds() {
    let (identity, held, signer) = shielding_identity();
    let first = identity
        .public_keys()
        .values()
        .find(|key| key.purpose() == Purpose::TRANSFER)
        .expect("a transfer key");
    assert_ne!(first.id(), held.id());
    assert!(!signer.can_sign_with(first));

    let full = complete_and_pruned(&built_kind(21).raw, "ShieldFromIdentity");
    assert_eq!(
        full.slots[0],
        SlotDeclaration::IdentityKey {
            signing_key_id: held.id()
        }
    );
}

#[test]
fn should_normalize_a_high_s_identity_signature_of_a_shield_from_identity() {
    let full = complete_and_pruned(&built_kind(21).raw, "ShieldFromIdentity");
    let (identity, key, _) = shielding_identity();
    assert_eq!(
        full.slots[0],
        SlotDeclaration::IdentityKey {
            signing_key_id: key.id()
        }
    );
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(shield)) =
        &full.transition
    else {
        panic!("expected a shield from identity");
    };
    assert_eq!(shield.identity_id, identity.id());
    assert_eq!(shield.amount, SHIELD_AMOUNT);
    assert_eq!(shield.nonce, 7);
    // The signer returned the high-S twin; the transaction carries the low-S signature, which
    // the strict verifier accepts, and not the twin, which it refuses.
    let signature = shield.signature.as_slice();
    verify_identity_key_entry(
        &full.signed_part,
        key.key_type(),
        key.data().as_slice(),
        signature,
    )
    .expect("low-S identity signature");
    assert!(verify_identity_key_entry(
        &full.signed_part,
        key.key_type(),
        key.data().as_slice(),
        &high_s_twin(signature),
    )
    .is_err());
}

fn assert_send<T: Send>(_: T) {}

#[test]
fn should_return_send_futures_from_every_async_mixed_builder() {
    let address = test_orchard_address();
    let inputs = shield_inputs();
    let version = platform_version();
    assert_send(build_split_shield_transition(
        &address,
        SHIELD_AMOUNT,
        shield_funding(&inputs.choices),
        &inputs.choices,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &inputs.signer,
        0,
        &TestProver,
        [1u8; 36],
        None,
        version,
    ));
    let (fvk, ask) = keys();
    let (note, anchor) = spend(NOTE_VALUE);
    let (public_keys, signer) = identity_create_keys();
    assert_send(build_split_identity_create_from_shielded_pool_transition(
        public_keys,
        DENOMINATION,
        PlatformAddress::P2pkh([8u8; 20]),
        vec![note],
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        &signer,
        [3u8; 36],
        version,
    ));
    let (identity, _, signer) = shielding_identity();
    assert_send(build_split_shield_from_identity_transition(
        &identity,
        &address,
        SHIELD_AMOUNT,
        7,
        &signer,
        None,
        0,
        &TestProver,
        [4u8; 36],
        None,
        version,
    ));
}

/// A prover whose key is never reached: the build must fail before proving.
struct UnreachableProver;

impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("the build must stop before proving")
    }
}

/// Builds every mixed kind at `version` with a prover that must not be reached, and returns
/// each error with the label of its kind.
fn refusals_before_proving(version: &PlatformVersion) -> Vec<(&'static str, ProtocolError)> {
    let address = test_orchard_address();
    let mut errors = Vec::new();

    let inputs = shield_inputs();
    errors.push((
        "Shield",
        block_on(build_split_shield_transition(
            &address,
            SHIELD_AMOUNT,
            shield_funding(&inputs.choices),
            &inputs.choices,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &inputs.signer,
            0,
            &UnreachableProver,
            [1u8; 36],
            None,
            version,
        ))
        .expect_err("shield"),
    ));

    errors.push((
        "ShieldFromAssetLock",
        build_split_shield_from_asset_lock_transition(
            &address,
            SHIELD_AMOUNT,
            lock_proof(),
            &LOCK,
            &UnreachableProver,
            [2u8; 36],
            None,
            None,
            0,
            version,
        )
        .expect_err("shield from asset lock"),
    ));

    let (fvk, ask) = keys();
    let (note, anchor) = spend(NOTE_VALUE);
    let (public_keys, signer) = identity_create_keys();
    errors.push((
        "IdentityCreateFromShieldedPool",
        block_on(build_split_identity_create_from_shielded_pool_transition(
            public_keys,
            DENOMINATION,
            PlatformAddress::P2pkh([8u8; 20]),
            vec![note],
            &address,
            &fvk,
            &ask,
            anchor,
            &UnreachableProver,
            &signer,
            [3u8; 36],
            version,
        ))
        .expect_err("identity create from shielded pool"),
    ));

    let (identity, _, signer) = shielding_identity();
    errors.push((
        "ShieldFromIdentity",
        block_on(build_split_shield_from_identity_transition(
            &identity,
            &address,
            SHIELD_AMOUNT,
            7,
            &signer,
            None,
            0,
            &UnreachableProver,
            [4u8; 36],
            None,
            version,
        ))
        .expect_err("shield from identity"),
    ));

    errors
}

#[test]
fn should_refuse_a_protocol_version_without_the_split_form_before_proving() {
    let errors = refusals_before_proving(PlatformVersion::get(15).unwrap());
    assert_eq!(errors.len(), 4);
    for (label, error) in errors {
        assert!(
            matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
            "{label}: {error}"
        );
    }
}

#[test]
fn should_refuse_a_bundle_with_too_many_actions_before_proving() {
    // Every bundle these builders make has at least two actions.
    let mut one_action = TEST_PLATFORM_V8;
    one_action.system_limits.max_shielded_transition_actions = 1;
    let errors = refusals_before_proving(&one_action);
    assert_eq!(errors.len(), 4);
    for (label, error) in errors {
        // Identity creation prices the pool spend before the split bundle is assembled.
        let expected = match label {
            "IdentityCreateFromShieldedPool" => "too many actions for a shielded quote",
            "Shield" | "ShieldFromAssetLock" | "ShieldFromIdentity" => {
                "invalid shielded bundle action count: Shielded transition has 2 actions, which exceeds the maximum allowed 1"
            }
            _ => panic!("unexpected builder: {label}"),
        };
        assert!(
            matches!(&error, ProtocolError::ShieldedBuildError(message) if message == expected),
            "{label}: {error}"
        );
    }
}

fn build_pool_transitions(version: &PlatformVersion, count: usize) -> Vec<Built> {
    let address = test_orchard_address();
    let mut built = Vec::new();
    let raw = build_split_shield_from_asset_lock_transition(
        &address,
        SHIELD_AMOUNT,
        lock_proof(),
        &LOCK,
        &TestProver,
        [2u8; 36],
        None,
        Some(PlatformAddress::P2pkh([9u8; 20])),
        0,
        version,
    )
    .expect("shield from asset lock");
    built.push(Built {
        label: "ShieldFromAssetLock",
        kind: 18,
        raw,
    });

    let (fvk, ask) = keys();
    let (note, anchor) = input_notes(NOTE_VALUE, count);
    let (public_keys, signer) = identity_create_keys();
    let key_count = public_keys.len();
    let (raw, fee) = block_on(build_split_identity_create_from_shielded_pool_transition(
        public_keys,
        DENOMINATION,
        PlatformAddress::P2pkh([8u8; 20]),
        note,
        &address,
        &fvk,
        &ask,
        anchor,
        &TestProver,
        &signer,
        [3u8; 36],
        version,
    ))
    .expect("identity create from shielded pool");
    assert!(fee > 0 && fee < DENOMINATION, "predicted fee {fee}");
    if version.dpp.methods.archive_fee.is_some() {
        let archive = assert_archive_lengths(&raw, version);
        assert_eq!(
            fee,
            compute_shielded_identity_create_fee(count.max(2), key_count, version).unwrap()
                + archive
        );
    }
    built.push(Built {
        label: "IdentityCreateFromShieldedPool",
        kind: 20,
        raw,
    });

    built
}

#[test]
fn should_include_the_asset_lock_key_and_key_proofs_in_archive_storage() {
    let version = &TEST_PLATFORM_V8;
    for n in [1, max_shielded_actions_per_transition(version) as usize] {
        for built in build_pool_transitions(version, n) {
            assert_archive_lengths(&built.raw, version);
        }
    }
}
