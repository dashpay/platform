//! Generation 0 of a document type's definition: one field per keyword a document type may
//! declare, each of the type its value takes.
//!
//! The modules below hold the parts of the grammar: [`property`] a property and what its values
//! may be, [`index`] an index, [`reference`] what a value, an owner or a creator refers to,
//! [`rule`] the rule language, and [`abilities`] the keywords that are objects of their own.
//! [`keywords`] says how each group of keywords is written, as JSON and as bytes.
//!
//! This module is frozen once a released protocol version carries it: a keyword added, or one
//! whose value changes shape, is a new generation.

pub mod abilities;
pub mod index;
mod keywords;
pub mod nested;
pub mod property;
pub mod reference;
pub mod rule;
mod shapes;
pub mod support;

use abilities::{
    ActionFees, CanBeDeleted, Immutable, ModeratorAbilities, PrivateDocument, TokenCosts,
};
use index::Index;
use keywords::keywords;
use property::Property;
use reference::Reference;
use rule::Rule;
use support::{Never, ObjectType, OrderedMap};

keywords! {
    /// A document type, as its author declares it.
    pub struct DocumentTypeDefinitionV0 {
        always {
            /// A document is an object.
            "type" => value_type: ObjectType,
            /// The type's properties.
            "properties" => properties: OrderedMap<Property>,
            /// A document holds no property its type does not declare.
            "additionalProperties" => additional_properties: Never,
        }
        /// The properties a document must hold, system ones such as `$createdAt` included.
        "required" => required: Vec<String>,
        /// The type's indexes.
        "indices" => indices: Vec<Index>,
        /// Whether a document can be replaced.
        "documentsMutable" => documents_mutable: bool,
        /// Whether a document can be deleted, and how.
        "canBeDeleted" => can_be_deleted: CanBeDeleted,
        /// Whether every revision of a document is kept.
        "documentsKeepHistory" => documents_keep_history: bool,
        /// Whether a document can be transferred: 0, never; 1, always.
        "transferable" => transferable: u8,
        /// How a document is traded: 0, not at all; 1, by direct purchase.
        "tradeMode" => trade_mode: u8,
        /// Who may create a document: 0, anyone; 1, only the contract owner; 2, nobody.
        "creationRestrictionMode" => creation_restriction_mode: u8,
        /// The weakest security level a key may have to sign a write of the type: 1,
        /// critical; 2, high; 3, medium. A master key signs none.
        "signatureSecurityLevelRequirement" => signature_security_level_requirement: u8,
        /// What the type is for.
        "description" => description: String,
        /// The properties not stored with the document.
        "transient" => transient: Vec<String>,
        /// The encryption keys an identity keeps for the type: 0, one; 1, several; 2,
        /// several, of which the latest is the one referred to.
        "requiresIdentityEncryptionBoundedKey" => requires_identity_encryption_bounded_key: u8,
        /// The decryption keys an identity keeps for the type, as above.
        "requiresIdentityDecryptionBoundedKey" => requires_identity_decryption_bounded_key: u8,
        /// The tokens the type's actions cost.
        "tokenCost" => token_cost: TokenCosts,
        /// Whether the type's documents are counted.
        "documentsCountable" => documents_countable: bool,
        /// Whether they are counted over a range of ids.
        "rangeCountable" => range_countable: bool,
        /// The property summed over the type's documents.
        "documentsSummable" => documents_summable: String,
        /// Whether it is summed over a range of ids.
        "rangeSummable" => range_summable: bool,
        /// The property averaged over the type's documents.
        "documentsAverageable" => documents_averageable: String,
        /// Whether it is averaged over a range of ids.
        "rangeAverageable" => range_averageable: bool,
        /// Whether transfers of a document are kept as history.
        "keepsTransferHistory" => keeps_transfer_history: bool,
        /// Whether purchases of a document are kept as history.
        "keepsPurchaseHistory" => keeps_purchase_history: bool,
        /// Whether price changes of a document are kept as history.
        "keepsPricingHistory" => keeps_pricing_history: bool,
        /// Whether a deleted document's revisions can be erased.
        "canBeErased" => can_be_erased: bool,
        /// The properties that never change, or not while a condition holds.
        "immutable" => immutable: Vec<Immutable>,
        /// The rules a write of a document must meet, by name.
        "propertyConstraints" => property_constraints: OrderedMap<Rule>,
        /// The rules the stored document must meet for its owner to delete it, by name.
        "deleteConstraints" => delete_constraints: OrderedMap<Rule>,
        /// The condition under which a document counts as retracted.
        "retractedWhen" => retracted_when: Rule,
        /// What a document's owner must be.
        "ownerRefersTo" => owner_refers_to: Reference,
        /// What a document's creator must be.
        "creatorRefersTo" => creator_refers_to: Reference,
        /// What the contract's moderators may do to the type's documents.
        "moderatorAbilities" => moderator_abilities: ModeratorAbilities,
        /// What the type's actions cost beyond the network's fees.
        "actionFees" => action_fees: ActionFees,
        /// How many seconds a document lives.
        "ttl" => ttl: u32,
        /// Whether the type stores only its indexes.
        "indexOnly" => index_only: bool,
        /// The properties an index-only type stores at the end of its indexes.
        "entryPayload" => entry_payload: Vec<String>,
        /// The type's documents are stored encrypted.
        "private" => private: PrivateDocument,
        /// The fewest properties a document may hold.
        "minProperties" => min_properties: u64,
        /// The most properties a document may hold.
        "maxProperties" => max_properties: u64,
        /// The properties a document must hold when it holds another.
        "dependentRequired" => dependent_required: OrderedMap<Vec<String>>,
        /// A note of the author's.
        "$comment" => comment: String,
    }
}

#[cfg(test)]
mod tests;
