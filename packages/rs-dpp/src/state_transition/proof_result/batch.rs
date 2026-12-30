//! A batch proof describes one snapshot, including keys shared by several items.
use crate::address_funds::PlatformAddress;
use crate::balances::credits::TokenAmount;
use crate::data_contract::config::fee_shares::accounting::ContractFeeShareHolding;
use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
use crate::data_contract::group::{GroupMemberPower, GroupSumPower};
use crate::data_contract::GroupContractPosition;
use crate::document::Document;
use crate::fee::Credits;
use crate::group::group_action_status::GroupActionStatus;
use crate::prelude::{AddressNonce, Revision};
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransitionRef, DocumentTransition, ShareTransition, TokenTransition,
};
use crate::tokens::info::IdentityTokenInfo;
use crate::tokens::token_pricing_schedule::TokenPricingSchedule;
use platform_value::Identifier;

/// Affected state only. No intermediate states or per-item execution verdicts.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct VerifiedBatchFinalState {
    pub items: Vec<BatchItemResult>,
    /// Reserved for batch-wide entries. The signer's credit balance belongs
    /// exclusively to `StateTransitionProofOutcome::owner_balance`.
    pub batch_entries: Vec<StateEntry>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct BatchItemResult {
    pub item_index: u16,
    pub kind: BatchItemKind,
    pub entries: Vec<StateEntry>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct StateEntry {
    pub key: StateKey,
    pub state: EntryState,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
#[non_exhaustive]
pub enum EntryState {
    Value(StateValue),
    Absent,
    /// The proved row commitment and its comparison with this item's values.
    Commitment {
        stored: [u8; 32],
        matches_item: bool,
    },
    /// A stored element no value is modelled for, as GroveDB serializes it: a tree, a sum
    /// item or a reference under a key that is not one of the named kinds.
    Other(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
#[non_exhaustive]
pub enum BatchItemKind {
    DocumentCreate,
    DocumentReplace,
    DocumentDelete,
    DocumentTransfer,
    DocumentUpdatePrice,
    DocumentPurchase,
    DocumentIndexOnlyDelete,
    DocumentErase,
    TokenBurn,
    TokenMint,
    TokenTransfer,
    TokenFreeze,
    TokenUnfreeze,
    TokenDestroyFrozenFunds,
    TokenClaim,
    TokenEmergencyAction,
    TokenConfigUpdate,
    TokenDirectPurchase,
    TokenSetPriceForDirectPurchase,
    TokenShield,
    TokenUnshield,
    TokenShieldedTransfer,
    TokenMintToPool,
    TokenBurnFromPool,
    TokenClaimToPool,
    TokenDirectPurchaseToPool,
    Other(u8),
    /// A transfer of fee shares of a contract. Appended last.
    ShareTransfer,
    /// An offer of fee shares of a contract for sale, or its withdrawal. Appended last.
    ShareSetPrice,
    /// A purchase of fee shares of a contract. Appended last.
    SharePurchase,
}

impl From<BatchedTransitionRef<'_>> for BatchItemKind {
    fn from(item: BatchedTransitionRef<'_>) -> Self {
        match item {
            BatchedTransitionRef::Document(item) => match item {
                DocumentTransition::Create(_) => Self::DocumentCreate,
                DocumentTransition::Replace(_) => Self::DocumentReplace,
                DocumentTransition::Delete(_) => Self::DocumentDelete,
                DocumentTransition::Transfer(_) => Self::DocumentTransfer,
                DocumentTransition::UpdatePrice(_) => Self::DocumentUpdatePrice,
                DocumentTransition::Purchase(_) => Self::DocumentPurchase,
                DocumentTransition::IndexOnlyDelete(_) => Self::DocumentIndexOnlyDelete,
                DocumentTransition::Erase(_) => Self::DocumentErase,
            },
            BatchedTransitionRef::Token(item) => match item {
                TokenTransition::Burn(_) => Self::TokenBurn,
                TokenTransition::Mint(_) => Self::TokenMint,
                TokenTransition::Transfer(_) => Self::TokenTransfer,
                TokenTransition::Freeze(_) => Self::TokenFreeze,
                TokenTransition::Unfreeze(_) => Self::TokenUnfreeze,
                TokenTransition::DestroyFrozenFunds(_) => Self::TokenDestroyFrozenFunds,
                TokenTransition::Claim(_) => Self::TokenClaim,
                TokenTransition::EmergencyAction(_) => Self::TokenEmergencyAction,
                TokenTransition::ConfigUpdate(_) => Self::TokenConfigUpdate,
                TokenTransition::DirectPurchase(_) => Self::TokenDirectPurchase,
                TokenTransition::SetPriceForDirectPurchase(_) => {
                    Self::TokenSetPriceForDirectPurchase
                }
                TokenTransition::Shield(_) => Self::TokenShield,
                TokenTransition::Unshield(_) => Self::TokenUnshield,
                TokenTransition::ShieldedTransfer(_) => Self::TokenShieldedTransfer,
                TokenTransition::MintToPool(_) => Self::TokenMintToPool,
                TokenTransition::BurnFromPool(_) => Self::TokenBurnFromPool,
                TokenTransition::ClaimToPool(_) => Self::TokenClaimToPool,
                TokenTransition::DirectPurchaseToPool(_) => Self::TokenDirectPurchaseToPool,
            },
            BatchedTransitionRef::Share(item) => match item {
                ShareTransition::Transfer(_) => Self::ShareTransfer,
                ShareTransition::SetPrice(_) => Self::ShareSetPrice,
                ShareTransition::Purchase(_) => Self::SharePurchase,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
#[non_exhaustive]
pub enum StateKey {
    Document {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        /// True for the contest area. Absence there says nothing about ordinary storage.
        contested: bool,
    },
    IndexOnly {
        contract_id: Identifier,
        document_type: String,
        path: Vec<Vec<u8>>,
        key: Vec<u8>,
    },
    TokenBalance {
        token_id: Identifier,
        identity_id: Identifier,
    },
    TokenInfo {
        token_id: Identifier,
        identity_id: Identifier,
    },
    TokenHistoryDocument {
        token_id: Identifier,
        document_type: String,
        document_id: Identifier,
    },
    TokenDirectPurchasePrice {
        token_id: Identifier,
    },
    TokenPoolNullifier {
        token_id: Identifier,
        nullifier: [u8; 32],
    },
    TokenPoolState {
        token_id: Identifier,
    },
    GroupActionSigner {
        contract_id: Identifier,
        group_position: GroupContractPosition,
        action_id: Identifier,
        status: GroupActionStatus,
        signer_id: Identifier,
    },
    GroupActionStatus {
        contract_id: Identifier,
        group_position: GroupContractPosition,
        action_id: Identifier,
    },
    IdentityCreditBalance {
        identity_id: Identifier,
    },
    /// An identity's revision.
    IdentityRevision {
        identity_id: Identifier,
    },
    /// The funds of a platform address: its balance and its nonce.
    AddressBalance {
        address: PlatformAddress,
    },
    /// A nullifier of the shielded credit pool: present once its note is spent.
    CreditPoolNullifier {
        nullifier: [u8; 32],
    },
    Other {
        path: Vec<Vec<u8>>,
        key: Vec<u8>,
    },
    /// An identity's holding of a contract's fee shares. Appended last.
    FeeShareHolding {
        contract_id: Identifier,
        identity_id: Identifier,
    },
    /// An identity's offer of a contract's fee shares for sale. Appended last.
    FeeShareOffer {
        contract_id: Identifier,
        identity_id: Identifier,
    },
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
#[non_exhaustive]
pub enum StateValue {
    Document(Box<Document>),
    Credits(
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        Credits,
    ),
    TokenAmount(
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        TokenAmount,
    ),
    TokenInfo(IdentityTokenInfo),
    TokenPricingSchedule(TokenPricingSchedule),
    /// The signer leaf and, when authenticated under the same root, its tree's sum.
    GroupSignerPower {
        member_power: GroupMemberPower,
        total_power: Option<GroupSumPower>,
    },
    GroupActionStatus(GroupActionStatus),
    /// An identity's revision.
    Revision(
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        Revision,
    ),
    /// What a platform address holds: the nonce of its last spend and its credits.
    AddressFunds {
        nonce: AddressNonce,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        balance: Credits,
    },
    RawBytes(Vec<u8>),
    Other {
        tag: u8,
        bytes: Vec<u8>,
    },
    /// A holding of a contract's fee shares: its shares, the index it is settled at and what
    /// it has unclaimed. Appended last.
    FeeShareHolding(ContractFeeShareHolding),
    /// An offer of a contract's fee shares for sale: how many shares and the price of each.
    /// Appended last.
    FeeShareOffer(ContractFeeShareOffer),
}

#[cfg(test)]
mod tests {
    use super::super::{
        StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use super::*;

    #[test]
    fn should_only_report_affected_state_for_a_batch_snapshot() {
        let result = StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
            items: vec![],
            batch_entries: Vec::new(),
        });
        let outcome = StateTransitionProofOutcome::execution_proved(result)
            .with_owner_balance(Some(u64::MAX));
        assert_eq!(outcome.owner_balance(), Some(u64::MAX));
        assert_eq!(
            outcome.guarantee(),
            StateTransitionProofGuarantee::AffectedState
        );
        #[cfg(feature = "json-conversion")]
        {
            let json = serde_json::to_string(&outcome).unwrap();
            assert!(json.contains("\"18446744073709551615\""));
            assert_eq!(
                serde_json::from_str::<StateTransitionProofOutcome>(&json).unwrap(),
                outcome
            );
        }
    }
}
