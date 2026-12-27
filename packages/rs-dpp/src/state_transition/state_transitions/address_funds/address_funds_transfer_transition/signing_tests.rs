//! Comprehensive signing tests for AddressFundsTransferTransition
//!
//! Tests cover:
//! - P2PKH single input signing and verification
//! - P2SH multisig input signing and verification
//! - Mixed P2PKH and P2SH inputs
//! - Signature verification failures
//! - Serialization round-trip with signatures
//! - Edge cases and error conditions

use std::collections::{BTreeMap, HashMap};

use dashcore::blockdata::opcodes::all::*;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::PublicKey;
use platform_value::BinaryData;
use secp256k1::{PublicKey as RawPublicKey, SecretKey as RawSecretKey};

use crate::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness, P2pqkhWitnessForm,
    P2pqshKeyWitness, P2pqshSigningKey, PlatformAddress,
};
use crate::identity::signer::Signer;
use crate::identity::KeyType;
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
use crate::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use crate::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use crate::state_transition::{StateTransition, StateTransitionWitnessSigned};
use crate::util::hash::hash_single;
use crate::ProtocolError;
use platform_version::version::feature_initial_protocol_versions::{
    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION,
    POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::{PlatformVersion, LATEST_VERSION, PLATFORM_VERSIONS};

// ============================================================================
// Test Infrastructure
// ============================================================================

/// A P2PKH key entry containing secret key and public key
#[derive(Debug, Clone)]
struct P2pkhKeyEntry {
    secret_key: RawSecretKey,
    public_key: PublicKey,
}

/// A P2SH multisig entry containing multiple secret keys and the redeem script
#[derive(Debug, Clone)]
struct P2shMultisigEntry {
    /// The threshold (M in M-of-N)
    threshold: u8,
    /// Secret keys for all participants (may not have all if some participants are external)
    secret_keys: Vec<RawSecretKey>,
    /// Public keys for all participants
    public_keys: Vec<PublicKey>,
    /// The redeem script
    redeem_script: Vec<u8>,
}

/// A P2PQSH key set: its threshold, the key type and the seed of each key, and which of the
/// keys sign the witnesses the signer makes for it
#[derive(Debug, Clone)]
struct P2pqshEntry {
    threshold: u8,
    keys: Vec<(KeyType, [u8; 32])>,
    signers: Vec<usize>,
}

/// The address of the set of `threshold` and `keys`, hashed by hand and held to no rule, so
/// that a test can spend from a set no address should be spent from.
fn p2pqsh_address(threshold: u8, keys: &[(KeyType, [u8; 32])]) -> PlatformAddress {
    let key_hashes: Vec<(KeyType, [u8; 32])> = keys
        .iter()
        .map(|(key_type, seed)| {
            let public_key = AddressKeySet::public_key_from_private_key(*key_type, seed)
                .expect("expected a public key");
            (
                *key_type,
                AddressKeySet::key_hash(*key_type, &public_key).expect("expected a key hash"),
            )
        })
        .collect();
    p2pqsh_address_of_key_hashes(threshold, &key_hashes)
}

/// The address of the set of `threshold` and the keys of `key_hashes`, each its key type and
/// the hash of its public key, hashed by hand and held to no rule.
fn p2pqsh_address_of_key_hashes(
    threshold: u8,
    key_hashes: &[(KeyType, [u8; 32])],
) -> PlatformAddress {
    let tag_hash = hash_single(b"DASH_PLATFORM_P2PQSH");
    let mut preimage = [tag_hash, tag_hash].concat();
    preimage.extend_from_slice(&[threshold, key_hashes.len() as u8]);
    for (key_type, key_hash) in key_hashes {
        preimage.push(*key_type as u8);
        preimage.extend_from_slice(key_hash);
    }
    PlatformAddress::P2pqsh(hash_single(preimage))
}

/// A test signer that can sign for P2PKH, P2SH, P2PQKH and P2PQSH addresses
#[derive(Debug, Default)]
struct TestAddressSigner {
    p2pqsh_entries: HashMap<[u8; 32], P2pqshEntry>,
    p2pkh_keys: HashMap<[u8; 20], P2pkhKeyEntry>,
    p2sh_entries: HashMap<[u8; 20], P2shMultisigEntry>,
    /// The private key of each P2PQKH address (an ML-DSA-65 key) and the form of the
    /// witnesses the signer makes for it
    p2pqkh_keys: HashMap<[u8; 32], ([u8; 32], P2pqkhWitnessForm)>,
}

impl TestAddressSigner {
    fn new() -> Self {
        Self::default()
    }

    /// Creates a keypair from a 32-byte seed
    fn create_keypair(seed: [u8; 32]) -> (RawSecretKey, PublicKey) {
        let secret_key = RawSecretKey::from_secret_bytes(seed).expect("valid secret key");
        let raw_public_key = RawPublicKey::from_secret_key(&secret_key);
        let public_key = PublicKey::new(raw_public_key);
        (secret_key, public_key)
    }

    /// Signs data with a secret key
    fn sign_data(data: &[u8], secret_key: &RawSecretKey) -> Vec<u8> {
        dashcore::signer::sign(data, secret_key.as_secret_bytes())
            .expect("signing should succeed")
            .to_vec()
    }

    /// Creates a standard multisig redeem script
    fn create_multisig_script(threshold: u8, pubkeys: &[PublicKey]) -> Vec<u8> {
        let mut script = Vec::new();
        script.push(OP_PUSHNUM_1.to_u8() + threshold - 1);
        for pubkey in pubkeys {
            let bytes = pubkey.to_bytes();
            script.push(bytes.len() as u8);
            script.extend_from_slice(&bytes);
        }
        script.push(OP_PUSHNUM_1.to_u8() + pubkeys.len() as u8 - 1);
        script.push(OP_CHECKMULTISIG.to_u8());
        script
    }

    /// Adds a P2PKH address with the given seed, returns the address
    fn add_p2pkh(&mut self, seed: [u8; 32]) -> PlatformAddress {
        let (secret_key, public_key) = Self::create_keypair(seed);
        let pubkey_hash = *public_key.pubkey_hash().as_byte_array();
        self.p2pkh_keys.insert(
            pubkey_hash,
            P2pkhKeyEntry {
                secret_key,
                public_key,
            },
        );
        PlatformAddress::P2pkh(pubkey_hash)
    }

    /// Adds a P2PQKH address of the ML-DSA-65 key of the given seed, whose witnesses the
    /// signer makes in `form`, returns the address
    fn add_p2pqkh(&mut self, seed: [u8; 32], form: P2pqkhWitnessForm) -> PlatformAddress {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &seed)
            .expect("expected a public key");
        self.p2pqkh_keys.insert(public_key.hash(), (seed, form));
        public_key.address()
    }

    /// Adds the P2PQSH address of the set of `threshold` and `keys`, whose witnesses the
    /// signer signs with the keys at `signers`, returns the address
    fn add_p2pqsh(
        &mut self,
        threshold: u8,
        keys: &[(KeyType, [u8; 32])],
        signers: &[usize],
    ) -> PlatformAddress {
        let address = p2pqsh_address(threshold, keys);
        let PlatformAddress::P2pqsh(hash) = address else {
            unreachable!("p2pqsh_address gives a P2pqsh address");
        };
        self.p2pqsh_entries.insert(
            hash,
            P2pqshEntry {
                threshold,
                keys: keys.to_vec(),
                signers: signers.to_vec(),
            },
        );
        address
    }

    fn p2pqkh_entry(
        &self,
        hash: &[u8; 32],
    ) -> Result<&([u8; 32], P2pqkhWitnessForm), ProtocolError> {
        self.p2pqkh_keys.get(hash).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No P2PQKH key found for address hash {}",
                hex::encode(hash)
            ))
        })
    }

    /// Adds a P2SH multisig address with the given seeds, returns the address
    fn add_p2sh_multisig(&mut self, threshold: u8, seeds: &[[u8; 32]]) -> PlatformAddress {
        let keypairs: Vec<_> = seeds.iter().map(|s| Self::create_keypair(*s)).collect();
        let secret_keys: Vec<_> = keypairs.iter().map(|(sk, _)| *sk).collect();
        let public_keys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        let redeem_script = Self::create_multisig_script(threshold, &public_keys);
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = *script_buf.script_hash().as_byte_array();

        self.p2sh_entries.insert(
            script_hash,
            P2shMultisigEntry {
                threshold,
                secret_keys,
                public_keys,
                redeem_script,
            },
        );

        PlatformAddress::P2sh(script_hash)
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for TestAddressSigner {
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        match key {
            PlatformAddress::P2pkh(hash) => {
                let entry = self.p2pkh_keys.get(hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2PKH key found for address hash {}",
                        hex::encode(hash)
                    ))
                })?;
                let signature = Self::sign_data(data, &entry.secret_key);
                Ok(BinaryData::new(signature))
            }
            PlatformAddress::P2sh(hash) => {
                let entry = self.p2sh_entries.get(hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2SH entry found for script hash {}",
                        hex::encode(hash)
                    ))
                })?;
                // Return concatenated signatures for multisig
                let mut all_sigs = Vec::new();
                for sk in &entry.secret_keys[..entry.threshold as usize] {
                    all_sigs.extend(Self::sign_data(data, sk));
                }
                Ok(BinaryData::new(all_sigs))
            }
            PlatformAddress::P2pqkh(hash) => {
                let (private_key, form) = self.p2pqkh_entry(hash)?;
                AddressPublicKey::sign_witness(KeyType::ML_DSA_65, private_key, *form, data)
                    .map(BinaryData::new)
            }
            PlatformAddress::P2pqsh(_) => Err(ProtocolError::Generic(
                "a P2PQSH key set signs through sign_create_witness".to_string(),
            )),
        }
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match key {
            PlatformAddress::P2pkh(hash) => {
                let entry = self.p2pkh_keys.get(hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2PKH key found for address hash {}",
                        hex::encode(hash)
                    ))
                })?;
                let signature = Self::sign_data(data, &entry.secret_key);
                // P2PKH witness only needs the signature - the public key is recovered
                // during verification, saving 33 bytes per witness
                Ok(AddressWitness::P2pkh {
                    signature: BinaryData::new(signature),
                })
            }
            PlatformAddress::P2sh(hash) => {
                let entry = self.p2sh_entries.get(hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2SH entry found for script hash {}",
                        hex::encode(hash)
                    ))
                })?;
                // Sign with threshold number of keys (first M keys)
                let signatures: Vec<BinaryData> = entry
                    .secret_keys
                    .iter()
                    .take(entry.threshold as usize)
                    .map(|sk| BinaryData::new(Self::sign_data(data, sk)))
                    .collect();

                Ok(AddressWitness::P2sh {
                    signatures,
                    redeem_script: BinaryData::new(entry.redeem_script.clone()),
                })
            }
            PlatformAddress::P2pqkh(hash) => {
                let (private_key, form) = self.p2pqkh_entry(hash)?;
                match form {
                    P2pqkhWitnessForm::CarriesPublicKey => AddressWitness::p2pqkh_from_private_key(
                        KeyType::ML_DSA_65,
                        private_key,
                        data,
                        false,
                    ),
                    P2pqkhWitnessForm::CarriesPublicKeyToStore => {
                        AddressWitness::p2pqkh_from_private_key(
                            KeyType::ML_DSA_65,
                            private_key,
                            data,
                            true,
                        )
                    }
                    P2pqkhWitnessForm::UsesStoredPublicKey => {
                        AddressWitness::p2pqkh_stored_key_from_private_key(
                            KeyType::ML_DSA_65,
                            private_key,
                            data,
                        )
                    }
                }
            }
            PlatformAddress::P2pqsh(hash) => {
                let entry = self.p2pqsh_entries.get(hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2PQSH key set found for address hash {}",
                        hex::encode(hash)
                    ))
                })?;
                let public_keys = entry
                    .keys
                    .iter()
                    .map(|(key_type, seed)| {
                        AddressKeySet::public_key_from_private_key(*key_type, seed)
                    })
                    .collect::<Result<Vec<_>, ProtocolError>>()?;
                let keys: Vec<(KeyType, P2pqshSigningKey)> = entry
                    .keys
                    .iter()
                    .enumerate()
                    .map(|(index, (key_type, seed))| {
                        let key = if entry.signers.contains(&index) {
                            P2pqshSigningKey::PrivateKey(seed)
                        } else {
                            P2pqshSigningKey::PublicKey(&public_keys[index])
                        };
                        (*key_type, key)
                    })
                    .collect();
                AddressWitness::p2pqsh_from_keys(entry.threshold, &keys, data)
            }
        }
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        match key {
            PlatformAddress::P2pkh(hash) => self.p2pkh_keys.contains_key(hash),
            PlatformAddress::P2sh(hash) => self.p2sh_entries.contains_key(hash),
            PlatformAddress::P2pqkh(hash) => self.p2pqkh_keys.contains_key(hash),
            PlatformAddress::P2pqsh(hash) => self.p2pqsh_entries.contains_key(hash),
        }
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

