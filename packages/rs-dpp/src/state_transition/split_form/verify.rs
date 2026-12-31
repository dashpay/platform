//! Strict verification of the authorization slots of kinds `0` to `8` of a split-form
//! transaction. Every signature is made over its slot message, and each scheme derives its
//! message from those bytes as it derives it from the signable bytes in the legacy form: the
//! double SHA-256 digest for ECDSA on secp256k1, and the bytes themselves under the legacy
//! context string for every other scheme.
//!
//! These functions read no state and compute no fee. The caller resolves what a slot names
//! (the identity key with the declared id, the key hash of the asset lock output, the key
//! stored for an address) and decides whether that key may authorize the transition at all,
//! as it does in the legacy form. Shielded bundle slots are verified with their bundles.

use super::address::AddressSlot;
use super::{slot_message, SlotMessageBuffer};
use crate::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness, P2pqkhWitnessForm,
    P2pqshKeyWitness, PlatformAddress, P2PQSH_HASH_SIZE,
};
use crate::consensus::signature::{InvalidStateTransitionSignatureError, SignatureError};
use crate::consensus::ConsensusError;
use crate::identity::KeyType;
use crate::util::hash::hash_double;
#[cfg(feature = "bls-signatures")]
use crate::util::witness_signature::verify_bls;
use crate::util::witness_signature::{
    identity_entry_len, verify_ecdsa_p384, verify_ml_dsa_44, verify_ml_dsa_65,
    verify_ml_dsa_65_ecdsa_p384, verify_ml_dsa_65_ecdsa_p384_hash256, verify_ml_dsa_65_hash256,
    verify_secp256k1, verify_slh_dsa_sha2_128s, Secp256k1Signer, SignatureScheme,
};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::PublicKey;
use platform_value::BinaryData;
use std::collections::BTreeMap;

/// The context string identity keys sign under, for the transition and for a proof of
/// possession alike. A hashed `ML_DSA_65_HASH256` or `ML_DSA_65_ECDSA_P384_HASH256` key signs
/// under a context string of its own.
const IDENTITY_KEY_CONTEXT: &[u8] = &[];

fn refused(message: String) -> ProtocolError {
    ConsensusError::SignatureError(SignatureError::InvalidStateTransitionSignatureError(
        InvalidStateTransitionSignatureError::new(message),
    ))
    .into()
}

fn address_refused(message: String) -> ProtocolError {
    ProtocolError::AddressWitnessError(message)
}

/// Verifies the entry of an identity key slot (kind `0`): the signature field of the legacy
/// form, made over slot zero with the identity key of `key_type` whose data is `key_data`.
///
/// The entry has the exact length of its key type. An `ECDSA_HASH160` key names a key hash, so
/// the signature recovers the compressed key of that hash under the header `31 + recid`. An
/// `ML_DSA_65_HASH256` or `ML_DSA_65_ECDSA_P384_HASH256` entry is the public key followed by the
/// signature: the key must hash to `key_data`, and the signature verifies under the context
/// string of that key type. Every other key type signs with its full key, as
/// [`verify_proof_of_possession_entry`] verifies.
///
/// # Parameters
/// - `signed_part`: the common prefix before the slot index.
/// - `key_type`, `key_data`: the identity key with the declared id, read from state. Whether it
///   is enabled and may sign this transition is for the caller to decide.
/// - `entry`: the witness entry of the slot, without its length prefix.
///
/// # Returns
/// `Ok(())` when the signature verifies, and an `InvalidStateTransitionSignatureError`
/// otherwise, including for a key type that cannot sign. A build without
/// `bls-signatures` returns [`ProtocolError::NotSupported`] for BLS verification.
pub fn verify_identity_key_entry(
    signed_part: &[u8],
    key_type: KeyType,
    key_data: &[u8],
    entry: &[u8],
) -> Result<(), ProtocolError> {
    let message = slot_message(signed_part, 0)?;
    let Some(entry_len) = identity_entry_len(key_type) else {
        return Err(refused(format!("a {key_type} identity key cannot sign")));
    };
    if entry.len() != entry_len {
        return Err(refused(format!(
            "the {key_type} identity key entry is {} bytes, it is {entry_len} bytes",
            entry.len()
        )));
    }
    match key_type {
        KeyType::ECDSA_HASH160 => {
            let hash = <&[u8; 20]>::try_from(key_data).map_err(|_| {
                refused(format!(
                    "an {key_type} identity key holds a 20-byte hash, not {} bytes",
                    key_data.len()
                ))
            })?;
            verify_secp256k1(
                &hash_double(&message),
                entry,
                Secp256k1Signer::PublicKeyHash(hash),
            )
            .map_err(|e| refused(format!("{key_type} signature does not verify: {e}")))
        }
        KeyType::ML_DSA_65_HASH256 => verify_ml_dsa_65_hash256(&message, entry, key_data)
            .map_err(|e| refused(format!("{key_type} signature does not verify: {e}"))),
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
            verify_ml_dsa_65_ecdsa_p384_hash256(&message, entry, key_data)
                .map_err(|e| refused(format!("{key_type} signature does not verify: {e}")))
        }
        KeyType::ECDSA_SECP256K1
        | KeyType::BLS12_381
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_44
        | KeyType::ML_DSA_65
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_ECDSA_P384
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_KEM_768_ECDH_P384 => {
            verify_with_full_key(&message, key_type, key_data, entry)
        }
    }
}

