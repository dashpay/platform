//! Sign the declarations and content together. Each ordinary slot signs its own index.
//! Finish the content, proofs and declarations before making the first signature.

mod inputs;
mod normalize;

pub use inputs::AddressInput;

use super::codec::split_signing_parts;
use super::wire::invalid_write;
use super::{slot_message, split_signed_part, RawStateTransition, SlotDeclaration};
use crate::address_funds::PlatformAddress;
use crate::bls::native_bls::NativeBlsModule;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::state_transition::AssetLockProved;
use crate::identity::{IdentityPublicKey, KeyType, SecurityLevel};
use crate::prelude::AssetLockProof;
use crate::serialization::PlatformMessageSignable;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::{StateTransition, StateTransitionSigningOptions};
use crate::util::hash::{hash_double, ripemd160_sha256};
use crate::util::witness_signature::{self as strict, Secp256k1Signer};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use dashcore::signer;
use dashcore_crypto::ecdsa::{EcdsaSecretKey, ECDSA_PK_UNCOMPRESSED_LEN};
use platform_value::{BinaryData, Identifier};
use std::collections::BTreeMap;

/// A signature that does not verify for its slot, as an external signer returned it.
fn invalid_signature() -> ProtocolError {
    ProtocolError::ExternalSignerError("invalid signature for split-form slot".into())
}

/// The error of a signature made here with a caller's private key: one that does not verify
/// for its slot means the key is not the slot's key, which is the caller's error and not a
/// signer's.
fn local_signature_error(error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::ExternalSignerError(_) => {
            invalid_write("the private key does not sign for this split-form slot")
        }
        other => other,
    }
}

fn require_signing_key(ty: KeyType) -> Result<(), ProtocolError> {
    strict::identity_entry_len(ty).ok_or_else(|| {
        ProtocolError::InvalidSigningKeyTypeError(format!(
            "{ty} has no identity signature encoding"
        ))
    })?;
    Ok(())
}

fn check_hash_signature(
    hash: &[u8; 20],
    data: &[u8],
    signature: &mut BinaryData,
) -> Result<(), ProtocolError> {
    normalize::secp256k1(&mut signature.0, true)?;
    strict::verify_secp256k1(
        &hash_double(data),
        signature.as_slice(),
        Secp256k1Signer::PublicKeyHash(hash),
    )
    .map_err(|_| invalid_signature())
}

/// Identity signatures and proofs of possession use the same scheme and context.
/// Verification here also rejects a wrong private key or a signer using the wrong message.
fn identity_entry(
    key: &IdentityPublicKey,
    data: &[u8],
    mut signature: BinaryData,
) -> Result<BinaryData, ProtocolError> {
    let ty = key.key_type();
    if strict::identity_entry_len(ty) != Some(signature.len()) {
        return Err(invalid_signature());
    }
    let pk = key.data().as_slice();
    normalize::p384(ty, &mut signature.0)?;
    let sig = &mut signature.0;
    let valid = match ty {
        KeyType::ECDSA_SECP256K1 => {
            normalize::secp256k1(sig, pk.len() != ECDSA_PK_UNCOMPRESSED_LEN)?;
            strict::verify_secp256k1(&hash_double(data), sig, Secp256k1Signer::PublicKey(pk))
                .is_ok()
        }
        KeyType::ECDSA_HASH160 => {
            check_hash_signature(
                pk.try_into().map_err(|_| invalid_signature())?,
                data,
                &mut signature,
            )?;
            true
        }
        KeyType::ECDSA_P384 => strict::verify_ecdsa_p384(data, sig, pk).is_ok(),
        KeyType::BLS12_381 => strict::verify_bls(data, sig, pk).is_ok(),
        KeyType::ML_DSA_44 => strict::verify_ml_dsa_44(data, sig, pk, &[]).is_ok(),
        KeyType::ML_DSA_65 => strict::verify_ml_dsa_65(data, sig, pk, &[]).is_ok(),
        KeyType::ML_DSA_65_HASH256 => strict::verify_ml_dsa_65_hash256(data, sig, pk).is_ok(),
        KeyType::SLH_DSA_SHA2_128S => strict::verify_slh_dsa_sha2_128s(data, sig, pk, &[]).is_ok(),
        KeyType::ML_DSA_65_ECDSA_P384 => {
            strict::verify_ml_dsa_65_ecdsa_p384(data, sig, pk, &[]).is_ok()
        }
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
            strict::verify_ml_dsa_65_ecdsa_p384_hash256(data, sig, pk).is_ok()
        }
        _ => false,
    };
    valid.then_some(signature).ok_or_else(invalid_signature)
}

impl StateTransition {
    /// Sign with the identity key declared in slot zero. A new id changes the message,
    /// so sign any proofs of possession after this call. Bundle proofs must already be set.
    /// The signed part declares the signing key id, so a different id also invalidates every
    /// bundle signature made over the split sighash of the previous signed part; the bundle
    /// of a group action signs the group sighash, which does not include it.
    pub fn sign_by_private_key_split(
        &mut self,
        key: &IdentityPublicKey,
        private_key: &[u8],
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let data = self.identity_signing_bytes(
            key,
            get_data_contract_security_level_requirement,
            options,
            platform_version,
        )?;
        let signature =
            data.as_slice()
                .sign_by_private_key(private_key, key.key_type(), &NativeBlsModule)?;
        self.set_identity_entry(key, &data, signature.into())
            .map_err(local_signature_error)
    }

