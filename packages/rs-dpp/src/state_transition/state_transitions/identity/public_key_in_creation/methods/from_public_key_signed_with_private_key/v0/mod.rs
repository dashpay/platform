use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::IdentityPublicKey;
use crate::serialization::PlatformMessageSignable;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::{BlsModule, ProtocolError};

impl IdentityPublicKeyInCreation {
    #[inline(always)]
    pub(super) fn from_public_key_signed_with_private_key_v0(
        public_key: IdentityPublicKey,
        state_transition_bytes: &[u8],
        private_key: &[u8],
        bls: &impl BlsModule,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
        Self: From<IdentityPublicKey>,
    {
        Self::refuse_disabled(&public_key)?;
        let key_type = public_key.key_type();
        let mut public_key_with_witness: Self = public_key.into();
        // Only a key of a unique type is registered with a proof of possession, the rule
        // `from_public_key_signed_external` follows. A hash key or an ML-KEM key carries none,
        // and Platform refuses one that does: signing here would only hand the public key
        // behind an ML_DSA_65_HASH256, an ML_DSA_65_ECDSA_P384_HASH256 or an ECDSA_HASH160 key to
        // whoever receives the transition, for a registration that then fails.
        if key_type.is_unique_key_type() {
            public_key_with_witness.set_signature(
                state_transition_bytes
                    .sign_by_private_key(private_key, key_type, bls)?
                    .into(),
            );
        }
        Ok(public_key_with_witness)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bls::native_bls::NativeBlsModule;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::KeyType;
    use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
    use crate::util::{ml_dsa_65, ml_dsa_65_ecdsa_p384};
    use dashcore::Network;
    use platform_version::version::PlatformVersion;

    fn key_in_creation(key_type: KeyType, private_key: &[u8]) -> IdentityPublicKeyInCreation {
        let public_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 1,
            key_type,
            data: key_type
                .public_key_data_from_private_key_slice(private_key, Network::Testnet)
                .expect("expected the key data of the private key")
                .into(),
            ..Default::default()
        }
        .into();
        IdentityPublicKeyInCreation::from_public_key_signed_with_private_key(
            public_key,
            b"the signable bytes of a transition",
            private_key,
            &NativeBlsModule,
            PlatformVersion::latest(),
        )
        .expect("expected a key in creation")
    }

    /// A hash key is registered without a proof of possession, and Platform refuses one that
    /// carries a signature. Built from the private key it must therefore come back unsigned:
    /// a signature would also hand out the public key the hash stands in for, 1,952 bytes of
    /// it in front of the signature for an ML_DSA_65_HASH256 key and 2,001 for an
    /// ML_DSA_65_ECDSA_P384_HASH256 key.
    #[test]
    fn should_leave_a_hash_key_without_a_proof_of_possession() {
        for key_type in [
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            KeyType::ECDSA_HASH160,
        ] {
            assert!(!key_type.is_unique_key_type(), "{key_type}");
            let key = key_in_creation(key_type, &vec![5; key_type.private_key_size()]);
            assert!(key.signature().is_empty(), "{key_type}");
        }
        // The key it is the hash of proves possession.
        let full = KeyType::ML_DSA_65_ECDSA_P384;
        let key = key_in_creation(full, &vec![5; full.private_key_size()]);
        assert_eq!(key.signature().len(), ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE);
    }

    /// A key of a unique type proves possession with its own signature over the transition.
    #[test]
    fn should_sign_the_proof_of_possession_of_a_key_of_a_unique_type() {
        let private_key = [5; 32];
        let key = key_in_creation(KeyType::ML_DSA_65, &private_key);
        assert_eq!(key.signature().len(), ml_dsa_65::SIGNATURE_SIZE);
        assert_eq!(
            ml_dsa_65::verify_data_signature(
                b"the signable bytes of a transition",
                key.signature().as_slice(),
                &ml_dsa_65::public_key_from_seed(&private_key),
            ),
            Ok(())
        );
        assert!(!key_in_creation(KeyType::ECDSA_SECP256K1, &private_key)
            .signature()
            .is_empty());
    }
}
