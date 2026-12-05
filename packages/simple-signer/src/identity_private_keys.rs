//! Private keys of identity keys, held by the identity key they belong to.

// The errors are dpp's `ProtocolError`, which every signer returns, as it is.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

use dpp::dashcore::Network;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use zeroize::Zeroizing;

/// Private keys of identity keys, each checked against its key when it is added
/// (`IdentityPublicKey::check_private_key`) and signed with in the scheme of the key's type
/// (`KeyType::sign_with_private_key`): the 32 byte scalar of an ECDSA key, the 32 byte seed of
/// an ML_DSA_65, ML_DSA_65_HASH256 or SLH_DSA_SHA2_128S key. The private keys are wiped from
/// memory when they are replaced or dropped, and are never printed.
#[derive(Clone, Default)]
pub struct IdentityPrivateKeys {
    /// The private key of each identity key, by key type and then by key data, so a lookup
    /// borrows the key's data instead of copying it.
    keys: BTreeMap<KeyType, BTreeMap<Vec<u8>, Zeroizing<Vec<u8>>>>,
}

impl Debug for IdentityPrivateKeys {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityPrivateKeys")
            .field("key_count", &self.len())
            .finish()
    }
}

impl IdentityPrivateKeys {
    /// Adds `private_key` for `identity_public_key`, replacing one held for the same key. A key
    /// type no private key signs for, and a private key that is not the key's, are refused with
    /// dpp's error. `network` is passed to the check and does not change its answer.
    pub fn add(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        private_key: Zeroizing<Vec<u8>>,
        network: Network,
    ) -> Result<(), ProtocolError> {
        identity_public_key.check_private_key(&private_key, network)?;
        self.keys
            .entry(identity_public_key.key_type())
            .or_default()
            .insert(identity_public_key.data().to_vec(), private_key);
        Ok(())
    }

    /// The private key held for `identity_public_key`, if any.
    pub fn private_key(&self, identity_public_key: &IdentityPublicKey) -> Option<&[u8]> {
        self.keys
            .get(&identity_public_key.key_type())?
            .get(identity_public_key.data().as_slice())
            .map(|private_key| private_key.as_slice())
    }

    /// Signs `data` for `identity_public_key` with the private key held for it, or `None` when
    /// none is held. The private key was checked against the key when it was added.
    pub fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<Option<BinaryData>, ProtocolError> {
        self.private_key(identity_public_key)
            .map(|private_key| {
                identity_public_key
                    .key_type()
                    .sign_with_private_key(private_key, data)
                    .map(BinaryData::new)
            })
            .transpose()
    }

    /// How many private keys are held.
    pub fn len(&self) -> usize {
        self.keys.values().map(BTreeMap::len).sum()
    }

    /// Whether no private key is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::util::ml_dsa_65;

    fn key_with_private_key(key_type: KeyType, private_key: &[u8; 32]) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: key_type
                .public_key_data_from_private_key_data(private_key, Network::Testnet)
                .expect("expected the key data of the private key")
                .into(),
            disabled_at: None,
        }
        .into()
    }

    /// A seed added for its key signs for that key in the key's scheme, and only for it.
    #[test]
    fn should_sign_for_the_key_a_private_key_was_added_for() {
        let seed = [0xFF; 32];
        let key = key_with_private_key(KeyType::ML_DSA_65, &seed);
        let other = key_with_private_key(KeyType::ML_DSA_65, &[1; 32]);
        let mut keys = IdentityPrivateKeys::default();
        keys.add(&key, Zeroizing::new(seed.to_vec()), Network::Testnet)
            .expect("expected the seed to be added");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys.private_key(&key), Some(&seed[..]));
        assert_eq!(keys.private_key(&other), None);
        let signature = keys
            .sign(&key, b"data")
            .expect("expected to sign")
            .expect("expected a held key");
        ml_dsa_65::verify_data_signature(b"data", signature.as_slice(), key.data().as_slice())
            .expect("expected the signature to verify");
        assert_eq!(keys.sign(&other, b"data").expect("expected no error"), None);
    }

    /// A private key that is not the key's, and a key type no private key signs for, are
    /// refused with dpp's errors and nothing is held.
    #[test]
    fn should_refuse_a_private_key_that_is_not_the_keys_or_a_type_that_does_not_sign() {
        let key = key_with_private_key(KeyType::SLH_DSA_SHA2_128S, &[7; 32]);
        let mut keys = IdentityPrivateKeys::default();
        assert!(matches!(
            keys.add(&key, Zeroizing::new(vec![8; 32]), Network::Testnet),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        let bls_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BLS12_381,
            read_only: false,
            data: vec![1; 48].into(),
            disabled_at: None,
        }
        .into();
        assert!(matches!(
            keys.add(&bls_key, Zeroizing::new(vec![7; 32]), Network::Testnet),
            Err(ProtocolError::InvalidIdentityPublicKeyTypeError(_))
        ));
        assert!(keys.is_empty());
    }
}
