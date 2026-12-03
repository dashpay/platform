//! The identity nonce of an identity update, reserved only for an update that passes the
//! signing-side key checks.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::key_disable_rule::check_keys_can_be_disabled;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::IdentityNonce;
use dpp::ProtocolError;

use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};

impl Sdk {
    /// Reserve the identity nonce for an update of `identity` that adds `new_keys` and
    /// disables `disable_key_ids`. An update that would disable the last valid
    /// authentication key of a security level (DIP-11, [`check_keys_can_be_disabled`]) is
    /// refused first and reserves no nonce, so the nonce cache does not advance for an update
    /// that is never broadcast.
    ///
    /// The check uses the SDK's current protocol version. An unpinned SDK at its starting
    /// version ignores ML-DSA-65 replacements until a proof-checked read advances its version.
    ///
    /// # Errors
    ///
    /// [`Error::Protocol`] holding [`ProtocolError::LastAuthenticationKey`] for a refused
    /// disable; otherwise any error of [`Sdk::get_identity_nonce`].
    pub async fn identity_update_nonce(
        &self,
        identity: &Identity,
        new_keys: &[IdentityPublicKey],
        disable_key_ids: &[KeyID],
        settings: Option<PutSettings>,
    ) -> Result<IdentityNonce, Error> {
        check_keys_can_be_disabled(identity, new_keys, disable_key_ids, None, self.version())
            .map_err(ProtocolError::from)?;
        self.get_identity_nonce(identity.id(), true, settings).await
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::key_disable_rule::LastAuthenticationKeyError;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::{BinaryData, Identifier};
    use drive_proof_verifier::types::IdentityNonceFetcher;

    /// MASTER 0, CRITICAL 1 and 2, HIGH 3.
    fn identity() -> Identity {
        let key = |id: KeyID, security_level| {
            let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(vec![id as u8; 33]),
                disabled_at: None,
            });
            (id, key)
        };
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: [
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::CRITICAL),
                key(2, SecurityLevel::CRITICAL),
                key(3, SecurityLevel::HIGH),
            ]
            .into(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    /// Disabling the only HIGH key is refused without reserving a nonce: the permitted
    /// update after it (CRITICAL 2 stands in for CRITICAL 1) gets the first nonce.
    #[tokio::test]
    async fn should_reserve_no_nonce_for_a_refused_key_disable() {
        let mut sdk = Sdk::new_mock();
        let identity = identity();
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity.id(), Some(IdentityNonceFetcher(10)))
            .await
            .expect("nonce expectation");

        let refused = sdk.identity_update_nonce(&identity, &[], &[3], None).await;
        assert!(
            matches!(
                refused,
                Err(Error::Protocol(ProtocolError::LastAuthenticationKey(
                    LastAuthenticationKeyError {
                        key_id: 3,
                        security_level: SecurityLevel::HIGH,
                    }
                )))
            ),
            "{refused:?}"
        );

        let nonce = sdk
            .identity_update_nonce(&identity, &[], &[1], None)
            .await
            .expect("a permitted disable reserves a nonce");
        assert_eq!(nonce, 11, "the refused update reserved no nonce");
    }
}
