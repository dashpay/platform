//! Reading an identity with the keys a caller asks for, and reading a whole identity page by
//! page.
//!
//! An identity holds any number of keys, and a key is up to 2,001 bytes, so an answer holding
//! every key can be larger than a client accepts. From protocol version 16 a request for an
//! identity says which keys it wants:
//!
//! * [`IdentityWithKeys`] is fetched with an [`IdentityWithKeysQuery`]: the identity's balance
//!   and revision with the keys the query selects. A query that selects nothing asks for
//!   [`IdentityWithKeysQuery::default_keys`].
//! * [`Identity`] is still fetched whole. On a network that serves the new requests the SDK
//!   reads the first page of its keys, then the pages after it, and puts them together.
//! * [`IdentityKeysPage`] is one page of all keys after a given key, for a caller that pages
//!   itself.

use crate::platform::fetch::fetch_proved;
use crate::platform::types::identity::IdentityRequest;
use crate::platform::{Fetch, ProtocolRequirement, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::{
    GetIdentityByNonUniquePublicKeyHashRequestV2, Version as NonUniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::{
    GetIdentityByPublicKeyHashRequestV1, Version as UniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_keys_request::GetIdentityKeysRequestV1;
use dapi_grpc::platform::v0::get_identity_request::{
    GetIdentityRequestV1, Version as IdentityRequestVersion,
};
use dapi_grpc::platform::v0::identity_key_selection::Selection;
use dapi_grpc::platform::v0::key_request_type::Request as KeyRequest;
use dapi_grpc::platform::v0::{
    AllKeys, GetIdentityByNonUniquePublicKeyHashRequest, GetIdentityByPublicKeyHashRequest,
    GetIdentityKeysRequest, GetIdentityRequest, IdentityKeySelection as RequestedKeySelection,
    KeyRequestType, Proof, ResponseMetadata,
};
use dpp::identity::{Identity, IdentityV0, KeyID, Purpose};
use dpp::prelude::Identifier;
use drive_proof_verifier::key_selection_to_request;
use drive_proof_verifier::types::{
    ContractBoundKeyKind, IdentityKeyKind, IdentityKeySelection, IdentityKeysPage, IdentityLookup,
    IdentityWithKeys, SelectedIdentityKeys,
};
use rs_dapi_client::RequestSettings;

/// The document type of the DashPay contract whose bound keys the default selection reads.
const DASHPAY_CONTACT_REQUEST: &str = "contactRequest";

/// The id of the DashPay system contract, `Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7`. It
/// is spelled out so that an SDK built without the contract can still name it; a test holds
/// it to the contract's own id.
pub(crate) const DASHPAY_CONTRACT_ID: [u8; 32] = [
    162, 161, 180, 172, 111, 239, 34, 234, 42, 26, 104, 232, 18, 54, 68, 179, 87, 135, 95, 107, 65,
    44, 24, 16, 146, 129, 193, 70, 231, 178, 113, 188,
];

/// How many times a whole identity is read again when its keys changed between two pages.
const WHOLE_IDENTITY_ATTEMPTS: usize = 3;

/// A request for an identity's balance and revision with some of its keys.
///
/// Fetch an [`IdentityWithKeys`] with it. Every node serves it from protocol version 16, and
/// the fetch is refused on a network below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityWithKeysQuery {
    /// How the identity is named.
    pub identity: IdentityLookup,
    /// The keys to answer with.
    pub keys: IdentityKeySelection,
}

impl IdentityWithKeysQuery {
    /// The identity `identity` names, with [`Self::default_keys`].
    pub fn new(identity: IdentityLookup) -> Self {
        Self {
            identity,
            keys: Self::default_keys(),
        }
    }

    /// The identity with this id, with [`Self::default_keys`].
    pub fn by_id(id: Identifier) -> Self {
        Self::new(IdentityLookup::Id(id.to_buffer()))
    }

    /// The same identity, with `keys` in place of the keys asked for so far.
    pub fn with_keys(mut self, keys: IdentityKeySelection) -> Self {
        self.keys = keys;
        self
    }

    /// The same identity, with the first page of all its keys.
    pub fn with_first_page_of_all_keys(self) -> Self {
        self.with_keys(IdentityKeySelection::first_page())
    }

    /// The keys a query asks for when its caller names none: the most recent key of every
    /// kind, and the keys DashPay contacts are reached with. At most eight keys.
    ///
    /// * The last AUTHENTICATION key of each security level, the last TRANSFER key and the
    ///   last VOTING key. "Last" is the last entry of the kind in the identity's key index,
    ///   which is the key added last for an identity that numbers its keys in order and
    ///   holds fewer than 128. A disabled key keeps its place: check
    ///   `disabled_at` before using a key.
    /// * The current ENCRYPTION and DECRYPTION keys bound to the `contactRequest` document
    ///   type of the DashPay contract.
    ///
    /// An identity that has no key of a kind is answered without one.
    pub fn default_keys() -> IdentityKeySelection {
        IdentityKeySelection::Selected(SelectedIdentityKeys {
            key_ids: Default::default(),
            last_of_kinds: IdentityKeyKind::every().into_iter().collect(),
            current_contract_bound: [Purpose::ENCRYPTION, Purpose::DECRYPTION]
                .into_iter()
                .map(|purpose| ContractBoundKeyKind {
                    contract_id: DASHPAY_CONTRACT_ID,
                    document_type_name: Some(DASHPAY_CONTACT_REQUEST.to_string()),
                    purpose,
                })
                .collect(),
        })
    }
}

/// The identity request that names `identity` and selects `keys`, in the request version
/// that selects keys.
fn key_selecting_request(
    identity: &IdentityLookup,
    keys: &IdentityKeySelection,
    prove: bool,
) -> Result<IdentityRequest, Error> {
    let keys = Some(
        key_selection_to_request(keys).map_err(|error| Error::InvalidRequest(error.to_string()))?,
    );
    Ok(match identity {
        IdentityLookup::Id(id) => IdentityRequest::GetIdentity(
            GetIdentityRequestV1 {
                id: id.to_vec(),
                prove,
                keys,
            }
            .into(),
        ),
        IdentityLookup::UniquePublicKeyHash(public_key_hash) => {
            IdentityRequest::GetIdentityByPublicKeyHash(
                GetIdentityByPublicKeyHashRequestV1 {
                    public_key_hash: public_key_hash.to_vec(),
                    prove,
                    keys,
                }
                .into(),
            )
        }
        IdentityLookup::NonUniquePublicKeyHash {
            public_key_hash,
            after,
        } => IdentityRequest::GetIdentityByNonUniquePublicKeyHash(
            GetIdentityByNonUniquePublicKeyHashRequestV2 {
                public_key_hash: public_key_hash.to_vec(),
                start_after: after.map(|after| after.to_vec()),
                prove,
                keys,
            }
            .into(),
        ),
    })
}

impl Query<IdentityRequest> for IdentityWithKeysQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<IdentityRequest, Error> {
        if !settings.prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        key_selecting_request(&self.identity, &self.keys, settings.prove)
    }
}

/// The request for the page of all keys of an identity after `start_after`.
///
/// Fetch an [`IdentityKeysPage`] with it. Every node serves it from protocol version 16.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentityKeysPageQuery {
    /// The identity.
    pub identity_id: Identifier,
    /// The last key of the page before: `next_start_after` of an [`IdentityKeysPage`], or of
    /// an [`IdentityWithKeys`] that holds the first page. `None` reads the first page.
    pub start_after: Option<KeyID>,
}