fn get_platform_version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

/// Verifies all input witnesses against the transition's signable bytes
fn verify_transition_signatures(
    transition: &AddressFundsTransferTransitionV0,
) -> Result<(), ProtocolError> {
    let state_transition: StateTransition = transition.clone().into();
    let signable_bytes = state_transition.signable_bytes()?;

    let input_addresses: Vec<_> = transition.inputs.keys().collect();

    if input_addresses.len() != transition.input_witnesses.len() {
        return Err(ProtocolError::Generic(format!(
            "Witness count mismatch: {} inputs but {} witnesses",
            input_addresses.len(),
            transition.input_witnesses.len()
        )));
    }

    for (i, (address, witness)) in input_addresses
        .iter()
        .zip(transition.input_witnesses.iter())
        .enumerate()
    {
        let _operations = address
            .verify_bytes_against_witness(witness, None, &signable_bytes, PlatformVersion::latest())
            .map_err(|e| {
                ProtocolError::Generic(format!("Witness {} verification failed: {}", i, e))
            })?;
    }

    Ok(())
}

// ============================================================================
// P2PKH Tests
// ============================================================================

#[tokio::test]
async fn test_single_p2pkh_input_signing() {
    let mut signer = TestAddressSigner::new();

    // Create input address
    let input_address = signer.add_p2pkh([1u8; 32]);

    // Create output address (doesn't need to be in signer)
    let output_address = PlatformAddress::P2pkh([99u8; 20]);

    // Build inputs and outputs
    let mut inputs = BTreeMap::new();
    inputs.insert(input_address, (1u32, 1000u64)); // nonce: 1, credits: 1000

    let mut outputs = BTreeMap::new();
    outputs.insert(output_address, 900u64);

    // Create signed transition
    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    // Extract the V0 transition
    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify we have one witness
    assert_eq!(transition.input_witnesses.len(), 1);

    // Verify the witness is P2PKH
    assert!(transition.input_witnesses[0].is_p2pkh());

    // Verify signature is valid
    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_multiple_p2pkh_inputs_signing() {
    let mut signer = TestAddressSigner::new();

    // Create multiple input addresses
    let input1 = signer.add_p2pkh([1u8; 32]);
    let input2 = signer.add_p2pkh([2u8; 32]);
    let input3 = signer.add_p2pkh([3u8; 32]);

    // Create output address
    let output = PlatformAddress::P2pkh([99u8; 20]);

    // Build inputs (multiple inputs)
    let mut inputs = BTreeMap::new();
    inputs.insert(input1, (1u32, 500u64));
    inputs.insert(input2, (1u32, 300u64));
    inputs.insert(input3, (1u32, 200u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    // Create signed transition
    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify we have three witnesses
    assert_eq!(transition.input_witnesses.len(), 3);

    // Verify all witnesses are P2PKH
    for witness in &transition.input_witnesses {
        assert!(witness.is_p2pkh());
    }

    // Verify all signatures are valid
    verify_transition_signatures(&transition).expect("all signatures should be valid");
}

// ============================================================================
// P2SH Multisig Tests
// ============================================================================

#[tokio::test]
async fn test_single_p2sh_2_of_3_multisig_input_signing() {
    let mut signer = TestAddressSigner::new();

    // Create 2-of-3 multisig input
    let input_address = signer.add_p2sh_multisig(2, &[[10u8; 32], [11u8; 32], [12u8; 32]]);

    // Create output address
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input_address, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    // Create signed transition
    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify we have one witness
    assert_eq!(transition.input_witnesses.len(), 1);

    // Verify the witness is P2SH
    assert!(transition.input_witnesses[0].is_p2sh());

    // Verify the witness has 2 signatures (threshold)
    if let AddressWitness::P2sh { signatures, .. } = &transition.input_witnesses[0] {
        assert_eq!(signatures.len(), 2);
    } else {
        panic!("Expected P2SH witness");
    }

    // Verify signatures are valid
    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_p2sh_3_of_5_multisig_input_signing() {
    let mut signer = TestAddressSigner::new();

    // Create 3-of-5 multisig input
    let input_address = signer.add_p2sh_multisig(
        3,
        &[[20u8; 32], [21u8; 32], [22u8; 32], [23u8; 32], [24u8; 32]],
    );

    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input_address, (1u32, 5000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 4500u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify the witness has 3 signatures (threshold)
    if let AddressWitness::P2sh { signatures, .. } = &transition.input_witnesses[0] {
        assert_eq!(signatures.len(), 3);
    } else {
        panic!("Expected P2SH witness");
    }

    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_multiple_p2sh_inputs_signing() {
    let mut signer = TestAddressSigner::new();

    // Create two different multisig addresses
    let input1 = signer.add_p2sh_multisig(2, &[[30u8; 32], [31u8; 32], [32u8; 32]]);
    let input2 = signer.add_p2sh_multisig(1, &[[40u8; 32], [41u8; 32]]); // 1-of-2

    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input1, (1u32, 1000u64));
    inputs.insert(input2, (1u32, 500u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 1400u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify both witnesses are P2SH
    assert_eq!(transition.input_witnesses.len(), 2);
    for witness in &transition.input_witnesses {
        assert!(witness.is_p2sh());
    }

    verify_transition_signatures(&transition).expect("signatures should be valid");
}

// ============================================================================
// Mixed P2PKH and P2SH Tests
// ============================================================================

#[tokio::test]
async fn test_mixed_p2pkh_and_p2sh_inputs() {
    let mut signer = TestAddressSigner::new();

    // Create mixed inputs
    let p2pkh_input = signer.add_p2pkh([50u8; 32]);
    let p2sh_input = signer.add_p2sh_multisig(2, &[[60u8; 32], [61u8; 32], [62u8; 32]]);

    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(p2pkh_input, (1u32, 1000u64));
    inputs.insert(p2sh_input, (1u32, 2000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 2800u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify we have two witnesses
    assert_eq!(transition.input_witnesses.len(), 2);

    // Verify we have one of each type (order depends on BTreeMap ordering)
    let p2pkh_count = transition
        .input_witnesses
        .iter()
        .filter(|w| w.is_p2pkh())
        .count();
    let p2sh_count = transition
        .input_witnesses
        .iter()
        .filter(|w| w.is_p2sh())
        .count();
    assert_eq!(p2pkh_count, 1);
    assert_eq!(p2sh_count, 1);

    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_complex_mixed_inputs_multiple_outputs() {
    let mut signer = TestAddressSigner::new();

    // Create various inputs
    let p2pkh1 = signer.add_p2pkh([70u8; 32]);
    let p2pkh2 = signer.add_p2pkh([71u8; 32]);
    let p2sh1 = signer.add_p2sh_multisig(2, &[[80u8; 32], [81u8; 32], [82u8; 32]]);
    let p2sh2 = signer.add_p2sh_multisig(3, &[[90u8; 32], [91u8; 32], [92u8; 32], [93u8; 32]]);

    // Create multiple outputs
    let output1 = PlatformAddress::P2pkh([100u8; 20]);
    let output2 = PlatformAddress::P2sh([101u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(p2pkh1, (1u32, 1000u64));
    inputs.insert(p2pkh2, (1u32, 2000u64));
    inputs.insert(p2sh1, (1u32, 3000u64));
    inputs.insert(p2sh2, (1u32, 4000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output1, 5000u64);
    outputs.insert(output2, 4500u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Verify we have four witnesses
    assert_eq!(transition.input_witnesses.len(), 4);

    // Verify signature counts
    let p2pkh_count = transition
        .input_witnesses
        .iter()
        .filter(|w| w.is_p2pkh())
        .count();
    let p2sh_count = transition
        .input_witnesses
        .iter()
        .filter(|w| w.is_p2sh())
        .count();
    assert_eq!(p2pkh_count, 2);
    assert_eq!(p2sh_count, 2);

    verify_transition_signatures(&transition).expect("all signatures should be valid");
}

// ============================================================================
// Serialization Tests
// ============================================================================

#[tokio::test]
async fn test_signed_transition_serialization_roundtrip() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Serialize
    let serialized = AddressFundsTransferTransitionV0::serialize_to_bytes(&transition)
        .expect("should serialize");

    // Deserialize
    let deserialized =
        AddressFundsTransferTransitionV0::deserialize_from_bytes_untrusted(&serialized)
            .expect("should deserialize");

    // Verify equality
    assert_eq!(transition, deserialized);

    // Verify signatures still valid after round-trip
    verify_transition_signatures(&deserialized).expect("signatures should still be valid");
}

#[tokio::test]
async fn test_multisig_transition_serialization_roundtrip() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2sh_multisig(2, &[[10u8; 32], [11u8; 32], [12u8; 32]]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    let serialized = AddressFundsTransferTransitionV0::serialize_to_bytes(&transition)
        .expect("should serialize");

    let deserialized =
        AddressFundsTransferTransitionV0::deserialize_from_bytes_untrusted(&serialized)
            .expect("should deserialize");

    assert_eq!(transition, deserialized);
    verify_transition_signatures(&deserialized).expect("signatures should still be valid");
}

#[tokio::test]
async fn test_mixed_transition_serialization_roundtrip() {
    let mut signer = TestAddressSigner::new();

    let p2pkh = signer.add_p2pkh([50u8; 32]);
    let p2sh = signer.add_p2sh_multisig(2, &[[60u8; 32], [61u8; 32], [62u8; 32]]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(p2pkh, (1u32, 1000u64));
    inputs.insert(p2sh, (1u32, 2000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 2800u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    let serialized = AddressFundsTransferTransitionV0::serialize_to_bytes(&transition)
        .expect("should serialize");

    let deserialized =
        AddressFundsTransferTransitionV0::deserialize_from_bytes_untrusted(&serialized)
            .expect("should deserialize");

    assert_eq!(transition, deserialized);
    verify_transition_signatures(&deserialized).expect("signatures should still be valid");
}

// ============================================================================
// Verification Failure Tests
// ============================================================================

#[tokio::test]
async fn test_tampered_inputs_verification_fails() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs.clone(),
        outputs.clone(),
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let mut transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Tamper with the transition by modifying credits
    let original_witnesses = transition.input_witnesses.clone();
    transition.inputs.insert(input, (1u32, 2000u64)); // Changed credits

    // Re-add original witnesses (they were signed for different data)
    transition.input_witnesses = original_witnesses;

    // Verification should fail
    let result = verify_transition_signatures(&transition);
    assert!(
        result.is_err(),
        "Verification should fail for tampered transition"
    );
}

#[tokio::test]
async fn test_tampered_outputs_verification_fails() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let mut transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Tamper with outputs
    transition.outputs.insert(output, 950u64); // Changed output amount

    // Verification should fail
    let result = verify_transition_signatures(&transition);
    assert!(
        result.is_err(),
        "Verification should fail for tampered outputs"
    );
}

#[tokio::test]
async fn test_wrong_witness_for_address_fails() {
    let mut signer = TestAddressSigner::new();

    let input1 = signer.add_p2pkh([1u8; 32]);
    let input2 = signer.add_p2pkh([2u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input1, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs.clone(),
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let mut transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Replace input with a different address but keep the same witness
    transition.inputs.clear();
    transition.inputs.insert(input2, (1u32, 1000u64));

    // Verification should fail (witness public key doesn't match new address)
    let result = verify_transition_signatures(&transition);
    assert!(
        result.is_err(),
        "Verification should fail when witness doesn't match address"
    );
}

#[tokio::test]
async fn test_missing_witness_fails() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let mut transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Remove witness
    transition.input_witnesses.clear();

    // Verification should fail
    let result = verify_transition_signatures(&transition);
    assert!(
        result.is_err(),
        "Verification should fail when witness is missing"
    );
}

#[tokio::test]
async fn test_p2sh_insufficient_signatures_fails() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2sh_multisig(2, &[[10u8; 32], [11u8; 32], [12u8; 32]]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let mut transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    // Remove one signature from the P2SH witness
    if let AddressWitness::P2sh {
        signatures,
        redeem_script,
    } = &transition.input_witnesses[0]
    {
        let modified_signatures = vec![signatures[0].clone()]; // Only keep one signature
        transition.input_witnesses[0] = AddressWitness::P2sh {
            signatures: modified_signatures,
            redeem_script: redeem_script.clone(),
        };
    }

    // Verification should fail
    let result = verify_transition_signatures(&transition);
    assert!(
        result.is_err(),
        "Verification should fail with insufficient signatures"
    );
}

// ============================================================================
// Edge Cases
// ============================================================================

#[tokio::test]
async fn test_1_of_1_multisig() {
    let mut signer = TestAddressSigner::new();

    // 1-of-1 multisig is essentially a P2SH wrapped P2PK
    let input = signer.add_p2sh_multisig(1, &[[1u8; 32]]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    if let AddressWitness::P2sh { signatures, .. } = &transition.input_witnesses[0] {
        assert_eq!(signatures.len(), 1);
    }

    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_high_threshold_multisig() {
    let mut signer = TestAddressSigner::new();

    // 5-of-5 requires all signers
    let input =
        signer.add_p2sh_multisig(5, &[[1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32], [5u8; 32]]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 10000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 9500u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    if let AddressWitness::P2sh { signatures, .. } = &transition.input_witnesses[0] {
        assert_eq!(signatures.len(), 5);
    }

    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_signer_cannot_sign_unknown_address() {
    let signer = TestAddressSigner::new(); // Empty signer

    let unknown_address = PlatformAddress::P2pkh([1u8; 20]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(unknown_address, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    // Should fail because signer doesn't have the key
    let result = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await;

    assert!(
        result.is_err(),
        "Should fail when signer doesn't have key for address"
    );
}

#[tokio::test]
async fn test_can_sign_with_check() {
    let mut signer = TestAddressSigner::new();

    let known_address = signer.add_p2pkh([1u8; 32]);
    let unknown_address = PlatformAddress::P2pkh([99u8; 20]);

    assert!(signer.can_sign_with(&known_address));
    assert!(!signer.can_sign_with(&unknown_address));
}

#[tokio::test]
async fn test_user_fee_increase_preserved() {
    let mut signer = TestAddressSigner::new();

    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    let mut inputs = BTreeMap::new();
    inputs.insert(input, (1u32, 1000u64));

    let mut outputs = BTreeMap::new();
    outputs.insert(output, 900u64);

    let user_fee_increase = 50u16;

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        user_fee_increase,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");

    let transition = match state_transition {
        StateTransition::AddressFundsTransfer(t) => match t {
            crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition::V0(v0) => v0,
        },
        _ => panic!("Expected AddressFundsTransfer transition"),
    };

    assert_eq!(transition.user_fee_increase, user_fee_increase);
    verify_transition_signatures(&transition).expect("signatures should be valid");
}

#[tokio::test]
async fn test_different_nonces_produce_different_signable_bytes() {
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([1u8; 32]);
    let output = PlatformAddress::P2pkh([99u8; 20]);

    // First transition with nonce 1
    let mut inputs1 = BTreeMap::new();
    inputs1.insert(input, (1u32, 1000u64));
    let mut outputs1 = BTreeMap::new();
    outputs1.insert(output, 900u64);

    let transition1 = AddressFundsTransferTransitionV0 {
        inputs: inputs1,
        outputs: outputs1,
        fee_strategy: vec![],
        user_fee_increase: 0,
        input_witnesses: vec![],
    };

    // Second transition with nonce 2
    let mut inputs2 = BTreeMap::new();
    inputs2.insert(input, (2u32, 1000u64)); // Different nonce
    let mut outputs2 = BTreeMap::new();
    outputs2.insert(output, 900u64);

    let transition2 = AddressFundsTransferTransitionV0 {
        inputs: inputs2,
        outputs: outputs2,
        fee_strategy: vec![],
        user_fee_increase: 0,
        input_witnesses: vec![],
    };

    // Get signable bytes for both
    let st1: StateTransition = transition1.into();
    let st2: StateTransition = transition2.into();

    let bytes1 = st1.signable_bytes().expect("should get signable bytes");
    let bytes2 = st2.signable_bytes().expect("should get signable bytes");

    // They should be different due to different nonces
    assert_ne!(
        bytes1, bytes2,
        "Different nonces should produce different signable bytes"
    );
}

// ============================================================================
// P2PQKH Tests
// ============================================================================

/// A transfer from the P2PQKH address of seed 7, whose witness the signer makes in `form`.
async fn signed_p2pqkh_transfer(
    form: P2pqkhWitnessForm,
    platform_version: &PlatformVersion,
) -> (
    PlatformAddress,
    AddressPublicKey,
    AddressFundsTransferTransitionV0,
) {
    let mut signer = TestAddressSigner::new();
    let input_address = signer.add_p2pqkh([7u8; 32], form);
    let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7u8; 32])
        .expect("expected a public key");

    let mut inputs = BTreeMap::new();
    inputs.insert(input_address, (1u32, 1000u64));
    let mut outputs = BTreeMap::new();
    outputs.insert(PlatformAddress::P2pqkh([99u8; 32]), 900u64);

    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![],
        &signer,
        0,
        platform_version,
    )
    .await
    .expect("should create signed transition");
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(transition)) =
        state_transition
    else {
        panic!("Expected AddressFundsTransfer transition");
    };
    (input_address, public_key, transition)
}

#[tokio::test]
async fn should_verify_a_p2pqkh_witness_that_carries_the_public_key() {
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    ] {
        let (input_address, public_key, transition) =
            signed_p2pqkh_transfer(form, get_platform_version()).await;
        assert!(transition.input_witnesses[0].is_p2pqkh());
        assert_eq!(transition.input_witnesses[0].p2pqkh_form(), Some(form));
        verify_transition_signatures(&transition).expect("the witness should verify");

        // Only the witness that asks has a key to store.
        let to_store = transition.public_keys_to_store();
        if form == P2pqkhWitnessForm::CarriesPublicKeyToStore {
            assert_eq!(to_store, [(input_address, public_key)].into());
        } else {
            assert!(to_store.is_empty());
        }
    }
}

/// The witnesses of a transition are not part of what it signs, so anyone who relays one
/// can rewrite them. The request to store the key is bound by the signature all the same:
/// set on a witness that did not ask, or cleared on one that did, the witness does not
/// verify. Otherwise a relayer could make a spender pay for storage they did not ask for.
#[tokio::test]
async fn should_not_verify_a_p2pqkh_witness_whose_store_request_was_changed() {
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    ] {
        let (_, _, mut transition) = signed_p2pqkh_transfer(form, get_platform_version()).await;
        let AddressWitness::P2pqkh {
            store_public_key, ..
        } = &mut transition.input_witnesses[0]
        else {
            panic!("expected a P2pqkh witness");
        };
        *store_public_key = !*store_public_key;
        let error = verify_transition_signatures(&transition).expect_err("should not verify");
        assert!(
            error.to_string().contains("signature verification failed"),
            "{error}"
        );
    }
}

/// A witness that leaves the public key out verifies with the key stored for its address,
/// and with nothing else: not without a stored key, and not when it is rewritten into a
/// witness that carries the key, or the other way around.
#[tokio::test]
async fn should_verify_a_p2pqkh_witness_without_the_public_key_only_with_the_stored_key() {
    let platform_version = get_platform_version();
    let (input_address, public_key, transition) =
        signed_p2pqkh_transfer(P2pqkhWitnessForm::UsesStoredPublicKey, platform_version).await;
    let state_transition: StateTransition = transition.clone().into();
    let signable_bytes = state_transition
        .signable_bytes()
        .expect("expected signable bytes");
    let witness = &transition.input_witnesses[0];
    assert!(witness.uses_stored_public_key());
    assert!(transition.public_keys_to_store().is_empty());

    // No stored key at hand.
    let error = input_address
        .verify_bytes_against_witness(witness, None, &signable_bytes, platform_version)
        .expect_err("should not verify without the stored key");
    assert!(error.to_string().contains("none is stored"), "{error}");

    // The stored key.
    let operations = input_address
        .verify_bytes_against_witness(
            witness,
            Some(&public_key),
            &signable_bytes,
            platform_version,
        )
        .expect("should verify with the stored key");
    assert_eq!(operations.public_key_hash_blocks, 0);
    assert_eq!(
        operations.keyed_signature_verifications,
        [(KeyType::ML_DSA_65, 1)].into()
    );

    // Another key, handed in for this address: the owner's signature does not verify with
    // it. The stored key is not hashed to the address here, so this is the signature
    // failing and not a check of the key: the caller vouches that the key it hands in is the
    // one stored under the address, and Drive stores a key only under the address it hashes
    // to.
    let other_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[8u8; 32])
        .expect("expected a public key");
    let error = input_address
        .verify_bytes_against_witness(witness, Some(&other_key), &signable_bytes, platform_version)
        .expect_err("should not verify with another key");
    assert!(error.to_string().contains("verification failed"), "{error}");

    // The same signature behind the public key, as a witness that carries it.
    let AddressWitness::P2pqkhStoredKey { signature, .. } = witness else {
        panic!("expected a witness without the public key");
    };
    for store_public_key in [false, true] {
        let carrying = AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: public_key.data().clone(),
            signature: signature.clone(),
            store_public_key,
        };
        assert!(input_address
            .verify_bytes_against_witness(&carrying, None, &signable_bytes, platform_version)
            .is_err());
    }

    // And the signature of a witness that carries the key, with the key taken off.
    let (_, _, carrying) =
        signed_p2pqkh_transfer(P2pqkhWitnessForm::CarriesPublicKey, platform_version).await;
    let AddressWitness::P2pqkh { signature, .. } = &carrying.input_witnesses[0] else {
        panic!("expected a witness that carries the public key");
    };
    let stripped = AddressWitness::P2pqkhStoredKey {
        key_type: KeyType::ML_DSA_65,
        signature: signature.clone(),
    };
    assert!(input_address
        .verify_bytes_against_witness(
            &stripped,
            Some(&public_key),
            &signable_bytes,
            platform_version,
        )
        .is_err());
}

#[tokio::test]
async fn should_not_verify_a_p2pqkh_witness_of_another_key_or_another_key_type() {
    let platform_version = get_platform_version();
    let (input_address, public_key, transition) =
        signed_p2pqkh_transfer(P2pqkhWitnessForm::CarriesPublicKey, platform_version).await;
    let state_transition: StateTransition = transition.clone().into();
    let signable_bytes = state_transition
        .signable_bytes()
        .expect("expected signable bytes");

    // A valid witness of another key does not spend from this address.
    let other = AddressWitness::p2pqkh_from_private_key(
        KeyType::ML_DSA_65,
        &[8u8; 32],
        &signable_bytes,
        false,
    )
    .expect("expected a witness");
    let error = input_address
        .verify_bytes_against_witness(&other, None, &signable_bytes, platform_version)
        .expect_err("should not verify");
    assert!(error.to_string().contains("does not hash"), "{error}");

    // The key type is inside the hash: the same key under another type is not this address's.
    let AddressWitness::P2pqkh { signature, .. } = &transition.input_witnesses[0] else {
        panic!("expected a witness that carries the public key");
    };
    for key_type in [KeyType::ML_DSA_65_HASH256, KeyType::ECDSA_SECP256K1] {
        let renamed = AddressWitness::P2pqkh {
            key_type,
            public_key: public_key.data().clone(),
            signature: signature.clone(),
            store_public_key: false,
        };
        let error = input_address
            .verify_bytes_against_witness(&renamed, None, &signable_bytes, platform_version)
            .expect_err("should not verify");
        assert!(error.to_string().contains("does not take a key"), "{error}");
    }

    // A witness of an earlier address type does not spend from a P2PQKH address, and a
    // P2PQKH witness does not spend from one of those.
    let p2pkh_witness = AddressWitness::P2pkh {
        signature: BinaryData::new(vec![0; 65]),
    };
    assert!(input_address
        .verify_bytes_against_witness(&p2pkh_witness, None, &signable_bytes, platform_version)
        .is_err());
    for address in [
        PlatformAddress::P2pkh([1u8; 20]),
        PlatformAddress::P2sh([1u8; 20]),
    ] {
        assert!(address
            .verify_bytes_against_witness(
                &transition.input_witnesses[0],
                None,
                &signable_bytes,
                platform_version
            )
            .is_err());
    }
}

/// A transition that names a P2PQKH address or carries a witness of one is active from
/// protocol version 16: before it a node refuses the bytes, as software that cannot decode
/// them does.
#[tokio::test]
async fn should_activate_a_transition_naming_a_p2pqkh_address_at_protocol_version_16() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");

    // Spending from a P2PQKH address, and only paying to one from a P2PKH address.
    let (_, _, spending) =
        signed_p2pqkh_transfer(P2pqkhWitnessForm::CarriesPublicKey, version_16).await;
    let mut signer = TestAddressSigner::new();
    let p2pkh_input = signer.add_p2pkh([1u8; 32]);
    let paying = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(p2pkh_input, (1u32, 1000u64))].into(),
        [(PlatformAddress::P2pqkh([99u8; 32]), 900u64)].into(),
        vec![],
        &signer,
        0,
        version_16,
    )
    .await
    .expect("should create signed transition");
    let to_p2pkh = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(p2pkh_input, (1u32, 1000u64))].into(),
        [(PlatformAddress::P2pkh([99u8; 20]), 900u64)].into(),
        vec![],
        &signer,
        0,
        version_16,
    )
    .await
    .expect("should create signed transition");

    for state_transition in [StateTransition::from(spending), paying] {
        // From the version that has the address type to the latest version, whichever it is.
        assert_eq!(
            state_transition.active_version_range(),
            POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        let bytes = state_transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(_))
        ));
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected to decode at protocol version 16"),
            state_transition
        );
    }
    // A transfer between the earlier address types is active where it was.
    assert_eq!(
        to_p2pkh.active_version_range(),
        ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
    );
}

/// The size of a transfer from P2PQKH addresses, against the limit a network sets: a witness
/// that carries an ML-DSA-65 key takes 5,270 bytes and one that leaves it out 3,314.
#[tokio::test]
async fn should_fit_a_p2pqkh_transfer_in_the_state_transition_size_limit() {
    let platform_version = get_platform_version();
    let max_size = platform_version.system_limits.max_state_transition_size as usize;
    let mut sizes = Vec::new();
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    ] {
        let (_, _, transition) = signed_p2pqkh_transfer(form, platform_version).await;
        let witness_size =
            bincode::encode_to_vec(&transition.input_witnesses[0], bincode::config::standard())
                .expect("expected to encode the witness")
                .len();
        let transition_size = StateTransition::from(transition)
            .serialize_to_bytes()
            .expect("expected to serialize")
            .len();
        assert!(
            transition_size <= max_size,
            "{transition_size} > {max_size}"
        );
        sizes.push(witness_size);
    }
    // Discriminant, key type, the key behind its two byte length, the signature behind its
    // three byte length, and the flag; then the same without the key and the flag.
    assert_eq!(sizes, [1 + 1 + 3 + 1952 + 3 + 3309 + 1, 1 + 1 + 3 + 3309]);
}

// ============================================================================
// P2PQSH Tests
// ============================================================================

const ML_DSA: KeyType = KeyType::ML_DSA_65;
const SLH_DSA: KeyType = KeyType::SLH_DSA_SHA2_128S;

/// A transfer from the P2PQSH address of the set of `threshold` and `keys`, signed by the
/// keys at `signers`, with its signable bytes.
async fn signed_p2pqsh_transfer(
    threshold: u8,
    keys: &[(KeyType, [u8; 32])],
    signers: &[usize],
) -> (PlatformAddress, AddressWitness, Vec<u8>) {
    let mut signer = TestAddressSigner::new();
    let input_address = signer.add_p2pqsh(threshold, keys, signers);
    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(input_address, (1u32, 1000u64))].into(),
        [(PlatformAddress::P2pqkh([99u8; 32]), 900u64)].into(),
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");
    let signable_bytes = state_transition
        .signable_bytes()
        .expect("expected signable bytes");
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(transition)) =
        state_transition
    else {
        panic!("Expected AddressFundsTransfer transition");
    };
    (
        input_address,
        transition.input_witnesses[0].clone(),
        signable_bytes,
    )
}

fn verify_p2pqsh(
    address: &PlatformAddress,
    witness: &AddressWitness,
    signable_bytes: &[u8],
) -> Result<crate::address_funds::AddressWitnessVerificationOperations, String> {
    address
        .verify_bytes_against_witness(witness, None, signable_bytes, get_platform_version())
        .map_err(|e| e.to_string())
}

/// Two of three ML-DSA-65 keys: the two that sign give their keys, the third its hash.
#[tokio::test]
async fn should_verify_a_p2pqsh_witness_signed_by_threshold_keys_of_its_set() {
    let keys = [(ML_DSA, [1; 32]), (ML_DSA, [2; 32]), (ML_DSA, [3; 32])];
    for signers in [[0, 1], [0, 2], [1, 2]] {
        let (address, witness, signable_bytes) = signed_p2pqsh_transfer(2, &keys, &signers).await;
        assert!(address.is_p2pqsh());
        assert!(witness.is_p2pqsh());
        let AddressWitness::P2pqsh {
            threshold,
            keys: witness_keys,
        } = &witness
        else {
            panic!("expected a P2pqsh witness");
        };
        assert_eq!(*threshold, 2);
        assert_eq!(
            witness_keys
                .iter()
                .map(P2pqshKeyWitness::signs)
                .collect::<Vec<_>>(),
            (0..3)
                .map(|index| signers.contains(&index))
                .collect::<Vec<_>>()
        );

        let operations = verify_p2pqsh(&address, &witness, &signable_bytes).expect("should verify");
        assert_eq!(
            operations.keyed_signature_verifications,
            [(ML_DSA, 2)].into()
        );
        assert_eq!(operations.ecdsa_signature_verifications, 0);
        assert_eq!(operations.message_hash_count, 0);
        // Two keys of 1 + 1,952 bytes hashed, 31 blocks each, and the set of
        // 2 + 3 * 33 bytes, 2 blocks. The block of each tag is a constant.
        assert_eq!(operations.public_key_hash_blocks, 2 * 31 + 2);
        assert_eq!(witness.post_quantum_signing_key_types(), [ML_DSA, ML_DSA]);
    }
}

/// A key with a backup of another scheme: either spends, and the spend is gated by the
/// scheme that signed it alone.
#[tokio::test]
async fn should_spend_from_a_one_of_two_p2pqsh_set_with_either_key() {
    let keys = [(ML_DSA, [1; 32]), (SLH_DSA, [2; 32])];
    for (signer, key_type) in [(0, ML_DSA), (1, SLH_DSA)] {
        let (address, witness, signable_bytes) = signed_p2pqsh_transfer(1, &keys, &[signer]).await;
        verify_p2pqsh(&address, &witness, &signable_bytes).expect("should verify");
        assert_eq!(witness.post_quantum_signing_key_types(), [key_type]);
    }
}

#[tokio::test]
async fn should_not_verify_a_p2pqsh_witness_signed_by_fewer_or_more_keys_than_its_threshold() {
    let keys = [(ML_DSA, [1; 32]), (ML_DSA, [2; 32]), (ML_DSA, [3; 32])];
    for signers in [&[0][..], &[0, 1, 2][..], &[][..]] {
        let (address, witness, signable_bytes) = signed_p2pqsh_transfer(2, &keys, signers).await;
        let error = verify_p2pqsh(&address, &witness, &signable_bytes).expect_err("should fail");
        assert!(error.contains("exactly that many sign"), "{error}");
    }
}

/// The address commits to the threshold, to each key and to their order: a witness that
/// changes any of them is of another address.
#[tokio::test]
async fn should_not_verify_a_p2pqsh_witness_of_another_set_than_the_address() {
    let keys = [(ML_DSA, [1; 32]), (ML_DSA, [2; 32]), (ML_DSA, [3; 32])];
    let (address, witness, signable_bytes) = signed_p2pqsh_transfer(2, &keys, &[0, 1]).await;
    let AddressWitness::P2pqsh {
        threshold,
        keys: witness_keys,
    } = witness
    else {
        panic!("expected a P2pqsh witness");
    };

    // A lower threshold, with the signatures to meet it.
    let (_, one_of_three, _) = signed_p2pqsh_transfer(1, &keys, &[0]).await;
    let error = verify_p2pqsh(&address, &one_of_three, &signable_bytes).expect_err("should fail");
    assert!(error.contains("does not hash to the address"), "{error}");

    // The keys in another order.
    let mut reordered = witness_keys.clone();
    reordered.swap(0, 2);
    let error = verify_p2pqsh(
        &address,
        &AddressWitness::P2pqsh {
            threshold,
            keys: reordered,
        },
        &signable_bytes,
    )
    .expect_err("should fail");
    assert!(error.contains("does not hash to the address"), "{error}");

    // The key that does not sign left out.
    let error = verify_p2pqsh(
        &address,
        &AddressWitness::P2pqsh {
            threshold,
            keys: witness_keys[..2].to_vec(),
        },
        &signable_bytes,
    )
    .expect_err("should fail");
    assert!(error.contains("does not hash to the address"), "{error}");

    // Another key in the place of one that signs, with its own valid signature.
    let (_, other, _) =
        signed_p2pqsh_transfer(2, &[(ML_DSA, [9; 32]), keys[1], keys[2]], &[0, 1]).await;
    let error = verify_p2pqsh(&address, &other, &signable_bytes).expect_err("should fail");
    assert!(error.contains("does not hash to the address"), "{error}");
}

/// A set no address should be spent from does not verify, though the witness hashes to the
/// address and every signature is valid: a key of a type a set may not hold, and more keys
/// than a set may hold.
#[tokio::test]
async fn should_not_verify_a_p2pqsh_witness_of_a_set_that_breaks_the_rules() {
    // An ECDSA_SECP256K1 key beside an ML-DSA-65 key that signs: the set hashes to the
    // address and the signature is valid, and a set does not take the ECDSA key.
    let signable_bytes = b"signable";
    let ml_dsa_public_key = AddressKeySet::public_key_from_private_key(ML_DSA, &[2; 32])
        .expect("expected a public key");
    let ml_dsa_key_hash =
        AddressKeySet::key_hash(ML_DSA, &ml_dsa_public_key).expect("expected a key hash");
    let ecdsa_key_hash = [1; 32];
    let address = p2pqsh_address_of_key_hashes(
        1,
        &[
            (KeyType::ECDSA_SECP256K1, ecdsa_key_hash),
            (ML_DSA, ml_dsa_key_hash),
        ],
    );
    let PlatformAddress::P2pqsh(address_hash) = address else {
        unreachable!("p2pqsh_address_of_key_hashes gives a P2pqsh address");
    };
    let ml_dsa_signature = AddressKeySet::sign(ML_DSA, &[2; 32], &address_hash, signable_bytes)
        .expect("expected to sign");
    let ml_dsa_signing = P2pqshKeyWitness::Signature {
        key_type: ML_DSA,
        public_key: ml_dsa_public_key.clone().into(),
        signature: ml_dsa_signature.into(),
    };
    let witness = AddressWitness::P2pqsh {
        threshold: 1,
        keys: vec![
            P2pqshKeyWitness::Hash {
                key_type: KeyType::ECDSA_SECP256K1,
                key_hash: platform_value::Bytes32::new(ecdsa_key_hash),
            },
            ml_dsa_signing.clone(),
        ],
    };
    let error = verify_p2pqsh(&address, &witness, signable_bytes).expect_err("should fail");
    assert!(error.contains("does not take a key of type"), "{error}");
    // Nor when the ECDSA key signs: its key has no hash in a set.
    let witness = AddressWitness::P2pqsh {
        threshold: 2,
        keys: vec![
            P2pqshKeyWitness::Signature {
                key_type: KeyType::ECDSA_SECP256K1,
                public_key: BinaryData::new(vec![2; 33]),
                signature: BinaryData::new(vec![0x1f; 65]),
            },
            ml_dsa_signing,
        ],
    };
    let error = verify_p2pqsh(&address, &witness, signable_bytes).expect_err("should fail");
    assert!(error.contains("does not take a key of type"), "{error}");

    // One key more than a set may hold, before anything is hashed.
    let max = get_platform_version()
        .system_limits
        .max_p2pqsh_keys
        .expect("expected a limit");
    let too_many: Vec<(KeyType, [u8; 32])> = (0..=max).map(|seed| (SLH_DSA, [seed; 32])).collect();
    let address = PlatformAddress::P2pqsh([7; 32]);
    let witness = AddressWitness::P2pqsh {
        threshold: 1,
        keys: too_many
            .iter()
            .map(|(key_type, seed)| P2pqshKeyWitness::Hash {
                key_type: *key_type,
                key_hash: platform_value::Bytes32::new(*seed),
            })
            .collect(),
    };
    let error = verify_p2pqsh(&address, &witness, b"signable").expect_err("should fail");
    assert!(
        error.contains(&format!("it holds from 1 to {max}")),
        "{error}"
    );

    // A key of a type a set may not hold.
    let witness = AddressWitness::P2pqsh {
        threshold: 1,
        keys: vec![P2pqshKeyWitness::Hash {
            key_type: KeyType::ML_DSA_65_HASH256,
            key_hash: platform_value::Bytes32::new([1; 32]),
        }],
    };
    let error = verify_p2pqsh(&address, &witness, b"signable").expect_err("should fail");
    assert!(error.contains("does not take a key of type"), "{error}");

    // No set at all before the address type exists.
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (address, witness, signable_bytes) =
        signed_p2pqsh_transfer(1, &[(ML_DSA, [1; 32])], &[0]).await;
    assert!(address
        .verify_bytes_against_witness(&witness, None, &signable_bytes, version_15)
        .is_err());
}

/// A set holding one key twice does not verify, though the witness hashes to the address and
/// both of its signatures are valid: one key would meet a threshold of two.
#[tokio::test]
async fn should_not_verify_a_p2pqsh_witness_of_a_set_holding_a_key_twice() {
    let keys = [(ML_DSA, [1; 32]), (ML_DSA, [1; 32])];
    let (address, witness, signable_bytes) = signed_p2pqsh_transfer(2, &keys, &[0, 1]).await;
    let PlatformAddress::P2pqsh(address_hash) = address else {
        panic!("expected a P2pqsh address");
    };
    let AddressWitness::P2pqsh {
        keys: witness_keys, ..
    } = &witness
    else {
        panic!("expected a P2pqsh witness");
    };
    // Each signature is valid for the set on its own.
    for key in witness_keys {
        let P2pqshKeyWitness::Signature {
            key_type,
            public_key,
            signature,
        } = key
        else {
            panic!("expected both keys to sign");
        };
        AddressKeySet::verify_signature(
            *key_type,
            public_key.as_slice(),
            &address_hash,
            &signable_bytes,
            signature.as_slice(),
        )
        .expect("expected a valid signature");
    }
    let error = verify_p2pqsh(&address, &witness, &signable_bytes).expect_err("should fail");
    assert!(error.contains("more than once"), "{error}");
}

/// The signature of the first key of a witness, which signs.
fn first_key_signature_mut(witness: &mut AddressWitness) -> &mut BinaryData {
    let AddressWitness::P2pqsh { keys, .. } = witness else {
        panic!("expected a P2pqsh witness");
    };
    let P2pqshKeyWitness::Signature { signature, .. } = &mut keys[0] else {
        panic!("expected the first key to sign");
    };
    signature
}

/// Two sets that hold the same key, both inputs of one transfer: the signature the key made
/// for one set does not verify for the other, so one signature does not count for both.
#[tokio::test]
async fn should_not_verify_a_signature_made_for_another_p2pqsh_set_holding_the_key() {
    let shared = (ML_DSA, [1; 32]);
    let mut signer = TestAddressSigner::new();
    let first = signer.add_p2pqsh(1, &[shared, (ML_DSA, [2; 32])], &[0]);
    let second = signer.add_p2pqsh(1, &[shared, (ML_DSA, [3; 32])], &[0]);
    let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(first, (1u32, 1000u64)), (second, (1u32, 1000u64))].into(),
        [(PlatformAddress::P2pqkh([99u8; 32]), 1900u64)].into(),
        vec![],
        &signer,
        0,
        get_platform_version(),
    )
    .await
    .expect("should create signed transition");
    let signable_bytes = state_transition
        .signable_bytes()
        .expect("expected signable bytes");
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(transition)) =
        state_transition
    else {
        panic!("Expected AddressFundsTransfer transition");
    };
    // Each set's own signature verifies.
    verify_transition_signatures(&transition).expect("should verify");
    let witness_of = |address: &PlatformAddress| -> AddressWitness {
        let index = transition
            .inputs
            .keys()
            .position(|input| input == address)
            .expect("expected the address to be an input");
        transition.input_witnesses[index].clone()
    };

    for (address, other) in [(first, second), (second, first)] {
        let mut for_the_other = witness_of(&other);
        let mut witness = witness_of(&address);
        assert_ne!(
            first_key_signature_mut(&mut witness),
            first_key_signature_mut(&mut for_the_other)
        );
        *first_key_signature_mut(&mut witness) =
            first_key_signature_mut(&mut for_the_other).clone();
        let error = verify_p2pqsh(&address, &witness, &signable_bytes).expect_err("should fail");
        assert!(error.contains("signature verification failed"), "{error}");
    }
}

