//! Verification of the identity requests that say which keys they want: `getIdentity` and
//! `getIdentityByPublicKeyHash` V1, `getIdentityByNonUniquePublicKeyHash` V2, and the page of
//! all keys of `getIdentityKeys` V1.
//!
//! Each is answered with one proof of the identity's revision and the selected keys, with the
//! balance for the three identity requests. The proof is verified against the query the
//! request describes, so an answer cannot hold fewer keys than the request selects, and a page
//! of all keys that is full names the key the next page starts after.

use crate::error::MapGroveDbError;
use crate::proof::proof_query_platform_version;
use crate::types::{IdentityKeysPage, IdentityWithKeys};
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::Version as NonUniqueRequestVersion;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::get_identity_by_non_unique_public_key_hash_response_v2::Result as NonUniqueV2Result;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::Version as NonUniqueResponseVersion;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::Version as UniqueRequestVersion;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_response::Version as UniqueResponseVersion;
use dapi_grpc::platform::v0::get_identity_keys_request::Version as KeysRequestVersion;
use dapi_grpc::platform::v0::get_identity_keys_response::Version as KeysResponseVersion;
use dapi_grpc::platform::v0::get_identity_request::Version as IdentityRequestVersion;
use dapi_grpc::platform::v0::get_identity_response::Version as IdentityResponseVersion;
use dapi_grpc::platform::v0::identity_key_selection::{
    AllKeys, CurrentContractBoundKey, LastKeyOfKind, SelectedKeys, Selection,
};
use dapi_grpc::platform::v0::key_request_type::Request as KeyRequest;
use dapi_grpc::platform::v0::{
    GetIdentityByNonUniquePublicKeyHashRequest, GetIdentityByNonUniquePublicKeyHashResponse,
    GetIdentityByPublicKeyHashRequest, GetIdentityByPublicKeyHashResponse, GetIdentityKeysRequest,
    GetIdentityKeysResponse, GetIdentityRequest, GetIdentityResponse,
    IdentityKeySelection as RequestedKeySelection, KeyRequestType, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::identity::{Identity, IdentityV0};
use dpp::version::drive_abci_versions::drive_abci_query_versions::DriveAbciQueryIdentityVersions;
use dpp::version::{FeatureVersion, FeatureVersionBounds, PlatformVersion};
use drive::drive::identity::key::selection::{IdentityKeySelection, IdentityLookup};
use drive::drive::Drive;

fn request_error(error: impl ToString) -> Error {
    Error::RequestError {
        error: error.to_string(),
    }
}

/// The keys a request selects. A request that names no selection asks for the first page of
/// all keys. Drive reads the entries, as it does for the node that answers, so a request the
/// node refuses is refused here too.
pub(crate) fn key_selection_from_request(
    keys: Option<&RequestedKeySelection>,
    platform_version: &PlatformVersion,
) -> Result<IdentityKeySelection, Error> {
    let Some(Selection::SelectedKeys(selected)) = keys.and_then(|keys| keys.selection.as_ref())
    else {
        return Ok(IdentityKeySelection::first_page());
    };
    IdentityKeySelection::selected_from_request_entries(
        selected.key_ids.iter().copied(),
        selected
            .last_of_kinds
            .iter()
            .map(|kind| (kind.purpose, kind.security_level)),
        selected.current_contract_bound.iter().map(|bound| {
            (
                bound.contract_id.clone(),
                bound.document_type_name.clone(),
                bound.purpose,
            )
        }),
        platform_version,
    )
    .map_err(request_error)
}

/// The wire form of the keys a request for an identity selects.
///
/// A page of all keys after a key has no wire form here: the identity requests answer with
/// the first page, and `getIdentityKeys` V1 reads the pages after it.
pub fn key_selection_to_request(
    selection: &IdentityKeySelection,
) -> Result<RequestedKeySelection, Error> {
    let selection = match selection {
        IdentityKeySelection::AllKeys { start_after: None } => Selection::AllKeys(AllKeys {}),
        IdentityKeySelection::AllKeys {
            start_after: Some(_),
        } => {
            return Err(request_error(
                "an identity request is answered with the first page of all keys: read the pages after it with a request for the identity's keys",
            ))
        }
        IdentityKeySelection::Selected(selected) => Selection::SelectedKeys(SelectedKeys {
            key_ids: selected.key_ids.iter().copied().collect(),
            last_of_kinds: selected
                .last_of_kinds
                .iter()
                .map(|kind| LastKeyOfKind {
                    purpose: kind.purpose() as i32,
                    security_level: kind
                        .security_level()
                        .map(|security_level| security_level as u32),
                })
                .collect(),
            current_contract_bound: selected
                .current_contract_bound
                .iter()
                .map(|bound| CurrentContractBoundKey {
                    contract_id: bound.contract_id.to_vec(),
                    document_type_name: bound.document_type_name.clone(),
                    purpose: bound.purpose as i32,
                })
                .collect(),
        }),
    };
    Ok(RequestedKeySelection {
        selection: Some(selection),
    })
}

/// What one of the requests of this module asks for, read off its wire form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdentityWithKeysQuery {
    lookup: IdentityLookup,
    selection: IdentityKeySelection,
    with_balance: bool,
    /// Whether the request asks for a proof.
    prove: bool,
}