    /// Sign with an external identity signer. The signed part includes the signing key
    /// id and the hashes of any bundle proofs, and excludes all signatures. Encoding,
    /// signing and strict verification must all succeed before either field changes.
    /// A different signing key id changes the signed part, so it invalidates every bundle
    /// signature made over the split sighash of the previous one; the bundle of a group action
    /// signs the group sighash, which does not include it.
    pub async fn sign_external_split<S: Signer<IdentityPublicKey> + ?Sized>(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let data = self.identity_signing_bytes(
            identity_public_key,
            get_data_contract_security_level_requirement,
            options,
            platform_version,
        )?;
        let signature = signer.sign(identity_public_key, &data).await?;
        self.set_identity_entry(identity_public_key, &data, signature)
    }

    fn identity_signing_bytes(
        &self,
        key: &IdentityPublicKey,
        requirement: Option<impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>>,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        require_signing_key(key.key_type())?;
        self.verify_external_signing_key(key, requirement, options)?;
        let mut candidate = self.clone();
        candidate.set_signature_public_key_id(key.id());
        slot_message(&split_signed_part(&candidate, platform_version)?, 0)
    }

    fn set_identity_entry(
        &mut self,
        key: &IdentityPublicKey,
        data: &[u8],
        signature: BinaryData,
    ) -> Result<(), ProtocolError> {
        if !self.set_signature(identity_entry(key, data, signature)?) {
            return Err(invalid_write("missing identity signature field"));
        }
        self.set_signature_public_key_id(key.id());
        Ok(())
    }
}

/// A transition with fixed declarations. In particular, a P2SH check bound can be
/// smaller than the script's key count and cannot be held in an AddressWitness.
/// Keep this value through the last signature and call `into_raw` to retain that bound.
#[must_use]
pub struct SplitSigning {
    transition: StateTransition,
    signed_part: Vec<u8>,
    ordinary: Vec<SlotDeclaration>,
    /// The P2SH check bounds below their scripts' key counts, by input address.
    p2sh_checks: BTreeMap<PlatformAddress, u8>,
}

impl SplitSigning {
    /// Prepare ordinary slots once the identity key id, address forms and proofs are known.
    pub fn new(
        transition: StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::with_p2sh_checks(transition, BTreeMap::new(), platform_version)
    }

    /// Like [`Self::new`], with the P2SH inputs of `p2sh_checks` declaring those bounds.
    fn with_p2sh_checks(
        transition: StateTransition,
        p2sh_checks: BTreeMap<PlatformAddress, u8>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let (signed_part, ordinary) =
            split_signing_parts(&transition, Some(&p2sh_checks), platform_version)?;
        Ok(Self {
            transition,
            signed_part,
            ordinary,
            p2sh_checks,
        })
    }

    /// The shared prefix before appending each ordinary slot index.
    pub fn signed_part(&self) -> &[u8] {
        &self.signed_part
    }

    /// Recover a transition only if re-encoding it will preserve the signed declarations.
    pub fn into_transition(self) -> Result<StateTransition, ProtocolError> {
        if !self.p2sh_checks.is_empty() {
            return Err(invalid_write("use into_raw to retain P2SH check bounds"));
        }
        Ok(self.transition)
    }

