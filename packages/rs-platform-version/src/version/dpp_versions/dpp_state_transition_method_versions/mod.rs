use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;

#[derive(Clone, Debug, Default)]
pub struct DPPStateTransitionMethodVersions {
    pub public_key_in_creation_methods: PublicKeyInCreationMethodVersions,
    /// `StateTransition::verify_identity_signed_signature`: 0 accepts a BLS12_381 signature
    /// that is well formed but does not verify, 1 refuses it.
    pub verify_identity_signed_signature: FeatureVersion,
    /// `dpp::util::ecdsa::verify_hash_signature`, the check of a compact recoverable
    /// ECDSA signature by recovering its public key and comparing the key's HASH160 (an
    /// ECDSA_HASH160 identity key, a P2PKH address witness, an asset lock's one-time key): 0
    /// accepts a signature whose S is in the upper half of the curve order and one whose header
    /// names an uncompressed key, each of which any third party can derive from a valid
    /// signature, 1 refuses both.
    pub verify_hash_signature: FeatureVersion,
    /// `PlatformAddress::verify_bytes_against_witness` for a P2SH witness: 0 skips the empty
    /// and `[0x00]` entries of `signatures` and accepts any number of entries of any size
    /// after the `threshold` that verify, each of which a third party can add to a signed
    /// transition; 1 takes exactly `threshold` entries, each a 65-byte compact signature whose
    /// header names a compressed key and the recovery id of the key it verifies with, and
    /// whose S is low, so the witness of a script whose keys are distinct has one encoding (a
    /// script naming one key twice, only ever funded before protocol version 16, keeps a few
    /// orderings of its signatures, each walk trying at most the script's keys).
    pub verify_p2sh_witness: FeatureVersion,
    /// `TokenPaymentInfo::verify_signing_key`, the check a client makes of the key it signs a
    /// document action's token payment with, before the network does: `None` asks nothing of
    /// the key beyond what the document asks, 0 holds a payment in another contract's token to
    /// a key that could transfer that token.
    pub verify_token_payment_signing_key: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct PublicKeyInCreationMethodVersions {
    pub from_public_key_signed_with_private_key: FeatureVersion,
    pub from_public_key_signed_external: FeatureVersion,
    pub hash: FeatureVersion,
    pub duplicated_key_ids_witness: FeatureVersion,
    pub duplicated_keys_witness: FeatureVersion,
    pub validate_identity_public_keys_structure: FeatureVersion,
}
