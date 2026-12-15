//! Whether a private key is the private key of an identity key.

use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::ProtocolError;
use key_wallet::Network;

/// What [`identity_private_key_match`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityPrivateKeyMatch {
    /// The private key is the key's.
    Matches,
    /// The private key is not the key's: another key's, or not of the size the key type
    /// takes.
    DoesNotMatch,
    /// Whether it is the key's could not be decided: the key type is one dpp cannot compute a
    /// key from a private key for (a script hash), or the check failed for another reason. Never
    /// a mismatch: a caller that would drop or replace a private key on a mismatch keeps it.
    CannotCheck,
}

/// An identity key of `key_type` whose data is `public_key_data`, for dpp's checks of a private
/// key against a key and its signing. Only the key type and the data take part in either; the
/// other fields are placeholders.
pub(crate) fn identity_key_with_data(
    key_type: KeyType,
    public_key_data: &[u8],
) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 0,
        key_type,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        data: public_key_data.to_vec().into(),
        read_only: false,
        disabled_at: None,
        contract_bounds: None,
    }
    .into()
}

/// Whether `private_key` is the private key of the identity key of `key_type` whose data is
/// `public_key_data` (`IdentityPublicKey::data()`), without signing anything. The one rule the
/// wallet's checked derive and the hosts' checks of a stored private key follow:
///
/// - A key type a private key signs for (`KeyType::signs_with_private_key`: the ECDSA forms and
///   the post-quantum signature types) is checked as the signer checks it
///   (`IdentityPublicKey::check_private_key`), so a key that matches here signs: an
///   `ECDSA_SECP256K1` key is matched by its point, held compressed (33 bytes) or uncompressed
///   (65 bytes).
/// - Every other key type (EdDSA, BLS, ML-KEM, `ECDSA_P384` and `ML_DSA_65_ECDSA_P384`) is
///   checked by computing its key from the private key
///   (`IdentityPublicKey::validate_private_key_slice`).
///
/// A private key of the wrong size for the type does not match. A type dpp cannot compute a key
/// from a private key for (a script hash), and any other failure, is [`CannotCheck`].
///
/// [`CannotCheck`]: IdentityPrivateKeyMatch::CannotCheck
pub fn identity_private_key_match(
    key_type: KeyType,
    public_key_data: &[u8],
    private_key: &[u8],
    network: Network,
) -> IdentityPrivateKeyMatch {
    // No private key gives a script hash, so a script hash key is never decided, whatever the
    // size of the bytes offered for it: dpp would refuse a wrong size before the key type.
    if key_type == KeyType::BIP13_SCRIPT_HASH {
        return IdentityPrivateKeyMatch::CannotCheck;
    }
    let key = identity_key_with_data(key_type, public_key_data);
    let result = if key_type.signs_with_private_key() {
        key.check_private_key(private_key, network).map(|()| true)
    } else {
        key.validate_private_key_slice(private_key, network)
    };
    match result {
        Ok(true) => IdentityPrivateKeyMatch::Matches,
        Ok(false)
        | Err(
            ProtocolError::InvalidSignaturePublicKeyError(_)
            | ProtocolError::PrivateKeySizeError { .. }
            | ProtocolError::PrivateKeyWrongSizeError { .. },
        ) => IdentityPrivateKeyMatch::DoesNotMatch,
        Err(_) => IdentityPrivateKeyMatch::CannotCheck,
    }
}

#[cfg(test)]
mod tests;