/// A signature made for a set is not a witness of the address of the same key, and a
/// witness of that address is not a signature for a set.
#[tokio::test]
async fn should_not_verify_a_p2pqsh_signature_made_for_another_kind_of_address() {
    // The key of a P2PQKH address, as the one key of a set.
    let (set_address, set_witness, signable_bytes) =
        signed_p2pqsh_transfer(1, &[(ML_DSA, [7; 32])], &[0]).await;
    let AddressWitness::P2pqsh { keys, .. } = &set_witness else {
        panic!("expected a P2pqsh witness");
    };
    let P2pqshKeyWitness::Signature {
        public_key,
        signature,
        ..
    } = &keys[0]
    else {
        panic!("expected a key that signs");
    };
    let own_address = AddressPublicKey::from_private_key(ML_DSA, &[7; 32])
        .expect("expected a public key")
        .address();
    for store_public_key in [false, true] {
        let as_p2pqkh = AddressWitness::P2pqkh {
            key_type: ML_DSA,
            public_key: public_key.clone(),
            signature: signature.clone(),
            store_public_key,
        };
        assert!(own_address
            .verify_bytes_against_witness(&as_p2pqkh, None, &signable_bytes, get_platform_version())
            .is_err());
    }

    // And the signature of a P2PQKH witness in the place of the set's.
    let own_witness =
        AddressWitness::p2pqkh_from_private_key(ML_DSA, &[7; 32], &signable_bytes, false)
            .expect("expected a witness");
    let AddressWitness::P2pqkh {
        signature: own_signature,
        ..
    } = own_witness
    else {
        panic!("expected a P2pqkh witness");
    };
    let with_own_signature = AddressWitness::P2pqsh {
        threshold: 1,
        keys: vec![P2pqshKeyWitness::Signature {
            key_type: ML_DSA,
            public_key: public_key.clone(),
            signature: own_signature,
        }],
    };
    let error =
        verify_p2pqsh(&set_address, &with_own_signature, &signable_bytes).expect_err("should fail");
    assert!(error.contains("signature verification failed"), "{error}");

    // A witness of another address type does not spend from a P2PQSH address.
    let p2pkh_witness = AddressWitness::P2pkh {
        signature: BinaryData::new(vec![0; 65]),
    };
    let error = verify_p2pqsh(&set_address, &p2pkh_witness, &signable_bytes).expect_err("fails");
    assert!(
        error.contains("P2PQSH address requires P2pqsh witness, got P2pkh"),
        "{error}"
    );
    let error = verify_p2pqsh(&own_address, &set_witness, &signable_bytes).expect_err("fails");
    assert!(
        error.contains("P2PQKH address requires P2pqkh witness, got P2pqsh"),
        "{error}"
    );
}