impl IdentityWithKeysQuery {
    /// The query of a `getIdentity` request, or `None` for a version that is answered with
    /// the whole identity.
    pub(crate) fn from_identity_request(
        request: &GetIdentityRequest,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Self>, Error> {
        let IdentityRequestVersion::V1(v1) = request.version.as_ref().ok_or(Error::EmptyVersion)?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            lookup: IdentityLookup::Id(
                v1.id
                    .as_slice()
                    .try_into()
                    .map_err(|_| request_error("id must be 32 bytes long"))?,
            ),
            selection: key_selection_from_request(v1.keys.as_ref(), platform_version)?,
            with_balance: true,
            prove: v1.prove,
        }))
    }

    /// The query of a `getIdentityByPublicKeyHash` request, or `None` for a version that is
    /// answered with the whole identity.
    pub(crate) fn from_unique_public_key_hash_request(
        request: &GetIdentityByPublicKeyHashRequest,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Self>, Error> {
        let UniqueRequestVersion::V1(v1) = request.version.as_ref().ok_or(Error::EmptyVersion)?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            lookup: IdentityLookup::UniquePublicKeyHash(
                v1.public_key_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| request_error("Invalid public key hash length"))?,
            ),
            selection: key_selection_from_request(v1.keys.as_ref(), platform_version)?,
            with_balance: true,
            prove: v1.prove,
        }))
    }

    /// The query of a `getIdentityByNonUniquePublicKeyHash` request, or `None` for a version
    /// that is answered with the whole identity.
    pub(crate) fn from_non_unique_public_key_hash_request(
        request: &GetIdentityByNonUniquePublicKeyHashRequest,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Self>, Error> {
        let NonUniqueRequestVersion::V2(v2) =
            request.version.as_ref().ok_or(Error::EmptyVersion)?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            lookup: IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash: v2
                    .public_key_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| request_error("Invalid public key hash length"))?,
                after: v2
                    .start_after
                    .as_ref()
                    .map(|after| {
                        after
                            .as_slice()
                            .try_into()
                            .map_err(|_| request_error("Invalid start_after length"))
                    })
                    .transpose()?,
            },
            selection: key_selection_from_request(v2.keys.as_ref(), platform_version)?,
            with_balance: true,
            prove: v2.prove,
        }))
    }

    /// The query of a `getIdentityKeys` request for a page of all keys, or `None` for any
    /// other request for keys. The node answers such a page only when the request sets no
    /// limit and no offset, so one that sets either is refused here as it is there.
    pub(crate) fn from_keys_request(
        request: &GetIdentityKeysRequest,
    ) -> Result<Option<Self>, Error> {
        let KeysRequestVersion::V1(v1) = request.version.as_ref().ok_or(Error::EmptyVersion)?
        else {
            return Ok(None);
        };
        let asks_for_all_keys = matches!(
            v1.request_type,
            Some(KeyRequestType {
                request: Some(KeyRequest::AllKeys(_))
            })
        );
        if !asks_for_all_keys {
            return if v1.start_after_key_id.is_some() {
                Err(request_error(
                    "only a request for all keys can name a key to start after",
                ))
            } else {
                Ok(None)
            };
        }
        if v1.limit.is_some() || v1.offset.is_some() {
            return Err(request_error(
                "a request for all keys sets no limit or offset: it names the key to start after",
            ));
        }
        Ok(Some(Self {
            lookup: IdentityLookup::Id(
                v1.identity_id
                    .as_slice()
                    .try_into()
                    .map_err(|_| request_error("identity_id must be 32 bytes long"))?,
            ),
            selection: IdentityKeySelection::AllKeys {
                start_after: v1.start_after_key_id,
            },
            with_balance: false,
            prove: v1.prove,
        }))
    }

    /// Refuses a request that asks for no proof. These types are read from a proof only, and
    /// a node asked for none answers with none: sending such a request would get an answer
    /// that cannot be read, which would count against the node that gave it.
    pub(crate) fn sent_with_proof(self) -> Result<(), Error> {
        if self.prove {
            Ok(())
        } else {
            Err(request_error(
                "this result is read from a proof only: set prove on the request",
            ))
        }
    }

    /// Verifies the proof of an answer to this query, and its signature.
    pub(crate) fn verify(
        &self,
        proof: &Proof,
        metadata: &ResponseMetadata,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &dyn ContextProvider,
    ) -> Result<Option<IdentityWithKeys>, Error> {
        let (root_hash, identity) = Drive::verify_identity_with_keys(
            supported_grovedb_proof_bytes(proof)?,
            &self.lookup,
            &self.selection,
            self.with_balance,
            platform_version,
        )
        .map_drive_error(proof, metadata)?;
        verify_tenderdash_proof(proof, metadata, &root_hash, network, provider)?;
        Ok(identity)
    }

    /// The whole identity an answer holds, which it does when the request asked for the first
    /// page of all keys and the page is not full. Any other answer holds a part of the
    /// identity's keys and is refused, so that a part is never read as an identity.
    ///
    /// Call it only on an answer whose proof and signature verified: the refusal is
    /// [`Error::UnusableVerifiedResult`], which says that every honest node proves the same.
    pub(crate) fn whole_identity(&self, answer: IdentityWithKeys) -> Result<Identity, Error> {
        let IdentityWithKeys {
            id,
            balance: Some(balance),
            revision,
            public_keys,
            next_start_after: None,
        } = answer
        else {
            return Err(Error::UnusableVerifiedResult {
                reason: "the answer holds one page of the identity's keys: read it as an identity with keys, and the next pages after it".to_string(),
            });
        };
        if self.selection != IdentityKeySelection::first_page() {
            return Err(Error::UnusableVerifiedResult {
                reason: "the answer holds the keys the request selected, not every key of the identity: read it as an identity with keys".to_string(),
            });
        }
        Ok(IdentityV0 {
            id,
            public_keys,
            balance,
            revision,
        }
        .into())
    }
}

