//! Shared test utilities for address-based state transition tests.
//!
//! This module provides common test infrastructure for testing state transitions
//! that involve platform addresses, including signers, address creation helpers,
//! balance setup utilities, and shielded pool state helpers.

use crate::config::{PlatformConfig, PlatformTestConfig};
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::state_transitions::shielded_common::compute_platform_sighash;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness, OrchardAddress,
    P2pqkhWitnessForm, P2pqshSigningKey, PlatformAddress,
};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::dashcore::blockdata::script::ScriptBuf;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::dashcore::hashes::{sha256, Hash};
use dpp::dashcore::PublicKey;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::pricing::{PoolSpend, SpendAmount};
use dpp::shielded::builder::OrchardProver;
use dpp::shielded::compute_minimum_shielded_fee;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shielded_transfer_transition::{
    v0::ShieldedTransferTransitionV0, ShieldedTransferTransition,
};
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::state_transition::StateTransition;
use dpp::version::ProtocolVersion;
use dpp::ProtocolError;
use drive::drive::balances::TOTAL_SYSTEM_CREDITS_STORAGE_KEY;
use drive::drive::shielded::paths::{
    shielded_credit_pool_anchors_path, shielded_credit_pool_notes_path,
    shielded_credit_pool_nullifiers_path, shielded_credit_pool_path, SHIELDED_NOTES_KEY,
    SHIELDED_TOTAL_BALANCE_KEY,
};
use drive::drive::system::misc_path;
use drive::grovedb::Element;
use drive::util::grove_operations::DirectQueryType;
use grovedb_commitment_tree::{
    Anchor, Authorized as OrchardAuthorized, Builder, Bundle, BundleType, DashMemo,
    Flags as OrchardFlags, FullViewingKey, NoteValue, ProvingKey, Scope, SpendingKey,
};
use platform_version::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::HashMap;
use std::sync::OnceLock;

// Re-export commonly used types for convenience
pub use dpp::dashcore::blockdata::opcodes::all::{
    OP_CHECKMULTISIG, OP_CHECKSIG, OP_DROP, OP_PUSHNUM_1, OP_RETURN,
};
pub use dpp::dashcore::blockdata::script::ScriptBuf as TestScriptBuf;
pub use dpp::dashcore::hashes::Hash as TestHash;
#[allow(unused_imports)]
pub use dpp::dashcore::PublicKey as TestPublicKey;
pub use dpp::ProtocolError as TestProtocolError;

// ==========================================
// Test Infrastructure - Signer for Addresses
// ==========================================

/// A P2PKH key entry containing the secret key only
#[derive(Debug, Clone)]
pub struct P2pkhKeyEntry {
    pub secret_key: EcdsaSecretKey,
}

/// A P2SH multisig entry containing multiple secret keys and the redeem script
#[derive(Debug, Clone)]
pub struct P2shMultisigEntry {
    pub threshold: u8,
    pub secret_keys: Vec<EcdsaSecretKey>,
    pub redeem_script: Vec<u8>,
}

/// A P2PQKH entry: the key type, the private key (32 bytes, or the 80 of an
/// ML_DSA_65_ECDSA_P384 key), and the form the signer gives the witnesses of the address
#[derive(Debug, Clone)]
pub struct P2pqkhKeyEntry {
    pub key_type: KeyType,
    pub private_key: Vec<u8>,
    pub witness_form: P2pqkhWitnessForm,
}

/// A P2PQSH key set: its threshold, the key type and the private key of each key (32 bytes,
/// or the 80 of an ML_DSA_65_ECDSA_P384 key), and which of the keys sign the witnesses the
/// signer makes for it
#[derive(Debug, Clone)]
pub struct P2pqshEntry {
    pub threshold: u8,
    pub keys: Vec<(KeyType, Vec<u8>)>,
    pub signers: Vec<usize>,
}

/// The private key a post-quantum address key of `key_type` gets from `seed`: the seed, and
/// for an ML_DSA_65_ECDSA_P384 key the seed followed by its P-384 scalar, which is the seed
/// again as a 384 bit number, so that every seed but zero has one.
pub fn post_quantum_private_key(key_type: KeyType, seed: [u8; 32]) -> Vec<u8> {
    let mut private_key = seed.to_vec();
    if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
        private_key.extend_from_slice(&[0; 16]);
        private_key.extend_from_slice(&seed);
    }
    private_key
}

/// A test signer that can sign for P2PKH, P2SH multisig, P2PQKH and P2PQSH addresses
#[derive(Debug, Default)]
pub struct TestAddressSigner {
    pub p2pqsh_entries: HashMap<[u8; 32], P2pqshEntry>,
    pub p2pkh_keys: HashMap<[u8; 20], P2pkhKeyEntry>,
    pub p2sh_entries: HashMap<[u8; 20], P2shMultisigEntry>,
    pub p2pqkh_keys: HashMap<[u8; 32], P2pqkhKeyEntry>,
}