/// A transition that names a P2PQSH address or carries a witness of one is active from
/// protocol version 16.
#[tokio::test]
async fn should_activate_a_transition_naming_a_p2pqsh_address_at_protocol_version_16() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
    let mut signer = TestAddressSigner::new();
    let p2pkh_input = signer.add_p2pkh([1u8; 32]);
    let set_input = signer.add_p2pqsh(1, &[(ML_DSA, [1; 32])], &[0]);
    for (input, output) in [
        (set_input, PlatformAddress::P2pkh([99u8; 20])),
        (p2pkh_input, PlatformAddress::P2pqsh([99u8; 32])),
    ] {
        let state_transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            [(input, (1u32, 1000u64))].into(),
            [(output, 900u64)].into(),
            vec![],
            &signer,
            0,
            version_16,
        )
        .await
        .expect("should create signed transition");
        // From the version that has the address type to the latest version, whichever it is.
        assert_eq!(
            state_transition.active_version_range(),
            POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        let bytes = state_transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(_))
        ));
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected to decode at protocol version 16"),
            state_transition
        );
    }
}

// ============================================================================
// ML_DSA_65_ECDSA_P384 (composite) keys in P2PQKH and P2PQSH addresses
// ============================================================================

const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;

/// The private key of a composite key: the ML-DSA-65 seed `07…07`, then the P-384 scalar
/// `07…07`.
const COMPOSITE_PRIVATE_KEY: [u8; 80] = [7; 80];