/// The proof and metadata of a V2 answer to `getIdentityByNonUniquePublicKeyHash`.
pub(crate) fn non_unique_v2_proof(
    response: &GetIdentityByNonUniquePublicKeyHashResponse,
) -> Result<(&Proof, &ResponseMetadata), Error> {
    let Some(NonUniqueResponseVersion::V2(v2)) = &response.version else {
        // The request version chooses the proof shape, and the answer must come in it.
        return Err(Error::ResponseDecodeError {
            error: "non-unique identity response version does not match request version"
                .to_string(),
        });
    };
    let Some(NonUniqueV2Result::Proof(proof)) = &v2.result else {
        return Err(Error::NoProofInResult);
    };
    Ok((
        proof,
        v2.metadata.as_ref().ok_or(Error::EmptyResponseMetadata)?,
    ))
}

const WHOLE_IDENTITY_REQUEST: &str =
    "this request version is answered with the whole identity: read it as an identity";

/// The request version chooses what the answer holds, and the answer must come in it. The
/// quorum signature covers the state, not the envelope, so an answer in another version is
/// refused rather than read as what the request asked for: a node that does not serve the
/// request's version has not answered it.
fn response_version_mismatch() -> Error {
    Error::ResponseDecodeError {
        error: "identity response version does not match request version".to_string(),
    }
}

/// Refuses an answer to a `getIdentity` request that is not in the request's version.
pub(crate) fn identity_response_matches_request(
    request: &GetIdentityRequest,
    response: &GetIdentityResponse,
) -> Result<(), Error> {
    match (&request.version, &response.version) {
        (Some(IdentityRequestVersion::V0(_)), Some(IdentityResponseVersion::V0(_)))
        | (Some(IdentityRequestVersion::V1(_)), Some(IdentityResponseVersion::V1(_))) => Ok(()),
        (None, _) => Err(Error::EmptyVersion),
        _ => Err(response_version_mismatch()),
    }
}

/// Refuses an answer to a `getIdentityByPublicKeyHash` request that is not in the request's
/// version.
pub(crate) fn unique_public_key_hash_response_matches_request(
    request: &GetIdentityByPublicKeyHashRequest,
    response: &GetIdentityByPublicKeyHashResponse,
) -> Result<(), Error> {
    match (&request.version, &response.version) {
        (Some(UniqueRequestVersion::V0(_)), Some(UniqueResponseVersion::V0(_)))
        | (Some(UniqueRequestVersion::V1(_)), Some(UniqueResponseVersion::V1(_))) => Ok(()),
        (None, _) => Err(Error::EmptyVersion),
        _ => Err(response_version_mismatch()),
    }
}