/// Verifies the entry of a proof of possession slot (kind `2`): the signature over
/// the slot message made with the key being added, of `key_type` with the full public key
/// `key_data`. Only a key type that is unique to its identity has the slot; a hashed key type
/// is added without a proof of possession.
///
/// # Parameters
/// - `signed_part`: the common prefix before the slot index.
/// - `slot_index`: position in the full declaration sequence, counted from zero.
/// - `key_type`, `key_data`: the key in creation the slot belongs to, as the content lists it.
/// - `entry`: the witness entry of the slot, without its length prefix.
///
/// # Returns
/// `Ok(())` when the signature verifies, and an `InvalidStateTransitionSignatureError`
/// otherwise. A build without `bls-signatures` returns [`ProtocolError::NotSupported`]
/// for BLS verification.
pub fn verify_proof_of_possession_entry(
    signed_part: &[u8],
    slot_index: usize,
    key_type: KeyType,
    key_data: &[u8],
    entry: &[u8],
) -> Result<(), ProtocolError> {
    SlotMessageBuffer::new(signed_part)
        .verify_proof_of_possession_entry(slot_index, key_type, key_data, entry)
}

impl SlotMessageBuffer {
    /// Like [`verify_proof_of_possession_entry`], reusing the same signed prefix for each entry.
    pub fn verify_proof_of_possession_entry(
        &mut self,
        slot_index: usize,
        key_type: KeyType,
        key_data: &[u8],
        entry: &[u8],
    ) -> Result<(), ProtocolError> {
        let message = self.for_slot(slot_index)?;
        if !key_type.is_unique_key_type() {
            return Err(refused(format!(
                "a {key_type} key is added without a proof of possession"
            )));
        }
        verify_with_full_key(message, key_type, key_data, entry)
    }
}

/// Verifies the entry of an asset lock key slot (kind `1`): a 65-byte compact secp256k1
/// signature over the double SHA-256 digest of the slot zero message, with `S` in the lower half of the
/// order, that recovers under the header `31 + recid` the compressed key whose HASH160 is
/// `public_key_hash`, the key of the asset lock output.
///
/// # Returns
/// `Ok(())` when the signature verifies, and an `InvalidStateTransitionSignatureError`
/// otherwise.
pub fn verify_asset_lock_key_entry(
    signed_part: &[u8],
    public_key_hash: &[u8; 20],
    entry: &[u8],
) -> Result<(), ProtocolError> {
    let message = slot_message(signed_part, 0)?;
    verify_secp256k1(
        &hash_double(&message),
        entry,
        Secp256k1Signer::PublicKeyHash(public_key_hash),
    )
    .map_err(|e| refused(format!("asset lock signature does not verify: {e}")))
}

