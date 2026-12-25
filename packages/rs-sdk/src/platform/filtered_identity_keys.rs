//! Reading some of the keys of an identity: by id, or by purpose and security level, a page of
//! them at a time.

use std::collections::BTreeMap;

use dapi_grpc::platform::v0::get_identity_keys_request::GetIdentityKeysRequestV1;
use dapi_grpc::platform::v0::key_request_type::Request as KeyRequest;
use dapi_grpc::platform::v0::security_level_map::KeyKindRequestType;
use dapi_grpc::platform::v0::{
    GetIdentityKeysRequest, KeyRequestType, Proof, ResponseMetadata, SearchKey,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use drive_proof_verifier::types::{IdentityKeyKind, IdentityPublicKeys};

use crate::platform::{FetchMany, IdentityKeysQuery, ProtocolRequirement};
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
/// The limit and the offset are applied to verified keys and are not sent, as a node refuses to
/// prove a read that skips keys. So the limit bounds what is returned, not what is read, and the
/// proof covers every key that was read.
///
/// Kinds are searched for by the node when a verified answer has shown that the network runs
/// protocol version 16, the first that answers such a search. Otherwise every key is read and
/// the kinds are chosen here, which gives the same keys. So are the kinds the node cannot
/// answer: those of purposes it keeps no index for, a kind of 100 keys or more, and a current
/// key with an id above 127, where the index is not in the order of the ids.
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

    if let IdentityKeysFilter::Kinds(kinds) = &filter {
        if let Some((keys, metadata, proof)) = search_keys(sdk, identity_id, kinds).await? {
            return Ok((page(keys, limit, offset), metadata, proof));
        }
    }

    let (keys, metadata, proof): (IdentityPublicKeys, _, _) = match &filter {
        IdentityKeysFilter::Ids(ids) => {
            let query = IdentityKeysQuery::new(identity_id, ids.clone());
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, query, None).await?
        }
        IdentityKeysFilter::All | IdentityKeysFilter::Kinds(_) => {
            IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, identity_id, None).await?
        }
    };

    let mut keys = present(keys);
    if let IdentityKeysFilter::Kinds(kinds) = &filter {
        keys = keys_of_kinds(keys, kinds);
    }

    Ok((page(keys, limit, offset), metadata, proof))
}

fn present(keys: IdentityPublicKeys) -> BTreeMap<KeyID, IdentityPublicKey> {
    keys.into_iter()
        .filter_map(|(id, key)| key.map(|key| (id, key)))
        .collect()
}

fn page(
    keys: BTreeMap<KeyID, IdentityPublicKey>,
    limit: Option<u32>,
    offset: u32,
) -> Vec<IdentityPublicKey> {
    keys.into_values()
        .skip(offset as usize)
        .take(limit.map_or(usize::MAX, |limit| limit as usize))
        .collect()
}

/// Has the node search for `kinds`. `None` when the network is not known to answer such a
/// search, or when the answer is not known to hold exactly the keys of `kinds`.
async fn search_keys(
    sdk: &Sdk,
    identity_id: Identifier,
    kinds: &BTreeMap<(Purpose, SecurityLevel), KeysOfKind>,
) -> Result<Option<(BTreeMap<KeyID, IdentityPublicKey>, ResponseMetadata, Proof)>, Error> {
    let Some(request) = search_request(identity_id, kinds) else {
        return Ok(None);
    };
    let settings = sdk.query_settings();
    let served = ProtocolRequirement::of_request(&request)
        .is_none_or(|needs| settings.network_protocol_basis() >= needs.protocol_version);
    if !settings.prove || !served {
        return Ok(None);
    }
    let limit_of_each_kind = settings
        .protocol_version
        .drive_abci
        .query
        .max_returned_elements as usize;

    let (keys, metadata, proof) =
        IdentityPublicKey::fetch_many_with_metadata_and_proof(sdk, request, None).await?;
    let keys = present(keys);
    let exact = kinds.iter().all(|(kind, keys_of_kind)| {
        let mut of_kind = keys
            .values()
            .filter(|key| (key.purpose(), key.security_level()) == *kind);
        match keys_of_kind {
            KeysOfKind::All => of_kind.count() < limit_of_each_kind,
            // The index orders ids by their encoding, which is their own order below 128 and
            // puts every id from 128 on after those.
            KeysOfKind::Current => of_kind.all(|key| key.id() < 128),
        }
    });
    Ok(exact.then_some((keys, metadata, proof)))
}

