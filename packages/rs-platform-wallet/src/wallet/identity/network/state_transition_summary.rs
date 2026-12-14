//! What a state transition a dApp hands the wallet asks for, before the user
//! approves it (DashConnect `dash-st:` links / QRs, DashPay Connect `sign`).
//!
//! The wallet must never sign opaque bytes a web page hands it without showing
//! the user what they are. [`summarize_state_transition`] decodes any kind with
//! rs-dpp's exact untrusted decoder and returns a [`StateTransitionSummary`]:
//! the common fields every kind has, a typed summary for the kinds the approval
//! sheet describes, and a rendering of every material field the typed summary
//! does not cover. Nothing is refused on kind.
//!
//! This module does not sign and does not broadcast.

use std::fmt;

use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::KeyID;
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use dpp::state_transition::StateTransitionWitnessSigned;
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
    StateTransition, StateTransitionOwned, StateTransitionType, STATE_TRANSITION_MAX_ENCODED_BYTES,
};

use crate::error::PlatformWalletError;

/// Kinds some dApps send serialized on their own, without the
/// `StateTransition` variant tag in front (Yappr sends identity updates that
/// way, from wasm-dpp2's inner `toBytes()`).
pub const UNTAGGED_STATE_TRANSITION_KINDS: &[StateTransitionType] = &[
    StateTransitionType::IdentityUpdate,
    StateTransitionType::Batch,
];

/// What a state transition asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct StateTransitionSummary {
    /// `StateTransition::name()`, e.g. `IdentityUpdate`,
    /// `DocumentsBatch([Create, TokenTransfer])`, `MasternodeVote`.
    pub kind_name: String,
    /// The identity the transition acts for; `None` for the asset-lock-funded
    /// and shielded kinds.
    pub owner_id: Option<Identifier>,
    /// Whether the transition already carries a non-empty signature: its own
    /// signature, or for the kinds spending platform addresses any input
    /// witness. Kinds authorized only by a shielded proof report `false`. A
    /// `sign` request must arrive unsigned.
    pub is_signed: bool,
    /// Percentage added to the processing fee Platform charges (`65535` is
    /// about 656 times the base). Part of the signed bytes, so an approval
    /// sheet must show a non-zero value.
    pub user_fee_increase: UserFeeIncrease,
    /// The bytes that decoded, always tagged. These, not the input, are what
    /// a caller signs after approval.
    pub serialized: Vec<u8>,
    pub kind: StateTransitionSummaryKind,
}

impl StateTransitionSummary {
    /// Whether the typed summary shows every material field. When it does not,
    /// a wallet must render the `details` it carries before approval.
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

/// The typed part of a [`StateTransitionSummary`].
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
    /// A kind without a describer. `details` is the whole decoded transition.
    Other {
        details: String,
    },
}

/// The contract a data contract create or update registers.
#[derive(Debug, Clone, PartialEq)]
pub struct DataContractSummary {
    pub contract_id: Identifier,
    pub owner_id: Identifier,
    /// Document type names, in the contract's order.
    pub document_type_names: Vec<String>,
    /// The whole transition: the contract (schemas, tokens and their
    /// distribution rules, groups, keywords), and for a create the contract
    /// group it registers and the memberships it declares. Everything the
    /// names above do not show.
    pub details: String,
}

/// One transition inside a batch.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchedTransitionSummary {
    pub data_contract_id: Identifier,
    /// The rs-dpp action name (`Create`, `Transfer`, `DirectPurchase`, ...).
    pub action: String,
    pub target: BatchedTransitionTarget,
    /// Credits or tokens moved: a document purchase price or update-price
    /// value, a token transfer / mint / burn amount, or a direct purchase's
    /// total agreed price.
    pub amount: Option<u64>,
    /// The identity on the other side, read against `action`: a document
    /// transfer's new owner, a token transfer's recipient, a mint's issued-to
    /// identity, or the frozen identity of a freeze / unfreeze / destroy.
    pub recipient_id: Option<Identifier>,
    /// Tokens bought by a direct purchase.
    pub token_count: Option<u64>,
    /// The material fields `amount` / `recipient_id` / `token_count` do not
    /// cover, one per line (document data, a config change item, a price
    /// schedule, notes, group action info). `None` when there are none.
    pub details: Option<String>,
}