/// Verifies the slot of an address input (kinds `3` to `8`): `slot`, its signed declaration,
/// and `witness`, the address witness the decoder joined from the declaration and the entry,
/// must agree with each other and with `address`, and every signature must verify strictly
/// over the slot message with the key or script the address commits to.
///
/// - `P2pkh` (kind `3`): the signature recovers, under the header `31 + recid`, the compressed
///   key whose HASH160 is the address.
/// - `P2sh` (kind `4`): the redeem script hashes to the address and is an `m`-of-`n` multisig
///   script with `checks <= n`; there are exactly `m` signatures, each matched to the first key
///   after the previous match, at a position no later than `checks`, under which it verifies;
///   all public keys in the script must be distinct.
/// - `P2pqkh` with a carried key (kind `5`) or a key to be stored (kind `7`, the declared key):
///   the key has the size of the declared type and hashes to the address, and the signature
///   verifies under the context string of the form.
/// - `P2pqkhStoredKey` (kind `6`): `stored_public_key` is present and of the declared type, and
///   the signature verifies with it.
/// - `P2pqsh` (kind `8`): the declared counts match the signers by type, the threshold and the
///   keys, each by its public key or its hash, hash to the address under the key set rules of
///   `platform_version`, and every signer's signature verifies under the context string that
///   names the set.
///
/// # Parameters
/// - `signed_part`: the common prefix before the slot index.
/// - `slot_index`: position in the full declaration sequence, counted from zero.
/// - `address`: the input the slot belongs to.
/// - `slot`: the declaration of the slot.
/// - `witness`: the joined witness of the input; a pruned one does not verify.
/// - `stored_public_key`: the key state holds for the address, when the caller read one. Only a
///   stored-key slot reads it, and the caller vouches that it is stored under this address.
/// - `platform_version`: supplies the key set rules of a `P2pqsh` address.
///
/// # Returns
/// `Ok(())` when the slot is authorized, and an `AddressWitnessError` or another witness error
/// otherwise.
pub fn verify_address_entry(
    signed_part: &[u8],
    slot_index: usize,
    address: &PlatformAddress,
    slot: &AddressSlot,
    witness: &AddressWitness,
    stored_public_key: Option<&AddressPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    SlotMessageBuffer::new(signed_part).verify_address_entry(
        slot_index,
        address,
        slot,
        witness,
        stored_public_key,
        platform_version,
    )
}

impl SlotMessageBuffer {
    /// Like [`verify_address_entry`], reusing the same signed prefix for each entry.
    pub fn verify_address_entry(
        &mut self,
        slot_index: usize,
        address: &PlatformAddress,
        slot: &AddressSlot,
        witness: &AddressWitness,
        stored_public_key: Option<&AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let message = self.for_slot(slot_index)?;
        match (slot, address, witness) {
            (
                AddressSlot::P2pkh,
                PlatformAddress::P2pkh(hash),
                AddressWitness::P2pkh { signature },
            ) => verify_secp256k1(
                &hash_double(message),
                signature.as_slice(),
                Secp256k1Signer::PublicKeyHash(hash),
            )
            .map_err(|e| address_refused(format!("P2PKH signature does not verify: {e}"))),
            (
                AddressSlot::P2sh { checks },
                PlatformAddress::P2sh(script_hash),
                AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                },
            ) => verify_p2sh(message, script_hash, *checks, signatures, redeem_script),
            (
                AddressSlot::P2pqkh {
                    key_type,
                    public_key_to_store: None,
                },
                PlatformAddress::P2pqkh(address_hash),
                AddressWitness::P2pqkh {
                    key_type: witness_key_type,
                    public_key,
                    signature,
                    store_public_key: false,
                },
            ) if witness_key_type == key_type => verify_p2pqkh_key(
                message,
                address_hash,
                *key_type,
                public_key,
                signature,
                P2pqkhWitnessForm::CarriesPublicKey,
            ),
            (
                AddressSlot::P2pqkh {
                    key_type,
                    public_key_to_store: Some(declared_key),
                },
                PlatformAddress::P2pqkh(address_hash),
                AddressWitness::P2pqkh {
                    key_type: witness_key_type,
                    public_key,
                    signature,
                    store_public_key: true,
                },
            ) if witness_key_type == key_type && public_key == declared_key => verify_p2pqkh_key(
                message,
                address_hash,
                *key_type,
                declared_key,
                signature,
                P2pqkhWitnessForm::CarriesPublicKeyToStore,
            ),
            (
                AddressSlot::P2pqkhStoredKey { key_type },
                PlatformAddress::P2pqkh(_),
                AddressWitness::P2pqkhStoredKey {
                    key_type: witness_key_type,
                    signature,
                },
            ) if witness_key_type == key_type => {
                verify_p2pqkh_stored_key(message, *key_type, stored_public_key, signature)
            }
            (
                AddressSlot::P2pqsh {
                    threshold,
                    key_types,
                    signer_counts,
                },
                PlatformAddress::P2pqsh(address_hash),
                AddressWitness::P2pqsh {
                    threshold: witness_threshold,
                    keys,
                },
            ) if witness_threshold == threshold => verify_p2pqsh(
                message,
                address_hash,
                *threshold,
                key_types,
                signer_counts,
                keys,
                platform_version,
            ),
            _ => Err(address_refused(format!(
                "the {} witness does not match the declaration of its slot or the {} address",
                witness.kind_name(),
                address.type_name()
            ))),
        }
    }
}

