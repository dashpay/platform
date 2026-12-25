//! Reading some of the keys of an identity: by id, or by purpose and security level, a page of
//! them at a time.

use std::collections::BTreeMap;

use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use drive_proof_verifier::types::IdentityPublicKeys;

use crate::platform::{FetchMany, IdentityKeysQuery};
use crate::{Error, Sdk};

/// Which keys of one purpose and security level to return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeysOfKind {
    /// The key with the highest id. A disabled key counts like any other.
    Current,
    /// Every key.
    All,
}

/// Which keys of an identity to return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityKeysFilter {
    /// Every key.
    All,
    /// The keys with these ids. An id the identity has no key with is left out.
    Ids(Vec<KeyID>),
    /// The keys of these purposes and security levels.
    Kinds(BTreeMap<(Purpose, SecurityLevel), KeysOfKind>),
}

/// The keys of an identity that `filter` selects, in the order of their ids, without the first
/// `offset` of them and at most `limit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilteredIdentityKeysQuery {
    /// The identity.
    pub identity_id: Identifier,
    /// Which of its keys to return.
    pub filter: IdentityKeysFilter,
    /// The most keys to return, or `None` for no limit.
    pub limit: Option<u32>,
    /// How many of the selected keys to skip.
    pub offset: u32,
}

/// Fetches the keys `query` asks for, with the metadata and proof of the answer they were taken
/// from.
///
/// Kinds, the limit and the offset are applied to verified keys and are not sent. A node refuses
/// to prove a read that skips keys, and it answers a search by purpose and security level with a
/// proof that nothing matches, whatever keys the identity has
/// (<https://github.com/dashpay/platform/issues/7567>). So the limit bounds what is returned,
/// not what is read, and the proof covers every key that was read.
pub async fn fetch_filtered_identity_keys(
    sdk: &Sdk,
    query: FilteredIdentityKeysQuery,
) -> Result<(Vec<IdentityPublicKey>, ResponseMetadata, Proof), Error> {
    let FilteredIdentityKeysQuery {
        identity_id,
        filter,
        limit,
        offset,
    } = query;

    let (keys, metadata, proof): (IdentityPublicKeys, _, _) = match &filter {
        IdentityKeysFilter::Ids(ids) => {
            let query = IdentityKeysQuery::new(identity_id, ids.clone());
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, query, None).await?
        }
        IdentityKeysFilter::All | IdentityKeysFilter::Kinds(_) => {
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, identity_id, None).await?
        }
    };

    let mut keys: BTreeMap<KeyID, IdentityPublicKey> = keys
        .into_iter()
        .filter_map(|(id, key)| key.map(|key| (id, key)))
        .collect();
    if let IdentityKeysFilter::Kinds(kinds) = &filter {
        keys = keys_of_kinds(keys, kinds);
    }

    let keys = keys
        .into_values()
        .skip(offset as usize)
        .take(limit.map_or(usize::MAX, |limit| limit as usize))
        .collect();
    Ok((keys, metadata, proof))
}