impl BatchedTransitionSummary {
    /// Whether `amount` / `recipient_id` / `token_count` show every material
    /// field; when not, `details` must be rendered before approval.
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

/// Decodes `bytes` and summarizes what they ask for.
///
/// Tagged `StateTransition` bytes and the untagged kinds in
/// [`UNTAGGED_STATE_TRANSITION_KINDS`] are accepted. Every framing is tried
/// with the exact decoder, which refuses leftover bytes, and exactly one must
/// decode: a payload that decodes under two is refused rather than described
/// under whichever was tried first, since the caller signs what the user was
/// shown.
pub fn summarize_state_transition(
    bytes: &[u8],
) -> Result<StateTransitionSummary, PlatformWalletError> {
    let (transition, serialized) = decode_state_transition(bytes, UNTAGGED_STATE_TRANSITION_KINDS)?;
    summarize(&transition, serialized)
}

/// Decodes `bytes` as a tagged `StateTransition` or as one of `untagged_kinds`
/// serialized on its own. Returns the transition and its tagged bytes.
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
                .map(|(transition, framing)| format!("{} ({framing})", transition.name()))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Document type names reach the approval sheet as their own field, unescaped. Consensus only
/// accepts `^[a-zA-Z0-9-_]{1,64}$`, so anything else is refused here rather than shown. Every
/// parser that projects a document type name for approval must apply it.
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
            // A key bound to one document type carries that type's name to the approval
            // sheet in its own field, like a batch row's document type.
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

/// Whether `transition` carries a non-empty signature or, for the kinds spending platform
/// addresses, any input witness; [`StateTransition::signature`] alone is `None` for those.
///
/// Every kind is listed, so a kind DPP adds later fails to compile here until someone decides
/// how it is authenticated, rather than reporting it unsigned.
fn carries_signature(transition: &StateTransition) -> bool {
    let has_witness = match transition {
        StateTransition::IdentityCreateFromAddresses(st) => !st.witnesses().is_empty(),
        StateTransition::IdentityTopUpFromAddresses(st) => !st.witnesses().is_empty(),
        StateTransition::AddressFundsTransfer(st) => !st.witnesses().is_empty(),
        StateTransition::AddressFundingFromAssetLock(st) => !st.witnesses().is_empty(),
        StateTransition::AddressCreditWithdrawal(st) => !st.witnesses().is_empty(),
        StateTransition::Shield(st) => !st.witnesses().is_empty(),
        // Authorized by the top-level signature, or (shielded kinds) by a shielded proof that
        // `signature()` does not report.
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

/// Total bytes of `details` one summary may render: 64 times the largest transition the decoder
/// accepts. Compact `Debug` of the densest values measured (a minimal token configuration) is
/// about 42 times its encoding, so a valid request fits; nested values cannot grow past the bound.
pub const MAX_DETAILS_BYTES: usize = 64 * STATE_TRANSITION_MAX_ENCODED_BYTES;

/// Renders `details` with compact `Debug`, which quotes and escapes every string a dApp controls,
/// under one byte budget for the whole summary: values, labels, fixed text and the newlines
/// joining lines are all charged. Formatting stops as soon as the budget is spent, and the
/// summary is refused rather than shown truncated.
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
    /// Formats `args` against the remaining budget.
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

    /// `<Debug of value>`.
    fn render(&mut self, value: &dyn fmt::Debug) -> Result<String, PlatformWalletError> {
        self.write(format_args!("{value:?}"))
    }

    /// `label: <Debug of value>`.
    fn line(&mut self, label: &str, value: &dyn fmt::Debug) -> Result<String, PlatformWalletError> {
        self.write(format_args!("{label}: {value:?}"))
    }

    /// `lines` joined by newlines, which are charged too; `None` when there are none.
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

/// `details` is the whole transition, not only its contract: a create transition also carries
/// the contract group it registers and the memberships it declares.
fn summarize_contract(
    contract: &DataContractInSerializationFormat,
    details: String,
) -> Result<DataContractSummary, PlatformWalletError> {
    // Schemas or typed definitions (format version 3, from protocol version 16) alike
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
            BatchedTransitionRef::Document(document) => {
                summarize_document_transition(document, budget)
            }
            BatchedTransitionRef::Token(token) => summarize_token_transition(token, budget),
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
        // Protocols through 14 cannot admit an erase. It carries no transfer amount or recipient.
        DocumentTransition::Erase(_) => (None, None),
        DocumentTransition::Create(_)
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
        // Shielded-pool operations carry notes, proofs and amounts with no typed projection: the
        // whole transition is rendered and the row is incomplete.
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
mod tests;