/// Verifies `signature` over the slot message with the full public key `key_data` of `key_type`,
/// as an identity key and a key being added sign: ECDSA on secp256k1 over the double SHA-256
/// digest with the header that names the key, every other scheme over the bytes themselves
/// under the empty context string.
fn verify_with_full_key(
    message: &[u8],
    key_type: KeyType,
    key_data: &[u8],
    signature: &[u8],
) -> Result<(), ProtocolError> {
    let Some(scheme) = SignatureScheme::for_key_type(key_type) else {
        return Err(refused(format!("a {key_type} key cannot sign")));
    };
    if signature.len() != scheme.signature_len() {
        return Err(refused(format!(
            "the {key_type} signature is {} bytes, it is {} bytes",
            signature.len(),
            scheme.signature_len()
        )));
    }
    let verified = match key_type {
        KeyType::ECDSA_SECP256K1 => verify_secp256k1(
            &hash_double(message),
            signature,
            Secp256k1Signer::PublicKey(key_data),
        )
        .map_err(|e| e.to_string()),
        #[cfg(feature = "bls-signatures")]
        KeyType::BLS12_381 => verify_bls(message, signature, key_data).map_err(|e| e.to_string()),
        #[cfg(not(feature = "bls-signatures"))]
        KeyType::BLS12_381 => {
            return Err(ProtocolError::NotSupported(
                "BLS12-381 verification is not available in this build".to_string(),
            ))
        }
        KeyType::ECDSA_P384 => {
            verify_ecdsa_p384(message, signature, key_data).map_err(|e| e.to_string())
        }
        KeyType::ML_DSA_44 => verify_ml_dsa_44(message, signature, key_data, IDENTITY_KEY_CONTEXT)
            .map_err(|e| e.to_string()),
        KeyType::ML_DSA_65 => verify_ml_dsa_65(message, signature, key_data, IDENTITY_KEY_CONTEXT)
            .map_err(|e| e.to_string()),
        KeyType::SLH_DSA_SHA2_128S => {
            verify_slh_dsa_sha2_128s(message, signature, key_data, IDENTITY_KEY_CONTEXT)
                .map_err(|e| e.to_string())
        }
        KeyType::ML_DSA_65_ECDSA_P384 => {
            verify_ml_dsa_65_ecdsa_p384(message, signature, key_data, IDENTITY_KEY_CONTEXT)
                .map_err(|e| e.to_string())
        }
        // A hashed key type names no full key to verify with.
        KeyType::ECDSA_HASH160
        | KeyType::ML_DSA_65_HASH256
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_KEM_768_ECDH_P384 => {
            return Err(refused(format!(
                "a {key_type} key does not sign with a full public key"
            )))
        }
    };
    verified.map_err(|e| refused(format!("{key_type} signature does not verify: {e}")))
}