    /// Encode all entries, with the declared P2SH check bounds, and enforce the complete
    /// pair's size limits.
    pub fn into_raw(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<RawStateTransition, ProtocolError> {
        RawStateTransition::split_with_p2sh_checks(
            &self.transition,
            None,
            &self.p2sh_checks,
            platform_version,
        )
    }

    fn require_asset_lock(&self, hash: &[u8; 20]) -> Result<(), ProtocolError> {
        let proof = match &self.transition {
            StateTransition::IdentityCreate(st) => st.asset_lock_proof(),
            StateTransition::IdentityTopUp(st) => st.asset_lock_proof(),
            StateTransition::AddressFundingFromAssetLock(st) => st.asset_lock_proof(),
            StateTransition::ShieldFromAssetLock(st) => st.asset_lock_proof(),
            _ => return Err(invalid_write("transition has no asset lock slot")),
        };
        if let AssetLockProof::Instant(proof) = proof {
            let expected = proof
                .output()
                .and_then(|output| output.script_pubkey.p2pkh_public_key_hash_bytes());
            if expected != Some(hash.as_slice()) {
                return Err(invalid_write(
                    "signing key does not match asset lock credit output",
                ));
            }
        }
        Ok(())
    }

    fn set_asset_lock(
        &mut self,
        hash: &[u8; 20],
        message: &[u8],
        mut signature: BinaryData,
    ) -> Result<(), ProtocolError> {
        check_hash_signature(hash, message, &mut signature)?;
        if !self.transition.set_signature(signature) {
            return Err(invalid_write("missing asset lock signature field"));
        }
        Ok(())
    }

    /// Sign with the private key of the credit output. A chain proof names only
    /// the outpoint, so the caller must resolve the funding key.
    pub fn sign_asset_lock(&mut self, private_key: &[u8; 32]) -> Result<(), ProtocolError> {
        let key = EcdsaSecretKey::from_bytes(private_key)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        let hash = ripemd160_sha256(&key.public_key().to_compressed());
        self.require_asset_lock(&hash)?;
        let message = slot_message(&self.signed_part, 0)?;
        let signature = signer::sign(&message, private_key)?;
        self.set_asset_lock(&hash, &message, signature.to_vec().into())
            .map_err(local_signature_error)
    }

    /// Ask the signer for the compressed key of the credit output's HASH160.
    pub async fn sign_asset_lock_external(
        &mut self,
        hash: &[u8; 20],
        signer: &(impl Signer<PlatformAddress> + ?Sized),
    ) -> Result<(), ProtocolError> {
        self.require_asset_lock(hash)?;
        let message = slot_message(&self.signed_part, 0)?;
        let signature = signer
            .sign(&PlatformAddress::P2pkh(*hash), &message)
            .await?;
        self.set_asset_lock(hash, &message, signature)
    }

    fn proof_slot(
        &mut self,
        index: usize,
    ) -> Result<(&mut IdentityPublicKeyInCreation, Vec<u8>), ProtocolError> {
        let position = self
            .ordinary
            .iter()
            .position(|slot| *slot == SlotDeclaration::ProofOfPossession { key_index: index })
            .ok_or_else(|| invalid_write("no proof of possession slot for this key"))?;
        let keys = match &mut self.transition {
            StateTransition::IdentityCreate(st) => st.public_keys_mut().as_mut_slice(),
            StateTransition::IdentityUpdate(st) => st.public_keys_to_add_mut(),
            StateTransition::IdentityCreateFromAddresses(st) => st.public_keys_mut().as_mut_slice(),
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(st),
            ) => st.public_keys.as_mut_slice(),
            _ => return Err(invalid_write("transition adds no keys")),
        };
        let key = keys
            .get_mut(index)
            .ok_or_else(|| invalid_write("no proof of possession slot for this key"))?;
        Ok((key, slot_message(&self.signed_part, position)?))
    }

    /// Sign the key at the zero-based content index, counting even keys without proofs.
    pub fn sign_proof_of_possession(
        &mut self,
        index: usize,
        private_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let (slot, data) = self.proof_slot(index)?;
        let signature =
            data.as_slice()
                .sign_by_private_key(private_key, slot.key_type(), &NativeBlsModule)?;
        slot.set_signature(
            identity_entry(&IdentityPublicKey::from(&*slot), &data, signature.into())
                .map_err(local_signature_error)?,
        );
        Ok(())
    }

    /// Sign a proof with the key being added, independently of the authorizing key.
    pub async fn sign_proof_of_possession_external(
        &mut self,
        index: usize,
        signer: &(impl Signer<IdentityPublicKey> + ?Sized),
    ) -> Result<(), ProtocolError> {
        let (slot, data) = self.proof_slot(index)?;
        let key = IdentityPublicKey::from(&*slot);
        let signature = signer.sign(&key, &data).await?;
        slot.set_signature(identity_entry(&key, &data, signature)?);
        Ok(())
    }
}

impl StateTransition {
    /// Identity creation can sign the asset lock and proof of possession slots
    /// in either order. For a shielded lock, set the bundle proof first.
    /// Its hash is signed, but neither the lock signature nor bundle signatures are.
    pub fn sign_asset_lock_split(
        &mut self,
        private_key: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let mut signing = SplitSigning::new(self.clone(), platform_version)?;
        signing.sign_asset_lock(private_key)?;
        *self = signing.transition;
        Ok(())
    }

    /// Sign the asset lock slot with the resolved credit output's public key hash.
    pub async fn sign_asset_lock_external_split(
        &mut self,
        hash: &[u8; 20],
        signer: &(impl Signer<PlatformAddress> + ?Sized),
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let mut signing = SplitSigning::new(self.clone(), platform_version)?;
        signing.sign_asset_lock_external(hash, signer).await?;
        *self = signing.transition;
        Ok(())
    }

    /// Sign one key in content order. For multiple keys use [SplitSigning] to
    /// encode the signed part only once.
    pub fn sign_proof_of_possession_split(
        &mut self,
        index: usize,
        private_key: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let mut signing = SplitSigning::new(self.clone(), platform_version)?;
        signing.sign_proof_of_possession(index, private_key)?;
        *self = signing.transition;
        Ok(())
    }

    /// Sign one proof of possession with an external signer.
    pub async fn sign_proof_of_possession_external_split(
        &mut self,
        index: usize,
        signer: &(impl Signer<IdentityPublicKey> + ?Sized),
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let mut signing = SplitSigning::new(self.clone(), platform_version)?;
        signing
            .sign_proof_of_possession_external(index, signer)
            .await?;
        *self = signing.transition;
        Ok(())
    }
}