impl Query<GetIdentityKeysRequest> for IdentityKeysPageQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetIdentityKeysRequest, Error> {
        if !settings.prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        Ok(GetIdentityKeysRequestV1 {
            identity_id: self.identity_id.to_vec(),
            request_type: Some(KeyRequestType {
                request: Some(KeyRequest::AllKeys(AllKeys {})),
            }),
            limit: None,
            offset: None,
            prove: settings.prove,
            start_after_key_id: self.start_after,
        }
        .into())
    }
}

impl IdentityRequest {
    /// The keys this request selects when it is of a version that selects keys, or `None`
    /// when it is of a version answered with the whole identity.
    fn requested_keys(&self) -> Option<Option<&RequestedKeySelection>> {
        match self {
            IdentityRequest::GetIdentity(GetIdentityRequest {
                version: Some(IdentityRequestVersion::V1(v1)),
            }) => Some(v1.keys.as_ref()),
            IdentityRequest::GetIdentityByPublicKeyHash(GetIdentityByPublicKeyHashRequest {
                version: Some(UniqueRequestVersion::V1(v1)),
            }) => Some(v1.keys.as_ref()),
            IdentityRequest::GetIdentityByNonUniquePublicKeyHash(
                GetIdentityByNonUniquePublicKeyHashRequest {
                    version: Some(NonUniqueRequestVersion::V2(v2)),
                },
            ) => Some(v2.keys.as_ref()),
            _ => None,
        }
    }

    /// The identity this request names and whether it asks for a proof, read from a version
    /// answered with the whole identity. `None` for any other request.
    fn whole_identity_lookup(&self) -> Option<(IdentityLookup, bool)> {
        match self {
            IdentityRequest::GetIdentity(GetIdentityRequest {
                version: Some(IdentityRequestVersion::V0(v0)),
            }) => Some((
                IdentityLookup::Id(v0.id.as_slice().try_into().ok()?),
                v0.prove,
            )),
            IdentityRequest::GetIdentityByPublicKeyHash(GetIdentityByPublicKeyHashRequest {
                version: Some(UniqueRequestVersion::V0(v0)),
            }) => Some((
                IdentityLookup::UniquePublicKeyHash(v0.public_key_hash.as_slice().try_into().ok()?),
                v0.prove,
            )),
            IdentityRequest::GetIdentityByNonUniquePublicKeyHash(
                GetIdentityByNonUniquePublicKeyHashRequest {
                    version: Some(version),
                },
            ) => {
                let (public_key_hash, start_after, prove) = match version {
                    NonUniqueRequestVersion::V0(v0) => {
                        (&v0.public_key_hash, &v0.start_after, v0.prove)
                    }
                    NonUniqueRequestVersion::V1(v1) => {
                        (&v1.public_key_hash, &v1.start_after, v1.prove)
                    }
                    NonUniqueRequestVersion::V2(_) => return None,
                };
                let after = match start_after {
                    Some(after) => Some(after.as_slice().try_into().ok()?),
                    None => None,
                };
                Some((
                    IdentityLookup::NonUniquePublicKeyHash {
                        public_key_hash: public_key_hash.as_slice().try_into().ok()?,
                        after,
                    },
                    prove,
                ))
            }
            _ => None,
        }
    }

