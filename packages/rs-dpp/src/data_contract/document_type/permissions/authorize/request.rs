use crate::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use crate::data_contract::document_type::permissions::{ChangeSet, DocumentAction, RoleTarget};
use crate::data_contract::document_type::property_constraints::{
    AggregateRead, DocumentSystemValues, PropertyConstraint,
};
use crate::document::Document;
use platform_value::{Identifier, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What a permission decision judges: one document action by one identity.
#[derive(Debug, Clone, Copy)]
pub struct AuthorizationRequest<'a> {
    /// The action.
    pub action: DocumentAction,
    /// The identity that signs the transition, `$actorId`.
    pub actor_id: Identifier,
    /// The document's owner, `$owner`: the stored owner, or on a create the writer.
    pub owner_id: Identifier,
    /// The document's creator, `$creator`; `None` on a type recording no creator, whose
    /// creator is its owner.
    pub creator_id: Option<Identifier>,
    /// The contract's owner, `$contractOwner`.
    pub contract_owner_id: Identifier,
    /// What a create sets or a replace changes; `None` for every other action, which
    /// changes no property.
    pub change_set: Option<&'a ChangeSet>,
    /// The properties the type keeps for its moderators (`moderatorAbilities.changeFields`),
    /// which `["*"]` leaves out and no rule names.
    pub moderator_fields: &'a BTreeSet<String>,
    /// The properties of the document a role reads: the written ones on a create, the stored
    /// ones otherwise.
    pub acted_on: &'a BTreeMap<String, Value>,
    /// The data a rule's `when` is judged against: the document's properties as the action
    /// reads them, with the stored version's under `$old` where the action has one.
    pub data: &'a Value,
    /// The system values a `when` is judged against, the actor among them; the totals it
    /// reads are added per rule from the resolver.
    pub system: &'a DocumentSystemValues,
    /// The stored document a replace replaces, whose listing a second decision judges; `None`
    /// for every other action.
    pub stored: Option<&'a Document>,
    /// Whether contract moderation let the actor through under a bar (a ban or a suspension):
    /// the action then goes on only for the document's owner.
    pub barred: bool,
}

/// When the totals a `when` reads are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TotalsMoment {
    /// As they will be once the action is done: after a create or a replace, once a deleted
    /// or erased document is gone, once a document changes hands or price.
    AfterTheAction,
    /// As they are before a replace, for the second decision on its listing.
    BeforeTheReplace,
}

/// What a permission decision reads from state: who holds a role, and the totals a `when`
/// reads. The caller bills and remembers each read; a decision asks at most once per role, and
/// once per `when` and moment. It also tells the caller the list elements each `when` it
/// judges may look through, which the caller bills.
pub trait SubjectResolver {
    /// What a read that fails returns: a failure of the node, never a refusal.
    type Error;

    /// Whether `actor_id` holds the role `role_name`, declared as `role`, for the document
    /// whose properties are `acted_on` and whose owner is `owner_id`.
    fn holds_role(
        &mut self,
        role_name: &str,
        role: &RoleTarget,
        acted_on: &BTreeMap<String, Value>,
        actor_id: Identifier,
        owner_id: Identifier,
    ) -> Result<bool, Self::Error>;

    /// The totals the `when` of the rule `rule_name`, `condition`, reads, as they are at
    /// `moment`.
    fn totals(
        &mut self,
        rule_name: &str,
        condition: &PropertyConstraint,
        moment: TotalsMoment,
    ) -> Result<BTreeMap<AggregateRead, i128>, Self::Error>;

    /// Told, before the `when` of a rule is judged, how many list elements its `contains`
    /// conditions may look through (`PropertyConstraint::list_elements_read`), 0 for a `when`
    /// holding none: the caller charges the decision for them. Told once for each time a
    /// `when` is judged.
    fn list_elements_read(&mut self, elements: u64) -> Result<(), Self::Error>;
}

/// What a replace of a listed document does to its price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceEffect {
    /// The document is not listed, or the action is no replace.
    NotListed,
    /// The listing stays: the stored price is written again.
    Kept,
    /// The listing ends, as an owner's replace ends it on a type without permissions.
    Dropped,
}

/// The outcome of a permission decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationDecision {
    /// A rule permits the action: the first in name order whose subject read without state
    /// names the actor and whose `when` holds, else the first whose role the actor holds and
    /// whose `when` holds.
    Permitted {
        /// The rule's name.
        rule: String,
        /// What a replace does to the document's price.
        price: PriceEffect,
    },
    /// A replace by an owner who moderates, changing only the properties its moderation
    /// admitted: contract moderation's own write, which no rule judges.
    ModeratorFieldsOnly {
        /// What the replace does to the document's price.
        price: PriceEffect,
    },
    /// No rule permits the action.
    Refused(DocumentActionRefusal),
    /// The actor acts under a bar of contract moderation and does not own the document: the
    /// bar's own refusal stands.
    Barred,
}