/// Split P2SH scripts require distinct keys, even beyond the declared check bound.
pub(super) fn require_distinct_script_keys(keys: &[Vec<u8>]) -> Result<(), ProtocolError> {
    if keys
        .iter()
        .enumerate()
        .any(|(i, key)| keys[..i].contains(key))
    {
        return Err(address_refused(
            "repeated P2SH public key requires legacy form".into(),
        ));
    }
    Ok(())
}

/// The P2SH walk of a split-form entry. The shape and the script hash are checked before any
/// signature, and no key past position `checks` is tried.
fn verify_p2sh(
    message: &[u8],
    script_hash: &[u8; 20],
    checks: u8,
    signatures: &[BinaryData],
    redeem_script: &BinaryData,
) -> Result<(), ProtocolError> {
    let compact = SignatureScheme::Secp256k1.signature_len();
    // A placeholder or any other entry that is not a compact signature is refused for its size.
    if let Some(index) = signatures.iter().position(|entry| entry.len() != compact) {
        return Err(address_refused(format!(
            "P2SH entry {index} is not a {compact}-byte compact signature"
        )));
    }
    let script = ScriptBuf::from_bytes(redeem_script.to_vec());
    if script.script_hash().as_byte_array() != script_hash {
        return Err(address_refused(
            "the redeem script does not hash to the P2SH address".to_string(),
        ));
    }
    let (threshold, keys) = PlatformAddress::parse_multisig_script(&script)?;
    require_distinct_script_keys(&keys)?;
    let checks = usize::from(checks);
    if checks > keys.len() {
        return Err(address_refused(format!(
            "the P2SH check bound {checks} exceeds the {} keys of the script",
            keys.len()
        )));
    }
    if signatures.len() != threshold {
        return Err(address_refused(format!(
            "the P2SH entry holds {} signatures, the script takes exactly {threshold}",
            signatures.len()
        )));
    }

    let digest = hash_double(message);
    let mut candidates = keys.iter().take(checks);
    for (index, signature) in signatures.iter().enumerate() {
        loop {
            let Some(key) = candidates.next() else {
                return Err(address_refused(format!(
                    "P2SH signature {index} matches no key after the previous match \
                     within the check bound {checks}"
                )));
            };
            // A tried key that is not a point stops the walk, as in the legacy form.
            PublicKey::from_slice(key).map_err(|e| {
                address_refused(format!("invalid public key in the redeem script: {e}"))
            })?;
            if verify_secp256k1(
                &digest,
                signature.as_slice(),
                Secp256k1Signer::PublicKey(key),
            )
            .is_ok()
            {
                break;
            }
        }
    }
    Ok(())
}

/// The size of a signature of `key_type` an address may use.
fn check_address_signature_size(key_type: KeyType, signature: &[u8]) -> Result<(), ProtocolError> {
    let Some(size) = AddressPublicKey::signature_size(key_type) else {
        return Err(address_refused(format!(
            "an address does not take a key of type {key_type}"
        )));
    };
    if signature.len() != size {
        return Err(address_refused(format!(
            "the {key_type} signature is {} bytes, it is {size} bytes",
            signature.len()
        )));
    }
    Ok(())
}

/// A key that is part of the transaction or its witness: it has the size of its type and
/// hashes to the address before its signature is verified.
fn verify_p2pqkh_key(
    message: &[u8],
    address_hash: &[u8; 32],
    key_type: KeyType,
    public_key: &BinaryData,
    signature: &BinaryData,
    form: P2pqkhWitnessForm,
) -> Result<(), ProtocolError> {
    let public_key = AddressPublicKey::of_size(key_type, public_key.clone())?;
    check_address_signature_size(key_type, signature.as_slice())?;
    if &public_key.hash() != address_hash {
        return Err(address_refused(
            "the public key does not hash to the P2PQKH address".to_string(),
        ));
    }
    public_key
        .verify_witness_signature(form, message, signature.as_slice())
        .map_err(|e| address_refused(format!("P2PQKH signature does not verify: {e}")))
}