    /// The request that reads the same identity as this one page by page: this request when
    /// it already asks for the first page of all keys, or the same lookup in the request
    /// version that selects keys. `None` when this request selects other keys, or names its
    /// identity in a way that cannot be read here; it is then sent as it is.
    fn for_first_page_of_all_keys(&self) -> Result<Option<IdentityRequest>, Error> {
        if let Some(keys) = self.requested_keys() {
            // A request that names no selection asks for the first page too, as a node
            // reads it.
            let first_page = keys
                .and_then(|keys| keys.selection.as_ref())
                .is_none_or(|selection| matches!(selection, Selection::AllKeys(_)));
            return Ok(first_page.then(|| self.clone()));
        }
        self.whole_identity_lookup()
            .map(|(identity, prove)| {
                key_selecting_request(&identity, &IdentityKeySelection::first_page(), prove)
            })
            .transpose()
    }
}

/// Fetches a whole identity.
///
/// The request the query encodes to is answered with every key of the identity in one
/// answer. On a network proven to run protocol version 16 the identity is read page by page
/// instead ([`fetch_whole_identity_in_pages`]), so that an identity of any number of keys can
/// be read. When no verified answer has shown the network's version yet, the network is
/// asked for it first, with one proved query that is not repeated before the epoch ends.
pub(crate) async fn fetch_whole_identity<Q: Query<IdentityRequest>>(
    sdk: &Sdk,
    query: Q,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata, Proof), Error> {
    let request = query.query(&sdk.query_settings())?;
    let Some(paged) = request.for_first_page_of_all_keys()? else {
        return fetch_proved::<Identity, _>(sdk, request, request_settings).await;
    };
    let Some(requirement) = ProtocolRequirement::of_request(&paged) else {
        return fetch_proved::<Identity, _>(sdk, request, request_settings).await;
    };
    // A network below the version, or an SDK pinned below it, is refused here: the identity
    // is then read whole, as before.
    let serves_pages = sdk
        .ensure_network_serves(Some(requirement), request_settings)
        .await
        .is_ok()
        && sdk.query_settings().network_protocol_basis() >= requirement.protocol_version;
    if !serves_pages {
        return fetch_proved::<Identity, _>(sdk, request, request_settings).await;
    }
    fetch_whole_identity_in_pages(sdk, paged, request_settings).await
}

/// Reads an identity page by page and puts it together: the first page of its keys with its
/// balance and revision, then the page after each full page.
///
/// Pages are proved one by one and can be of different blocks. Each carries the identity's
/// revision, which changes whenever a key is added or disabled, so pages of one revision are
/// of one set of keys. When a page shows another revision, or shows that the identity is
/// gone, the read starts over.
///
/// The metadata and proof returned are the first page's.
async fn fetch_whole_identity_in_pages(
    sdk: &Sdk,
    first_page: IdentityRequest,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata, Proof), Error> {
    for _ in 0..WHOLE_IDENTITY_ATTEMPTS {
        let (first, metadata, proof) =
            fetch_proved::<IdentityWithKeys, _>(sdk, first_page.clone(), request_settings).await?;
        let Some(first) = first else {
            return Ok((None, metadata, proof));
        };
        let IdentityWithKeys {
            id,
            balance: Some(balance),
            revision,
            mut public_keys,
            mut next_start_after,
        } = first
        else {
            return Err(Error::InvalidProvedResponse(
                "the first page of an identity's keys came without its balance".to_string(),
            ));
        };
        let mut changed = false;
        while let Some(start_after) = next_start_after {
            let page = IdentityKeysPage::fetch_with_settings(
                sdk,
                IdentityKeysPageQuery {
                    identity_id: id,
                    start_after: Some(start_after),
                },
                request_settings.unwrap_or_default(),
            )
            .await?;
            match page {
                Some(page) if page.revision == revision => {
                    public_keys.extend(page.public_keys);
                    next_start_after = page.next_start_after;
                }
                _ => {
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            let identity = IdentityV0 {
                id,
                public_keys,
                balance,
                revision,
            };
            return Ok((Some(identity.into()), metadata, proof));
        }
        tracing::debug!(identity = %id, "identity changed while its keys were read; reading it again");
    }
    Err(Error::Generic(format!(
        "the identity kept changing while its keys were read page by page ({WHOLE_IDENTITY_ATTEMPTS} attempts)"
    )))
}