/// Refuses an answer to a `getIdentityKeys` request that is not in the request's version.
pub(crate) fn keys_response_matches_request(
    request: &GetIdentityKeysRequest,
    response: &GetIdentityKeysResponse,
) -> Result<(), Error> {
    match (&request.version, &response.version) {
        (Some(KeysRequestVersion::V0(_)), Some(KeysResponseVersion::V0(_)))
        | (Some(KeysRequestVersion::V1(_)), Some(KeysResponseVersion::V1(_))) => Ok(()),
        (None, _) => Err(Error::EmptyVersion),
        _ => Err(response_version_mismatch()),
    }
}

/// Refuses an answer signed at a protocol version whose nodes do not serve the request's
/// version: such a node has not answered the request, whatever it proved. The version in the
/// metadata is the one the quorum signature binds.
pub(crate) fn require_request_version_served(
    metadata: &ResponseMetadata,
    request_version: FeatureVersion,
    bounds: fn(&DriveAbciQueryIdentityVersions) -> &FeatureVersionBounds,
) -> Result<(), Error> {
    let producer = proof_query_platform_version(metadata)?;
    if bounds(&producer.drive_abci.query.identity_based_queries).check_version(request_version) {
        Ok(())
    } else {
        Err(Error::ResponseDecodeError {
            error: format!(
                "the answer is signed at protocol version {}, which does not serve version {request_version} of the request",
                metadata.protocol_version
            ),
        })
    }
}

/// What reading an answer as a page of keys needs of the request.
const KEYS_PAGE_REQUEST: &str =
    "only a V1 request for all keys is answered with a page of keys: fetch a page of an identity's keys with a request that names the key to start after";

impl FromProof<GetIdentityRequest> for IdentityWithKeys {
    type Request = GetIdentityRequest;
    type Response = GetIdentityResponse;

    /// Refuses, before it is sent, a request this type cannot be read from: one of a version
    /// that is answered with the whole identity. Every node would answer it, and no answer
    /// could be read, which would count against the node.
    fn check_request(
        request: &Self::Request,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        IdentityWithKeysQuery::from_identity_request(request, platform_version)?
            .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?
            .sent_with_proof()
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();
        let query = IdentityWithKeysQuery::from_identity_request(&request, platform_version)?
            .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?;
        identity_response_matches_request(&request, &response)?;
        let proof = response.proof().or(Err(Error::NoProofInResult))?;
        let metadata = response.metadata().or(Err(Error::EmptyResponseMetadata))?;
        require_request_version_served(metadata, 1, |queries| &queries.identity)?;
        let identity = query.verify(proof, metadata, network, platform_version, provider)?;
        Ok((identity, metadata.clone(), proof.clone()))
    }
}

impl FromProof<GetIdentityByPublicKeyHashRequest> for IdentityWithKeys {
    type Request = GetIdentityByPublicKeyHashRequest;
    type Response = GetIdentityByPublicKeyHashResponse;

    /// Refuses, before it is sent, a request this type cannot be read from: one of a version
    /// that is answered with the whole identity. Every node would answer it, and no answer
    /// could be read, which would count against the node.
    fn check_request(
        request: &Self::Request,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        IdentityWithKeysQuery::from_unique_public_key_hash_request(request, platform_version)?
            .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?
            .sent_with_proof()
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();
        let query =
            IdentityWithKeysQuery::from_unique_public_key_hash_request(&request, platform_version)?
                .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?;
        unique_public_key_hash_response_matches_request(&request, &response)?;
        let proof = response.proof().or(Err(Error::NoProofInResult))?;
        let metadata = response.metadata().or(Err(Error::EmptyResponseMetadata))?;
        require_request_version_served(metadata, 1, |queries| {
            &queries.identity_by_unique_public_key_hash
        })?;
        let identity = query.verify(proof, metadata, network, platform_version, provider)?;
        Ok((identity, metadata.clone(), proof.clone()))
    }
}

impl FromProof<GetIdentityByNonUniquePublicKeyHashRequest> for IdentityWithKeys {
    type Request = GetIdentityByNonUniquePublicKeyHashRequest;
    type Response = GetIdentityByNonUniquePublicKeyHashResponse;

