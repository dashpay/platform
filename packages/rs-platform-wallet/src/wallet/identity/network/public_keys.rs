//! Reading an identity's public keys from Platform, outside any wallet.

use std::collections::BTreeMap;

use dash_sdk::platform::FetchMany;
use dash_sdk::Sdk;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;

/// An identity's proved public keys and the Platform block time the proof was signed at.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchedIdentityPublicKeys {
    /// Every key of the identity (disabled included), or `None` if absent on Platform.
    pub keys: Option<BTreeMap<KeyID, IdentityPublicKey>>,
    /// Proof response metadata block time in milliseconds (lower bound on current Platform time).
    pub block_time_ms: TimestampMillis,
}

impl FetchedIdentityPublicKeys {
    /// Whether `key` has expired at [`Self::block_time_ms`] (inclusive).
    pub fn is_expired_at_proof_time(&self, key: &IdentityPublicKey) -> bool {
        key.is_expired_at(self.block_time_ms)
    }
}

/// Fetch every public key of `identity_id` with its proof block time, without touching wallet state.
pub async fn fetch_identity_public_keys(
    sdk: &Sdk,
    identity_id: Identifier,
) -> Result<FetchedIdentityPublicKeys, dash_sdk::Error> {
    let (keys, metadata) =
        IdentityPublicKey::fetch_many_with_metadata(sdk, identity_id, None).await?;
    let keys: BTreeMap<KeyID, IdentityPublicKey> = keys
        .into_iter()
        .filter_map(|(key_id, key)| key.map(|k| (key_id, k)))
        .collect();
    Ok(FetchedIdentityPublicKeys {
        keys: (!keys.is_empty()).then_some(keys),
        block_time_ms: metadata.time_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::query_types::IdentityPublicKeys;
    use dash_sdk::SdkBuilder;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    const BLOCK_TIME_MS: u64 = 1_750_000_000_000;

    fn key(id: KeyID, disabled_at: Option<u64>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            read_only: false,
            data: BinaryData::new(vec![id as u8; 33]),
            disabled_at,
            contract_bounds: None,
        })
    }

    async fn sdk_answering(id: Identifier, keys: Option<IdentityPublicKeys>) -> Sdk {
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .set_response_time_ms(BLOCK_TIME_MS)
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(id, keys)
            .await
            .unwrap();
        sdk
    }

    #[tokio::test]
    async fn should_fetch_keys_handle_missing_and_errors_and_judge_proof_time_expiry() {
        let id = Identifier::from([4u8; 32]);
        let answer: IdentityPublicKeys = [
            (0, Some(key(0, None))),
            (1, Some(key(1, Some(1_700_000_000_000)))),
        ]
        .into_iter()
        .collect();
        let fetched = fetch_identity_public_keys(&sdk_answering(id, Some(answer)).await, id)
            .await
            .unwrap();
        assert_eq!(fetched.block_time_ms, BLOCK_TIME_MS);
        let keys = fetched.keys.expect("identity found");
        assert_eq!(
            (keys.len(), &keys[&0], &keys[&1]),
            (2, &key(0, None), &key(1, Some(1_700_000_000_000)))
        );

        let missing = Identifier::from([5u8; 32]);
        let fetched = fetch_identity_public_keys(&sdk_answering(missing, None).await, missing)
            .await
            .unwrap();
        assert_eq!(
            (&fetched.keys, fetched.block_time_ms),
            (&None, BLOCK_TIME_MS)
        );

        let empty_sdk = SdkBuilder::new_mock().build().unwrap();
        assert!(
            fetch_identity_public_keys(&empty_sdk, Identifier::from([6u8; 32]))
                .await
                .is_err()
        );

        let IdentityPublicKey::V0(v0) = key(0, None) else {
            unreachable!()
        };
        let exp = |t| {
            IdentityPublicKey::V1(IdentityPublicKeyV1::from_v0_with_limits(
                v0.clone(),
                None,
                t,
            ))
        };
        assert!(fetched.is_expired_at_proof_time(&exp(Some(BLOCK_TIME_MS - 1))));
        assert!(fetched.is_expired_at_proof_time(&exp(Some(BLOCK_TIME_MS))));
        assert!(!fetched.is_expired_at_proof_time(&exp(Some(BLOCK_TIME_MS + 1))));
        assert!(!fetched.is_expired_at_proof_time(&exp(None)));
        assert!(!fetched.is_expired_at_proof_time(&key(1, None)));
    }
}