impl TestAddressSigner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_keypair(seed: [u8; 32]) -> (EcdsaSecretKey, PublicKey) {
        // Hash the seed to ensure it's always a valid secret key
        // (non-zero, less than curve order). Raw seeds like [0u8; 32] are invalid.
        let hashed_seed = sha256::Hash::hash(&seed);
        let secret_key =
            EcdsaSecretKey::from_bytes(hashed_seed.as_byte_array()).expect("valid secret key");
        let raw_public_key = secret_key.public_key();
        let public_key = PublicKey::new(raw_public_key);
        (secret_key, public_key)
    }

    pub fn sign_data(data: &[u8], secret_key: &EcdsaSecretKey) -> Vec<u8> {
        dpp::dashcore::signer::sign(data, secret_key.to_bytes().as_ref())
            .expect("signing should succeed")
            .to_vec()
    }

    pub fn create_multisig_script(threshold: u8, pubkeys: &[PublicKey]) -> Vec<u8> {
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

    pub fn add_p2pkh(&mut self, seed: [u8; 32]) -> PlatformAddress {
        let (secret_key, public_key) = Self::create_keypair(seed);
        let pubkey_hash = *public_key.pubkey_hash().as_byte_array();
        self.p2pkh_keys
            .insert(pubkey_hash, P2pkhKeyEntry { secret_key });
        PlatformAddress::P2pkh(pubkey_hash)
    }

    pub fn add_p2sh_multisig(&mut self, threshold: u8, seeds: &[[u8; 32]]) -> PlatformAddress {
        let keypairs: Vec<_> = seeds.iter().map(|s| Self::create_keypair(*s)).collect();
        let secret_keys: Vec<_> = keypairs.iter().map(|(sk, _)| sk.clone()).collect();
        let public_keys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        let redeem_script = Self::create_multisig_script(threshold, &public_keys);
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = *script_buf.script_hash().as_byte_array();

        self.p2sh_entries.insert(
            script_hash,
            P2shMultisigEntry {
                threshold,
                secret_keys,
                redeem_script,
            },
        );

        PlatformAddress::P2sh(script_hash)
    }

    /// Adds a P2PQKH address of an ML-DSA-65 key. Its witnesses carry the public key and do
    /// not ask for it to be stored, until [`Self::set_p2pqkh_witness_form`] says otherwise.
    pub fn add_p2pqkh(&mut self, seed: [u8; 32]) -> PlatformAddress {
        self.add_p2pqkh_of_key_type(KeyType::ML_DSA_65, seed)
    }

    /// Adds a P2PQKH address of a key of `key_type`, as [`Self::add_p2pqkh`] does. The
    /// private key is the one [`post_quantum_private_key`] gives `seed`.
    pub fn add_p2pqkh_of_key_type(&mut self, key_type: KeyType, seed: [u8; 32]) -> PlatformAddress {
        let private_key = post_quantum_private_key(key_type, seed);
        let public_key = AddressPublicKey::from_private_key(key_type, &private_key)
            .expect("expected a key type an address may use");
        let hash = public_key.hash();
        self.p2pqkh_keys.insert(
            hash,
            P2pqkhKeyEntry {
                key_type,
                private_key,
                witness_form: P2pqkhWitnessForm::CarriesPublicKey,
            },
        );
        PlatformAddress::P2pqkh(hash)
    }

    /// Sets the form of the witnesses this signer makes for a P2PQKH address from now on.
    pub fn set_p2pqkh_witness_form(&mut self, address: &PlatformAddress, form: P2pqkhWitnessForm) {
        let PlatformAddress::P2pqkh(hash) = address else {
            panic!("expected a P2PQKH address");
        };
        self.p2pqkh_keys
            .get_mut(hash)
            .expect("expected a P2PQKH key for the address")
            .witness_form = form;
    }

    /// The public key of a P2PQKH address this signer holds the key of.
    pub fn p2pqkh_public_key(&self, address: &PlatformAddress) -> AddressPublicKey {
        let PlatformAddress::P2pqkh(hash) = address else {
            panic!("expected a P2PQKH address");
        };
        let entry = self
            .p2pqkh_keys
            .get(hash)
            .expect("expected a P2PQKH key for the address");
        AddressPublicKey::from_private_key(entry.key_type, &entry.private_key)
            .expect("expected a public key")
    }

    /// Adds the P2PQSH address of the set of `threshold` and `keys`, each a key type and a
    /// seed, whose private key is the one [`post_quantum_private_key`] gives it. Its witnesses
    /// are signed by the first `threshold` keys, until [`Self::set_p2pqsh_signers`] says
    /// otherwise.
    pub fn add_p2pqsh(&mut self, threshold: u8, keys: &[(KeyType, [u8; 32])]) -> PlatformAddress {
        let keys: Vec<(KeyType, Vec<u8>)> = keys
            .iter()
            .map(|(key_type, seed)| (*key_type, post_quantum_private_key(*key_type, *seed)))
            .collect();
        let set_keys = keys
            .iter()
            .map(|(key_type, private_key)| {
                let public_key = AddressKeySet::public_key_from_private_key(*key_type, private_key)
                    .expect("expected a key type a set may hold");
                AddressKeySetKey {
                    key_type: *key_type,
                    key_hash: AddressKeySet::key_hash(*key_type, &public_key)
                        .expect("expected a key hash"),
                }
            })
            .collect();
        let key_set = AddressKeySet::new(threshold, set_keys, PlatformVersion::latest())
            .expect("expected a set an address can be spent from");
        self.p2pqsh_entries.insert(
            key_set.hash(),
            P2pqshEntry {
                threshold,
                keys,
                signers: (0..usize::from(threshold)).collect(),
            },
        );
        key_set.address()
    }

    /// Sets which keys of a P2PQSH set sign the witnesses this signer makes from now on.
    pub fn set_p2pqsh_signers(&mut self, address: &PlatformAddress, signers: &[usize]) {
        let PlatformAddress::P2pqsh(hash) = address else {
            panic!("expected a P2PQSH address");
        };
        self.p2pqsh_entries
            .get_mut(hash)
            .expect("expected a P2PQSH key set for the address")
            .signers = signers.to_vec();
    }

    fn p2pqkh_entry(&self, hash: &[u8; 32]) -> Result<&P2pqkhKeyEntry, ProtocolError> {
        self.p2pqkh_keys.get(hash).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No P2PQKH key found for address hash {}",
                hex::encode(hash)
            ))
        })
    }

    /// Get the private key bytes for a P2PKH address (for signing the transition)
    #[allow(dead_code)]
    pub fn get_p2pkh_private_key(&self, address: &PlatformAddress) -> Option<[u8; 32]> {
        match address {
            PlatformAddress::P2pkh(hash) => self
                .p2pkh_keys
                .get(hash)
                .map(|entry| *entry.secret_key.to_bytes()),
            _ => None,
        }
    }

    /// Convenience: Adds a 2-of-3 P2SH multisig address
    pub fn add_p2sh_2of3(
        &mut self,
        seed1: [u8; 32],
        seed2: [u8; 32],
        seed3: [u8; 32],
    ) -> PlatformAddress {
        self.add_p2sh_multisig(2, &[seed1, seed2, seed3])
    }

    /// Convenience: Adds a 1-of-1 P2SH multisig address
    pub fn add_p2sh_1of1(&mut self, seed: [u8; 32]) -> PlatformAddress {
        self.add_p2sh_multisig(1, &[seed])
    }

    /// Convenience: Adds a 3-of-3 P2SH multisig address
    pub fn add_p2sh_3of3(
        &mut self,
        seed1: [u8; 32],
        seed2: [u8; 32],
        seed3: [u8; 32],
    ) -> PlatformAddress {
        self.add_p2sh_multisig(3, &[seed1, seed2, seed3])
    }

    /// Convenience: Adds an n-of-n P2SH multisig address
    pub fn add_p2sh_n_of_n(&mut self, seeds: &[[u8; 32]]) -> PlatformAddress {
        self.add_p2sh_multisig(seeds.len() as u8, seeds)
    }

    /// Sign P2PKH and create witness
    pub async fn sign_p2pkh(
        &self,
        address: PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Signer::sign_create_witness(self, &address, data).await
    }

    /// Sign P2SH and create witness
    #[allow(dead_code)]
    pub async fn sign_p2sh(
        &self,
        address: PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Signer::sign_create_witness(self, &address, data).await
    }

    /// Sign P2SH with ALL keys (not just threshold)
    pub fn sign_p2sh_all_keys(
        &self,
        address: PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match address {
            PlatformAddress::P2sh(hash) => {
                let entry = self.p2sh_entries.get(&hash).ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "No P2SH entry found for script hash {}",
                        hex::encode(hash)
                    ))
                })?;
                // Sign with ALL keys, not just threshold
                let signatures: Vec<BinaryData> = entry
                    .secret_keys
                    .iter()
                    .map(|sk| BinaryData::new(Self::sign_data(data, sk)))
                    .collect();

                Ok(AddressWitness::P2sh {
                    signatures,
                    redeem_script: BinaryData::new(entry.redeem_script.clone()),
                })
            }
            _ => Err(ProtocolError::Generic("Expected P2SH address".to_string())),
        }
    }

    /// Gets the P2SH entry for an address (for test manipulation)
    pub fn get_p2sh_entry(&self, hash: &[u8; 20]) -> Option<&P2shMultisigEntry> {
        self.p2sh_entries.get(hash)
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
                let mut all_sigs = Vec::new();
                for sk in &entry.secret_keys[..entry.threshold as usize] {
                    all_sigs.extend(Self::sign_data(data, sk));
                }
                Ok(BinaryData::new(all_sigs))
            }
            PlatformAddress::P2pqkh(hash) => {
                let entry = self.p2pqkh_entry(hash)?;
                AddressPublicKey::sign_witness(
                    entry.key_type,
                    &entry.private_key,
                    entry.witness_form,
                    data,
                )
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
                let entry = self.p2pqkh_entry(hash)?;
                match entry.witness_form {
                    P2pqkhWitnessForm::CarriesPublicKey => AddressWitness::p2pqkh_from_private_key(
                        entry.key_type,
                        &entry.private_key,
                        data,
                        false,
                    ),
                    P2pqkhWitnessForm::CarriesPublicKeyToStore => {
                        AddressWitness::p2pqkh_from_private_key(
                            entry.key_type,
                            &entry.private_key,
                            data,
                            true,
                        )
                    }
                    P2pqkhWitnessForm::UsesStoredPublicKey => {
                        AddressWitness::p2pqkh_stored_key_from_private_key(
                            entry.key_type,
                            &entry.private_key,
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

// ==========================================
// Helper Functions
// ==========================================

/// Helper function to create a platform address from a seed (for addresses that don't need signing)
pub fn create_platform_address(seed: u8) -> PlatformAddress {
    let mut hash = [0u8; 20];
    hash[0] = seed;
    hash[19] = seed;
    PlatformAddress::P2pkh(hash)
}

/// A P2PQKH address from a seed, for an output that is never spent. From protocol version 16
/// a transition may not credit a P2PKH or a P2SH address, so an output is of this type.
pub fn create_p2pqkh_address(seed: u8) -> PlatformAddress {
    let mut hash = [0u8; 32];
    hash[0] = seed;
    hash[31] = seed;
    PlatformAddress::P2pqkh(hash)
}

/// An address a transition may credit at `platform_version`, from a seed, for an output that is
/// never spent: a P2PQKH address from the version the post-quantum address types exist from,
/// where a P2PKH address may no longer be credited, and a P2PKH address before it, where a
/// P2PQKH address is not active yet.
pub fn create_output_address_for(seed: u8, platform_version: &PlatformVersion) -> PlatformAddress {
    if platform_version.protocol_version >= POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION
    {
        create_p2pqkh_address(seed)
    } else {
        create_platform_address(seed)
    }
}

/// Helper function to create a dummy P2PKH witness for testing structure validation
pub fn create_dummy_witness() -> AddressWitness {
    AddressWitness::P2pkh {
        signature: BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]),
    }
}

/// Helper function to set up an address with balance and nonce in the drive
pub fn setup_address_with_balance(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    address: PlatformAddress,
    nonce: AddressNonce,
    balance: u64,
) {
    let platform_version = PlatformVersion::latest();
    let mut drive_operations = Vec::new();

    platform
        .drive
        .set_balance_to_address(
            address,
            nonce,
            balance,
            &mut None,
            &mut drive_operations,
            platform_version,
        )
        .expect("expected to set balance to address");

    platform
        .drive
        .apply_batch_low_level_drive_operations(
            None,
            None,
            drive_operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to apply drive operations");
}

/// Helper function to set up an address with balance and nonce in the drive,
/// and also add to system credits (needed for withdrawal tests which remove from system credits)
pub fn setup_address_with_balance_and_system_credits(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    address: PlatformAddress,
    nonce: AddressNonce,
    balance: u64,
) {
    let platform_version = PlatformVersion::latest();
    let mut drive_operations = Vec::new();

    // Add to system credits first (withdrawals remove from system credits)
    platform
        .drive
        .add_to_system_credits(balance, None, platform_version)
        .expect("expected to add to system credits");

    platform
        .drive
        .set_balance_to_address(
            address,
            nonce,
            balance,
            &mut None,
            &mut drive_operations,
            platform_version,
        )
        .expect("expected to set balance to address");

    platform
        .drive
        .apply_batch_low_level_drive_operations(
            None,
            None,
            drive_operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to apply drive operations");
}

// ==========================================
// Shielded Test Helpers
// ==========================================

/// Create a `SerializedAction` with syntactically valid sizes but meaningless crypto data.
/// Passes structure validation (correct field sizes) but will fail ZK proof verification.
pub fn create_dummy_serialized_action() -> SerializedAction {
    SerializedAction {
        nullifier: [1u8; 32],
        rk: [2u8; 32],
        cmx: [3u8; 32],
        encrypted_note: vec![4u8; 216], // epk(32) + enc(104) + out(80)
        cv_net: [5u8; 32],
        spend_auth_sig: [6u8; 64],
    }
}

/// Raises Platform's total credits to `short_by` credits below what a withdrawal above the
/// floor of the Core-anchored limit needs to be accepted
/// (`SystemLimits::large_withdrawal_min_total_credits`): to that minimum itself with a
/// `short_by` of 0.
pub fn raise_total_credits_to_large_withdrawal_minimum(
    platform: &TempPlatform<MockCoreRPCLike>,
    short_by: Credits,
) {
    let platform_version = PlatformVersion::latest();
    let total_credits = platform
        .drive
        .grove_get_raw_value_u64_from_encoded_var_vec(
            (&misc_path()).into(),
            TOTAL_SYSTEM_CREDITS_STORAGE_KEY,
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to read the total credits")
        .expect("expected total credits");
    let target = platform_version
        .system_limits
        .large_withdrawal_min_total_credits
        .expect("expected a minimum for large withdrawals")
        - short_by;
    platform
        .drive
        .add_to_system_credits(
            target
                .checked_sub(total_credits)
                .expect("expected a platform below the target"),
            None,
            platform_version,
        )
        .expect("expected to add to system credits");
}

/// Standard platform setup for shielded tests with instant lock signature verification disabled.
pub fn setup_platform() -> TempPlatform<MockCoreRPCLike> {
    let platform_config = PlatformConfig {
        testing_configs: PlatformTestConfig {
            disable_instant_lock_signature_verification: true,
            ..Default::default()
        },
        ..Default::default()
    };

    TestPlatformBuilder::new()
        .with_config(platform_config)
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state()
}

/// [`setup_platform`] at `protocol_version` instead of the latest one, so that validation reads
/// the tables of that version from the platform state.
pub fn setup_platform_at_protocol_version(
    protocol_version: ProtocolVersion,
) -> TempPlatform<MockCoreRPCLike> {
    let platform_config = PlatformConfig {
        testing_configs: PlatformTestConfig {
            disable_instant_lock_signature_verification: true,
            ..Default::default()
        },
        ..Default::default()
    };

    TestPlatformBuilder::new()
        .with_config(platform_config)
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state()
}

/// [`process_transition`] with the block transaction COMMITTED, so that a later transition and
/// the reads of the test see what the transition wrote.
pub fn process_transition_and_commit(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: StateTransition,
    platform_version: &PlatformVersion,
) -> StateTransitionsProcessingResult {
    let transition_bytes = transition
        .serialize_to_bytes()
        .expect("should serialize transition");
    let platform_state = platform.state.load();
    let transaction = platform.drive.grove.start_transaction();

    let result = platform
        .platform
        .process_raw_state_transitions(
            &vec![transition_bytes],
            &platform_state,
            &BlockInfo::default(),
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process state transition");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    result
}

/// Whether `nullifier` is recorded in the committed nullifier tree of the shielded pool.
pub fn has_recorded_nullifier(
    platform: &TempPlatform<MockCoreRPCLike>,
    nullifier: &[u8; 32],
) -> bool {
    platform
        .drive
        .has_nullifier(nullifier, None, &mut vec![], PlatformVersion::latest())
        .expect("expected to read the nullifier tree")
}

/// The fields of a proven outputs-only Orchard bundle, ready to put into a `Shield`,
/// `ShieldFromAssetLock` or `ShieldFromIdentity` transition.
#[derive(Clone)]
pub struct OutputsOnlyBundle {
    /// The serialized actions; each reveals the nullifier of a dummy spend.
    pub actions: Vec<SerializedAction>,
    /// The amount entering the pool (the negated value balance).
    pub amount: u64,
    /// The anchor of the empty tree.
    pub anchor: [u8; 32],
    /// The Halo 2 proof.
    pub proof: Vec<u8>,
    /// The binding signature.
    pub binding_signature: [u8; 64],
}

impl OutputsOnlyBundle {
    /// The nullifiers the actions reveal.
    pub fn nullifiers(&self) -> Vec<[u8; 32]> {
        self.actions.iter().map(|action| action.nullifier).collect()
    }
}

/// Builds and proves an outputs-only bundle paying `value` to a fixed recipient, with no extra
/// sighash data. Orchard pads it to two actions. Only the protocol versions that do not bind these
/// bundles accept one: from the version that does, use `build_outputs_only_bundle_bound` with the
/// funder's binding, or the bundle verifies nowhere.
pub fn build_outputs_only_bundle(value: u64) -> OutputsOnlyBundle {
    build_outputs_only_bundle_bound(value, &[])
}

/// Builds and proves an outputs-only bundle paying `value` to a fixed recipient, committing
/// `extra_sighash_data` — the binding that ties the bundle to the addresses, identity or asset lock
/// funding it, so it cannot be lifted into a transition funded by anything else. Orchard pads it to
/// two actions.
pub fn build_outputs_only_bundle_bound(value: u64, extra_sighash_data: &[u8]) -> OutputsOnlyBundle {
    build_outputs_only_bundle_bound_with_outputs(value, 1, extra_sighash_data)
}

/// Builds a reproducible bundle with the requested number of outputs. Different
/// values, output counts and funder bindings produce distinct dummy nullifiers.
pub fn build_outputs_only_bundle_bound_with_outputs(
    value: u64,
    output_count: usize,
    extra_sighash_data: &[u8],
) -> OutputsOnlyBundle {
    assert!(output_count > 0 && value >= output_count as u64);
    let mut seed_data = value.to_be_bytes().to_vec();
    seed_data.extend_from_slice(&(output_count as u64).to_be_bytes());
    seed_data.extend_from_slice(extra_sighash_data);
    let mut rng = StdRng::from_seed(sha256::Hash::hash(&seed_data).to_byte_array());
    let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
    let recipient = FullViewingKey::from(&sk).address_at(0u32, Scope::External);

    let mut builder = Builder::<DashMemo>::new(
        BundleType::Transactional {
            flags: OrchardFlags::SPENDS_DISABLED,
            bundle_required: false,
        },
        Anchor::empty_tree(),
    );
    let per_output = value / output_count as u64;
    for output in 0..output_count {
        let amount = per_output + u64::from(output == 0) * (value % output_count as u64);
        builder
            .add_output(None, recipient, NoteValue::from_raw(amount), [0u8; 36])
            .unwrap();
    }
    let (unauthorized, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();
    let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
    let sighash = compute_platform_sighash(&bundle_commitment, extra_sighash_data);
    let proven = unauthorized
        .create_proof(get_proving_key(), &mut rng)
        .unwrap();
    let bundle = proven.apply_signatures(rng, sighash, &[]).unwrap();

    let (actions, _flags, value_balance, anchor, proof, binding_signature) =
        serialize_authorized_bundle_with_flags(&bundle);
    assert_eq!(actions.len(), output_count.max(2));
    assert!(value_balance < 0, "value must enter the pool");
    OutputsOnlyBundle {
        actions,
        amount: value_balance.unsigned_abs(),
        anchor,
        proof,
        binding_signature,
    }
}

/// The consensus errors the transform every shielded transfer runs returns for a transfer
/// revealing `nullifier`.
///
/// The transfer carries dummy proof bytes: block processing verifies the proof in the stateless
/// step before this transform, and no one can prove a spend of a note whose nullifier is a
/// shield's dummy-spend nullifier, so the spend-side nullifier check is reached here directly.
/// Records an anchor for the transfer to name first; its fee is 0 so the pool covers it.
pub fn shielded_transfer_errors_revealing(
    platform: &TempPlatform<MockCoreRPCLike>,
    nullifier: [u8; 32],
) -> Vec<ConsensusError> {
    use crate::execution::validation::state_transition::shielded_transfer::StateTransitionShieldedTransferTransitionActionTransformer;
    use crate::platform_types::platform::PlatformRef;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;

    let anchor = [42u8; 32];
    insert_anchor_into_state(platform, &anchor);

    let mut action = create_dummy_serialized_action();
    action.nullifier = nullifier;
    let transfer = ShieldedTransferTransition::V0(ShieldedTransferTransitionV0 {
        actions: vec![action],
        value_balance: 0,
        anchor,
        proof: vec![0u8; 100],
        binding_signature: [0u8; 64],
    });

    let platform_state = platform.state.load();
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &platform_state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    transfer
        .transform_into_action_for_shielded_transfer_transition(&platform_ref, None)
        .expect("expected the transfer transform to run")
        .errors
}

/// Execute a state transition through the full processing pipeline and return the result.
pub fn process_transition(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: StateTransition,
    platform_version: &PlatformVersion,
) -> StateTransitionsProcessingResult {
    let transition_bytes = transition
        .serialize_to_bytes()
        .expect("should serialize transition");
    let platform_state = platform.state.load();
    let transaction = platform.drive.grove.start_transaction();

    platform
        .platform
        .process_raw_state_transitions(
            &vec![transition_bytes],
            &platform_state,
            &BlockInfo::default(),
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process state transition")
}

/// Insert a fake anchor into the shielded anchors tree via GroveDB.
/// Anchors are stored as anchor_bytes → block_height_be in [AddressBalances, "s", [192]].
pub fn insert_anchor_into_state(platform: &TempPlatform<MockCoreRPCLike>, anchor: &[u8; 32]) {
    let platform_version = PlatformVersion::latest();
    let grove_version = &platform_version.drive.grove_version;
    let transaction = platform.drive.grove.start_transaction();
    let anchors_path = shielded_credit_pool_anchors_path();

    platform
        .drive
        .grove
        .insert(
            &anchors_path,
            anchor,
            Element::new_item(0u64.to_be_bytes().to_vec()),
            None,
            Some(&transaction),
            grove_version,
        )
        .unwrap()
        .expect("should insert anchor");

    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("should commit transaction");
}

/// Insert a nullifier into the nullifiers tree via GroveDB.
pub fn insert_nullifier_into_state(platform: &TempPlatform<MockCoreRPCLike>, nullifier: &[u8; 32]) {
    let platform_version = PlatformVersion::latest();
    let grove_version = &platform_version.drive.grove_version;
    let transaction = platform.drive.grove.start_transaction();
    let nullifiers_path = shielded_credit_pool_nullifiers_path();

    platform
        .drive
        .grove
        .insert(
            &nullifiers_path,
            nullifier,
            Element::Item(vec![], None),
            None,
            Some(&transaction),
            grove_version,
        )
        .unwrap()
        .expect("should insert nullifier");

    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("should commit transaction");
}

/// Set the shielded pool total balance in GroveDB.
pub fn set_pool_total_balance(platform: &TempPlatform<MockCoreRPCLike>, balance: u64) {
    let platform_version = PlatformVersion::latest();
    let grove_version = &platform_version.drive.grove_version;
    let transaction = platform.drive.grove.start_transaction();
    let pool_path = shielded_credit_pool_path();

    platform
        .drive
        .grove
        .insert(
            &pool_path,
            &[SHIELDED_TOTAL_BALANCE_KEY],
            Element::new_sum_item(balance as i64),
            None,
            Some(&transaction),
            grove_version,
        )
        .unwrap()
        .expect("should set total balance");

    // The shielded pool is part of total system credits, so ensure system credits
    // cover the pool balance (needed for RemoveFromSystemCredits in withdrawals).
    platform
        .drive
        .add_to_system_credits(balance, Some(&transaction), platform_version)
        .expect("should add to system credits");

    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("should commit transaction");
}

/// Insert dummy notes into the CommitmentTree to meet the minimum
/// notes threshold for outgoing transitions.
/// Uses `commitment_tree_insert` to properly update the Sinsemilla frontier.
pub fn insert_dummy_encrypted_notes(platform: &TempPlatform<MockCoreRPCLike>, count: u64) {
    use grovedb_commitment_tree::{DashMemo, NoteBytesData, TransmittedNoteCiphertext};

    let platform_version = PlatformVersion::latest();
    let grove_version = &platform_version.drive.grove_version;
    let pool_path = shielded_credit_pool_path();

    for i in 0..count {
        // Generate a deterministic dummy cmx from the index.
        // Use a valid Pallas base field element (just set it to a small value).
        let mut cmx = [0u8; 32];
        cmx[..8].copy_from_slice(&(i + 1).to_le_bytes());

        // Build a dummy TransmittedNoteCiphertext<DashMemo> (216 bytes total)
        let mut epk_bytes = [0u8; 32];
        epk_bytes[..8].copy_from_slice(&(i + 1).to_le_bytes());
        let enc_ciphertext = NoteBytesData([0u8; 104]);
        let out_ciphertext = [0u8; 80];
        let ciphertext: TransmittedNoteCiphertext<DashMemo> =
            TransmittedNoteCiphertext::from_parts(epk_bytes, enc_ciphertext, out_ciphertext);

        let dummy_rho = [0u8; 32]; // dummy nullifier for rho derivation

        let transaction = platform.drive.grove.start_transaction();
        platform
            .drive
            .grove
            .commitment_tree_insert(
                &pool_path,
                &[SHIELDED_NOTES_KEY],
                cmx,
                dummy_rho,
                [0u8; 32], // dummy cv_net (test helper; not OVK-recovered)
                ciphertext,
                Some(&transaction),
                grove_version,
            )
            .unwrap()
            .expect("should insert dummy note");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("should commit transaction");
    }
}

// ==========================================
// Shared Orchard Proving Key & Serialization
// ==========================================

/// Single process-wide proving key shared by ALL shielded tests.
///
/// `ProvingKey::build()` costs ~1-2 s. Previously every test module had its
/// own `static OnceLock<ProvingKey>`, so running N modules in parallel could
/// build the key N times simultaneously.  With a single static the key is
/// built at most once per test binary invocation.
static SHARED_PROVING_KEY: OnceLock<ProvingKey> = OnceLock::new();

/// Returns a reference to the lazily-initialized proving key.
pub fn get_proving_key() -> &'static ProvingKey {
    SHARED_PROVING_KEY.get_or_init(ProvingKey::build)
}

/// The prover the public `dpp::shielded::builder` functions take, backed by the shared key.
pub struct TestOrchardProver;

impl OrchardProver for TestOrchardProver {
    fn proving_key(&self) -> &ProvingKey {
        get_proving_key()
    }
}

/// A fixed Orchard recipient for bundles built through the public builders.
pub fn test_orchard_recipient() -> OrchardAddress {
    let full_viewing_key = FullViewingKey::from(&SpendingKey::from_bytes([0u8; 32]).unwrap());
    OrchardAddress::from_raw_bytes(
        &full_viewing_key
            .address_at(0u32, Scope::External)
            .to_raw_address_bytes(),
    )
    .expect("valid orchard address bytes")
}

/// Runs `transition` through a first-time CheckTx against the platform's current state and
/// returns what admission refused it for; an empty list means it was admitted.
pub fn check_tx_errors(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
) -> Vec<ConsensusError> {
    let raw = transition
        .serialize_to_bytes()
        .expect("should serialize transition");
    let state = platform.state.load();
    let platform_version = state
        .current_platform_version()
        .expect("expected the current platform version");
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    platform
        .check_tx(
            &raw,
            CheckTxLevel::FirstTimeCheck,
            &platform_ref,
            platform_version,
        )
        .expect("check_tx must not error")
        .errors
}

/// Serialize an authorized Orchard bundle into the platform-compatible
/// format used by **spend** transitions (unshield, shielded-withdrawal).
///
/// Returns `(actions, value_balance_i64, anchor, proof, binding_sig)`.
pub fn serialize_authorized_bundle_i64(
    bundle: &Bundle<OrchardAuthorized, i64, DashMemo>,
) -> (Vec<SerializedAction>, i64, [u8; 32], Vec<u8>, [u8; 64]) {
    let actions = serialize_bundle_actions(bundle);
    let value_balance = *bundle.value_balance();
    let anchor = bundle.anchor().to_bytes();
    let proof = bundle.authorization().proof().as_ref().to_vec();
    let binding_sig = <[u8; 64]>::from(bundle.authorization().binding_signature());
    (actions, value_balance, anchor, proof, binding_sig)
}

/// Serialize an authorized Orchard bundle into the platform-compatible
/// format used by **shielded-transfer** transitions (value_balance as `u64`).
///
/// Returns `(actions, value_balance_u64, anchor, proof, binding_sig)`.
pub fn serialize_authorized_bundle_u64(
    bundle: &Bundle<OrchardAuthorized, i64, DashMemo>,
) -> (Vec<SerializedAction>, u64, [u8; 32], Vec<u8>, [u8; 64]) {
    let actions = serialize_bundle_actions(bundle);
    let value_balance = u64::try_from(*bundle.value_balance())
        .expect("shielded-transfer requires a non-negative value_balance");
    let anchor = bundle.anchor().to_bytes();
    let proof = bundle.authorization().proof().as_ref().to_vec();
    let binding_sig = <[u8; 64]>::from(bundle.authorization().binding_signature());
    (actions, value_balance, anchor, proof, binding_sig)
}

/// Serialize an authorized Orchard bundle into the platform-compatible
/// format used by **shield** transitions (includes flags byte).
///
/// Returns `(actions, flags, value_balance_i64, anchor, proof, binding_sig)`.
pub fn serialize_authorized_bundle_with_flags(
    bundle: &Bundle<OrchardAuthorized, i64, DashMemo>,
) -> (Vec<SerializedAction>, u8, i64, [u8; 32], Vec<u8>, [u8; 64]) {
    let actions = serialize_bundle_actions(bundle);
    let flags = bundle.flags().to_byte();
    let value_balance = *bundle.value_balance();
    let anchor = bundle.anchor().to_bytes();
    let proof = bundle.authorization().proof().as_ref().to_vec();
    let binding_sig = <[u8; 64]>::from(bundle.authorization().binding_signature());
    (actions, flags, value_balance, anchor, proof, binding_sig)
}

/// Internal helper: extract `Vec<SerializedAction>` from bundle actions.
fn serialize_bundle_actions(
    bundle: &Bundle<OrchardAuthorized, i64, DashMemo>,
) -> Vec<SerializedAction> {
    bundle
        .actions()
        .iter()
        .map(|action| {
            let enc = action.encrypted_note();
            let mut encrypted_note = Vec::with_capacity(216);
            encrypted_note.extend_from_slice(&enc.epk_bytes);
            encrypted_note.extend_from_slice(enc.enc_ciphertext.as_ref());
            encrypted_note.extend_from_slice(&enc.out_ciphertext);

            SerializedAction {
                nullifier: action.nullifier().to_bytes(),
                rk: <[u8; 32]>::from(action.rk()),
                cmx: action.cmx().to_bytes(),
                encrypted_note,
                cv_net: action.cv_net().to_bytes(),
                spend_auth_sig: <[u8; 64]>::from(action.authorization()),
            }
        })
        .collect()
}

/// The dummy proofs used for admission tests are shorter than Orchard proofs.
/// Price their actual serialized length so the test reaches proof verification.
pub fn dummy_transfer_fee(actions: usize, pv: &PlatformVersion) -> Credits {
    let flat = compute_minimum_shielded_fee(actions, pv).unwrap();
    let st = dummy_transfer(actions, flat);
    let bytes = ArchiveBytes::legacy(st.serialize_to_bytes().unwrap().len() as u64);
    flat.checked_add(archive_fee(bytes, pv).unwrap()).unwrap()
}

fn dummy_transfer(actions: usize, value_balance: Credits) -> StateTransition {
    StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
        ShieldedTransferTransitionV0 {
            actions: vec![create_dummy_serialized_action(); actions],
            value_balance,
            anchor: [42; 32],
            proof: vec![0; 100],
            binding_signature: [0; 64],
        },
    ))
}

#[test]
fn should_price_dummy_transfer_fee_only_when_archive_fees_are_enabled() {
    let previous = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    let mut disabled = latest.clone();
    disabled.dpp.methods.archive_fee = None;
    for pv in [previous, &disabled] {
        assert_eq!(
            dummy_transfer_fee(1, pv),
            compute_minimum_shielded_fee(1, pv).unwrap()
        );
    }
    let fee = dummy_transfer_fee(1, latest);
    let flat = compute_minimum_shielded_fee(1, latest).unwrap();
    let bytes = dummy_transfer(1, fee).serialize_to_bytes().unwrap();
    let archive = archive_fee(ArchiveBytes::legacy(bytes.len() as u64), latest).unwrap();
    assert!(archive > 0);
    assert_eq!(fee, flat.checked_add(archive).unwrap());
}

/// Quote a transfer carrying an Orchard proof before committing to its balance.
pub fn proved_transfer_fee(actions: usize, pv: &PlatformVersion) -> Credits {
    PoolSpend::Transfer
        .quote(
            actions,
            compute_minimum_shielded_fee(actions, pv).unwrap(),
            SpendAmount::Net(0),
            StateTransitionForm::Legacy,
            pv,
        )
        .unwrap()
        .fee
}