    /// Refuses, before it is sent, a request this type cannot be read from: one of a version
    /// that is answered with the whole identity. Every node would answer it, and no answer
    /// could be read, which would count against the node.
    fn check_request(
        request: &Self::Request,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        IdentityWithKeysQuery::from_non_unique_public_key_hash_request(request, platform_version)?
            .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?
            .sent_with_proof()
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();
        let query = IdentityWithKeysQuery::from_non_unique_public_key_hash_request(
            &request,
            platform_version,
        )?
        .ok_or_else(|| request_error(WHOLE_IDENTITY_REQUEST))?;
        let (proof, metadata) = non_unique_v2_proof(&response)?;
        require_request_version_served(metadata, 2, |queries| {
            &queries.identity_by_non_unique_public_key_hash
        })?;
        let identity = query.verify(proof, metadata, network, platform_version, provider)?;
        Ok((identity, metadata.clone(), proof.clone()))
    }
}

/// A page of all keys of an identity, with the revision the page was read at.
impl FromProof<GetIdentityKeysRequest> for IdentityKeysPage {
    type Request = GetIdentityKeysRequest;
    type Response = GetIdentityKeysResponse;

    /// Refuses, before it is sent, a request this type cannot be read from: any but a V1
    /// request for all keys. Every node would answer it, and no answer could be read, which
    /// would count against the node.
    fn check_request(
        request: &Self::Request,
        _platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        IdentityWithKeysQuery::from_keys_request(request)?
            .ok_or_else(|| request_error(KEYS_PAGE_REQUEST))?
            .sent_with_proof()
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();
        let query = IdentityWithKeysQuery::from_keys_request(&request)?
            .ok_or_else(|| request_error(KEYS_PAGE_REQUEST))?;
        keys_response_matches_request(&request, &response)?;
        let proof = response.proof().or(Err(Error::NoProofInResult))?;
        let metadata = response.metadata().or(Err(Error::EmptyResponseMetadata))?;
        require_request_version_served(metadata, 1, |queries| &queries.keys)?;
        let page = query
            .verify(proof, metadata, network, platform_version, provider)?
            .map(IdentityKeysPage::from_all_keys_answer);
        Ok((page, metadata.clone(), proof.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_identity_keys_request::GetIdentityKeysRequestV1;
    use dapi_grpc::platform::v0::get_identity_request::{
        GetIdentityRequestV0, GetIdentityRequestV1,
    };
    use dapi_grpc::platform::v0::{AllKeys as AllKeysRequest, KeyPurpose, SpecificKeys};
    use dpp::identifier::Identifier;
    use dpp::identity::{Purpose, SecurityLevel};
    use drive::drive::identity::key::selection::{
        ContractBoundKeyKind, IdentityKeyKind, SelectedIdentityKeys,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn selected(selected: SelectedKeys) -> Option<RequestedKeySelection> {
        Some(RequestedKeySelection {
            selection: Some(Selection::SelectedKeys(selected)),
        })
    }

    fn identity_request(keys: Option<RequestedKeySelection>) -> GetIdentityRequest {
        GetIdentityRequestV1 {
            id: vec![7; 32],
            prove: true,
            keys,
        }
        .into()
    }

    fn answer(next_start_after: Option<u32>) -> IdentityWithKeys {
        IdentityWithKeys {
            id: Identifier::new([7; 32]),
            balance: Some(10),
            revision: 3,
            public_keys: BTreeMap::new(),
            next_start_after,
        }
    }

    #[test]
    fn should_read_a_request_without_a_selection_as_the_first_page_of_all_keys() {
        let platform_version = PlatformVersion::latest();
        let query =
            IdentityWithKeysQuery::from_identity_request(&identity_request(None), platform_version)
                .expect("expected the request to be read")
                .expect("expected a query");
        assert_eq!(query.selection, IdentityKeySelection::first_page());
        assert_eq!(query.lookup, IdentityLookup::Id([7; 32]));
        assert!(query.with_balance);
    }

    #[test]
    fn should_read_no_query_from_a_request_answered_with_the_whole_identity() {
        let request: GetIdentityRequest = GetIdentityRequestV0 {
            id: vec![7; 32],
            prove: true,
        }
        .into();
        assert_eq!(
            IdentityWithKeysQuery::from_identity_request(&request, PlatformVersion::latest())
                .expect("expected the request to be read"),
            None
        );
    }

    #[test]
    fn should_read_the_keys_a_request_names_once_each() {
        let platform_version = PlatformVersion::latest();
        let request = identity_request(selected(SelectedKeys {
            key_ids: vec![4, 4, 9],
            last_of_kinds: vec![
                LastKeyOfKind {
                    purpose: KeyPurpose::Authentication as i32,
                    security_level: Some(0),
                },
                LastKeyOfKind {
                    purpose: KeyPurpose::Transfer as i32,
                    security_level: None,
                },
            ],
            current_contract_bound: vec![CurrentContractBoundKey {
                contract_id: vec![1; 32],
                document_type_name: Some("contactRequest".to_string()),
                purpose: KeyPurpose::Encryption as i32,
            }],
        }));
        let query = IdentityWithKeysQuery::from_identity_request(&request, platform_version)
            .expect("expected the request to be read")
            .expect("expected a query");
        assert_eq!(
            query.selection,
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                key_ids: BTreeSet::from([4, 9]),
                last_of_kinds: BTreeSet::from([
                    IdentityKeyKind::Authentication(SecurityLevel::MASTER),
                    IdentityKeyKind::Transfer,
                ]),
                current_contract_bound: BTreeSet::from([ContractBoundKeyKind {
                    contract_id: [1; 32],
                    document_type_name: Some("contactRequest".to_string()),
                    purpose: Purpose::ENCRYPTION,
                }]),
            })
        );
    }

    #[test]
    fn should_refuse_a_selection_the_node_refuses() {
        let platform_version = PlatformVersion::latest();
        let refused = |keys: SelectedKeys| {
            IdentityWithKeysQuery::from_identity_request(
                &identity_request(selected(keys)),
                platform_version,
            )
            .expect_err("expected the request to be refused")
        };
        let kinds = |last_of_kinds| SelectedKeys {
            key_ids: vec![],
            last_of_kinds,
            current_contract_bound: vec![],
        };
        for error in [
            refused(SelectedKeys {
                key_ids: (0..=100).collect(),
                last_of_kinds: vec![],
                current_contract_bound: vec![],
            }),
            refused(kinds(vec![LastKeyOfKind {
                purpose: KeyPurpose::Authentication as i32,
                security_level: None,
            }])),
            refused(kinds(vec![LastKeyOfKind {
                purpose: KeyPurpose::Voting as i32,
                security_level: Some(1),
            }])),
            refused(kinds(vec![LastKeyOfKind {
                purpose: KeyPurpose::Decryption as i32,
                security_level: None,
            }])),
            refused(SelectedKeys {
                key_ids: vec![],
                last_of_kinds: vec![],
                current_contract_bound: vec![CurrentContractBoundKey {
                    contract_id: vec![1; 31],
                    document_type_name: None,
                    purpose: KeyPurpose::Encryption as i32,
                }],
            }),
        ] {
            assert!(matches!(error, Error::RequestError { .. }), "{error:?}");
        }
    }

    #[test]
    fn should_read_a_page_that_is_not_full_as_the_whole_identity_and_no_other_answer() {
        let platform_version = PlatformVersion::latest();
        let first_page =
            IdentityWithKeysQuery::from_identity_request(&identity_request(None), platform_version)
                .expect("expected the request to be read")
                .expect("expected a query");
        let whole = first_page
            .whole_identity(answer(None))
            .expect("expected a whole identity");
        assert_eq!(
            whole,
            Identity::from(IdentityV0 {
                id: Identifier::new([7; 32]),
                public_keys: BTreeMap::new(),
                balance: 10,
                revision: 3,
            })
        );

        // A full page may be followed by more keys.
        let page = first_page
            .whole_identity(answer(Some(99)))
            .expect_err("a full page is not a whole identity");
        assert!(
            matches!(page, Error::UnusableVerifiedResult { .. }),
            "{page:?}"
        );

        // Keys named one by one are not every key, however few the identity holds.
        let named = IdentityWithKeysQuery::from_identity_request(
            &identity_request(selected(SelectedKeys {
                key_ids: vec![0],
                last_of_kinds: vec![],
                current_contract_bound: vec![],
            })),
            platform_version,
        )
        .expect("expected the request to be read")
        .expect("expected a query");
        let part = named
            .whole_identity(answer(None))
            .expect_err("selected keys are not a whole identity");
        assert!(
            matches!(part, Error::UnusableVerifiedResult { .. }),
            "{part:?}"
        );
    }

    #[test]
    fn should_read_a_page_of_all_keys_from_a_keys_request_and_nothing_else() {
        let keys_request = |request, limit, start_after_key_id| -> GetIdentityKeysRequest {
            GetIdentityKeysRequestV1 {
                identity_id: vec![7; 32],
                request_type: Some(KeyRequestType {
                    request: Some(request),
                }),
                limit,
                offset: None,
                prove: true,
                start_after_key_id,
            }
            .into()
        };
        let page = IdentityWithKeysQuery::from_keys_request(&keys_request(
            KeyRequest::AllKeys(AllKeysRequest {}),
            None,
            Some(99),
        ))
        .expect("expected the request to be read")
        .expect("expected a query");
        assert_eq!(
            page.selection,
            IdentityKeySelection::AllKeys {
                start_after: Some(99)
            }
        );
        assert!(!page.with_balance);

        let specific = KeyRequest::SpecificKeys(SpecificKeys { key_ids: vec![1] });
        assert_eq!(
            IdentityWithKeysQuery::from_keys_request(&keys_request(specific.clone(), None, None))
                .expect("expected the request to be read"),
            None
        );
        IdentityWithKeysQuery::from_keys_request(&keys_request(specific, None, Some(0)))
            .expect_err("only a request for all keys has a cursor");
        IdentityWithKeysQuery::from_keys_request(&keys_request(
            KeyRequest::AllKeys(AllKeysRequest {}),
            Some(10),
            None,
        ))
        .expect_err("a page of all keys has the protocol's size");
    }

    #[test]
    fn should_read_back_the_selection_a_request_was_written_from() {
        let platform_version = PlatformVersion::latest();
        let selections = [
            IdentityKeySelection::first_page(),
            IdentityKeySelection::Selected(SelectedIdentityKeys::default()),
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                key_ids: BTreeSet::from([0, 300]),
                last_of_kinds: IdentityKeyKind::every().into_iter().collect(),
                current_contract_bound: BTreeSet::from([
                    ContractBoundKeyKind {
                        contract_id: [9; 32],
                        document_type_name: None,
                        purpose: Purpose::DECRYPTION,
                    },
                    ContractBoundKeyKind {
                        contract_id: [9; 32],
                        document_type_name: Some("contactRequest".to_string()),
                        purpose: Purpose::ENCRYPTION,
                    },
                ]),
            }),
        ];
        for selection in selections {
            let written = key_selection_to_request(&selection).expect("expected a wire form");
            assert_eq!(
                key_selection_from_request(Some(&written), platform_version)
                    .expect("expected the request to be read"),
                selection
            );
        }
        key_selection_to_request(&IdentityKeySelection::AllKeys {
            start_after: Some(4),
        })
        .expect_err("a page after a key is read with the keys request");
    }

