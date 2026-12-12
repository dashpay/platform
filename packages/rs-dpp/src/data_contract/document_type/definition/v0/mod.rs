//! The grammar of a document type's definition, in generation 0 of its layout: one field per
//! keyword a document type may declare, each of the type its value takes.
//!
//! The modules below hold the parts of the grammar: [`property`] a property and what its values
//! may be, [`index`] an index, [`mod@reference`] what a value, an owner or a creator refers to,
//! [`rule`] the rule language, [`abilities`] the keywords that are objects of their own, and
//! [`permissions`] the rules granting a type's actions.
//! Four macros declare them, each giving a type its JSON form and its bytes from one
//! declaration: `keywords!` an object of keywords, and `names!`, `codes!` and `shapes!` (in
//! `shapes`) a value that is one of a few names, of a few codes, or of several shapes.
//!
//! Each declaration is its encoding: the order of a group's keywords, and of a type's names,
//! codes or variants. Once a protocol version that carries definitions has shipped (released as
//! stable, or activated on testnet or mainnet, whichever comes first), a declaration only grows
//! at its end, and what it already holds is never moved, removed or given a value of
//! another type: a keyword added later is appended and says the protocol version it is available
//! from (see "How the grammar grows" in the documentation of
//! [`definition`](crate::data_contract::document_type::definition)). `layout` pins the order of
//! every one of them.

pub mod abilities;
pub mod index;
mod keywords;
pub mod nested;
pub mod permissions;
pub mod property;
pub mod reference;
pub mod rule;
mod shapes;
pub mod support;
// The shape a definition is written in, which the depth walk of a definition reads: a
// reader of a contract stored as definitions runs that walk before it builds the contract
#[cfg(any(feature = "validation", feature = "json-conversion"))]
pub(crate) mod written;

use abilities::{
    ActionFees, CanBeDeleted, Immutable, ModeratorAbilities, PrivateDocument, TokenCosts,
};
use index::Index;
use keywords::keywords;
use permissions::PermissionRule;
use property::Property;
use reference::Reference;
use rule::Rule;
use shapes::codes;
use support::{Never, ObjectType, OrderedMap};

codes! {
    /// `transferable`, as [`Transferable`](crate::document::transfer::Transferable) numbers it.
    pub enum Transferable {
        /// Never.
        0 => Never,
        /// Always.
        1 => Always,
    }
}

codes! {
    /// `tradeMode`, as [`TradeMode`](crate::nft::TradeMode) numbers it.
    pub enum TradeMode {
        /// Not traded.
        0 => None,
        /// By direct purchase.
        1 => DirectPurchase,
    }
}

codes! {
    /// `creationRestrictionMode`, as
    /// [`CreationRestrictionMode`](crate::data_contract::document_type::restricted_creation::CreationRestrictionMode)
    /// numbers it.
    pub enum CreationRestriction {
        /// Anyone creates a document.
        0 => NoRestrictions,
        /// Only the contract owner does.
        1 => OwnerOnly,
        /// Nobody does.
        2 => NoCreationAllowed,
    }
}

codes! {
    /// `signatureSecurityLevelRequirement`, as
    /// [`SecurityLevel`](crate::identity::SecurityLevel) numbers the levels a document type
    /// may name.
    pub enum SecurityLevelRequirement {
        /// Critical.
        1 => Critical,
        /// High.
        2 => High,
        /// Medium.
        3 => Medium,
    }
}

codes! {
    /// `requiresIdentityEncryptionBoundedKey` and `requiresIdentityDecryptionBoundedKey`, as
    /// [`StorageKeyRequirements`](crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements)
    /// numbers them.
    pub enum BoundedKeys {
        /// One key.
        0 => Unique,
        /// Several keys.
        1 => Multiple,
        /// Several keys, the latest the one referred to.
        2 => MultipleReferenceToLatest,
    }
}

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
        /// Whether a document can be transferred.
        "transferable" => transferable: Transferable,
        /// How a document is traded.
        "tradeMode" => trade_mode: TradeMode,
        /// Who may create a document.
        "creationRestrictionMode" => creation_restriction_mode: CreationRestriction,
        /// The weakest security level a key may have to sign a write of the type. A master key
        /// signs none.
        "signatureSecurityLevelRequirement" =>
            signature_security_level_requirement: SecurityLevelRequirement,
        /// What the type is for.
        "description" => description: String,
        /// The properties not stored with the document.
        "transient" => transient: Vec<String>,
        /// The encryption keys an identity keeps for the type.
        "requiresIdentityEncryptionBoundedKey" =>
            requires_identity_encryption_bounded_key: BoundedKeys,
        /// The decryption keys an identity keeps for the type.
        "requiresIdentityDecryptionBoundedKey" =>
            requires_identity_decryption_bounded_key: BoundedKeys,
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
        /// The rules granting the type's actions, by name. A type that declares it denies
        /// every action no rule grants.
        "permissions" => permissions: OrderedMap<PermissionRule>,
    }
}

#[cfg(test)]
mod layout;
#[cfg(test)]
mod tests;
