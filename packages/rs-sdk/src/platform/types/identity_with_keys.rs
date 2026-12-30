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
//!   reads the first page of its keys, then the pages after it, and puts them together when
//!   they are all of one block, up to [`WHOLE_IDENTITY_MAX_KEYS`] keys. When they are not, it
//!   reads the identity in one answer, as it did before pages existed.
//! * [`IdentityKeysPage`] is one page of all keys after a given key, for a caller that pages
//!   itself.

use crate::platform::fetch::fetch_proved;
use crate::platform::types::identity::IdentityRequest;
use crate::platform::{Fetch, ProtocolRequirement, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::{
    GetIdentityByNonUniquePublicKeyHashRequestV1, GetIdentityByNonUniquePublicKeyHashRequestV2,
    Version as NonUniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::{
    GetIdentityByPublicKeyHashRequestV0, GetIdentityByPublicKeyHashRequestV1,
    Version as UniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_keys_request::GetIdentityKeysRequestV1;
use dapi_grpc::platform::v0::get_identity_request::{
    GetIdentityRequestV0, GetIdentityRequestV1, Version as IdentityRequestVersion,
};
use dapi_grpc::platform::v0::identity_key_selection::Selection;
use dapi_grpc::platform::v0::key_request_type::Request as KeyRequest;
use dapi_grpc::platform::v0::{
    AllKeys, GetIdentityByNonUniquePublicKeyHashRequest, GetIdentityByPublicKeyHashRequest,
    GetIdentityKeysRequest, GetIdentityRequest, IdentityKeySelection as RequestedKeySelection,
    KeyRequestType, Proof, ResponseMetadata,
};
use dapi_grpc::tonic::{Code, Status};
use dapi_grpc::WHOLE_IDENTITY_TOO_LARGE;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{Identity, IdentityV0, KeyID, Purpose, IDENTITY_MAX_KEYS};
use dpp::prelude::Identifier;
use dpp::system_data_contracts::SystemDataContract;
use dpp::version::drive_abci_versions::drive_abci_query_versions::v4::DRIVE_ABCI_QUERY_VERSIONS_V4;
use drive_proof_verifier::key_selection_to_request;
use drive_proof_verifier::types::{
    ContractBoundKeyKind, IdentityKeyKind, IdentityKeySelection, IdentityKeysPage, IdentityLookup,
    IdentityWithKeys, SelectedIdentityKeys,
};
use rs_dapi_client::transport::{exceeds_message_size_limit, TransportError};
use rs_dapi_client::{DapiClientError, RequestSettings};

/// The document type of the DashPay contract whose bound keys the default selection reads.
const DASHPAY_CONTACT_REQUEST: &str = "contactRequest";

/// How many times a whole identity is read in pages before it is read in one answer instead,
/// when its pages were not all of one block.
const WHOLE_IDENTITY_ATTEMPTS: usize = 3;

/// The most keys [`Identity::fetch`](crate::platform::Fetch::fetch) returns a whole identity
/// with: as many as one answer of a node holds from protocol version 16
/// (`max_whole_identity_keys`). An identity that holds more is refused, not cut: read the keys
/// that are needed with an [`IdentityWithKeysQuery`], read it page by page, or raise the budget
/// with [`fetch_whole_identity_within`].
///
/// This is a limit of the SDK on what it returns, on every network and however the identity is
/// read. It does not limit the work of verifying one answer, which is done before its keys are
/// counted, and a fetch that returns the proof is not held to it: what bounds that one is the
/// answer of the node.
pub const WHOLE_IDENTITY_MAX_KEYS: usize =
    match DRIVE_ABCI_QUERY_VERSIONS_V4.max_whole_identity_keys {
        Some(max_keys) => max_keys as usize,
        None => panic!("protocol version 16 sets how many keys one answer holds"),
    };

/// The most keys [`fetch_large_identity`] returns an identity with: fifteen answers' worth.
pub const LARGE_IDENTITY_MAX_KEYS: usize = IDENTITY_MAX_KEYS as usize;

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
                    contract_id: SystemDataContract::Dashpay.id().to_buffer(),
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

    /// The request that is answered with every key of the identity in one answer: the same
    /// lookup in the request version before the ones that select keys, when this request asks
    /// for the first page of all keys. Any other request is returned as it is.
    fn for_whole_identity_in_one_answer(&self) -> IdentityRequest {
        let asks_for_first_page = self.requested_keys().is_some_and(|keys| {
            keys.and_then(|keys| keys.selection.as_ref())
                .is_none_or(|selection| matches!(selection, Selection::AllKeys(_)))
        });
        if !asks_for_first_page {
            return self.clone();
        }
        match self {
            IdentityRequest::GetIdentity(GetIdentityRequest {
                version: Some(IdentityRequestVersion::V1(v1)),
            }) => IdentityRequest::GetIdentity(
                GetIdentityRequestV0 {
                    id: v1.id.clone(),
                    prove: v1.prove,
                }
                .into(),
            ),
            IdentityRequest::GetIdentityByPublicKeyHash(GetIdentityByPublicKeyHashRequest {
                version: Some(UniqueRequestVersion::V1(v1)),
            }) => IdentityRequest::GetIdentityByPublicKeyHash(
                GetIdentityByPublicKeyHashRequestV0 {
                    public_key_hash: v1.public_key_hash.clone(),
                    prove: v1.prove,
                }
                .into(),
            ),
            IdentityRequest::GetIdentityByNonUniquePublicKeyHash(
                GetIdentityByNonUniquePublicKeyHashRequest {
                    version: Some(NonUniqueRequestVersion::V2(v2)),
                },
            ) => IdentityRequest::GetIdentityByNonUniquePublicKeyHash(
                GetIdentityByNonUniquePublicKeyHashRequestV1 {
                    public_key_hash: v2.public_key_hash.clone(),
                    start_after: v2.start_after.clone(),
                    prove: v2.prove,
                }
                .into(),
            ),
            request => request.clone(),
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

/// How a whole identity is read.
enum WholeIdentityRead {
    /// With the request as the query encoded it, answered with every key in one answer.
    InOneAnswer {
        request: IdentityRequest,
        /// How the identity is read in pages instead, should the network turn out to serve
        /// them: the request for the first page of all keys and what it needs. `None` when
        /// the request cannot be read in pages.
        in_pages: Option<(IdentityRequest, ProtocolRequirement)>,
    },
    /// Page by page, starting with this request for the first page of all keys.
    InPages(IdentityRequest),
}

/// Whether the network is proven to serve `requirement`, asked for its version first when
/// the gate finds reason to ask. The gate ([`Sdk::ensure_network_serves`]) owns that
/// decision: whether a query is sent, which queries, and how long an answer keeps it from
/// asking again. A refusal means the network does not serve `requirement`, or its version
/// could not be shown.
async fn network_serves(
    sdk: &Sdk,
    requirement: ProtocolRequirement,
    request_settings: Option<RequestSettings>,
) -> bool {
    let _ = sdk
        .ensure_network_serves(Some(requirement), request_settings)
        .await;
    proven_to_serve(sdk, requirement)
}

fn proven_to_serve(sdk: &Sdk, requirement: ProtocolRequirement) -> bool {
    sdk.query_settings().network_protocol_basis() >= requirement.protocol_version
}

/// Whether an identity is too large to be read in one answer: the answer was larger than this
/// client or an endpoint on the way receives, or the node refused the request because the
/// identity holds more keys than one answer does. Either way a smaller answer can pass.
fn too_large_for_one_answer(error: &Error) -> bool {
    matches!(
        error,
        Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status)))
            if exceeds_message_size_limit(status) || refuses_whole_identity(status)
    )
}

/// Whether `status` is a node's refusal to answer with every key of an identity that holds more
/// keys than one answer does ([`WHOLE_IDENTITY_TOO_LARGE`]).
fn refuses_whole_identity(status: &Status) -> bool {
    status.code() == Code::InvalidArgument && status.message().starts_with(WHOLE_IDENTITY_TOO_LARGE)
}

/// Decides how a whole identity is read.
///
/// The request the query encodes to is answered with every key of the identity in one
/// answer. On a network proven to run protocol version 16 the identity is read page by page
/// instead, so that an identity whose keys do not fit one answer can be read. When no
/// verified answer has shown the network's version yet, the network is asked for it first
/// ([`network_serves`]). A network below the version, or an SDK pinned below it, reads the
/// identity in one answer, as before.
///
/// An SDK that has verified an earlier version does not ask first: the answer to the read
/// itself shows the network's version, so the next read is in pages once the network serves
/// them. When the identity is too large for one answer the read shows nothing, so the
/// caller asks then ([`fetch_whole_identity_within`]).
async fn whole_identity_read<Q: Query<IdentityRequest>>(
    sdk: &Sdk,
    query: Q,
    request_settings: Option<RequestSettings>,
) -> Result<WholeIdentityRead, Error> {
    let request = query.query(&sdk.query_settings())?;
    let in_one_answer = |request, in_pages| WholeIdentityRead::InOneAnswer { request, in_pages };
    let Some(paged) = request.for_first_page_of_all_keys()? else {
        return Ok(in_one_answer(request, None));
    };
    let Some(requirement) = ProtocolRequirement::of_request(&paged) else {
        return Ok(in_one_answer(request, None));
    };
    let version_unknown = sdk.query_settings().verified_protocol_version == 0;
    let serves_pages = if version_unknown {
        network_serves(sdk, requirement, request_settings).await
    } else {
        proven_to_serve(sdk, requirement)
    };
    Ok(if serves_pages {
        WholeIdentityRead::InPages(paged)
    } else {
        in_one_answer(request, Some((paged, requirement)))
    })
}

/// Refuses an identity that holds more than `max_keys` keys.
fn within_budget(identity: Identity, max_keys: usize) -> Result<Identity, Error> {
    if identity.public_keys().len() > max_keys {
        Err(over_budget(&identity.id(), max_keys))
    } else {
        Ok(identity)
    }
}

fn over_budget(id: &Identifier, max_keys: usize) -> Error {
    Error::InvalidRequest(format!(
        "identity {id} holds more than the {max_keys} keys a whole identity is read up to: read \
         the keys that are needed (IdentityWithKeys), read it page by page (IdentityKeysPage), \
         or raise the budget (fetch_whole_identity_within)"
    ))
}

/// Reads a whole identity in one answer, with the request answered with every key, and
/// refuses it when it holds more than `max_keys` keys. The answer is received and verified
/// before its keys can be counted: what bounds its size is the transport's receive limit.
async fn fetch_whole_identity_in_one_answer(
    sdk: &Sdk,
    request: IdentityRequest,
    max_keys: usize,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata), Error> {
    let (identity, metadata, _) =
        fetch_proved::<Identity, _>(sdk, request, request_settings).await?;
    let identity = identity
        .map(|identity| within_budget(identity, max_keys))
        .transpose()?;
    Ok((identity, metadata))
}

/// Fetches a whole identity of at most `max_keys` keys, with the metadata of the block it was
/// read at. An identity that holds more keys is refused, not cut.
///
/// [`Identity::fetch`](crate::platform::Fetch::fetch) calls this with
/// [`WHOLE_IDENTITY_MAX_KEYS`]. A caller that means to read a larger identity whole passes its
/// own budget; one that needs a few keys of an identity it does not control should fetch an
/// [`IdentityWithKeys`] instead, which is one answer of at most a hundred keys.
///
/// On a network that serves pages the identity is read page by page
/// ([`fetch_whole_identity_in_pages`]), which stops as soon as the budget is passed. Pages are
/// put together only when they are all of one block. When that fails
/// [`WHOLE_IDENTITY_ATTEMPTS`] times, as it can for an identity of many pages on a chain
/// whose blocks come faster than its pages are read, the identity is read in one answer
/// instead, as on a network that serves no pages: every identity that one answer holds stays
/// readable, whatever the chain does meanwhile. Only an identity that fits neither is
/// refused, with the failure of the read in one answer, as on a network that serves no pages.
///
/// An SDK that has verified a version below the one that serves pages reads the identity in
/// one answer without asking the network first. When the identity is too large for one answer,
/// because the node refuses to give one with that many keys, or because the answer is larger
/// than this client or an endpoint on the way receives, the SDK learns nothing from it, though
/// the network may serve pages by now (an SDK kept running across the upgrade). So it asks the
/// network for its version then, and reads the identity in pages when the network serves them.
/// When it does not, the failure
/// of the read in one answer is returned as it is. An SDK that had seen no version passes
/// the gate a second time here, in the same read.
pub async fn fetch_whole_identity_within<Q: Query<IdentityRequest>>(
    sdk: &Sdk,
    query: Q,
    max_keys: usize,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata), Error> {
    let (first_page, too_large) = match whole_identity_read(sdk, query, request_settings).await? {
        WholeIdentityRead::InPages(first_page) => (first_page, None),
        WholeIdentityRead::InOneAnswer { request, in_pages } => {
            let too_large =
                match fetch_whole_identity_in_one_answer(sdk, request, max_keys, request_settings)
                    .await
                {
                    Err(error) if too_large_for_one_answer(&error) => error,
                    read => return read,
                };
            match in_pages {
                Some((first_page, requirement))
                    if network_serves(sdk, requirement, request_settings).await =>
                {
                    (first_page, Some(too_large))
                }
                _ => return Err(too_large),
            }
        }
    };
    if let Some(read) =
        fetch_whole_identity_in_pages(sdk, first_page.clone(), max_keys, request_settings).await?
    {
        return Ok(read);
    }
    if let Some(too_large) = too_large {
        // One answer was already refused for its size: it is not asked for again.
        tracing::warn!(
            error = %too_large,
            attempts = WHOLE_IDENTITY_ATTEMPTS,
            "the pages of an identity's keys were not all of one block, and the identity is \
             too large for one answer: read the keys that are needed \
             (IdentityWithKeys), or read it page by page (IdentityKeysPage)"
        );
        return Err(too_large);
    }
    // The failure of this read is returned as it is, so that a caller still tells a failure
    // worth another try (a quorum source that is unavailable, a stale node) from one that is
    // not. That the pages came first is logged.
    let (identity, metadata, _) = fetch_proved::<Identity, _>(
        sdk,
        first_page.for_whole_identity_in_one_answer(),
        request_settings,
    )
    .await
    .inspect_err(|error| {
        tracing::warn!(
            %error,
            attempts = WHOLE_IDENTITY_ATTEMPTS,
            "the pages of an identity's keys were not all of one block, and the identity \
             could not be read in one answer either: read the keys that are needed \
             (IdentityWithKeys), or read it page by page (IdentityKeysPage)"
        );
    })?;
    let identity = identity
        .map(|identity| within_budget(identity, max_keys))
        .transpose()?;
    Ok((identity, metadata))
}

/// Fetches a whole identity of up to [`LARGE_IDENTITY_MAX_KEYS`] keys. On a network that serves
/// pages an identity of more keys than one answer holds is read page by page.
///
/// The SDK and the wallet read identities with it for their own work, which must not stop because
/// an identity holds many keys: a page of a sync, a payment already funded, a withdrawal, the
/// other identities a seed or a key hash finds. [`Identity::fetch`](crate::platform::Fetch::fetch)
/// is for an app that asks for an identity, and is held to [`WHOLE_IDENTITY_MAX_KEYS`].
///
/// A read that needs a few keys should name them in an [`IdentityWithKeysQuery`] instead, which
/// is answered however many keys the identity holds.
pub async fn fetch_large_identity<Q: Query<IdentityRequest>>(
    sdk: &Sdk,
    query: Q,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata), Error> {
    // Boxed, as `Identity::fetch` is: the future is large, and its callers' are too
    Box::pin(fetch_whole_identity_within(
        sdk,
        query,
        LARGE_IDENTITY_MAX_KEYS,
        request_settings,
    ))
    .await
}

/// Fetches a whole identity with the proof of it.
///
/// One proof holds a whole identity only when one answer holds every key, so this sends the
/// request that is answered with every key, on every network, as it always did. An identity
/// whose keys do not fit one answer cannot be fetched with one proof: the node refuses the
/// request, or the transport the answer. Fetch such an identity without its proof, or fetch its
/// pages with theirs (the first as an [`IdentityWithKeys`], the ones after it as
/// [`IdentityKeysPage`]).
///
/// [`WHOLE_IDENTITY_MAX_KEYS`] is not applied: a node before protocol version 16 can prove an
/// identity of more keys in one answer, and no other call gives that proof.
pub(crate) async fn fetch_whole_identity_with_proof<Q: Query<IdentityRequest>>(
    sdk: &Sdk,
    query: Q,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<Identity>, ResponseMetadata, Proof), Error> {
    let request = query
        .query(&sdk.query_settings())?
        .for_whole_identity_in_one_answer();
    fetch_proved::<Identity, _>(sdk, request, request_settings).await
}

/// Reads an identity page by page and puts it together: the first page of its keys with its
/// balance and revision, then the page after each full page.
///
/// Each page is proved on its own, by a node that answers at the block it has reached, so two
/// pages can be of different blocks, and a key can change between them. Nothing in a page
/// shows that: the identity's revision does not change when a key's limits change, nor when
/// the network gives a masternode identity another key. So pages are put together only when
/// they are all of one block, which the height of each answer's signed metadata tells. When a
/// page is of another block, or shows that the identity is gone, the read starts over, up to
/// [`WHOLE_IDENTITY_ATTEMPTS`] times in all.
///
/// The identity is refused, not cut, when it holds more than `max_keys` keys: a caller that
/// reads the identity of someone else is not made to read whatever number of keys it holds.
///
/// `None` when no attempt read every page at one block: the caller then reads the identity
/// another way.
async fn fetch_whole_identity_in_pages(
    sdk: &Sdk,
    first_page: IdentityRequest,
    max_keys: usize,
    request_settings: Option<RequestSettings>,
) -> Result<Option<(Option<Identity>, ResponseMetadata)>, Error> {
    for _ in 0..WHOLE_IDENTITY_ATTEMPTS {
        let (first, metadata, _) =
            fetch_proved::<IdentityWithKeys, _>(sdk, first_page.clone(), request_settings).await?;
        let Some(first) = first else {
            return Ok(Some((None, metadata)));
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
        if public_keys.len() > max_keys {
            return Err(over_budget(&id, max_keys));
        }
        let mut of_one_block = true;
        while let Some(start_after) = next_start_after {
            let (page, page_metadata) = IdentityKeysPage::fetch_with_metadata(
                sdk,
                IdentityKeysPageQuery {
                    identity_id: id,
                    start_after: Some(start_after),
                },
                request_settings,
            )
            .await?;
            match page {
                Some(page) if page_metadata.height == metadata.height => {
                    if public_keys.len() + page.public_keys.len() > max_keys {
                        return Err(over_budget(&id, max_keys));
                    }
                    public_keys.extend(page.public_keys);
                    next_start_after = page.next_start_after;
                }
                _ => {
                    of_one_block = false;
                    break;
                }
            }
        }
        if of_one_block {
            let identity = IdentityV0 {
                id,
                public_keys,
                balance,
                revision,
            };
            return Ok(Some((Some(identity.into()), metadata)));
        }
        tracing::debug!(identity = %id, "the pages of an identity's keys were of different blocks; reading it again");
    }
    Ok(None)
}