/// A transfer from `input`, not yet signed, and its signable bytes.
fn unsigned_transfer_from(input: PlatformAddress) -> (AddressFundsTransferTransitionV0, Vec<u8>) {
    let transition = AddressFundsTransferTransitionV0 {
        inputs: [(input, (1u32, 1000u64))].into(),
        outputs: [(PlatformAddress::P2pqkh([99u8; 32]), 900u64)].into(),
        fee_strategy: vec![],
        user_fee_increase: 0,
        input_witnesses: vec![],
    };
    let signable_bytes = StateTransition::from(transition.clone())
        .signable_bytes()
        .expect("expected signable bytes");
    (transition, signable_bytes)
}

/// A P2PQKH address of a composite key is spent with each form of witness as one of an
/// ML-DSA-65 key is: the key it carries is hashed to the address, 32 SHA-256 blocks, and one
/// signature is verified at the cost of its key type; the witness that leaves the key out
/// verifies with the stored key alone.
#[test]
fn should_verify_the_p2pqkh_witnesses_of_a_composite_key() {
    let platform_version = get_platform_version();
    let public_key = AddressPublicKey::from_private_key(COMPOSITE, &COMPOSITE_PRIVATE_KEY)
        .expect("expected a public key");
    let address = public_key.address();
    let (mut transition, signable_bytes) = unsigned_transfer_from(address);

    for store_public_key in [false, true] {
        let witness = AddressWitness::p2pqkh_from_private_key(
            COMPOSITE,
            &COMPOSITE_PRIVATE_KEY,
            &signable_bytes,
            store_public_key,
        )
        .expect("expected a witness");
        let operations = address
            .verify_bytes_against_witness(&witness, None, &signable_bytes, platform_version)
            .expect("the witness should verify");
        assert_eq!(operations.public_key_hash_blocks, 32);
        assert_eq!(
            operations.keyed_signature_verifications,
            [(COMPOSITE, 1)].into()
        );
        assert_eq!(operations.ecdsa_signature_verifications, 0);
        assert_eq!(operations.message_hash_count, 0);

        transition.input_witnesses = vec![witness.clone()];
        let to_store = transition.public_keys_to_store();
        if store_public_key {
            assert_eq!(to_store, [(address, public_key.clone())].into());
        } else {
            assert!(to_store.is_empty());
        }

        // The request to store the key is bound by both halves of the signature.
        let AddressWitness::P2pqkh {
            key_type,
            public_key: carried,
            signature,
            ..
        } = witness
        else {
            panic!("expected a witness that carries the public key");
        };
        let flipped = AddressWitness::P2pqkh {
            key_type,
            public_key: carried,
            signature,
            store_public_key: !store_public_key,
        };
        let error = address
            .verify_bytes_against_witness(&flipped, None, &signable_bytes, platform_version)
            .expect_err("should not verify");
        assert!(
            error.to_string().contains("signature verification failed"),
            "{error}"
        );
    }

    let stored = AddressWitness::p2pqkh_stored_key_from_private_key(
        COMPOSITE,
        &COMPOSITE_PRIVATE_KEY,
        &signable_bytes,
    )
    .expect("expected a witness");
    let error = address
        .verify_bytes_against_witness(&stored, None, &signable_bytes, platform_version)
        .expect_err("should not verify without the stored key");
    assert!(error.to_string().contains("none is stored"), "{error}");
    let operations = address
        .verify_bytes_against_witness(
            &stored,
            Some(&public_key),
            &signable_bytes,
            platform_version,
        )
        .expect("should verify with the stored key");
    assert_eq!(operations.public_key_hash_blocks, 0);
    assert_eq!(
        operations.keyed_signature_verifications,
        [(COMPOSITE, 1)].into()
    );
}

