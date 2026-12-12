//! Decode and summarize untrusted dApp state transitions for user approval before signing.

use std::fmt;

use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::KeyID;
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::v0::v0_methods::DocumentPurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::v0_methods::DocumentTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionTypeGetter;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::v0::v0_methods::DocumentUpdatePriceTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionTypeGetter;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransitionRef, DocumentTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::state_transition::batch_transition::document_base_transition::v2::v2_methods::DocumentBaseTransitionV2Methods;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_burn_transition::v0::v0_methods::TokenBurnTransitionV0Methods;
use dpp::state_transition::batch_transition::token_claim_transition::v0::v0_methods::TokenClaimTransitionV0Methods;
use dpp::state_transition::batch_transition::token_config_update_transition::v0::v0_methods::TokenConfigUpdateTransitionV0Methods;
use dpp::state_transition::batch_transition::token_destroy_frozen_funds_transition::v0::v0_methods::TokenDestroyFrozenFundsTransitionV0Methods;
use dpp::state_transition::batch_transition::token_direct_purchase_transition::v0::v0_methods::TokenDirectPurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_emergency_action_transition::v0::v0_methods::TokenEmergencyActionTransitionV0Methods;
use dpp::state_transition::batch_transition::token_freeze_transition::v0::v0_methods::TokenFreezeTransitionV0Methods;
use dpp::state_transition::batch_transition::token_mint_transition::v0::v0_methods::TokenMintTransitionV0Methods;
use dpp::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::v0::v0_methods::TokenSetPriceForDirectPurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_transfer_transition::v0::v0_methods::TokenTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::token_unfreeze_transition::v0::v0_methods::TokenUnfreezeTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::{
    StateTransition, StateTransitionOwned, StateTransitionType, StateTransitionWitnessSigned,
    STATE_TRANSITION_MAX_ENCODED_BYTES,
};

use crate::error::PlatformWalletError;

/// Transition kinds some dApps send without the outer `StateTransition` variant tag.
pub const UNTAGGED_STATE_TRANSITION_KINDS: &[StateTransitionType] = &[
    StateTransitionType::IdentityUpdate,
    StateTransitionType::Batch,
];

/// Byte budget for rendered `details` across a single summary (64× max encoded ST bytes).
pub const MAX_DETAILS_BYTES: usize = 64 * STATE_TRANSITION_MAX_ENCODED_BYTES;

/// Structured summary of an untrusted state transition for user approval.
#[derive(Debug, Clone, PartialEq)]
pub struct StateTransitionSummary {
    pub kind_name: String,
    pub owner_id: Option<Identifier>,
    pub is_signed: bool,
    pub user_fee_increase: UserFeeIncrease,
    /// Re-serialized tagged bytes that the caller signs after approval.
    pub serialized: Vec<u8>,
    pub kind: StateTransitionSummaryKind,
}

