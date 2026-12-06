//! Choosing the key an identity update is signed with.
//!
//! Platform takes an identity update only when an enabled MASTER authentication key signs it.
//! [`update_signing_key`] is the rule a client uses to pick that key, so every client using it
//! signs the same update with the same key. The Rust wallet (`rs-platform-wallet`) and the
//! JavaScript SDK (`wasm-sdk`'s `identityUpdate`) use it.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};

/// The key [`update_signing_key`] picked to sign an identity update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSigningKey<'a> {
    /// The MASTER key to sign the update with.
    Signable(&'a IdentityPublicKey),
    /// The identity has MASTER keys this rule chooses among, but the signer can sign with none
    /// of them: the first of them, for the caller to name in its error.
    NotSignable(&'a IdentityPublicKey),
    /// The identity has no MASTER key this rule chooses among: none that is enabled, unbound
    /// and of a type a private key signs for. That is not to say no key of it may sign the
    /// update: a `BLS12_381` MASTER key may, and this rule never chooses one.
    NoEligibleKey,
}

/// The MASTER key an identity update of `identity` is signed with: an enabled AUTHENTICATION
/// key at MASTER without contract bounds, of a type a private key signs for, taken in the
/// order of dpp's `KeyType::PRIVATE_KEY_SIGNING_TYPES` (smallest signature first) and then by
/// key id, the first `signer` can sign with. A disabled key cannot sign a transition. A MASTER
/// key carries no budget or expiry, so none is spent or expired.
///
/// A `BLS12_381` MASTER key is never chosen, whatever the signer holds: Platform accepts an
/// update it signs, but no client that uses this rule signs BLS. A caller whose signer does
/// names that key itself (`IdentityUpdateTransition::try_from_identity_with_signer` takes the
/// key id).
pub fn update_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
) -> UpdateSigningKey<'a> {
    let mut eligible = KeyType::PRIVATE_KEY_SIGNING_TYPES
        .iter()
        .flat_map(|key_type| {
            identity.public_keys().values().filter(move |key| {
                key.key_type() == *key_type
                    && key.purpose() == Purpose::AUTHENTICATION
                    && key.security_level() == SecurityLevel::MASTER
                    && key.contract_bounds().is_none()
                    && !key.is_disabled()
            })
        })
        .peekable();
    let Some(first) = eligible.peek().copied() else {
        return UpdateSigningKey::NoEligibleKey;
    };
    eligible.find(|key| signer.can_sign_with(key)).map_or(
        UpdateSigningKey::NotSignable(first),
        UpdateSigningKey::Signable,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use dpp::address_funds::AddressWitness;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::KeyID;
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::ProtocolError;

    /// A signer for the listed key ids; it is never asked to sign.
    #[derive(Debug)]
    struct SignsFor(Vec<KeyID>);

    #[async_trait]
    impl Signer<IdentityPublicKey> for SignsFor {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            unreachable!("choosing a key signs nothing")
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("choosing a key creates no witness")
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.0.contains(&key.id())
        }
    }

    fn master(id: KeyID, key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: vec![id as u8; key_type.default_size()].into(),
            disabled_at: None,
        }
        .into()
    }

    fn identity(keys: Vec<IdentityPublicKey>) -> Identity {
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 1,
        }
        .into()
    }

    /// An identity that replaced its ECDSA master key with an ML_DSA_65 one, disabling the old
    /// key, signs its update with the new key, though the signer still holds the old one.
    #[test]
    fn should_sign_with_the_enabled_post_quantum_master_key_that_replaced_ecdsa() {
        let mut old_master = master(0, KeyType::ECDSA_SECP256K1);
        old_master.set_disabled_at(1);
        let identity = identity(vec![old_master, master(4, KeyType::ML_DSA_65)]);
        assert_eq!(
            update_signing_key(&identity, &SignsFor(vec![0, 4])),
            UpdateSigningKey::Signable(&identity.public_keys()[&4])
        );
        assert_eq!(
            update_signing_key(&identity, &SignsFor(vec![0])),
            UpdateSigningKey::NotSignable(&identity.public_keys()[&4])
        );
    }

    /// With several signable MASTER keys, the smallest signature comes first whatever the key
    /// ids: ECDSA, then ML_DSA_65, then SLH_DSA_SHA2_128S.
    #[test]
    fn should_take_the_master_key_with_the_smallest_signature() {
        let identity = identity(vec![
            master(1, KeyType::SLH_DSA_SHA2_128S),
            master(2, KeyType::ML_DSA_65),
            master(3, KeyType::ECDSA_SECP256K1),
        ]);
        let picked = |ids: Vec<KeyID>| match update_signing_key(&identity, &SignsFor(ids)) {
            UpdateSigningKey::Signable(key) => Some(key.id()),
            _ => None,
        };
        assert_eq!(picked(vec![1, 2, 3]), Some(3));
        assert_eq!(picked(vec![1, 2]), Some(2));
        assert_eq!(picked(vec![1]), Some(1));
    }

    /// No enabled MASTER key of a type a private key signs for: no key the rule chooses among,
    /// whatever the signer holds, a BLS12_381 master it signs for included (Platform would take
    /// an update that key signs, but the rule never chooses one).
    #[test]
    fn should_answer_no_eligible_key_without_an_enabled_master_key_a_private_key_signs() {
        let mut disabled = master(0, KeyType::ML_DSA_65);
        disabled.set_disabled_at(1);
        let identity = identity(vec![disabled, master(1, KeyType::BLS12_381)]);
        assert_eq!(
            update_signing_key(&identity, &SignsFor(vec![0, 1])),
            UpdateSigningKey::NoEligibleKey
        );
    }
}