/// A composite key and the ML-DSA-65 key of the same seed are two keys with two addresses.
/// A witness of one does not spend from the address of the other, whichever key type it
/// names, and neither half of a composite key spends from the composite address by itself.
#[test]
fn should_not_spend_from_a_composite_address_with_one_half_or_from_a_half_with_the_composite() {
    let platform_version = get_platform_version();
    let composite_key = AddressPublicKey::from_private_key(COMPOSITE, &COMPOSITE_PRIVATE_KEY)
        .expect("expected a public key");
    let ml_dsa_key =
        AddressPublicKey::from_private_key(ML_DSA, &[7; 32]).expect("expected a public key");
    let composite_address = composite_key.address();
    let ml_dsa_address = ml_dsa_key.address();
    assert_ne!(composite_address, ml_dsa_address);

    let (_, signable_bytes) = unsigned_transfer_from(composite_address);
    let composite_witness = AddressWitness::p2pqkh_from_private_key(
        COMPOSITE,
        &COMPOSITE_PRIVATE_KEY,
        &signable_bytes,
        false,
    )
    .expect("expected a witness");
    let ml_dsa_witness =
        AddressWitness::p2pqkh_from_private_key(ML_DSA, &[7; 32], &signable_bytes, false)
            .expect("expected a witness");
    let AddressWitness::P2pqkh {
        signature: composite_signature,
        ..
    } = &composite_witness
    else {
        panic!("expected a witness that carries the public key");
    };

    let refusal = |address: &PlatformAddress, witness: &AddressWitness| {
        address
            .verify_bytes_against_witness(witness, None, &signable_bytes, platform_version)
            .expect_err("should not verify")
            .to_string()
    };
    // The ML-DSA-65 half, as its own witness, is the witness of another address.
    let error = refusal(&composite_address, &ml_dsa_witness);
    assert!(error.contains("does not hash"), "{error}");
    let error = refusal(&ml_dsa_address, &composite_witness);
    assert!(error.contains("does not hash"), "{error}");

    // The composite key under the key type of its first half is not an ML-DSA-65 key, and
    // its first half under the composite key type is not a composite key.
    let composite_named_ml_dsa = AddressWitness::P2pqkh {
        key_type: ML_DSA,
        public_key: composite_key.data().clone(),
        signature: composite_signature.clone(),
        store_public_key: false,
    };
    let error = refusal(&composite_address, &composite_named_ml_dsa);
    assert!(error.contains("the public key is 2001 bytes"), "{error}");
    let half_named_composite = AddressWitness::P2pqkh {
        key_type: COMPOSITE,
        public_key: ml_dsa_key.data().clone(),
        signature: composite_signature.clone(),
        store_public_key: false,
    };
    let error = refusal(&composite_address, &half_named_composite);
    assert!(error.contains("the public key is 1952 bytes"), "{error}");

    // The composite key with the ML-DSA-65 half of its signature alone.
    let half_signed = AddressWitness::P2pqkh {
        key_type: COMPOSITE,
        public_key: composite_key.data().clone(),
        signature: BinaryData::new(composite_signature.as_slice()[..3309].to_vec()),
        store_public_key: false,
    };
    let error = refusal(&composite_address, &half_signed);
    assert!(error.contains("the signature is 3309 bytes"), "{error}");

    // A P-384 key by itself is not a key an address takes.
    let p384_alone = AddressWitness::P2pqkh {
        key_type: KeyType::ECDSA_P384,
        public_key: BinaryData::new(composite_key.data().as_slice()[1952..].to_vec()),
        signature: BinaryData::new(composite_signature.as_slice()[3309..].to_vec()),
        store_public_key: false,
    };
    let error = refusal(&composite_address, &p384_alone);
    assert!(error.contains("does not take a key"), "{error}");

    // The stored key of a composite address is not used under another key type.
    let stored_named_ml_dsa = AddressWitness::P2pqkhStoredKey {
        key_type: ML_DSA,
        signature: BinaryData::new(composite_signature.as_slice()[..3309].to_vec()),
    };
    let error = composite_address
        .verify_bytes_against_witness(
            &stored_named_ml_dsa,
            Some(&composite_key),
            &signable_bytes,
            platform_version,
        )
        .expect_err("should not verify")
        .to_string();
    assert!(error.contains("names a"), "{error}");
}

