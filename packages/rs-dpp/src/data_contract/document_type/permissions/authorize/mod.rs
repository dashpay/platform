//! The permission decision (`DocumentPermissions::authorize`): whether a document type's
//! `permissions` permit one document action by one identity, in one exact order, since the
//! roles it reads and the totals its conditions read fix the fee.
//!
//! 1. An actor contract moderation let through under a bar goes on only for its own document.
//! 2. A create or a replace is judged by what it writes ([`ChangeSet`]). A replace by an owner
//!    changing only the properties its moderation admitted is moderation's write, unjudged.
//! 3. The candidates are the rules, in name order, granting the action and, for a create or a
//!    replace, covering every property it writes; without one the action is refused before
//!    any read. Two rules never combine.
//! 4. A first pass over the candidates naming a subject that needs no read (`$contractOwner`,
//!    `$owner`, `$creator`, `$authenticated`) permits by the first whose subject names the actor
//!    and whose `when` holds.
//! 5. A second pass over the candidates naming a role resolves each role, once per decision,
//!    and permits by the first whose role the actor holds and whose `when` holds.
//! 6. Otherwise the action is refused.
//!
//! A `when` is judged with `holds` on complete inputs: one reading a value it is not given, or
//! faulting (an overflow, a division by zero), does not match. A replace of a listed document
//! keeps its price unless an `update_price` decision on the stored document, with the same
//! actor and the totals before the replace, permits.
//!
//! [`DocumentPermissions::refusal_before_reads`] is the read-free part, run where the action is
//! built: it refuses only what no candidate could permit whatever every role and `when` said,
//! and leaves an owner's moderator-only change to moderation as step 2 does.

mod change_set;
mod request;
#[cfg(test)]
mod tests;
mod v0;

pub use change_set::ChangeSet;
pub use request::{
    AuthorizationDecision, AuthorizationRequest, PriceEffect, SubjectResolver, TotalsMoment,
};

use crate::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use crate::data_contract::document_type::permissions::{DocumentPermissions, PermissionRule};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DocumentPermissions {
    /// Whether the rules permit the action `request` describes, reading roles and totals
    /// through `resolver` ([`SubjectResolver`]).
    ///
    /// # Parameters
    /// - `request`: the action, its actor and what it writes and reads.
    /// - `resolver`: the reads of state the decision makes, billed by the caller.
    /// - `platform_version`: selects the generation (`authorize_document_action`).
    ///
    /// # Returns
    /// The decision, or the resolver's error, or an internal error for a version that has no
    /// generation of it or for a request that does not describe its action (a create or a
    /// replace without what it writes, a replace without the document it replaces, a
    /// moderator-only change by an identity other than the owner).
    pub fn authorize<R>(
        &self,
        request: &AuthorizationRequest<'_>,
        resolver: &mut R,
        platform_version: &PlatformVersion,
    ) -> Result<AuthorizationDecision, R::Error>
    where
        R: SubjectResolver,
        R::Error: From<ProtocolError>,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .authorize_document_action
        {
            Some(0) => self.authorize_v0(request, resolver, platform_version),
            None => Err(ProtocolError::UnknownVersionError(
                "DocumentPermissions::authorize is not active at a protocol version without document \
                 permissions"
                    .to_string(),
            ).into()),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentPermissions::authorize".to_string(),
                known_versions: vec![0],
                received: version,
            }
            .into()),
        }
    }

    /// The refusal of the action `request` describes that needs no read: no rule granting it
    /// covers what it writes, or every rule that does names only subjects read without state
    /// and none of them names the actor. `None` when a rule could permit it, every role held
    /// and every `when` holding. `owner_known` is whether `request.owner_id` and
    /// `request.creator_id` are the document's: a delete or an erase built without its
    /// stored document does not know them, and then `$owner` and `$creator` may name anyone.
    /// The bar is not judged here.
    ///
    /// # Parameters
    /// - `request`: the action and its actor; `data`, `system`, `acted_on` and `stored` are
    ///   not read.
    /// - `owner_known`: whether the document's owner and creator are known.
    /// - `platform_version`: selects the generation (`authorize_document_action`).
    ///
    /// # Returns
    /// The refusal, if one is certain without reads, or an internal error for a version that
    /// has no generation of it or for a request that does not describe its action (a create
    /// or a replace without what it writes, a moderator-only change by an identity other than
    /// the owner, where the owner is known).
    pub fn refusal_before_reads(
        &self,
        request: &AuthorizationRequest<'_>,
        owner_known: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Option<DocumentActionRefusal>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .authorize_document_action
        {
            Some(0) => self.refusal_before_reads_v0(request, owner_known),
            None => Err(ProtocolError::UnknownVersionError(
                "DocumentPermissions::refusal_before_reads is not active at a protocol version without document \
                 permissions"
                    .to_string(),
            )),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentPermissions::refusal_before_reads".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// The rules, in name order, whose roles and `when` the decision on the action `request`
    /// describes may read: those granting it, covering what it writes and naming a role or a
    /// subject that, read without state, may name the actor. None when no rule could permit
    /// it, and none for an owner's moderator-only change, which no rule judges. What check tx
    /// reserves the reads of a decision for. Of a replace, the second decision on the listing
    /// of the document it replaces is another request, for an `update_price`.
    ///
    /// # Parameters
    /// As for [`Self::refusal_before_reads`], whose selection this is.
    ///
    /// # Returns
    /// The rules, or an internal error as [`Self::refusal_before_reads`] gives one.
    pub fn rules_that_may_decide(
        &self,
        request: &AuthorizationRequest<'_>,
        owner_known: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(&String, &PermissionRule)>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .authorize_document_action
        {
            Some(0) => self.rules_that_may_decide_v0(request, owner_known),
            None => Err(ProtocolError::UnknownVersionError(
                "DocumentPermissions::rules_that_may_decide is not active at a protocol version without \
                 document permissions"
                    .to_string(),
            )),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentPermissions::rules_that_may_decide".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
