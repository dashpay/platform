//! The latest expiry the network takes for one of an identity's keys, for a client to start a
//! date picker from.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use super::*;
use crate::error::PlatformWalletError;
use crate::WalletResult;

/// The latest expiry `key` may be given at `proved_time`: see
/// [`IdentityWallet::latest_key_expiry`].
fn latest_expiry(
    key: &IdentityPublicKey,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> WalletResult<Option<TimestampMillis>> {
    let is_temporary = IdentityPublicKeyInCreation::is_temporary_classical_key(
        key.key_type(),
        key.purpose(),
        key.security_level(),
        key.expires_at().is_some(),
        platform_version,
    )
    .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
    let bounds = TemporaryClassicalKeyBounds::at(platform_version);
    let Some(longest) = bounds.max_lifetime_ms.filter(|_| is_temporary) else {
        return Ok(None);
    };
    let proved_time = proved_time.ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "the wallet has proved no block time to count the expiry of key {} from; refresh \
             the identity first",
            key.id()
        ))
    })?;
    Ok(Some(proved_time.saturating_add(longest)))
}

impl IdentityWallet {
    /// The latest expiry a key limits update may give the key `key_id` of `identity_id` now, in
    /// block time milliseconds; `None` when the network bounds the expiry of such a key by
    /// nothing. Only a temporary classical key is bounded (protocol version 16), by a lifetime
    /// that counts from the block that takes the update, so the wallet counts it from the last
    /// block time it proved, as [`Self::preview_identity_key_limits_update`] does.
    ///
    /// It is the bound on the expiry alone. The preview still refuses a key that cannot be
    /// raised for another reason, such as one without a budget, and gives that reason.
    ///
    /// The bound is that of the last protocol version a proof showed the network at, whatever
    /// version the SDK builds at. Asks the network nothing. Fails for an identity or a key the wallet does not hold, and
    /// for a bounded key while the wallet has proved no block time for the identity.
    pub async fn latest_key_expiry(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
    ) -> WalletResult<Option<TimestampMillis>> {
        let (identity, proved_time) = self.held_identity(identity_id).await?;
        let key = identity.public_keys().get(&key_id).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!("the identity holds no key {key_id}"))
        })?;
        let sdk = &self.core.sdk;
        let platform_version = match sdk.protocol_version_info().verified_version {
            Some(network) => PlatformVersion::get(network).map_err(|_| {
                PlatformWalletError::NetworkProtocolVersionUnsupported {
                    network,
                    latest_supported: PlatformVersion::latest().protocol_version,
                }
            })?,
            None => sdk.version(),
        };
        latest_expiry(key, proved_time, platform_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::prelude::*;
    use crate::test_support::signing::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::BlockTime;
    use dpp::util::ecdsa_p384;

    const EXPIRES_AT: TimestampMillis = 1_800_000_000_000;
    const PROVED_TIME: TimestampMillis = EXPIRES_AT - 60 * 60 * 1000;

    fn key(key_type: KeyType, expires_at: Option<TimestampMillis>) -> IdentityPublicKey {
        IdentityPublicKey::from(IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(match key_type {
                KeyType::ECDSA_P384 => ecdsa_p384::public_key_from_private_key(&[3; 48]).unwrap(),
                _ => vec![3; 33],
            }),
            disabled_at: None,
        })
        .with_limits(Some(1_000), expires_at)
    }

    #[test]
    fn should_count_the_lifetime_of_a_temporary_classical_key_from_the_proved_time() {
        let latest = PlatformVersion::latest();
        let lifetime = TemporaryClassicalKeyBounds::at(latest)
            .max_lifetime_ms
            .expect("the latest version bounds the lifetime");
        let temporary = key(KeyType::ECDSA_P384, Some(EXPIRES_AT));
        assert_eq!(
            latest_expiry(&temporary, Some(PROVED_TIME), latest).unwrap(),
            Some(PROVED_TIME + lifetime)
        );
        assert_matches!(
            latest_expiry(&temporary, None, latest),
            Err(PlatformWalletError::InvalidIdentityData(_))
        );
    }

    #[test]
    fn should_report_no_latest_expiry_where_the_network_has_no_bound() {
        let temporary = key(KeyType::ECDSA_P384, Some(EXPIRES_AT));
        let before = PlatformVersion::get(15).unwrap();
        assert_eq!(latest_expiry(&temporary, None, before).unwrap(), None);

        let post_quantum = key(KeyType::ML_DSA_44, Some(EXPIRES_AT));
        assert_eq!(
            latest_expiry(&post_quantum, None, PlatformVersion::latest()).unwrap(),
            None
        );
    }

    /// A wallet whose identity holds a temporary classical key, id 3.
    async fn wallet_with_a_temporary_key(sdk: dash_sdk::Sdk) -> Arc<PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let identity_wallet = wallet.identity();
        let identity_id = Identifier::default();
        {
            let mut wm = identity_wallet.core.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.core.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&identity_id)
                .unwrap();
            managed
                .identity
                .add_public_key(key(KeyType::ECDSA_P384, Some(EXPIRES_AT)));
            managed.last_synced_keys_block_time = Some(BlockTime::new(1, 1, PROVED_TIME));
        }
        wallet
    }

    #[tokio::test]
    async fn should_report_exactly_the_latest_expiry_a_preview_takes() {
        let wallet = wallet_with_a_temporary_key(fixtures::latest_sdk()).await;
        let identity_wallet = wallet.identity();
        let identity_id = Identifier::default();
        let signer = MismatchedStoredKeys::new(&[]);
        let preview = |expires_at| {
            identity_wallet.preview_identity_key_limits_update(
                &identity_id,
                3,
                None,
                Some(expires_at),
                &signer,
            )
        };

        let latest = identity_wallet
            .latest_key_expiry(&identity_id, 3)
            .await
            .unwrap()
            .expect("the latest version bounds a temporary classical key");
        assert_eq!(preview(latest).await.unwrap().new_expires_at, Some(latest));
        assert_matches!(
            preview(latest + 1).await,
            Err(PlatformWalletError::IdentityKeysUpdateRefused(_))
        );
    }

    /// The network judges the update, whatever version the SDK builds at.
    #[tokio::test]
    async fn should_use_the_bound_of_the_version_the_network_was_proved_at() {
        let sdk = fixtures::latest_sdk();
        sdk.mock_verified_protocol_version(15).unwrap();
        let wallet = wallet_with_a_temporary_key(sdk).await;
        assert_eq!(
            wallet
                .identity()
                .latest_key_expiry(&Identifier::default(), 3)
                .await
                .unwrap(),
            None
        );
    }
}