/// A node holds the key a witness carries to its size, hashes it to the address, and reads it
/// where it verifies the signature. A composite key whose P-384 half is no point of the curve,
/// carried for the address that is its hash, is refused there: nothing spends from that
/// address. A client is refused the address itself (`AddressPublicKey::new`).
#[test]
fn should_not_spend_from_the_address_of_a_malformed_composite_key() {
    let platform_version = get_platform_version();
    let well_formed = AddressPublicKey::from_private_key(COMPOSITE, &COMPOSITE_PRIVATE_KEY)
        .expect("expected a public key");
    let mut data = well_formed.data().to_vec();
    data[1952] = 0x04;
    assert!(AddressPublicKey::new(COMPOSITE, data.clone()).is_err());
    let malformed = AddressPublicKey::of_size(COMPOSITE, data).expect("expected 2,001 bytes");
    let address = malformed.address();
    assert_ne!(address, well_formed.address());

    let (mut transition, signable_bytes) = unsigned_transfer_from(address);
    let AddressWitness::P2pqkh { signature, .. } = AddressWitness::p2pqkh_from_private_key(
        COMPOSITE,
        &COMPOSITE_PRIVATE_KEY,
        &signable_bytes,
        true,
    )
    .expect("expected a witness") else {
        panic!("expected a witness that carries the public key");
    };
    let witness = AddressWitness::P2pqkh {
        key_type: COMPOSITE,
        public_key: malformed.data().clone(),
        signature,
        store_public_key: true,
    };
    let error = address
        .verify_bytes_against_witness(&witness, None, &signable_bytes, platform_version)
        .expect_err("should not verify");
    assert!(
        error.to_string().contains("signature verification failed"),
        "{error}"
    );
    // The witness asks for the key to be stored. It names it, and it is not stored: only the
    // key of a witness that verified is.
    transition.input_witnesses = vec![witness];
    assert_eq!(
        transition.public_keys_to_store(),
        [(address, malformed)].into()
    );
}