/// The request that searches for `kinds`, or `None` when a node keeps no index for one of them.
fn search_request(
    identity_id: Identifier,
    kinds: &BTreeMap<(Purpose, SecurityLevel), KeysOfKind>,
) -> Option<GetIdentityKeysRequest> {
    if kinds.is_empty() {
        return None;
    }
    let mut search = SearchKey::default();
    for ((purpose, security_level), keys_of_kind) in kinds {
        let (purpose, security_level) = (*purpose as u32, *security_level as u32);
        IdentityKeyKind::try_from_search_entry(purpose, security_level).ok()?;
        let kind = match keys_of_kind {
            KeysOfKind::Current => KeyKindRequestType::CurrentKeyOfKindRequest,
            KeysOfKind::All => KeyKindRequestType::AllKeysOfKindRequest,
        };
        search
            .purpose_map
            .entry(purpose)
            .or_default()
            .security_level_map
            .insert(security_level, kind as i32);
    }
    Some(
        GetIdentityKeysRequestV1 {
            identity_id: identity_id.to_vec(),
            request_type: Some(KeyRequestType {
                request: Some(KeyRequest::SearchKey(search)),
            }),
            limit: None,
            offset: None,
            prove: true,
            start_after_key_id: None,
        }
        .into(),
    )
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
    use dapi_grpc::platform::v0::SecurityLevelMap;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::version::PlatformVersion;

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

    const HIGH: (Purpose, SecurityLevel) = (AUTHENTICATION, SecurityLevel::HIGH);

    /// What a search for `kinds` returns on a network at `network`, where a node answers the
    /// search with `searched`, and a read of all keys with `stored`. A request that is not
    /// expected fails, so an answer shows which one was sent.
    async fn searched_ids(
        network: u32,
        kinds: &[((Purpose, SecurityLevel), KeysOfKind)],
        searched: Option<Vec<IdentityPublicKeyV0>>,
        stored: Option<Vec<IdentityPublicKeyV0>>,
    ) -> Vec<KeyID> {
        let answer = |keys: Vec<IdentityPublicKeyV0>| -> IdentityPublicKeys {
            keys.into_iter()
                .map(|key| (key.id, Some(key.into())))
                .collect()
        };
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(network)
            .expect("a mock SDK");
        let kinds: BTreeMap<_, _> = kinds.iter().copied().collect();
        if let Some(searched) = searched {
            let request = search_request(IDENTITY_ID, &kinds).expect("a search");
            sdk.mock()
                .expect_fetch_many(request, Some(answer(searched)))
                .await
                .expect("the answer is registered");
        }
        if let Some(stored) = stored {
            sdk.mock()
                .expect_fetch_many(IDENTITY_ID, Some(answer(stored)))
                .await
                .expect("the answer is registered");
        }
        let query = FilteredIdentityKeysQuery {
            identity_id: IDENTITY_ID,
            filter: IdentityKeysFilter::Kinds(kinds),
            limit: None,
            offset: 0,
        };
        let (keys, _, _) = fetch_filtered_identity_keys(&sdk, query)
            .await
            .expect("the keys");
        keys.iter().map(|key| key.id()).collect()
    }

    fn high_keys(ids: impl IntoIterator<Item = KeyID>) -> Option<Vec<IdentityPublicKeyV0>> {
        Some(ids.into_iter().map(|id| key(id, HIGH.0, HIGH.1)).collect())
    }

    /// The numbers a request carries, written out: AUTHENTICATION is 0, TRANSFER 3 and VOTING 5,
    /// MASTER is 0, CRITICAL 1 and HIGH 2, and 0 asks for the current key and 1 for every key.
    #[test]
    fn should_encode_a_search_with_the_numbers_of_the_request() {
        let kinds = BTreeMap::from([
            ((AUTHENTICATION, SecurityLevel::MASTER), KeysOfKind::Current),
            ((AUTHENTICATION, SecurityLevel::HIGH), KeysOfKind::All),
            (
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                KeysOfKind::Current,
            ),
            ((Purpose::VOTING, SecurityLevel::HIGH), KeysOfKind::All),
        ]);
        let levels = |levels: &[(u32, i32)]| SecurityLevelMap {
            security_level_map: levels.iter().copied().collect(),
        };
        let expected: GetIdentityKeysRequest = GetIdentityKeysRequestV1 {
            identity_id: vec![7; 32],
            request_type: Some(KeyRequestType {
                request: Some(KeyRequest::SearchKey(SearchKey {
                    purpose_map: [
                        (0, levels(&[(0, 0), (2, 1)])),
                        (3, levels(&[(1, 0)])),
                        (5, levels(&[(2, 1)])),
                    ]
                    .into(),
                })),
            }),
            limit: None,
            offset: None,
            prove: true,
            start_after_key_id: None,
        }
        .into();
        assert_eq!(search_request(IDENTITY_ID, &kinds), Some(expected));
    }

    #[tokio::test]
    async fn should_have_the_node_search_from_protocol_version_16() {
        let all = [(HIGH, KeysOfKind::All)];
        let current = [(HIGH, KeysOfKind::Current)];
        assert_eq!(
            searched_ids(16, &all, high_keys([1, 4]), None).await,
            [1, 4]
        );
        assert_eq!(searched_ids(16, &current, high_keys([4]), None).await, [4]);
        assert!(searched_ids(16, &all, high_keys([]), None).await.is_empty());
        // Below it every key is read.
        assert_eq!(
            searched_ids(15, &all, None, high_keys([1, 4])).await,
            [1, 4]
        );
    }

    #[tokio::test]
    async fn should_read_every_key_when_a_search_may_not_be_exact() {
        let all = [(HIGH, KeysOfKind::All)];
        let current = [(HIGH, KeysOfKind::Current)];
        // A full answer may leave keys out.
        let ids = searched_ids(16, &all, high_keys(0..100), high_keys(0..101)).await;
        assert_eq!(ids.len(), 101);
        // The last key of the index is 129, encoded after 256.
        let ids = searched_ids(16, &current, high_keys([129]), high_keys([129, 256])).await;
        assert_eq!(ids, [256]);
        // The node keeps no index of ENCRYPTION keys.
        let encryption = (Purpose::ENCRYPTION, SecurityLevel::MEDIUM);
        let stored = Some(vec![key(6, encryption.0, encryption.1)]);
        let ids = searched_ids(16, &[(encryption, KeysOfKind::All)], None, stored).await;
        assert_eq!(ids, [6]);
    }
}
