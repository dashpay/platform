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
use dpp::identity::{Purpose, SecurityLevel};
use dpp::serialization::PlatformSerializable;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::selection::{
    ContractBoundKeyKind, IdentityKeyKind, IdentityKeySelection, IdentityLookup, IdentityWithKeys,
    SelectedIdentityKeys,
};
use drive::error::query::QuerySyntaxError;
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
/// page of all keys.
///
/// The number of entries is checked as they are on the wire, before anything is built from
/// them, so a request cannot make the node sort out a list longer than an answer can hold.
pub(super) fn key_selection_from_request(
    keys: Option<RequestedKeySelection>,
    platform_version: &PlatformVersion,
) -> Result<IdentityKeySelection, QueryError> {
    let Some(Selection::SelectedKeys(selected)) = keys.and_then(|keys| keys.selection) else {
        return Ok(IdentityKeySelection::first_page());
    };
    let max = platform_version.drive_abci.query.max_returned_elements as usize;
    let named = selected.key_ids.len()
        + selected.last_of_kinds.len()
        + selected.current_contract_bound.len();
    if named > max {
        return Err(QueryError::Query(QuerySyntaxError::InvalidLimit(format!(
            "a key selection names {named} keys, more than the {max} one response holds"
        ))));
    }
    let purpose = |purpose: i32| {
        Purpose::try_from(purpose).map_err(|_| {
            QueryError::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                "purpose {purpose} not recognized"
            )))
        })
    };
    let last_of_kinds = selected
        .last_of_kinds
        .into_iter()
        .map(|kind| {
            let security_level = kind
                .security_level
                .map(|security_level| {
                    u8::try_from(security_level)
                        .ok()
                        .and_then(|security_level| SecurityLevel::try_from(security_level).ok())
                        .ok_or_else(|| {
                            QueryError::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                                "security level {security_level} not recognized"
                            )))
                        })
                })
                .transpose()?;
            IdentityKeyKind::try_from_purpose_and_security_level(
                purpose(kind.purpose)?,
                security_level,
            )
            .map_err(selection_error)
        })
        .collect::<Result<_, QueryError>>()?;
    let current_contract_bound = selected
        .current_contract_bound
        .into_iter()
        .map(|bound| {
            Ok(ContractBoundKeyKind {
                contract_id: bound.contract_id.try_into().map_err(|_| {
                    QueryError::InvalidArgument(
                        "contract_id must be a valid identifier (32 bytes long)".to_string(),
                    )
                })?,
                document_type_name: bound.document_type_name,
                purpose: purpose(bound.purpose)?,
            })
        })
        .collect::<Result<_, QueryError>>()?;
    let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: selected.key_ids.into_iter().collect(),
        last_of_kinds,
        current_contract_bound,
    });
    selection
        .validate(platform_version)
        .map_err(selection_error)?;
    Ok(selection)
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
                self.response_proof_v0(platform_state, proof, GroveDBToUse::Current)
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