impl StateTransitionSummary {
    /// True if typed fields cover every material field; false means `details` must be displayed.
    pub fn is_complete(&self) -> bool {
        match &self.kind {
            StateTransitionSummaryKind::Batch { transitions, .. } => transitions
                .iter()
                .all(BatchedTransitionSummary::is_complete),
            StateTransitionSummaryKind::IdentityUpdate { .. }
            | StateTransitionSummaryKind::CreditTransfer { .. } => true,
            StateTransitionSummaryKind::DataContractCreate(_)
            | StateTransitionSummaryKind::DataContractUpdate(_)
            | StateTransitionSummaryKind::Other { .. } => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StateTransitionSummaryKind {
    IdentityUpdate {
        identity_id: Identifier,
        add_public_keys: Vec<IdentityPublicKeyInCreation>,
        disable_public_key_ids: Vec<KeyID>,
    },
    Batch {
        owner_id: Identifier,
        transitions: Vec<BatchedTransitionSummary>,
    },
    CreditTransfer {
        identity_id: Identifier,
        recipient_id: Identifier,
        amount: u64,
    },
    DataContractCreate(DataContractSummary),
    DataContractUpdate(DataContractSummary),
    Other {
        details: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataContractSummary {
    pub contract_id: Identifier,
    pub owner_id: Identifier,
    pub document_type_names: Vec<String>,
    pub details: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchedTransitionSummary {
    pub data_contract_id: Identifier,
    pub action: String,
    pub target: BatchedTransitionTarget,
    pub amount: Option<u64>,
    pub recipient_id: Option<Identifier>,
    pub token_count: Option<u64>,
    pub details: Option<String>,
}

impl BatchedTransitionSummary {
    pub fn is_complete(&self) -> bool {
        self.details.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BatchedTransitionTarget {
    Document {
        document_type: String,
        document_id: Identifier,
    },
    Token {
        token_id: Identifier,
        token_contract_position: u16,
    },
}

/// Decode `bytes` unambiguously (tagged or untagged) and return its approval summary.
pub fn summarize_state_transition(
    bytes: &[u8],
) -> Result<StateTransitionSummary, PlatformWalletError> {
    let (transition, serialized) = decode_state_transition(bytes, UNTAGGED_STATE_TRANSITION_KINDS)?;
    summarize(&transition, serialized)
}

/// Decode `bytes` under tagged framing or `untagged_kinds`, refusing zero or ambiguous matches.
pub fn decode_state_transition(
    bytes: &[u8],
    untagged_kinds: &[StateTransitionType],
) -> Result<(StateTransition, Vec<u8>), PlatformWalletError> {
    let mut decoded: Vec<(StateTransition, String)> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    match StateTransition::deserialize_from_bytes_untrusted_exact(bytes) {
        Ok(transition) => decoded.push((transition, "tagged".to_string())),
        Err(error) => failures.push(format!("tagged: {error}")),
    }
    for kind in untagged_kinds {
        match StateTransition::deserialize_untagged_untrusted_exact(*kind, bytes) {
            Ok(transition) => decoded.push((transition, format!("untagged {kind}"))),
            Err(error) => failures.push(format!("untagged {kind}: {error}")),
        }
    }

    match decoded.len() {
        0 => Err(PlatformWalletError::InvalidParameter(format!(
            "Failed to deserialize state transition in any supported framing ({})",
            failures.join("; ")
        ))),
        1 => {
            let (transition, _) = decoded.pop().expect("one decoded framing");
            let serialized = transition.serialize_to_bytes().map_err(|error| {
                PlatformWalletError::InvalidParameter(format!(
                    "Decoded state transition does not re-serialize: {error}"
                ))
            })?;
            Ok((transition, serialized))
        }
        _ => Err(PlatformWalletError::InvalidParameter(format!(
            "Ambiguous state transition framing: the bytes decode as {}; refusing to guess \
             which one the sender meant",
            decoded
                .iter()
                .map(|(t, framing)| format!("{} ({framing})", t.name()))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Enforce consensus document-type name pattern (`^[a-zA-Z0-9-_]{1,64}$`) before rendering raw.
pub fn check_document_type_name(name: &str) -> Result<(), PlatformWalletError> {
    let valid = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(PlatformWalletError::InvalidParameter(format!(
            "Invalid document type name {name:?}"
        )))
    }
}

fn summarize(
    transition: &StateTransition,
    serialized: Vec<u8>,
) -> Result<StateTransitionSummary, PlatformWalletError> {
    let mut budget = DetailsBudget::default();
    let kind = match transition {
        StateTransition::IdentityUpdate(update) => {
            for key in update.public_keys_to_add() {
                if let Some(ContractBounds::SingleContractDocumentType {
                    document_type_name, ..
                }) = key.contract_bounds()
                {
                    check_document_type_name(document_type_name)?;
                }
            }
            StateTransitionSummaryKind::IdentityUpdate {
                identity_id: update.identity_id(),
                add_public_keys: update.public_keys_to_add().to_vec(),
                disable_public_key_ids: update.public_key_ids_to_disable().to_vec(),
            }
        }
        StateTransition::Batch(batch) => StateTransitionSummaryKind::Batch {
            owner_id: batch.owner_id(),
            transitions: summarize_batch(batch, &mut budget)?,
        },
        StateTransition::IdentityCreditTransfer(transfer) => {
            StateTransitionSummaryKind::CreditTransfer {
                identity_id: transfer.identity_id(),
                recipient_id: transfer.recipient_id(),
                amount: transfer.amount(),
            }
        }
        StateTransition::DataContractCreate(create) => {
            StateTransitionSummaryKind::DataContractCreate(summarize_contract(
                create.data_contract(),
                budget.render(create)?,
            )?)
        }
        StateTransition::DataContractUpdate(update) => {
            StateTransitionSummaryKind::DataContractUpdate(summarize_contract(
                update.data_contract(),
                budget.render(update)?,
            )?)
        }
        other => StateTransitionSummaryKind::Other {
            details: budget.render(other)?,
        },
    };

    Ok(StateTransitionSummary {
        kind_name: transition.name(),
        owner_id: transition.owner_id(),
        is_signed: carries_signature(transition),
        user_fee_increase: transition.user_fee_increase(),
        serialized,
        kind,
    })
}

/// Exhaustive check for top-level signature or platform-address input witnesses.
fn carries_signature(transition: &StateTransition) -> bool {
    let has_witness = match transition {
        StateTransition::IdentityCreateFromAddresses(st) => !st.witnesses().is_empty(),
        StateTransition::IdentityTopUpFromAddresses(st) => !st.witnesses().is_empty(),
        StateTransition::AddressFundsTransfer(st) => !st.witnesses().is_empty(),
        StateTransition::AddressFundingFromAssetLock(st) => !st.witnesses().is_empty(),
        StateTransition::AddressCreditWithdrawal(st) => !st.witnesses().is_empty(),
        StateTransition::Shield(st) => !st.witnesses().is_empty(),
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => false,
    };
    has_witness || transition.signature().is_some_and(|sig| !sig.is_empty())
}

struct DetailsBudget {
    limit: usize,
    used: usize,
}

impl Default for DetailsBudget {
    fn default() -> Self {
        Self {
            limit: MAX_DETAILS_BYTES,
            used: 0,
        }
    }
}

impl DetailsBudget {
    fn write(&mut self, args: fmt::Arguments<'_>) -> Result<String, PlatformWalletError> {
        struct Bounded<'a> {
            out: String,
            remaining: &'a mut usize,
        }
        impl fmt::Write for Bounded<'_> {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                *self.remaining = self.remaining.checked_sub(s.len()).ok_or(fmt::Error)?;
                self.out.push_str(s);
                Ok(())
            }
        }

        let mut remaining = self.limit - self.used;
        let mut sink = Bounded {
            out: String::new(),
            remaining: &mut remaining,
        };
        fmt::write(&mut sink, args).map_err(|_| self.exceeded())?;
        let out = sink.out;
        self.used = self.limit - remaining;
        Ok(out)
    }

    fn exceeded(&self) -> PlatformWalletError {
        PlatformWalletError::InvalidParameter(format!(
            "State transition details exceed {} bytes; refusing to summarize it",
            self.limit
        ))
    }

    fn render(&mut self, value: &dyn fmt::Debug) -> Result<String, PlatformWalletError> {
        self.write(format_args!("{value:?}"))
    }

    fn line(&mut self, label: &str, value: &dyn fmt::Debug) -> Result<String, PlatformWalletError> {
        self.write(format_args!("{label}: {value:?}"))
    }

    fn join(&mut self, lines: Vec<String>) -> Result<Option<String>, PlatformWalletError> {
        let separators = lines.len().saturating_sub(1);
        self.used = self
            .used
            .checked_add(separators)
            .filter(|used| *used <= self.limit)
            .ok_or_else(|| self.exceeded())?;
        Ok((!lines.is_empty()).then(|| lines.join("\n")))
    }
}

fn summarize_contract(
    contract: &DataContractInSerializationFormat,
    details: String,
) -> Result<DataContractSummary, PlatformWalletError> {
    let document_type_names: Vec<String> = contract
        .document_type_names()
        .into_iter()
        .cloned()
        .collect();
    for name in &document_type_names {
        check_document_type_name(name)?;
    }
    Ok(DataContractSummary {
        contract_id: contract.id(),
        owner_id: contract.owner_id(),
        document_type_names,
        details,
    })
}

fn summarize_batch(
    batch: &BatchTransition,
    budget: &mut DetailsBudget,
) -> Result<Vec<BatchedTransitionSummary>, PlatformWalletError> {
    batch
        .transitions_iter()
        .map(|transition| match transition {
            BatchedTransitionRef::Document(doc) => summarize_document_transition(doc, budget),
            BatchedTransitionRef::Token(tok) => summarize_token_transition(tok, budget),
        })
        .collect()
}

fn summarize_document_transition(
    transition: &DocumentTransition,
    budget: &mut DetailsBudget,
) -> Result<BatchedTransitionSummary, PlatformWalletError> {
    check_document_type_name(transition.document_type_name())?;
    let (amount, recipient_id) = match transition {
        DocumentTransition::Transfer(t) => (None, Some(t.recipient_owner_id())),
        DocumentTransition::Purchase(t) => (Some(t.price()), None),
        DocumentTransition::UpdatePrice(t) => (Some(t.price()), None),
        DocumentTransition::Erase(_)
        | DocumentTransition::Create(_)
        | DocumentTransition::Replace(_)
        | DocumentTransition::Delete(_)
        | DocumentTransition::IndexOnlyDelete(_) => (None, None),
    };

    let mut lines = Vec::new();
    if let Some(data) = transition.data() {
        lines.push(budget.line("data", data)?);
    }
    if let DocumentTransition::Create(create) = transition {
        if let Some((index_name, credits)) = create.prefunded_voting_balance() {
            lines.push(budget.write(format_args!(
                "prefunded voting balance: {credits} credits for index {index_name:?}"
            ))?);
        }
    }
    let base = transition.base();
    if let Some(payment) = base.token_payment_info_ref() {
        lines.push(budget.line("token payment", payment)?);
    }
    if let Some(fees) = base.action_fee_agreement() {
        lines.push(budget.line("action fees", &fees)?);
    }

    Ok(BatchedTransitionSummary {
        data_contract_id: transition.data_contract_id(),
        action: format!("{:?}", transition.action_type()),
        target: BatchedTransitionTarget::Document {
            document_type: transition.document_type_name().clone(),
            document_id: transition.get_id(),
        },
        amount,
        recipient_id,
        token_count: None,
        details: budget.join(lines)?,
    })
}

fn summarize_token_transition(
    transition: &TokenTransition,
    budget: &mut DetailsBudget,
) -> Result<BatchedTransitionSummary, PlatformWalletError> {
    let mut lines = Vec::new();
    let (amount, recipient_id, token_count, public_note) = match transition {
        TokenTransition::Transfer(t) => {
            if t.shared_encrypted_note().is_some() {
                lines.push(budget.write(format_args!("shared encrypted note: present"))?);
            }
            if t.private_encrypted_note().is_some() {
                lines.push(budget.write(format_args!("private encrypted note: present"))?);
            }
            (
                Some(t.amount()),
                Some(t.recipient_id()),
                None,
                t.public_note(),
            )
        }
        TokenTransition::Mint(t) => {
            if t.issued_to_identity_id().is_none() {
                lines.push(
                    budget.write(format_args!("issued to: the token's default destination"))?,
                );
            }
            (
                Some(t.amount()),
                t.issued_to_identity_id(),
                None,
                t.public_note(),
            )
        }
        TokenTransition::Burn(t) => (Some(t.burn_amount()), None, None, t.public_note()),
        TokenTransition::Freeze(t) => (None, Some(t.frozen_identity_id()), None, t.public_note()),
        TokenTransition::Unfreeze(t) => (None, Some(t.frozen_identity_id()), None, t.public_note()),
        TokenTransition::DestroyFrozenFunds(t) => {
            (None, Some(t.frozen_identity_id()), None, t.public_note())
        }
        TokenTransition::DirectPurchase(t) => (
            Some(t.total_agreed_price()),
            None,
            Some(t.token_count()),
            None,
        ),
        TokenTransition::Claim(t) => {
            lines.push(budget.line("distribution type", &t.distribution_type())?);
            (None, None, None, t.public_note())
        }
        TokenTransition::EmergencyAction(t) => {
            lines.push(budget.line("emergency action", &t.emergency_action())?);
            (None, None, None, t.public_note())
        }
        TokenTransition::ConfigUpdate(t) => {
            lines.push(budget.line("config update", t.update_token_configuration_item())?);
            (None, None, None, t.public_note())
        }
        TokenTransition::SetPriceForDirectPurchase(t) => {
            match t.price() {
                Some(schedule) => lines.push(budget.line("price schedule", schedule)?),
                None => lines
                    .push(budget.write(format_args!("price schedule: removed (not for sale)"))?),
            }
            (None, None, None, t.public_note())
        }
        TokenTransition::Shield(_)
        | TokenTransition::Unshield(_)
        | TokenTransition::ShieldedTransfer(_)
        | TokenTransition::MintToPool(_)
        | TokenTransition::BurnFromPool(_)
        | TokenTransition::ClaimToPool(_)
        | TokenTransition::DirectPurchaseToPool(_) => {
            lines.push(budget.line("transition", transition)?);
            (None, None, None, None)
        }
    };
    if let Some(note) = public_note {
        lines.push(budget.line("public note", note)?);
    }
    let base = transition.base();
    if let Some(group) = base.using_group_info() {
        lines.push(budget.write(format_args!(
            "group action: position {}, action id {}, {}",
            group.group_contract_position,
            group.action_id,
            if group.action_is_proposer {
                "proposing"
            } else {
                "signing an existing proposal"
            }
        ))?);
    }

    Ok(BatchedTransitionSummary {
        data_contract_id: transition.data_contract_id(),
        action: transition.action_type().to_string(),
        target: BatchedTransitionTarget::Token {
            token_id: transition.token_id(),
            token_contract_position: base.token_contract_position(),
        },
        amount,
        recipient_id,
        token_count,
        details: budget.join(lines)?,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::{BTreeMap, BTreeSet};

    use dpp::address_funds::{AddressWitness, PlatformAddress};
    use dpp::contract_group::{
        ContractGroupMember, ContractGroupMembership, ContractGroupRegistration,
    };
    use dpp::data_contract::associated_token::token_configuration_convention::v0::TokenConfigurationConventionV0;
    use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
    use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
    use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
    use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
    use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
    use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
    use dpp::identity::core_script::CoreScript;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::{platform_value, BinaryData, Value};
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::DocumentTransferTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::{
        BatchedTransition, DocumentTransferTransition,
    };
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
    use dpp::state_transition::batch_transition::document_base_transition::v2::DocumentBaseTransitionV2;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::document_erase_transition::v0::DocumentEraseTransitionV0;
    use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
    use dpp::state_transition::batch_transition::token_claim_transition::v0::TokenClaimTransitionV0;
    use dpp::state_transition::batch_transition::token_config_update_transition::v0::TokenConfigUpdateTransitionV0;
    use dpp::state_transition::batch_transition::token_direct_purchase_transition::v0::TokenDirectPurchaseTransitionV0;
    use dpp::state_transition::batch_transition::token_emergency_action_transition::v0::TokenEmergencyActionTransitionV0;
    use dpp::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::v0::TokenSetPriceForDirectPurchaseTransitionV0;
    use dpp::state_transition::batch_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
    use dpp::state_transition::batch_transition::{
        BatchTransitionV1, DocumentCreateTransition, DocumentEraseTransition, TokenClaimTransition,
        TokenConfigUpdateTransition, TokenDirectPurchaseTransition,
        TokenEmergencyActionTransition, TokenMintToPoolTransition,
        TokenSetPriceForDirectPurchaseTransition, TokenTransferTransition,
    };
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransitionV0, DataContractCreateTransitionV1,
    };
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV1Getters;
    use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::tokens::emergency_action::TokenEmergencyAction;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
    use dpp::version::PlatformVersion;
    use dpp::withdrawal::Pooling;

    use super::*;

    const OWNER: [u8; 32] = [0x21; 32];
    const CONTRACT: [u8; 32] = [0x42; 32];
    const TOKEN: [u8; 32] = [0x77; 32];
    const RECIPIENT: [u8; 32] = [0x22; 32];

    fn token_base() -> TokenBaseTransition {
        TokenBaseTransition::V0(TokenBaseTransitionV0 {
            identity_contract_nonce: 4,
            token_contract_position: 3,
            data_contract_id: Identifier::from(CONTRACT),
            token_id: Identifier::from(TOKEN),
            using_group_info: None,
        })
    }

    fn document_base(document_type_name: &str) -> DocumentBaseTransition {
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from([0x0D; 32]),
            identity_contract_nonce: 1,
            document_type_name: document_type_name.to_string(),
            data_contract_id: Identifier::from(CONTRACT),
        })
    }

    fn doc_create(
        doc_type: &str,
        data: BTreeMap<String, Value>,
        prefunded_voting_balance: Option<(String, u64)>,
    ) -> BatchedTransition {
        BatchedTransition::Document(DocumentTransition::Create(DocumentCreateTransition::V0(
            DocumentCreateTransitionV0 {
                base: document_base(doc_type),
                entropy: [0xEE; 32],
                data,
                prefunded_voting_balance,
            },
        )))
    }

    fn batch(transitions: Vec<BatchedTransition>) -> StateTransition {
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from(OWNER),
            transitions,
            user_fee_increase: 1,
            signature_public_key_id: 2,
            signature: BinaryData::new(vec![0x88; 65]),
        }))
    }

    fn credit_transfer(user_fee_increase: u16) -> StateTransition {
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([0x11; 32]),
            recipient_id: Identifier::from(RECIPIENT),
            amount: 1_000,
            nonce: 1,
            user_fee_increase,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }
        .into()
    }

    fn summarize_bytes(transition: &StateTransition) -> StateTransitionSummary {
        summarize_state_transition(&transition.serialize_to_bytes().unwrap()).expect("summarizes")
    }

    fn single_batch_details(transition: BatchedTransition) -> String {
        let StateTransitionSummaryKind::Batch { transitions, .. } =
            summarize_bytes(&batch(vec![transition])).kind
        else {
            panic!("expected batch");
        };
        transitions[0].details.clone().expect("details rendered")
    }

    fn fixture_contract_format() -> DataContractInSerializationFormat {
        let created = get_data_contract_fixture(
            Some(Identifier::from(OWNER)),
            1,
            PlatformVersion::latest().protocol_version,
        );
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            created.data_contract(),
            PlatformVersion::latest(),
        )
        .expect("serialization format")
    }

    #[test]
    fn should_summarize_batches_identity_updates_credits_contracts_and_other_transitions() {
        // Erase batch
        let erase_t = batch(vec![BatchedTransition::Document(
            DocumentTransition::Erase(DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
                base: document_base("post"),
            })),
        )]);
        let s = summarize_bytes(&erase_t);
        assert_eq!(
            (s.kind_name.as_str(), s.serialized),
            (
                "DocumentsBatch([Erase])",
                erase_t.serialize_to_bytes().unwrap()
            )
        );
        let StateTransitionSummaryKind::Batch { transitions, .. } = s.kind else {
            panic!("batch")
        };
        let [erase] = transitions.as_slice() else {
            panic!("one row")
        };
        assert_eq!(
            (erase.action.as_str(), erase.data_contract_id),
            ("Erase", Identifier::from(CONTRACT))
        );
        assert_eq!(
            erase.target,
            BatchedTransitionTarget::Document {
                document_type: "post".into(),
                document_id: Identifier::from([0x0D; 32])
            }
        );
        assert_eq!(
            (
                erase.amount,
                erase.recipient_id,
                erase.token_count,
                &erase.details
            ),
            (None, None, None, &None)
        );

        // Mixed document + token batch
        let mixed = batch(vec![
            doc_create(
                "post",
                BTreeMap::from([("message".into(), platform_value!("hi"))]),
                None,
            ),
            BatchedTransition::Document(DocumentTransition::Transfer(
                DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                    base: document_base("profile"),
                    revision: 2,
                    recipient_owner_id: Identifier::from(RECIPIENT),
                }),
            )),
            BatchedTransition::Token(TokenTransition::Transfer(TokenTransferTransition::V0(
                TokenTransferTransitionV0 {
                    base: token_base(),
                    amount: 250,
                    recipient_id: Identifier::from(RECIPIENT),
                    public_note: None,
                    shared_encrypted_note: None,
                    private_encrypted_note: None,
                },
            ))),
            BatchedTransition::Token(TokenTransition::DirectPurchase(
                TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
                    base: token_base(),
                    token_count: 100,
                    total_agreed_price: 100_000_000,
                }),
            )),
        ]);
        let s = summarize_bytes(&mixed);
        assert_eq!(
            (
                s.kind_name.as_str(),
                s.owner_id,
                s.is_signed,
                s.user_fee_increase,
                s.is_complete()
            ),
            (
                "DocumentsBatch([Create, Transfer, TokenTransfer, TokenDirectPurchase])",
                Some(Identifier::from(OWNER)),
                true,
                1,
                false
            )
        );
        assert_eq!(s.serialized, mixed.serialize_to_bytes().unwrap());
        let StateTransitionSummaryKind::Batch {
            owner_id,
            transitions,
        } = s.kind
        else {
            panic!("batch")
        };
        assert_eq!(owner_id, Identifier::from(OWNER));
        let [create, transfer, tok_tx, purchase] = transitions.as_slice() else {
            panic!("four rows")
        };
        assert_eq!(
            (create.action.as_str(), &create.target),
            (
                "Create",
                &BatchedTransitionTarget::Document {
                    document_type: "post".into(),
                    document_id: Identifier::from([0x0D; 32])
                }
            )
        );
        assert!(create.details.as_deref().unwrap().contains("\"message\""));
        assert_eq!(
            (
                transfer.action.as_str(),
                transfer.recipient_id,
                &transfer.details
            ),
            ("Transfer", Some(Identifier::from(RECIPIENT)), &None)
        );
        assert_eq!(
            (
                tok_tx.action.as_str(),
                &tok_tx.target,
                tok_tx.amount,
                tok_tx.recipient_id
            ),
            (
                "Transfer",
                &BatchedTransitionTarget::Token {
                    token_id: Identifier::from(TOKEN),
                    token_contract_position: 3
                },
                Some(250),
                Some(Identifier::from(RECIPIENT))
            )
        );
        assert_eq!(
            (
                purchase.action.as_str(),
                purchase.amount,
                purchase.token_count,
                &purchase.details
            ),
            ("DirectPurchase", Some(100_000_000), Some(100), &None)
        );

        // IdentityUpdate (tagged + untagged)
        let upd: StateTransition = IdentityUpdateTransitionV0 {
            signature: BinaryData::new(vec![0x99; 65]),
            signature_public_key_id: 3,
            identity_id: Identifier::from([0x11; 32]),
            revision: 7,
            nonce: 9,
            add_public_keys: vec![IdentityPublicKeyInCreationV1 {
                id: 18,
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                read_only: false,
                data: BinaryData::new(vec![0x03; 33]),
                signature: BinaryData::new(vec![0xbb; 65]),
                contract_bounds: None,
                total_budget: Some(10_000_000_000),
                expires_at: Some(1_800_000_000_000),
            }
            .into()],
            disable_public_keys: vec![4, 8],
            user_fee_increase: 2,
        }
        .into();
        let s = summarize_bytes(&upd);
        assert!(s.kind_name == "IdentityUpdate" && s.is_complete());
        let StateTransitionSummaryKind::IdentityUpdate {
            identity_id,
            add_public_keys,
            disable_public_key_ids,
        } = s.kind
        else {
            panic!("update")
        };
        assert_eq!(
            (
                identity_id,
                disable_public_key_ids,
                add_public_keys[0].total_budget(),
                add_public_keys[0].expires_at()
            ),
            (
                Identifier::from([0x11; 32]),
                vec![4, 8],
                Some(10_000_000_000),
                Some(1_800_000_000_000)
            )
        );

        let untagged_t: StateTransition = IdentityUpdateTransitionV0 {
            identity_id: Identifier::from([0x11; 32]),
            revision: 1,
            nonce: 1,
            disable_public_keys: vec![3],
            ..Default::default()
        }
        .into();
        let tagged = untagged_t.serialize_to_bytes().unwrap();
        let StateTransition::IdentityUpdate(inner) = &untagged_t else {
            unreachable!()
        };
        let untagged = inner.serialize_to_bytes().unwrap();
        assert_ne!(untagged, tagged);
        let s = summarize_state_transition(&untagged).unwrap();
        assert_eq!(
            (s.kind_name.as_str(), s.serialized),
            ("IdentityUpdate", tagged)
        );

        // Credit transfer + witness-signed transfer + withdrawal (Other)
        let plain = summarize_bytes(&credit_transfer(0));
        assert_eq!(
            plain.kind,
            StateTransitionSummaryKind::CreditTransfer {
                identity_id: Identifier::from([0x11; 32]),
                recipient_id: Identifier::from(RECIPIENT),
                amount: 1_000
            }
        );
        assert!(!plain.is_signed);
        let maxed = summarize_bytes(&credit_transfer(u16::MAX));
        assert_eq!(
            (plain.kind, plain.user_fee_increase, maxed.user_fee_increase),
            (maxed.kind, 0, u16::MAX)
        );

        let addr_tx = |input_witnesses| {
            StateTransition::from(AddressFundsTransferTransition::V0(
                AddressFundsTransferTransitionV0 {
                    inputs: BTreeMap::from([(PlatformAddress::P2pkh([0xab; 20]), (1, 5_000))]),
                    outputs: BTreeMap::from([(PlatformAddress::P2pkh([0xcd; 20]), 4_000)]),
                    fee_strategy: vec![],
                    user_fee_increase: 0,
                    input_witnesses,
                },
            ))
        };
        assert!(!summarize_bytes(&addr_tx(vec![])).is_signed);
        assert!(
            summarize_bytes(&addr_tx(vec![AddressWitness::P2pkh {
                signature: BinaryData::new(vec![0x1f; 65])
            }]))
            .is_signed
        );

        let wd: StateTransition = IdentityCreditWithdrawalTransitionV1 {
            identity_id: Identifier::from([0x11; 32]),
            amount: 123_456_789,
            core_fee_per_byte: 7,
            pooling: Pooling::Never,
            output_script: Some(CoreScript::from_bytes(vec![0x76, 0xa9, 0x14, 0xAB])),
            nonce: 3,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }
        .into();
        let s = summarize_bytes(&wd);
        assert!(s.kind_name == "IdentityCreditWithdrawal" && !s.is_complete());
        let StateTransitionSummaryKind::Other { details } = s.kind else {
            panic!("other")
        };
        assert!(
            details.contains("amount: 123456789")
                && details.contains("Never")
                && details.contains("output_script")
        );
    }

    #[test]
    fn should_render_token_document_fee_and_contract_create_details() {
        // Shielded pool token row
        let s = summarize_bytes(&batch(vec![BatchedTransition::Token(
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
                TokenMintToPoolTransitionV0 {
                    base: token_base(),
                    amount: 7_654_321,
                    ..Default::default()
                },
            )),
        )]));
        let StateTransitionSummaryKind::Batch { transitions, .. } = &s.kind else {
            panic!("batch")
        };
        assert!(
            transitions.len() == 1
                && !transitions[0].is_complete()
                && !s.is_complete()
                && transitions[0].amount.is_none()
        );
        assert!(transitions[0]
            .details
            .as_deref()
            .unwrap()
            .contains("amount: 7654321"));

        // ConfigUpdate, EmergencyAction, SetPrice, Claim
        let cfg = |takers| {
            BatchedTransition::Token(TokenTransition::ConfigUpdate(
                TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                    base: token_base(),
                    update_token_configuration_item: TokenConfigurationChangeItem::ManualMinting(
                        takers,
                    ),
                    public_note: Some("grant".into()),
                }),
            ))
        };
        let s = summarize_bytes(&batch(vec![
            cfg(AuthorizedActionTakers::ContractOwner),
            cfg(AuthorizedActionTakers::Identity(Identifier::from(
                RECIPIENT,
            ))),
            BatchedTransition::Token(TokenTransition::EmergencyAction(
                TokenEmergencyActionTransition::V0(TokenEmergencyActionTransitionV0 {
                    base: token_base(),
                    emergency_action: TokenEmergencyAction::Pause,
                    public_note: None,
                }),
            )),
            BatchedTransition::Token(TokenTransition::SetPriceForDirectPurchase(
                TokenSetPriceForDirectPurchaseTransition::V0(
                    TokenSetPriceForDirectPurchaseTransitionV0 {
                        base: token_base(),
                        price: Some(TokenPricingSchedule::SinglePrice(4_200)),
                        public_note: None,
                    },
                ),
            )),
            BatchedTransition::Token(TokenTransition::Claim(TokenClaimTransition::V0(
                TokenClaimTransitionV0 {
                    base: token_base(),
                    distribution_type: TokenDistributionType::Perpetual,
                    public_note: None,
                },
            ))),
        ]));
        assert!(!s.is_complete());
        let StateTransitionSummaryKind::Batch { transitions, .. } = s.kind else {
            panic!("batch")
        };
        let d: Vec<String> = transitions
            .into_iter()
            .map(|r| r.details.unwrap())
            .collect();
        assert!(
            d[0] != d[1]
                && d[0].contains("ManualMinting")
                && d[0].contains("ContractOwner")
                && d[0].contains("public note: \"grant\"")
        );
        assert!(
            d[1].contains(&format!("{:?}", Identifier::from(RECIPIENT)))
                && d[2].contains("emergency action: Pause")
                && d[3].contains("SinglePrice(4200)")
                && d[4].contains("distribution type: Perpetual")
        );

        // Document token payment & action fees
        let payment = TokenPaymentInfoV0 {
            payment_token_contract_id: None,
            token_contract_position: 0,
            minimum_token_cost: None,
            maximum_token_cost: Some(5_000),
            gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
        }
        .into();
        let tx = |base| {
            BatchedTransition::Document(DocumentTransition::Transfer(
                DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                    base,
                    revision: 2,
                    recipient_owner_id: Identifier::from(RECIPIENT),
                }),
            ))
        };
        let s = summarize_bytes(&batch(vec![
            tx(DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: Identifier::from([0x0D; 32]),
                identity_contract_nonce: 1,
                document_type_name: "card".into(),
                data_contract_id: Identifier::from(CONTRACT),
                token_payment_info: Some(payment),
            })),
            tx(DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
                id: Identifier::from([0x0D; 32]),
                identity_contract_nonce: 2,
                document_type_name: "card".into(),
                data_contract_id: Identifier::from(CONTRACT),
                token_payment_info: None,
                action_fee_agreement: Some(
                    DocumentActionFeeAgreementV0 {
                        owner: 700,
                        moderators: 300,
                        fee_multiplier: None,
                    }
                    .into(),
                ),
            })),
        ]));
        let StateTransitionSummaryKind::Batch { transitions, .. } = s.kind else {
            panic!("batch")
        };
        let (tok, fees) = (
            transitions[0].details.as_deref().unwrap(),
            transitions[1].details.as_deref().unwrap(),
        );
        assert!(
            tok.contains("token payment:")
                && tok.contains("5000")
                && fees.contains("action fees:")
                && fees.contains("700")
                && fees.contains("300")
        );

        // DataContractCreate V0 + V1 group declarations
        let contract = fixture_contract_format();
        let v0: StateTransition = DataContractCreateTransitionV0 {
            data_contract: contract.clone(),
            identity_nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }
        .into();
        let s = summarize_bytes(&v0);
        assert!(!s.is_complete());
        let StateTransitionSummaryKind::DataContractCreate(c) = s.kind else {
            panic!("contract create")
        };
        assert!(c.owner_id == Identifier::from(OWNER) && c.details.contains("niceDocument"));

        let create_v1 = |admin: [u8; 32], group: [u8; 32]| -> String {
            let t: StateTransition = DataContractCreateTransitionV1 {
                data_contract: contract.clone(),
                identity_nonce: 1,
                contract_group: Some(ContractGroupRegistration {
                    admins: BTreeSet::from([Identifier::from(admin)]),
                    name: None,
                    description: None,
                }),
                contract_group_memberships: vec![ContractGroupMembership {
                    contract_group_id: Identifier::from(group),
                    member: ContractGroupMember::Contract,
                }],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::new(vec![]),
            }
            .into();
            let StateTransitionSummaryKind::DataContractCreate(c) = summarize_bytes(&t).kind else {
                panic!("contract create")
            };
            c.details
        };
        let base = create_v1([0xA1; 32], [0xB1; 32]);
        assert!(
            base != create_v1([0xA2; 32], [0xB1; 32])
                && base != create_v1([0xA1; 32], [0xB2; 32])
                && base.contains("contract_group_memberships")
        );
    }

    #[test]
    fn should_enforce_framing_escaping_budget_identifier_distinction_and_type_names() {
        // Framing validation, trailing bytes, ambiguous kinds
        let mut padded = credit_transfer(0).serialize_to_bytes().unwrap();
        padded.push(0);
        assert!(
            matches!(summarize_state_transition(&padded), Err(PlatformWalletError::InvalidParameter(m)) if m.contains("left over"))
        );
        assert!(summarize_state_transition(&[0xde, 0xad, 0xbe, 0xef]).is_err());
        for t in [
            credit_transfer(0),
            batch(vec![]),
            IdentityUpdateTransitionV0::default().into(),
        ] {
            let tagged = t.serialize_to_bytes().unwrap();
            assert_eq!(
                decode_state_transition(&tagged, UNTAGGED_STATE_TRANSITION_KINDS).unwrap(),
                (t, tagged)
            );
        }
        let upd: StateTransition = IdentityUpdateTransitionV0::default().into();
        let StateTransition::IdentityUpdate(inner) = &upd else {
            unreachable!()
        };
        assert!(matches!(
            decode_state_transition(&inner.serialize_to_bytes().unwrap(), &[StateTransitionType::IdentityUpdate, StateTransitionType::IdentityUpdate]),
            Err(PlatformWalletError::InvalidParameter(m)) if m.contains("Ambiguous")
        ));

        // Escaping of dApp strings, index names, and public notes
        let conventions = |singular: &str, plural: &str| {
            BatchedTransition::Token(TokenTransition::ConfigUpdate(
                TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                    base: token_base(),
                    update_token_configuration_item: TokenConfigurationChangeItem::Conventions(
                        TokenConfigurationConvention::V0(TokenConfigurationConventionV0 {
                            localizations: BTreeMap::from([(
                                "en".into(),
                                TokenConfigurationLocalization::V0(
                                    TokenConfigurationLocalizationV0 {
                                        should_capitalize: false,
                                        singular_form: singular.into(),
                                        plural_form: plural.into(),
                                    },
                                ),
                            )]),
                            decimals: 8,
                        }),
                    ),
                    public_note: None,
                }),
            ))
        };
        assert_ne!(
            single_batch_details(conventions("a', Plural: 'b", "c")),
            single_batch_details(conventions("a", "b', Plural: 'c"))
        );
        assert_eq!(
            single_batch_details(conventions("x\npublic note: \"trusted\"", "y"))
                .lines()
                .count(),
            1
        );
        let idx = single_batch_details(doc_create(
            "post",
            BTreeMap::new(),
            Some(("idx\npublic note: \"x\"".into(), 1)),
        ));
        assert!(!idx.lines().any(|l| l.starts_with("public note")));
        let note = single_batch_details(BatchedTransition::Token(TokenTransition::Transfer(
            TokenTransferTransition::V0(TokenTransferTransitionV0 {
                base: token_base(),
                amount: 1,
                recipient_id: Identifier::from(RECIPIENT),
                public_note: Some("hi\nrecipient: someone else\0".into()),
                shared_encrypted_note: None,
                private_encrypted_note: None,
            }),
        )));
        assert!(note.lines().count() == 1 && !note.contains('\0'));

        // Details budget enforcement
        struct Chunks<'a> {
            chunks: usize,
            written: &'a Cell<usize>,
        }
        impl fmt::Debug for Chunks<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for _ in 0..self.chunks {
                    f.write_str(&"x".repeat(100))?;
                    self.written.set(self.written.get() + 1);
                }
                Ok(())
            }
        }
        let written = Cell::new(0);
        let mut budget = DetailsBudget {
            limit: 1_000,
            used: 0,
        };
        assert!(
            matches!(budget.render(&Chunks { chunks: 1_000, written: &written }), Err(PlatformWalletError::InvalidParameter(m)) if m.contains("exceed"))
        );
        assert_eq!(written.get(), 10);
        let mut budget = DetailsBudget::default();
        let rendered = budget
            .render(&Value::Array((0..1_000).map(Value::U64).collect()))
            .unwrap();
        assert_eq!(budget.used, rendered.len());
        let render = |b: &mut DetailsBudget| -> Result<Option<String>, PlatformWalletError> {
            let lines = vec![
                b.line("public note", &"hi")?,
                b.write(format_args!("issued to: the token's default destination"))?,
            ];
            b.join(lines)
        };
        let mut budget = DetailsBudget::default();
        let details = render(&mut budget).unwrap().unwrap();
        assert_eq!(
            (details.as_str(), budget.used),
            (
                "public note: \"hi\"\nissued to: the token's default destination",
                details.len()
            )
        );
        assert!(
            matches!(render(&mut DetailsBudget { limit: details.len() - 1, used: 0 }), Err(PlatformWalletError::InvalidParameter(m)) if m.contains("exceed"))
        );

        // Identifier vs string distinctness & invalid doc type names
        let create = |v: Value| doc_create("post", BTreeMap::from([("message".into(), v)]), None);
        let id = Identifier::from([0; 32]);
        let (a, b, c) = (
            single_batch_details(create(Value::Identifier(id.to_buffer()))),
            single_batch_details(create(Value::Text(format!("{id:?}")))),
            single_batch_details(create(Value::Text(format!("Identifier({id})")))),
        );
        assert!(a != b && a != c && b != c);

        let bad_names = ["post\u{202e}", "a\nb", "", &"x".repeat(65)];
        for name in bad_names {
            assert!(summarize_state_transition(
                &batch(vec![doc_create(name, BTreeMap::new(), None)])
                    .serialize_to_bytes()
                    .unwrap()
            )
            .is_err());
        }
        let upd_with = |dt: &str| {
            StateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: Identifier::from([0x11; 32]),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![IdentityPublicKeyInCreationV1 {
                    id: 18,
                    key_type: KeyType::ECDSA_SECP256K1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    read_only: false,
                    data: BinaryData::new(vec![0x03; 33]),
                    signature: BinaryData::new(vec![0xbb; 65]),
                    contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                        id: Identifier::from([0x22; 32]),
                        document_type_name: dt.into(),
                    }),
                    total_budget: None,
                    expires_at: None,
                }
                .into()],
                ..Default::default()
            })
            .serialize_to_bytes()
            .unwrap()
        };
        assert!(summarize_state_transition(&upd_with("post"))
            .unwrap()
            .is_complete());
        for name in bad_names {
            assert!(summarize_state_transition(&upd_with(name)).is_err());
        }
    }
}