fn keys_of_kinds(
    keys: BTreeMap<KeyID, IdentityPublicKey>,
    kinds: &BTreeMap<(Purpose, SecurityLevel), KeysOfKind>,
) -> BTreeMap<KeyID, IdentityPublicKey> {
    let kind_of = |key: &IdentityPublicKey| (key.purpose(), key.security_level());
    // The keys come in the order of their ids, so the last one of a kind stays.
    let current: BTreeMap<_, KeyID> = keys.iter().map(|(id, key)| (kind_of(key), *id)).collect();
    keys.into_iter()
        .filter(|(id, key)| match kinds.get(&kind_of(key)) {
            Some(KeysOfKind::All) => true,
            Some(KeysOfKind::Current) => current.get(&kind_of(key)) == Some(id),
            None => false,
        })
        .collect()
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;

    const IDENTITY_ID: Identifier = Identifier::new([7; 32]);
    const AUTHENTICATION: Purpose = Purpose::AUTHENTICATION;

    fn key(id: KeyID, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            ..Default::default()
        }
    }

    /// Seven keys: two MASTER, two HIGH and one CRITICAL for AUTHENTICATION, two for TRANSFER.
    /// The second MASTER key, key 3, is disabled.
    fn stored_keys() -> IdentityPublicKeys {
        [
            key(0, AUTHENTICATION, SecurityLevel::MASTER),
            key(1, AUTHENTICATION, SecurityLevel::HIGH),
            key(2, Purpose::TRANSFER, SecurityLevel::CRITICAL),
            IdentityPublicKeyV0 {
                disabled_at: Some(1),
                ..key(3, AUTHENTICATION, SecurityLevel::MASTER)
            },
            key(4, AUTHENTICATION, SecurityLevel::CRITICAL),
            key(5, Purpose::TRANSFER, SecurityLevel::CRITICAL),
            key(200, AUTHENTICATION, SecurityLevel::HIGH),
        ]
        .into_iter()
        .map(|key| (key.id, Some(key.into())))
        .collect()
    }

    async fn fetched_ids(
        filter: IdentityKeysFilter,
        limit: Option<u32>,
        offset: u32,
    ) -> Vec<KeyID> {
        let mut sdk = SdkBuilder::new_mock().build().expect("a mock SDK");
        if let IdentityKeysFilter::Ids(ids) = &filter {
            let answer: IdentityPublicKeys = ids
                .iter()
                .map(|id| (*id, stored_keys().get(id).cloned().flatten()))
                .collect();
            // The request names no limit and no offset.
            let sent = IdentityKeysQuery::new(IDENTITY_ID, ids.clone());
            sdk.mock()
                .expect_fetch_many(sent, Some(answer))
                .await
                .expect("the answer is registered");
        } else {
            sdk.mock()
                .expect_fetch_many(IDENTITY_ID, Some(stored_keys()))
                .await
                .expect("the answer is registered");
        }

        let query = FilteredIdentityKeysQuery {
            identity_id: IDENTITY_ID,
            filter,
            limit,
            offset,
        };
        let (keys, _, _) = fetch_filtered_identity_keys(&sdk, query)
            .await
            .expect("the keys");
        keys.iter().map(|key| key.id()).collect()
    }

    fn kinds<const N: usize>(
        kinds: [((Purpose, SecurityLevel), KeysOfKind); N],
    ) -> IdentityKeysFilter {
        IdentityKeysFilter::Kinds(kinds.into())
    }

    #[tokio::test]
    async fn should_return_every_key_when_no_limit_is_given() {
        assert_eq!(
            fetched_ids(IdentityKeysFilter::All, None, 0).await,
            [0, 1, 2, 3, 4, 5, 200]
        );
    }

    #[tokio::test]
    async fn should_apply_limit_and_offset_to_all_keys() {
        let all = IdentityKeysFilter::All;
        assert_eq!(fetched_ids(all.clone(), Some(1), 1).await, [1]);
        assert_eq!(fetched_ids(all.clone(), Some(2), 0).await, [0, 1]);
        assert_eq!(fetched_ids(all.clone(), None, 5).await, [5, 200]);
        assert_eq!(fetched_ids(all.clone(), Some(3), 6).await, [200]);
        assert!(fetched_ids(all, Some(3), 7).await.is_empty());
    }

    #[tokio::test]
    async fn should_apply_limit_and_offset_to_the_keys_with_the_given_ids() {
        let ids = IdentityKeysFilter::Ids(vec![4, 0, 99, 1]);
        assert_eq!(fetched_ids(ids.clone(), None, 0).await, [0, 1, 4]);
        assert_eq!(fetched_ids(ids, Some(1), 1).await, [1]);
    }

    #[tokio::test]
    async fn should_select_keys_by_purpose_and_security_level() {
        let high = (AUTHENTICATION, SecurityLevel::HIGH);
        let transfer = (Purpose::TRANSFER, SecurityLevel::CRITICAL);
        let medium = (AUTHENTICATION, SecurityLevel::MEDIUM);

        let filter = kinds([(high, KeysOfKind::Current)]);
        assert_eq!(fetched_ids(filter, None, 0).await, [200]);
        let filter = kinds([(high, KeysOfKind::All), (transfer, KeysOfKind::Current)]);
        assert_eq!(fetched_ids(filter.clone(), None, 0).await, [1, 5, 200]);
        assert_eq!(fetched_ids(filter, Some(1), 1).await, [5]);
        let filter = kinds([(medium, KeysOfKind::All)]);
        assert!(fetched_ids(filter, None, 0).await.is_empty());
    }

    #[tokio::test]
    async fn should_count_a_disabled_key_like_any_other() {
        let master = (AUTHENTICATION, SecurityLevel::MASTER);
        let current = kinds([(master, KeysOfKind::Current)]);
        assert_eq!(fetched_ids(current, None, 0).await, [3]);
        let all = kinds([(master, KeysOfKind::All)]);
        assert_eq!(fetched_ids(all, None, 0).await, [0, 3]);
    }
}