    #[test]
    fn should_count_a_key_named_twice_twice_as_the_node_does() {
        let platform_version = PlatformVersion::latest();
        let error = IdentityWithKeysQuery::from_identity_request(
            &identity_request(selected(SelectedKeys {
                key_ids: vec![7; 101],
                last_of_kinds: vec![],
                current_contract_bound: vec![],
            })),
            platform_version,
        )
        .expect_err("a list of 101 entries is refused, whatever it names");
        assert!(matches!(error, Error::RequestError { .. }), "{error:?}");

        let query = IdentityWithKeysQuery::from_identity_request(
            &identity_request(selected(SelectedKeys {
                key_ids: vec![7; 100],
                last_of_kinds: vec![],
                current_contract_bound: vec![],
            })),
            platform_version,
        )
        .expect("expected a list of 100 entries to be read")
        .expect("expected a query");
        assert_eq!(
            query.selection,
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                key_ids: BTreeSet::from([7]),
                ..Default::default()
            })
        );
    }

    #[test]
    fn should_refuse_before_sending_a_request_no_answer_can_be_read_from() {
        let platform_version = PlatformVersion::latest();
        let whole: GetIdentityRequest = GetIdentityRequestV0 {
            id: vec![7; 32],
            prove: true,
        }
        .into();
        let error = <IdentityWithKeys as FromProof<GetIdentityRequest>>::check_request(
            &whole,
            platform_version,
        )
        .expect_err("a request answered with the whole identity is not sent for its keys");
        assert!(matches!(error, Error::RequestError { .. }), "{error:?}");
        <IdentityWithKeys as FromProof<GetIdentityRequest>>::check_request(
            &identity_request(None),
            platform_version,
        )
        .expect("expected a request that selects keys to be sent");

        let all_keys_v0: GetIdentityKeysRequest =
            dapi_grpc::platform::v0::get_identity_keys_request::GetIdentityKeysRequestV0 {
                identity_id: vec![7; 32],
                request_type: Some(KeyRequestType {
                    request: Some(KeyRequest::AllKeys(AllKeysRequest {})),
                }),
                limit: None,
                offset: None,
                prove: true,
            }
            .into();
        let error = IdentityKeysPage::check_request(&all_keys_v0, platform_version)
            .expect_err("a V0 request for all keys is not answered with a page");
        assert!(matches!(error, Error::RequestError { .. }), "{error:?}");
    }

    #[test]
    fn should_refuse_an_answer_in_another_version_than_its_request() {
        use dapi_grpc::platform::v0::get_identity_keys_response::{
            GetIdentityKeysResponseV0, GetIdentityKeysResponseV1,
        };
        use dapi_grpc::platform::v0::get_identity_response::{
            GetIdentityResponseV0, GetIdentityResponseV1,
        };
        let whole: GetIdentityRequest = GetIdentityRequestV0 {
            id: vec![7; 32],
            prove: true,
        }
        .into();
        let selecting = identity_request(None);
        let v0: GetIdentityResponse = GetIdentityResponseV0::default().into();
        let v1: GetIdentityResponse = GetIdentityResponseV1::default().into();
        identity_response_matches_request(&whole, &v0).expect("V0 answers V0");
        identity_response_matches_request(&selecting, &v1).expect("V1 answers V1");
        identity_response_matches_request(&whole, &v1).expect_err("V1 does not answer V0");
        identity_response_matches_request(&selecting, &v0).expect_err("V0 does not answer V1");

        // A node below protocol version 16 answers keys requests in V0 only, so a V1 request
        // for specific keys cannot be verified from what such a node proves.
        let specific_v1: GetIdentityKeysRequest = GetIdentityKeysRequestV1 {
            identity_id: vec![7; 32],
            request_type: Some(KeyRequestType {
                request: Some(KeyRequest::SpecificKeys(SpecificKeys { key_ids: vec![1] })),
            }),
            limit: None,
            offset: None,
            prove: true,
            start_after_key_id: None,
        }
        .into();
        let keys_v0: GetIdentityKeysResponse = GetIdentityKeysResponseV0::default().into();
        let keys_v1: GetIdentityKeysResponse = GetIdentityKeysResponseV1::default().into();
        keys_response_matches_request(&specific_v1, &keys_v1).expect("V1 answers V1");
        keys_response_matches_request(&specific_v1, &keys_v0).expect_err("V0 does not answer V1");
    }

    #[test]
    fn should_refuse_an_answer_signed_at_a_protocol_version_that_does_not_serve_the_request() {
        let signed_at = |protocol_version| ResponseMetadata {
            protocol_version,
            ..Default::default()
        };
        for (protocol_version, served) in [(14, false), (15, false), (16, true)] {
            let result =
                require_request_version_served(&signed_at(protocol_version), 1, |queries| {
                    &queries.keys
                });
            assert_eq!(
                result.is_ok(),
                served,
                "protocol version {protocol_version}"
            );
            let result =
                require_request_version_served(&signed_at(protocol_version), 2, |queries| {
                    &queries.identity_by_non_unique_public_key_hash
                });
            assert_eq!(
                result.is_ok(),
                served,
                "protocol version {protocol_version}"
            );
        }
        // The request versions every node serves are served at every version.
        require_request_version_served(&signed_at(14), 0, |queries| &queries.keys)
            .expect("V0 is served at protocol version 14");
    }

    #[test]
    fn should_refuse_before_sending_a_request_that_asks_for_no_proof() {
        let platform_version = PlatformVersion::latest();
        let unproved: GetIdentityRequest = GetIdentityRequestV1 {
            id: vec![7; 32],
            prove: false,
            keys: None,
        }
        .into();
        let error = <IdentityWithKeys as FromProof<GetIdentityRequest>>::check_request(
            &unproved,
            platform_version,
        )
        .expect_err("selected keys are read from a proof only");
        assert!(matches!(error, Error::RequestError { .. }), "{error:?}");

        let page = |prove| -> GetIdentityKeysRequest {
            GetIdentityKeysRequestV1 {
                identity_id: vec![7; 32],
                request_type: Some(KeyRequestType {
                    request: Some(KeyRequest::AllKeys(AllKeysRequest {})),
                }),
                limit: None,
                offset: None,
                prove,
                start_after_key_id: None,
            }
            .into()
        };
        let error = IdentityKeysPage::check_request(&page(false), platform_version)
            .expect_err("a page of keys is read from a proof only");
        assert!(matches!(error, Error::RequestError { .. }), "{error:?}");
        IdentityKeysPage::check_request(&page(true), platform_version)
            .expect("expected a proved request for a page to be sent");
    }
}
