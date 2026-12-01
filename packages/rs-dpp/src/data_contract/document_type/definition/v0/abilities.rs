//! The keywords of a document type that are objects of their own: what its moderators may do,
//! what its actions cost, which of its properties never change.

use super::keywords::keywords;
use super::rule::Rule;
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

/// `canBeDeleted`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum CanBeDeleted {
    /// Written as `true` or `false`: whether the owner may delete a document.
    Flag(bool),
    /// Written by name.
    Mode(DeletionMode),
}

/// A way documents are deleted other than by their owner.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub enum DeletionMode {
    /// Only by a write that consumes them (a reference with `consume`).
    OnlyWhenConsumed,
}

keywords! {
    /// `moderatorAbilities`: what the contract's moderators may do to the type's documents.
    pub struct ModeratorAbilities {
        /// Whether they may delete a document.
        "delete" => delete: bool,
        /// For how many seconds after a document is created they may delete it.
        "deleteWithin" => delete_within: u32,
        /// Whether a deletion leaves a record.
        "deleteKeepsRecord" => delete_keeps_record: bool,
        /// Whether a deletion refunds the document's owner.
        "deleteRefundsOwner" => delete_refunds_owner: bool,
        /// Who may delete a document past `deleteWithin`.
        "deleteSettled" => delete_settled: SettledDeletion,
        /// The properties a deleted document keeps.
        "deleteKeepsFields" => delete_keeps_fields: Vec<String>,
        /// The properties they may change.
        "changeFields" => change_fields: Vec<String>,
    }
}

keywords! {
    /// `deleteSettled`: who may delete a document that is past `deleteWithin`.
    pub struct SettledDeletion {
        /// Whether the leader may.
        "leader" => leader: bool,
        /// How many moderators must approve.
        "approvals" => approvals: u8,
        /// Whether the approvers must have been moderators before the document was created.
        "approversPredateDocument" => approvers_predate_document: bool,
    }
}

keywords! {
    /// `actionFees`: what the type's actions cost beyond the network's fees, and who is paid.
    pub struct ActionFees {
        /// How the amounts are read: `feeMultiplier` or `fixed`.
        "pricing" => pricing: String,
        /// The fee of a create.
        "create" => create: ActionFee,
        /// The fee of a replace.
        "replace" => replace: ActionFee,
        /// The fee of a delete.
        "delete" => delete: ActionFee,
        /// The fee of a transfer.
        "transfer" => transfer: ActionFee,
        /// The fee of a price update.
        "update_price" => update_price: ActionFee,
        /// The fee of a purchase.
        "purchase" => purchase: ActionFee,
    }
}

keywords! {
    /// The fee of one action.
    pub struct ActionFee {
        /// The contract owner's share.
        "owner" => owner: u64,
        /// The moderators' share.
        "moderators" => moderators: u64,
    }
}

keywords! {
    /// `tokenCost`: the tokens the type's actions cost.
    pub struct TokenCosts {
        /// The cost of a create.
        "create" => create: TokenCost,
        /// The cost of a replace.
        "replace" => replace: TokenCost,
        /// The cost of a delete.
        "delete" => delete: TokenCost,
        /// The cost of a transfer.
        "transfer" => transfer: TokenCost,
        /// The cost of a price update.
        "update_price" => update_price: TokenCost,
        /// The cost of a purchase.
        "purchase" => purchase: TokenCost,
    }
}

keywords! {
    /// The tokens one action costs.
    pub struct TokenCost {
        always {
            /// The token's position in its contract.
            "tokenPosition" => token_position: u64,
            /// How many tokens.
            "amount" => amount: u64,
        }
        /// The contract of the token, when not this one: its id's 32 bytes.
        "contractId" => contract_id: Vec<u8>,
        /// What becomes of the tokens: 0, transferred to the contract owner; 1, burned.
        "effect" => effect: u8,
        /// Who pays the network's fees: 0, the document's owner; 1, the contract owner; 2,
        /// the contract owner when their balance covers them, the document's owner otherwise.
        "gasFeesPaidBy" => gas_fees_paid_by: u8,
        /// Whether the action goes through when the payer cannot pay.
        "optional" => optional: bool,
    }
}

/// An entry of `immutable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum Immutable {
    /// A property that never changes.
    Property(String),
    /// A property that does not change while a condition holds.
    When(ImmutableWhen),
}

keywords! {
    /// A property that does not change while a condition holds.
    pub struct ImmutableWhen {
        always {
            /// The property.
            "property" => property: String,
            /// The condition, read on the stored document.
            "when" => when: Rule,
        }
    }
}

keywords! {
    /// `private`: the type's documents are stored encrypted, in entries of one size.
    pub struct PrivateDocument {
        always {
            /// The size of an entry, in bytes.
            "entrySize" => entry_size: u32,
        }
    }
}