/// The stored key is trusted as the address's own: Drive stores a key only under the address
/// it hashes to.
fn verify_p2pqkh_stored_key(
    message: &[u8],
    key_type: KeyType,
    stored_public_key: Option<&AddressPublicKey>,
    signature: &BinaryData,
) -> Result<(), ProtocolError> {
    let Some(stored_public_key) = stored_public_key else {
        return Err(address_refused(
            "the slot uses the stored key and none is stored for the address".to_string(),
        ));
    };
    if stored_public_key.key_type() != key_type {
        return Err(address_refused(format!(
            "the slot declares a {key_type} key and the stored key is a {} key",
            stored_public_key.key_type()
        )));
    }
    check_address_signature_size(key_type, signature.as_slice())?;
    stored_public_key
        .verify_witness_signature(
            P2pqkhWitnessForm::UsesStoredPublicKey,
            message,
            signature.as_slice(),
        )
        .map_err(|e| address_refused(format!("P2PQKH signature does not verify: {e}")))
}

/// The key set is checked against the declaration and hashed to the address before any
/// signature is verified.
fn verify_p2pqsh(
    message: &[u8],
    address_hash: &[u8; P2PQSH_HASH_SIZE],
    threshold: u8,
    key_types: &[KeyType],
    signer_counts: &BTreeMap<KeyType, u8>,
    keys: &[P2pqshKeyWitness],
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    AddressKeySet::check_key_count(keys.len(), platform_version)?;
    if keys.len() != key_types.len() {
        return Err(address_refused(format!(
            "the P2PQSH witness lists {} keys and the declaration {}",
            keys.len(),
            key_types.len()
        )));
    }
    let mut available = BTreeMap::<KeyType, usize>::new();
    let mut signing = BTreeMap::<KeyType, usize>::new();
    for (index, (key, &declared)) in keys.iter().zip(key_types).enumerate() {
        if key.key_type() != declared {
            return Err(address_refused(format!(
                "P2PQSH key {index} is a {} key and the declaration says {declared}",
                key.key_type()
            )));
        }
        *available.entry(declared).or_default() += 1;
        *signing.entry(declared).or_default() += usize::from(key.signs());
    }
    // A count for every type present and no other, each within the keys of its type and equal
    // to the signers of its type, summing to the threshold.
    if !signer_counts.keys().eq(available.keys()) {
        return Err(address_refused(
            "the P2PQSH signer counts do not name exactly the key types of the set".to_string(),
        ));
    }
    let mut total = 0usize;
    for (key_type, &count) in signer_counts {
        let count = usize::from(count);
        if count > available.get(key_type).copied().unwrap_or_default() {
            return Err(address_refused(format!(
                "the P2PQSH declaration counts {count} {key_type} signers, more than the keys of that type"
            )));
        }
        if signing.get(key_type) != Some(&count) {
            return Err(address_refused(format!(
                "the P2PQSH declaration counts {count} {key_type} signers and the witness has another number"
            )));
        }
        total += count;
    }
    if total != usize::from(threshold) {
        return Err(address_refused(format!(
            "the P2PQSH signer counts sum to {total}, the threshold is {threshold}"
        )));
    }

    let mut set_keys = Vec::with_capacity(keys.len());
    for key in keys {
        let key_hash = match key {
            P2pqshKeyWitness::Hash { key_hash, .. } => key_hash.to_buffer(),
            P2pqshKeyWitness::Signature {
                key_type,
                public_key,
                signature,
            } => {
                check_address_signature_size(*key_type, signature.as_slice())?;
                AddressKeySet::key_hash_of_size(*key_type, public_key.as_slice())?
            }
        };
        set_keys.push(AddressKeySetKey {
            key_type: key.key_type(),
            key_hash,
        });
    }
    // The rules of a set: its threshold, its key types, no key twice, and a largest witness
    // that fits in a state transition.
    let key_set = AddressKeySet::new(threshold, set_keys, platform_version)?;
    if &key_set.hash() != address_hash {
        return Err(address_refused(
            "the key set does not hash to the P2PQSH address".to_string(),
        ));
    }
    for key in keys {
        if let P2pqshKeyWitness::Signature {
            key_type,
            public_key,
            signature,
        } = key
        {
            AddressKeySet::verify_signature(
                *key_type,
                public_key.as_slice(),
                address_hash,
                message,
                signature.as_slice(),
            )
            .map_err(|e| address_refused(format!("P2PQSH signature does not verify: {e}")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/verify.rs"]
mod tests;
