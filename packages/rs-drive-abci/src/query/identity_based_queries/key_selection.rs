//! What the identity requests that select keys share: reading the selection off the wire and
//! answering with the identity it selects from.

use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use dapi_grpc::platform::v0::identity_key_selection::Selection;
use dapi_grpc::platform::v0::{
    IdentityKeySelection as RequestedKeySelection, IdentityWithSelectedKeys, Proof,
};
use dpp::serialization::PlatformSerializable;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use drive::error::Error as DriveError;
use drive::util::grove_operations::GroveDBToUse;

/// A refusal Drive gives for the selection itself is the requester's mistake.
fn selection_error(error: DriveError) -> QueryError {
    match error {
        DriveError::Query(syntax_error) => QueryError::Query(syntax_error),
        error => QueryError::InvalidArgument(error.to_string()),
    }
}

/// Reads the keys a request selects. A request that names no selection asks for the first
/// page of all keys. Drive reads the entries, as it does for a client that verifies the
/// answer, so the two refuse the same requests.
pub(super) fn key_selection_from_request(
    keys: Option<RequestedKeySelection>,
    platform_version: &PlatformVersion,
) -> Result<IdentityKeySelection, QueryError> {
    let Some(Selection::SelectedKeys(selected)) = keys.and_then(|keys| keys.selection) else {
        return Ok(IdentityKeySelection::first_page());
    };
    IdentityKeySelection::selected_from_request_entries(
        selected.key_ids.into_iter(),
        selected
            .last_of_kinds
            .into_iter()
            .map(|kind| (kind.purpose, kind.security_level)),
        selected
            .current_contract_bound
            .into_iter()
            .map(|bound| (bound.contract_id, bound.document_type_name, bound.purpose)),
        platform_version,
    )
    .map_err(selection_error)
}

/// The wire form of an identity with its selected keys. The keys are in the order they are
/// stored in, which is the order a page of all keys continues in.
pub(super) fn identity_with_selected_keys_response(
    identity: IdentityWithKeys,
) -> Result<IdentityWithSelectedKeys, Error> {
    Ok(IdentityWithSelectedKeys {
        id: identity.id.to_vec(),
        balance: identity.balance.unwrap_or_default(),
        revision: identity.revision,
        keys_bytes: serialized_keys_in_storage_order(&identity)?,
        next_start_after_key_id: identity.next_start_after,
    })
}

/// The keys of an answer, serialized, in the order they are stored in.
pub(super) fn serialized_keys_in_storage_order(
    identity: &IdentityWithKeys,
) -> Result<Vec<Vec<u8>>, Error> {
    identity
        .public_keys_in_storage_order()
        .into_iter()
        .map(|key| key.serialize_to_bytes().map_err(Error::Protocol))
        .collect()
}

/// How a request that selects keys is answered.
pub(super) enum IdentityWithKeysAnswer {
    /// With one proof of the identity and its selected keys, or of the identity's absence.
    Proof(Proof),
    /// With the identity and its selected keys, or `None` when no identity answers the lookup.
    Identity(Option<IdentityWithSelectedKeys>),
}

impl<C> Platform<C> {
    /// Answers a request for an identity's balance and revision with the keys it selects.
    /// Query-only, never reached from block execution.
    pub(super) fn answer_identity_with_keys(
        &self,
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        prove: bool,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<IdentityWithKeysAnswer, Error> {
        if prove {
            let proof = self.drive.prove_identity_with_keys(
                lookup,
                selection,
                true,
                None,
                platform_version,
            )?;
            Ok(IdentityWithKeysAnswer::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            ))
        } else {
            self.drive
                .fetch_identity_with_keys(lookup, selection, true, None, platform_version)?
                .map(identity_with_selected_keys_response)
                .transpose()
                .map(IdentityWithKeysAnswer::Identity)
        }
    }
}
