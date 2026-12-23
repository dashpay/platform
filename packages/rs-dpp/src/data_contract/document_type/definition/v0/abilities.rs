//! The keywords of a document type that are objects of their own: what its moderators may do,
//! what its actions cost, which of its properties never change.

use super::keywords::keywords;
use super::rule::Rule;
use super::shapes::{codes, names, shapes};
use super::support::Bytes32;

names! {
    /// `actionFees.pricing`, as
    /// [`ActionFeePricing`](crate::data_contract::document_type::action_fees::ActionFeePricing)
    /// names it.
    pub enum ActionFeePricing {
        /// The amounts are scaled by the fee multiplier of the epoch the action executes in.
        "feeMultiplier" => FeeMultiplier,
        /// The amounts are charged as written.
        "fixed" => Fixed,
    }
}

codes! {
    /// `effect` of a token cost, as
    /// [`DocumentActionTokenEffect`](crate::tokens::token_amount_on_contract_token::DocumentActionTokenEffect)
    /// numbers it.
    pub enum TokenEffect {
        /// The tokens go to the contract owner.
        0 => TransferTokenToContractOwner,
        /// The tokens are burned.
        1 => BurnToken,
    }
}

codes! {
    /// `gasFeesPaidBy`, as [`GasFeesPaidBy`](crate::tokens::gas_fees_paid_by::GasFeesPaidBy)
    /// numbers it.
    pub enum GasFeesPaidBy {
        /// The document's owner.
        0 => DocumentOwner,
        /// The contract owner.
        1 => ContractOwner,
        /// The contract owner when their balance covers the fees, the document's owner
        /// otherwise.
        2 => PreferContractOwner,
    }
}

shapes! {
    /// `canBeDeleted`.
    "a boolean or a way of deleting"
    pub enum CanBeDeleted {
        /// Written as `true` or `false`: whether the owner may delete a document.
        bool => Flag(bool),
        /// Written by name.
        str => Mode(DeletionMode),
    }
}

names! {
    /// A way documents are deleted other than by their owner's delete.
    pub enum DeletionMode {
        /// Only by a write that consumes them (a reference with `consume`).
        "onlyWhenConsumed" => OnlyWhenConsumed,
    }
}

keywords! {
    /// `moderatorAbilities`: what the contract's moderators may do to the type's documents.
    pub struct ModeratorAbilities {
        /// Whether they may delete a document.
        "delete" => delete: bool,
        /// For how many seconds after a document's last change they may delete it: measured
        /// from `$updatedAt`, or from `$createdAt` when the document has none.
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
        /// Whether the team's leader must be among those who approve.
        "leader" => leader: bool,
        /// How many moderators must approve.
        "approvals" => approvals: u8,
        /// Whether a member the leader added approves only documents created after they were
        /// added. The leader and the elected members approve any.
        "approversPredateDocument" => approvers_predate_document: bool,
    }
}

keywords! {
    /// `actionFees`: what the type's actions cost beyond the network's fees, and who is paid.
    pub struct ActionFees {
        /// How the amounts become the amounts charged.
        "pricing" => pricing: ActionFeePricing,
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
        "contractId" => contract_id: Bytes32,
        /// What becomes of the tokens.
        "effect" => effect: TokenEffect,
        /// Who the contract owner offers to have pay the network's fees. It is an offer: a
        /// transition asks with the same values, and
        /// [`GasFeesPaidBy::resolve`](crate::tokens::gas_fees_paid_by::GasFeesPaidBy::resolve)
        /// names the payer from the two.
        "gasFeesPaidBy" => gas_fees_paid_by: GasFeesPaidBy,
        /// Whether a transition may leave its token payment out, its signer then paying the
        /// fees in credits with no sponsorship. A transition that gives one is charged the
        /// tokens as for a cost that is not optional.
        "optional" => optional: bool,
    }
}

shapes! {
    /// An entry of `immutable`.
    "a property or an object with its condition"
    pub enum Immutable {
        /// A property that never changes.
        str => Property(String),
        /// A property that does not change while a condition holds.
        map => When(ImmutableWhen),
    }
}

keywords! {
    /// A property that does not change while a condition holds.
    pub struct ImmutableWhen {
        always {
            /// The property.
            "property" => property: String,
            /// The condition, read on the document a replace writes. A read prefixed with
            /// `$old.` is of the stored document.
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
        /// How many buckets, stores of their own, the entries are spread over. One when left
        /// out.
        "buckets" => buckets: u16,
    }
}
