use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::DocumentPermissionResolver;
use dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionNotPermittedError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::document_type::permissions::{
    AuthorizationDecision, AuthorizationRequest, DocumentPermissions, PriceEffect,
};
use dpp::platform_value::Identifier;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;

/// Judges one action on the document `document_id` of the type `document_type_name` by the
/// type's `permissions`, as `request` describes it, reading state through `resolver`, which
/// bills each read. `bar` is the bar (a ban or a live suspension) contract moderation let the
/// action through under, if any.
///
/// Returns what a permitted replace does to the document's price (`NotListed` for every other
/// action), or the refusal: `DocumentActionNotPermittedError`, or the bar itself for a barred
/// actor acting on a document it does not own. From protocol version 16 a lookup no index
/// can serve finds no document, so the actor does not hold a role that requires it.
/// Other Drive errors and requests that do not describe their action return an `Err`.
pub(crate) fn judge_document_action(
    permissions: &DocumentPermissions,
    document_id: Identifier,
    document_type_name: &str,
    request: &AuthorizationRequest<'_>,
    bar: Option<&ConsensusError>,
    resolver: &mut DocumentPermissionResolver<'_>,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PriceEffect>, Error> {
    let request = AuthorizationRequest {
        barred: bar.is_some(),
        ..*request
    };
    Ok(
        match permissions.authorize(&request, resolver, platform_version)? {
            AuthorizationDecision::Permitted { price, .. }
            | AuthorizationDecision::ModeratorFieldsOnly { price } => {
                ConsensusValidationResult::new_with_data(price)
            }
            AuthorizationDecision::Refused(reason) => ConsensusValidationResult::new_with_error(
                DocumentActionNotPermittedError::new(
                    document_id,
                    document_type_name.to_string(),
                    request.action.wire_name().to_string(),
                    request.actor_id,
                    reason,
                )
                .into(),
            ),
            AuthorizationDecision::Barred => {
                let bar = bar.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a permission decision refuses with a bar only when the action carries one",
                )))?;
                ConsensusValidationResult::new_with_error(bar.clone())
            }
        },
    )
}
