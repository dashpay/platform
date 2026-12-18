//! `permissions`: the rules granting a document type's actions, each to its subjects, on which
//! fields and when.
//!
//! The grammar holds a rule to its shape. What its subjects and fields name, that an action is
//! granted once, and which conditions a rule may read are registration's
//! ([`DocumentPermissions`](crate::data_contract::document_type::permissions::DocumentPermissions)).

use super::keywords::keywords;
use super::rule::Rule;
use super::shapes::names;
use super::support::OneOrMany;

keywords! {
    /// A rule of `permissions`: whom it grants, what, on which fields, and when.
    pub struct PermissionRule {
        always {
            /// Its subjects, one or a list: `$contractOwner`, `$owner`, `$creator`,
            /// `$authenticated`, or `@` and the name of a role the contract declares in
            /// `config.roles`.
            "roles" => roles: OneOrMany<String>,
            /// What it grants.
            "actions" => actions: Vec<PermissionAction>,
        }
        /// The top-level properties a create it grants may set, or a replace it grants may
        /// change; `["*"]` for every one but those the moderators change.
        "fields" => fields: Vec<String>,
        /// The condition under which it grants: one condition of the rule language, which may
        /// also read `$actorId`, the identity that signs the transition.
        "when" => when: Rule,
    }
}

names! {
    /// An action a permission rule grants, as
    /// [`DocumentAction`](crate::data_contract::document_type::permissions::DocumentAction)
    /// orders and spells it.
    pub enum PermissionAction {
        /// Write a document that does not exist yet.
        "create" => Create,
        /// Replace a stored document.
        "replace" => Replace,
        /// Delete a stored document.
        "delete" => Delete,
        /// Begin erasing the retained revisions of a deleted document.
        "erase" => Erase,
        /// Hand a document to another owner.
        "transfer" => Transfer,
        /// Set the price a document sells at.
        "update_price" => UpdatePrice,
        /// Buy a document at its price.
        "purchase" => Purchase,
    }
}