/// The size of a transfer from a P2PQKH address of a composite key, against the limit a
/// network sets: a witness that carries the key takes 5,415 bytes and one that leaves it out
/// 3,410, 145 and 96 more than those of an ML-DSA-65 key.
#[test]
fn should_fit_a_composite_p2pqkh_transfer_in_the_state_transition_size_limit() {
    let platform_version = get_platform_version();
    let max_size = platform_version.system_limits.max_state_transition_size as usize;
    let address = AddressPublicKey::from_private_key(COMPOSITE, &COMPOSITE_PRIVATE_KEY)
        .expect("expected a public key")
        .address();
    let (mut transition, signable_bytes) = unsigned_transfer_from(address);
    let witnesses = [
        AddressWitness::p2pqkh_from_private_key(
            COMPOSITE,
            &COMPOSITE_PRIVATE_KEY,
            &signable_bytes,
            false,
        )
        .expect("expected a witness"),
        AddressWitness::p2pqkh_stored_key_from_private_key(
            COMPOSITE,
            &COMPOSITE_PRIVATE_KEY,
            &signable_bytes,
        )
        .expect("expected a witness"),
    ];
    let mut sizes = Vec::new();
    for witness in witnesses {
        sizes.push(
            bincode::encode_to_vec(&witness, bincode::config::standard())
                .expect("expected to encode the witness")
                .len(),
        );
        transition.input_witnesses = vec![witness];
        let state_transition = StateTransition::from(transition.clone());
        let bytes = state_transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        assert!(bytes.len() <= max_size, "{} > {max_size}", bytes.len());
        // The witness names a key type and an address type of protocol version 16.
        assert_eq!(
            state_transition.active_version_range(),
            POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, platform_version)
                .expect("expected to decode"),
            state_transition
        );
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(
                &bytes,
                PlatformVersion::get(15).expect("expected protocol version 15")
            ),
            Err(ProtocolError::StateTransitionError(_))
        ));
    }
    assert_eq!(sizes, [1 + 1 + 3 + 2001 + 3 + 3405 + 1, 1 + 1 + 3 + 3405]);
}

/// A key set holds a composite key beside keys of the other schemes. Two of three: the
/// composite key signs with its 80 byte private key, under the context that names the set,
/// and its signature is charged at the cost of its own key type.
#[test]
fn should_verify_a_p2pqsh_witness_signed_by_a_composite_key_of_its_set() {
    let platform_version = get_platform_version();
    let ml_dsa_private_key = [1u8; 32];
    let slh_dsa_public_key = AddressKeySet::public_key_from_private_key(SLH_DSA, &[3; 32])
        .expect("expected a public key");
    let keys = [
        (ML_DSA, P2pqshSigningKey::PrivateKey(&ml_dsa_private_key)),
        (
            COMPOSITE,
            P2pqshSigningKey::PrivateKey(&COMPOSITE_PRIVATE_KEY),
        ),
        (SLH_DSA, P2pqshSigningKey::PublicKey(&slh_dsa_public_key)),
    ];
    // The address does not depend on what is signed: built once over nothing to learn it.
    let AddressWitness::P2pqsh {
        keys: unsigned_keys,
        ..
    } = AddressWitness::p2pqsh_from_keys(2, &keys, b"").expect("expected a witness")
    else {
        panic!("expected a P2pqsh witness");
    };
    let set_keys = unsigned_keys
        .iter()
        .map(|key| match key {
            P2pqshKeyWitness::Hash { key_type, key_hash } => AddressKeySetKey {
                key_type: *key_type,
                key_hash: key_hash.to_buffer(),
            },
            P2pqshKeyWitness::Signature {
                key_type,
                public_key,
                ..
            } => AddressKeySetKey {
                key_type: *key_type,
                key_hash: AddressKeySet::key_hash(*key_type, public_key.as_slice())
                    .expect("expected a key hash"),
            },
        })
        .collect();
    let address = AddressKeySet::new(2, set_keys, platform_version)
        .expect("expected a set an address can be spent from")
        .address();

    let (_, signable_bytes) = unsigned_transfer_from(address);
    let witness =
        AddressWitness::p2pqsh_from_keys(2, &keys, &signable_bytes).expect("expected a witness");
    assert_eq!(
        witness.post_quantum_signing_key_types(),
        [ML_DSA, COMPOSITE]
    );
    let operations =
        verify_p2pqsh(&address, &witness, &signable_bytes).expect("the witness should verify");
    assert_eq!(
        operations.keyed_signature_verifications,
        [(ML_DSA, 1), (COMPOSITE, 1)].into()
    );
    // The two revealed keys, 31 and 32 blocks, and the set of three keys, 2 blocks.
    assert_eq!(operations.public_key_hash_blocks, 31 + 32 + 2);

    // The composite key's signature made for its own P2PQKH address is not one for the set.
    let AddressWitness::P2pqkh {
        signature: for_its_address,
        ..
    } = AddressWitness::p2pqkh_from_private_key(
        COMPOSITE,
        &COMPOSITE_PRIVATE_KEY,
        &signable_bytes,
        false,
    )
    .expect("expected a witness")
    else {
        panic!("expected a witness that carries the public key");
    };
    let AddressWitness::P2pqsh { threshold, keys } = witness else {
        panic!("expected a P2pqsh witness");
    };
    let mut replayed = keys.clone();
    let P2pqshKeyWitness::Signature { signature, .. } = &mut replayed[1] else {
        panic!("expected the composite key to sign");
    };
    *signature = for_its_address;
    let error = verify_p2pqsh(
        &address,
        &AddressWitness::P2pqsh {
            threshold,
            keys: replayed,
        },
        &signable_bytes,
    )
    .expect_err("should not verify");
    assert!(error.contains("signature verification failed"), "{error}");
}

/// A transfer is sized before it is signed, with
/// `AddressFundsTransferTransition::from_inputs_with_witnesses`, which selects the transition's
/// format by the same version field as the signing constructor but in a match of its own. At
/// every protocol version the two must know the same formats and build the same transition, or
/// a transfer that can be signed could not be sized.
#[tokio::test]
async fn should_build_with_given_witnesses_the_transition_the_signer_builds_at_every_protocol_version(
) {
    let mut signer = TestAddressSigner::new();
    let input_address = signer.add_p2pkh([1u8; 32]);
    let inputs = BTreeMap::from([(input_address, (1u32, 1000u64))]);
    let outputs = BTreeMap::from([(PlatformAddress::P2pkh([99u8; 20]), 900u64)]);

    for platform_version in PLATFORM_VERSIONS {
        let version = platform_version.protocol_version;
        let signed = AddressFundsTransferTransition::try_from_inputs_with_signer(
            inputs.clone(),
            outputs.clone(),
            vec![],
            &signer,
            0,
            platform_version,
        )
        .await;
        let witnesses = match &signed {
            Ok(StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(v0))) => {
                v0.input_witnesses.clone()
            }
            Ok(other) => panic!("protocol version {version}: not a transfer: {other:?}"),
            Err(_) => Vec::new(),
        };
        let given = AddressFundsTransferTransition::from_inputs_with_witnesses(
            inputs.clone(),
            outputs.clone(),
            vec![],
            witnesses,
            0,
            platform_version,
        );
        match (signed, given) {
            (Ok(signed), Ok(given)) => assert_eq!(signed, given, "protocol version {version}"),
            (Err(_), Err(_)) => {}
            (signed, given) => {
                panic!("protocol version {version}: signing gave {signed:?}, sizing gave {given:?}")
            }
        }
    }
}
