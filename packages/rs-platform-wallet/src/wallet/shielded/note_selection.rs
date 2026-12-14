//! Greedy note selection for shielded spending operations.
//!
//! Selects unspent notes to cover a target amount plus fee, using a largest-first
//! strategy that minimizes the number of inputs (and thus the number of Orchard
//! actions and the overall transaction fee).

use super::store::ShieldedNote;
use crate::error::{PlatformWalletError, ShieldedFreshSelection};
use dpp::balances::credits::TokenAmount;
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::{
    compute_minimum_shielded_fee, compute_private_document_create_from_shielded_pool_fee,
    compute_shielded_identity_create_fee, compute_shielded_identity_top_up_fee,
    compute_shielded_unshield_fee, compute_shielded_withdrawal_fee,
    compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, is_allowed_identity_create_denomination,
    max_shielded_actions_per_transition, SerializedAction,
};
use dpp::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::methods::TokenShieldedTransferWithShieldedFeeTransitionMethodsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::methods::TokenUnshieldWithShieldedFeeTransitionMethodsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::{validate_state_transition_size, StateTransition, StateTransitionType};
use dpp::version::PlatformVersion;
use dpp::withdrawal::{max_withdrawal_amount_with_core_fee, preflight_shielded_withdrawal};
use dpp::ProtocolError;
use grovedb_commitment_tree::Proof;
use sha2::{Digest, Sha256};

/// Orchard actions in a `TokenPurchaseFromShieldedPool`'s token bundle: its one output (the
/// bought tokens' note) with spends disabled, which Orchard pads to its two-action minimum.
const TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS: usize = 2;

/// The fee of a `TokenPurchaseFromShieldedPool` (type 28) whose credit pool fee bundle has
/// `fee_actions` actions, paid on top of the price: the consensus formula over the token
/// bundle's two actions and the fee bundle's.
pub fn compute_token_purchase_from_pool_fee(
    fee_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_token_purchase_from_shielded_pool_fee(
        TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS,
        fee_actions,
        platform_version,
    )
}

/// Refuse a `TokenPurchaseFromShieldedPool` token count its basic structure validation refuses
/// (DPP's `is_valid_token_count`: zero, or above [`MAX_DISTRIBUTION_PARAM`]). Store- and
/// network-free, so a purchase is refused with it before anything is reserved or asked.
pub(crate) fn ensure_token_purchase_count(
    token_count: TokenAmount,
) -> Result<(), PlatformWalletError> {
    if !TokenPurchaseFromShieldedPoolTransitionV0::is_valid_token_count(token_count) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a shielded token purchase buys from 1 to {MAX_DISTRIBUTION_PARAM} tokens, not \
             {token_count}"
        )));
    }
    Ok(())
}

/// Refuse a `TokenUnshieldWithShieldedFee` amount its basic structure validation refuses (DPP's
/// `is_valid_amount`: zero, or above [`MAX_DISTRIBUTION_PARAM`], the most one transition moves
/// out of a token pool). The unshield an identity pays for (`TokenTransition::Unshield`) is
/// held to the same bound by its own structure validation and is refused with this too. A
/// token shielded transfer moves nothing out of the pool and has no such bound. Store- and
/// network-free, so an unshield is refused with it before anything is reserved or proved.
pub(crate) fn ensure_token_unshield_amount(amount: TokenAmount) -> Result<(), PlatformWalletError> {
    if !TokenUnshieldWithShieldedFeeTransitionV0::is_valid_amount(amount) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a token unshield moves from 1 to {MAX_DISTRIBUTION_PARAM} tokens, not {amount}"
        )));
    }
    Ok(())
}

/// Refuse a `TokenTransition::BurnFromPool` amount its basic structure validation refuses:
/// zero, or above [`MAX_DISTRIBUTION_PARAM`], the bound an unshield is held to
/// ([`ensure_token_unshield_amount`], whose reading of it this takes). Store- and
/// network-free, so a burn is refused with it before anything is reserved or proved.
pub(crate) fn ensure_token_burn_from_pool_amount(
    amount: TokenAmount,
) -> Result<(), PlatformWalletError> {
    if !TokenUnshieldWithShieldedFeeTransitionV0::is_valid_amount(amount) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a token burn from its pool destroys from 1 to {MAX_DISTRIBUTION_PARAM} tokens, not \
             {amount}"
        )));
    }
    Ok(())
}

/// The serialized size of a `TokenPurchaseFromShieldedPool` whose fee bundle has `fee_actions`
/// actions, with every variable field at its largest: the two bundles' actions and proofs (each
/// of the canonical length Orchard gives a proof over its actions, [`Proof::expected_proof_size`])
/// and the amounts at `u64::MAX`.
fn token_purchase_wire_size(fee_actions: usize) -> Result<u64, ProtocolError> {
    let action = SerializedAction {
        nullifier: [0; 32],
        rk: [0; 32],
        cmx: [0; 32],
        encrypted_note: vec![0; ENCRYPTED_NOTE_SIZE],
        cv_net: [0; 32],
        spend_auth_sig: [0; 64],
    };
    let proof = |actions: usize| vec![0u8; Proof::expected_proof_size(actions)];
    let transition = StateTransition::TokenPurchaseFromShieldedPool(
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: Identifier::from([0xFF; 32]),
            token_contract_position: u16::MAX,
            token_id: Identifier::from([0xFF; 32]),
            token_count: u64::MAX,
            total_agreed_price: u64::MAX,
            token_actions: vec![action.clone(); TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS],
            token_anchor: [0xFF; 32],
            token_proof: proof(TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS),
            token_binding_signature: [0xFF; 64],
            fee_actions: vec![action; fee_actions],
            fee_anchor: [0xFF; 32],
            fee_proof: proof(fee_actions),
            fee_binding_signature: [0xFF; 64],
            credit_amount: u64::MAX,
        }),
    );
    Ok(transition.serialize_to_bytes()?.len() as u64)
}

/// The most credit pool notes a `TokenPurchaseFromShieldedPool`'s fee bundle may spend at
/// `platform_version`: the fee bundle has `max(notes, 2)` actions, each bundle at most
/// `max_shielded_transition_actions`, and the transition must fit `max_state_transition_size`,
/// which every node and DAPI enforce. Through protocol version 15 the size binds first: the
/// token bundle's two-action proof and a four-action fee proof alone take 19,072 of the 20,480
/// bytes, so a purchase pays from three notes at most. From protocol version 16 a transition
/// is up to 65,535 bytes and the action cap binds: sixteen notes. A purchase needing more is
/// refused before anything is reserved or proved.
pub fn max_token_purchase_fee_notes(
    platform_version: &PlatformVersion,
) -> Result<usize, ProtocolError> {
    let max_actions = usize::from(
        platform_version
            .system_limits
            .max_shielded_transition_actions,
    );
    let mut fitting = 0;
    for notes in 1..=max_actions {
        let size = token_purchase_wire_size(notes.max(2))?;
        if validate_state_transition_size(size, platform_version).is_err() {
            break;
        }
        fitting = notes;
    }
    Ok(fitting)
}

/// Orchard actions in the token bundle of a token pool spend paid from the credit pool (types 26
/// and 27) that spends `token_notes` token notes: Orchard pads a bundle to two actions, and the
/// bundle has at most two outputs (the payment and the change), so the spends decide the count
/// from two up.
pub fn token_pool_spend_token_actions(token_notes: usize) -> usize {
    token_notes.max(2)
}

/// Which token pool spend paid from the credit pool a transition is: the two differ in what
/// their token bundle does, what their fee writes outside the pools, and their wire size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenPoolSpendKind {
    /// `TokenShieldedTransferWithShieldedFee` (type 26): tokens move within the pool.
    ShieldedTransfer,
    /// `TokenUnshieldWithShieldedFee` (type 27): tokens leave the pool into an identity's
    /// balance.
    Unshield,
}

impl TokenPoolSpendKind {
    /// The consensus fee of this kind with `token_actions` and `fee_actions` actions.
    pub fn fee(
        self,
        token_actions: usize,
        fee_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match self {
            Self::ShieldedTransfer => compute_token_shielded_transfer_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            ),
            Self::Unshield => compute_token_unshield_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            ),
        }
    }

    /// The serialized size of this kind with `token_actions` and `fee_actions` actions at
    /// `platform_version`, every variable field at its largest: the actions, the proofs at the
    /// canonical length Orchard gives a proof over them ([`Proof::expected_proof_size`]) and the
    /// amounts at `u64::MAX`. The sample is built by DPP's own constructor, which picks the wire
    /// generation from `platform_version` as it does for the real transition.
    fn wire_size(
        self,
        token_actions: usize,
        fee_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<u64, ProtocolError> {
        let proof = |actions: usize| vec![0u8; Proof::expected_proof_size(actions)];
        let transition = match self {
            Self::ShieldedTransfer => {
                TokenShieldedTransferWithShieldedFeeTransition::try_from_bundles(
                    Identifier::from([0xFF; 32]),
                    u16::MAX,
                    Identifier::from([0xFF; 32]),
                    vec![largest_action(); token_actions],
                    [0xFF; 32],
                    proof(token_actions),
                    [0xFF; 64],
                    vec![largest_action(); fee_actions],
                    [0xFF; 32],
                    proof(fee_actions),
                    [0xFF; 64],
                    u64::MAX,
                    platform_version,
                )?
            }
            Self::Unshield => TokenUnshieldWithShieldedFeeTransition::try_from_bundles(
                Identifier::from([0xFF; 32]),
                u16::MAX,
                Identifier::from([0xFF; 32]),
                Identifier::from([0xFF; 32]),
                u64::MAX,
                vec![largest_action(); token_actions],
                [0xFF; 32],
                proof(token_actions),
                [0xFF; 64],
                vec![largest_action(); fee_actions],
                [0xFF; 32],
                proof(fee_actions),
                [0xFF; 64],
                u64::MAX,
                platform_version,
            )?,
        };
        Ok(transition.serialize_to_bytes()?.len() as u64)
    }

    /// The most token notes this kind's token bundle may spend at `platform_version`, with a
    /// one-note fee bundle: each bundle has at most `max_shielded_transition_actions` actions,
    /// and the transition must fit `max_state_transition_size`, which every node and DAPI
    /// enforce. A spend needing more is refused before anything is reserved.
    pub fn max_token_notes(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<usize, ProtocolError> {
        let mut fitting = 0;
        for notes in 1..=max_bundle_actions(platform_version) {
            let size =
                self.wire_size(token_pool_spend_token_actions(notes), 2, platform_version)?;
            if validate_state_transition_size(size, platform_version).is_err() {
                break;
            }
            fitting = notes;
        }
        Ok(fitting)
    }

    /// The most credit pool notes this kind's fee bundle may spend next to a token bundle of
    /// `token_actions` actions: the fee bundle has `max(notes, 2)` actions.
    pub fn max_fee_notes(
        self,
        token_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<usize, ProtocolError> {
        let mut fitting = 0;
        for notes in 1..=max_bundle_actions(platform_version) {
            let size = self.wire_size(token_actions, notes.max(2), platform_version)?;
            if validate_state_transition_size(size, platform_version).is_err() {
                break;
            }
            fitting = notes;
        }
        Ok(fitting)
    }
}

/// A serialized action with every field at its largest.
pub(super) fn largest_action() -> SerializedAction {
    SerializedAction {
        nullifier: [0; 32],
        rk: [0; 32],
        cmx: [0; 32],
        encrypted_note: vec![0; ENCRYPTED_NOTE_SIZE],
        cv_net: [0; 32],
        spend_auth_sig: [0; 64],
    }
}

/// The most actions one shielded bundle may carry at `platform_version`.
pub(super) fn max_bundle_actions(platform_version: &PlatformVersion) -> usize {
    usize::from(
        platform_version
            .system_limits
            .max_shielded_transition_actions,
    )
}

/// Which consensus fee formula the wallet must reserve notes against for a spend.
///
/// The flat shielded fee charged at execution time differs by transition: ShieldedTransfer is
/// carved with [`compute_minimum_shielded_fee`] (the base), Unshield with
/// [`compute_shielded_unshield_fee`] (the base PLUS the flat `AddBalanceToAddress` output-write
/// cost), and ShieldedWithdrawal with [`compute_shielded_withdrawal_fee`] (the base PLUS the flat
/// Core withdrawal-document storage cost). Note selection must reserve against the SAME formula the
/// builder/consensus will charge, otherwise it under-funds the spend (the builder then rejects
/// it, or — in debug — the `fee_used == exact_fee` assertion fails).
///
/// `IdentityCreate` is the odd one out: it uses the EXACT-EQUALITY model (like ShieldedTransfer's
/// `value_balance`), where the whole `denomination` leaves the pool and the metered fee is taken
/// FROM the denomination at execution — so its fee is *not* added on top of the amount during note
/// selection. The variant still carries the fee formula so the offline `denomination >= fee` gate
/// (the only way the new identity ends up with a non-negative balance) can be checked. Its fee
/// additionally depends on the number of identity public keys, so the variant carries `num_keys`.
/// Use [`select_notes_for_denomination`] (not [`select_notes_with_fee`]) for this kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedFeeKind {
    /// `compute_minimum_shielded_fee` — ShieldedTransfer (the base).
    Base,
    /// `compute_shielded_unshield_fee` — Unshield (adds the flat `AddBalanceToAddress` output-write cost).
    Unshield,
    /// `compute_shielded_withdrawal_fee` — ShieldedWithdrawal (adds the flat withdrawal-document cost).
    Withdrawal,
    /// `compute_shielded_identity_create_fee` — IdentityCreateFromShieldedPool. Exact-equality
    /// model: the fee is metered FROM the denomination, not added to the selection target. Carries
    /// the identity's public-key count (the fee scales with it).
    IdentityCreate {
        /// Number of public keys in the new identity (the fee scales per key).
        num_keys: usize,
    },
    /// `compute_shielded_identity_top_up_fee`: IdentityTopUpFromShieldedPool (base plus the flat
    /// identity-balance write cost, the Unshield model with an identity as the output).
    IdentityTopUp,
    /// `compute_private_document_create_from_shielded_pool_fee`:
    /// PrivateDocumentCreateFromShieldedPool (base plus, per entry, its storage and the flat
    /// processing fee). Nothing leaves the pool but the fee, so the amount selected for is 0.
    PrivateDocumentCreate {
        /// How many entries the transition appends.
        entry_count: usize,
        /// The bytes of each, the private type's `entrySize`.
        entry_size: u32,
    },
    /// [`compute_token_purchase_from_pool_fee`]: TokenPurchaseFromShieldedPool. The action count
    /// is the credit pool fee bundle's, which spends the selected notes and always carries a
    /// change output, so it is `max(selected, 2)` as for any spend with change. The price is the
    /// amount selected for, the fee comes on top.
    TokenPurchase,
    /// A token pool spend paid from the credit pool (types 26 and 27,
    /// [`TokenPoolSpendKind::fee`]). The action count is the credit pool fee bundle's,
    /// `max(selected, 2)`; nothing but the fee leaves the credit pool, so the amount selected
    /// for is 0.
    TokenPoolSpend {
        /// Which spend it is.
        kind: TokenPoolSpendKind,
        /// The token bundle's action count ([`token_pool_spend_token_actions`]).
        token_actions: usize,
    },
}

impl ShieldedFeeKind {
    /// Whether [`select_notes_with_fee`] refuses a selection over
    /// [`max_shielded_actions_per_transition`] for this kind with
    /// [`PlatformWalletError::ShieldedSpendTooManyNotes`]: the four credit spends a
    /// [`ShieldedSpendPlan`] covers. Every other kind keeps its own cap (a token purchase's and a
    /// token pool spend's `max_notes`, [`PlatformWalletError::ShieldedTooManyNotes`]).
    fn capped_per_transition(self) -> bool {
        matches!(
            self,
            ShieldedFeeKind::Base
                | ShieldedFeeKind::Unshield
                | ShieldedFeeKind::Withdrawal
                | ShieldedFeeKind::IdentityTopUp
        )
    }

    /// Compute the flat shielded fee for `num_actions` under this transition's formula.
    pub(super) fn compute(
        self,
        num_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match self {
            ShieldedFeeKind::Base => compute_minimum_shielded_fee(num_actions, platform_version),
            ShieldedFeeKind::Unshield => {
                compute_shielded_unshield_fee(num_actions, platform_version)
            }
            ShieldedFeeKind::Withdrawal => {
                compute_shielded_withdrawal_fee(num_actions, platform_version)
            }
            ShieldedFeeKind::IdentityCreate { num_keys } => {
                compute_shielded_identity_create_fee(num_actions, num_keys, platform_version)
            }
            ShieldedFeeKind::IdentityTopUp => {
                compute_shielded_identity_top_up_fee(num_actions, platform_version)
            }
            ShieldedFeeKind::PrivateDocumentCreate {
                entry_count,
                entry_size,
            } => compute_private_document_create_from_shielded_pool_fee(
                num_actions,
                entry_count,
                entry_size,
                platform_version,
            ),
            ShieldedFeeKind::TokenPurchase => {
                compute_token_purchase_from_pool_fee(num_actions, platform_version)
            }
            ShieldedFeeKind::TokenPoolSpend {
                kind,
                token_actions,
            } => kind.fee(token_actions, num_actions, platform_version),
        }
    }
}

/// Select unspent notes to cover `amount + fee` using a greedy algorithm.
///
/// Notes are sorted by value descending and accumulated until the target is met.
/// This minimizes the number of inputs, which keeps the Orchard action count low
/// and reduces proof generation time and fees.
///
/// # Errors
///
/// Returns `PlatformWalletError::ShieldedInsufficientBalance` if the total
/// unspent value is less than the required amount.
pub fn select_notes(
    unspent: &[ShieldedNote],
    amount: u64,
    fee: u64,
) -> Result<Vec<&ShieldedNote>, PlatformWalletError> {
    // Filter out any spent notes defensively (caller should pass unspent only,
    // but this prevents double-spend if called with get_all_notes()).
    let unspent_only: Vec<&ShieldedNote> = unspent.iter().filter(|n| !n.is_spent).collect();

    if unspent_only.is_empty() {
        return Err(PlatformWalletError::ShieldedNoUnspentNotes);
    }

    let required = amount.checked_add(fee).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError("amount + fee overflows u64".to_string())
    })?;

    // Checked accumulation: a corrupt/crafted store could otherwise overflow u64 (legitimate note
    // values sum to at most the bounded credit supply, but never trust the store blindly).
    let total_available = unspent_only
        .iter()
        .try_fold(0u64, |acc, n| acc.checked_add(n.value))
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "shielded note values sum overflows u64".to_string(),
            )
        })?;
    if total_available < required {
        return Err(PlatformWalletError::ShieldedInsufficientBalance {
            available: total_available,
            required,
        });
    }

    // Sort by value descending (largest first)
    let mut sorted = unspent_only;
    sorted.sort_by_key(|note| std::cmp::Reverse(note.value));

    let mut selected = Vec::new();
    let mut accumulated = 0u64;

    for note in sorted {
        // Cannot overflow (the full-set sum above already succeeded), but stay checked for clarity.
        accumulated = accumulated.checked_add(note.value).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "selected shielded note values sum overflows u64".to_string(),
            )
        })?;
        selected.push(note);
        if accumulated >= required {
            break;
        }
    }

    Ok(selected)
}

/// Select the fewest largest notes that cover `amount` plus their own fee.
///
/// The fee depends on the number of actions, which depends on the number of selected notes, so
/// the largest-first prefixes are tried in turn and the first whose sum covers `amount` plus the
/// fee for its own action count (at least `min_actions`) is selected.
///
/// For the four credit spends a [`ShieldedSpendPlan`] covers, one transition spends at most
/// [`max_shielded_actions_per_transition`] notes: an amount that only more notes than that would
/// cover is refused with [`PlatformWalletError::ShieldedSpendTooManyNotes`]. Other kinds are
/// capped by their callers.
///
/// `fee_kind` selects which consensus fee formula to reserve against: pass
/// [`ShieldedFeeKind::Withdrawal`] for a ShieldedWithdrawal (so the flat Core
/// withdrawal-document cost is reserved too), [`ShieldedFeeKind::Unshield`] for an Unshield (so the
/// flat `AddBalanceToAddress` output-write cost is reserved too), and [`ShieldedFeeKind::Base`] for
/// ShieldedTransfer. This MUST match the fee the builder/consensus will charge, otherwise the spend
/// is under-funded.
///
/// Returns the selected notes, total input value, and the exact fee.
pub fn select_notes_with_fee<'a>(
    unspent: &'a [ShieldedNote],
    amount: u64,
    min_actions: usize,
    fee_kind: ShieldedFeeKind,
    platform_version: &PlatformVersion,
) -> Result<(Vec<&'a ShieldedNote>, u64, u64), PlatformWalletError> {
    let sorted = spendable_largest_first(unspent)?;
    let max_notes = max_notes_per_transition(platform_version);
    let mut total = 0u64;
    let mut required = amount;
    for (index, note) in sorted.iter().enumerate() {
        // Checked: a corrupt/crafted store could otherwise overflow u64.
        total = total.checked_add(note.value).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "shielded note values sum overflows u64".to_string(),
            )
        })?;
        let count = index + 1;
        // The transition carries this many actions: the fee is priced at it and the size
        // limit admits it, so a quote never prices actions that cannot fit.
        let actions = count.max(min_actions);
        let fee = fee_kind
            .compute(actions, platform_version)
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        required = amount.checked_add(fee).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError("amount + fee overflows u64".to_string())
        })?;
        if total >= required {
            if fee_kind.capped_per_transition() && actions > max_notes {
                return Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                    needed: actions,
                    max: max_notes,
                });
            }
            let mut sorted = sorted;
            sorted.truncate(count);
            return Ok((sorted, total, fee));
        }
    }
    Err(PlatformWalletError::ShieldedInsufficientBalance {
        available: total,
        required,
    })
}

/// The unspent notes of `unspent`, largest first (equal values by nullifier, ascending); [`PlatformWalletError::ShieldedNoUnspentNotes`]
/// when there are none.
fn spendable_largest_first(
    unspent: &[ShieldedNote],
) -> Result<Vec<&ShieldedNote>, PlatformWalletError> {
    // Filter out any spent notes defensively (callers pass unspent notes only).
    let mut sorted: Vec<&ShieldedNote> = unspent.iter().filter(|n| !n.is_spent).collect();
    if sorted.is_empty() {
        return Err(PlatformWalletError::ShieldedNoUnspentNotes);
    }
    // Equal values order by nullifier, so the selection does not depend on the store's order.
    sorted.sort_by(|a, b| b.value.cmp(&a.value).then(a.nullifier.cmp(&b.nullifier)));
    Ok(sorted)
}

/// How many notes one shielded transition spends at most: one action per note, as many as fit
/// the transition size limit.
fn max_notes_per_transition(platform_version: &PlatformVersion) -> usize {
    usize::from(max_shielded_actions_per_transition(platform_version))
}

/// The most a sweep of `unspent` can send: over the largest-first prefixes one transition can
/// spend, the greatest sum minus the fee for that prefix. A note joins only when it adds more
/// than the fee for its action, and the fewest notes win a tie, so [`select_notes_with_fee`]
/// for the returned amount selects exactly that prefix.
fn sweep_amount(
    unspent: &[ShieldedNote],
    fee_kind: ShieldedFeeKind,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    let sorted = spendable_largest_first(unspent)?;
    let max_notes = max_notes_per_transition(platform_version);
    let mut total = 0u64;
    let mut best: Option<Credits> = None;
    for (index, note) in sorted.iter().take(max_notes).enumerate() {
        total = total.checked_add(note.value).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "shielded note values sum overflows u64".to_string(),
            )
        })?;
        let actions = (index + 1).max(SPEND_MIN_ACTIONS);
        if actions > max_notes {
            break;
        }
        let fee = fee_kind
            .compute(actions, platform_version)
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        if let Some(sent) = total.checked_sub(fee).filter(|sent| *sent > 0) {
            if best.is_none_or(|best| sent > best) {
                best = Some(sent);
            }
        }
    }
    match best {
        Some(amount) => Ok(amount),
        None => {
            let fee = fee_kind
                .compute(SPEND_MIN_ACTIONS, platform_version)
                .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available: total,
                required: fee.saturating_add(1),
            })
        }
    }
}

/// The minimum Orchard action count of an amount-based spend: one spend plus the recipient
/// output, so a single note is still charged for two actions.
pub const SPEND_MIN_ACTIONS: usize = 2;

/// An amount-based spend from the shielded pool, whose fee depends on the notes it selects.
///
/// `IdentityCreateFromShieldedPool` is not one: its whole denomination leaves the pool and the
/// fee is metered from it at execution ([`select_notes_for_denomination`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedSpendKind {
    /// ShieldedTransfer to an Orchard address.
    Transfer,
    /// Unshield to a Platform address.
    Unshield,
    /// ShieldedWithdrawal to a Core address at a Core fee rate: the rate fixes what the Core
    /// fee takes from the amount reserved for Core, so it is part of the plan.
    Withdrawal {
        /// The Core asset-unlock fee rate, in duffs per byte.
        core_fee_per_byte: u32,
    },
    /// IdentityTopUpFromShieldedPool.
    IdentityTopUp,
}

impl ShieldedSpendKind {
    /// The fee formula the spend reserves its notes against.
    pub fn fee_kind(self) -> ShieldedFeeKind {
        match self {
            ShieldedSpendKind::Transfer => ShieldedFeeKind::Base,
            ShieldedSpendKind::Unshield => ShieldedFeeKind::Unshield,
            ShieldedSpendKind::Withdrawal { .. } => ShieldedFeeKind::Withdrawal,
            ShieldedSpendKind::IdentityTopUp => ShieldedFeeKind::IdentityTopUp,
        }
    }

    /// The state transition the spend executes as. Its active protocol versions are DPP's
    /// (`StateTransitionType::fixed_active_version_range`), the ones consensus applies.
    fn transition_type(self) -> StateTransitionType {
        match self {
            ShieldedSpendKind::Transfer => StateTransitionType::ShieldedTransfer,
            ShieldedSpendKind::Unshield => StateTransitionType::Unshield,
            ShieldedSpendKind::Withdrawal { .. } => StateTransitionType::ShieldedWithdrawal,
            ShieldedSpendKind::IdentityTopUp => StateTransitionType::IdentityTopUpFromShieldedPool,
        }
    }

    fn tag(self) -> u8 {
        match self {
            ShieldedSpendKind::Transfer => 0,
            ShieldedSpendKind::Unshield => 1,
            ShieldedSpendKind::Withdrawal { .. } => 2,
            ShieldedSpendKind::IdentityTopUp => 3,
        }
    }
}

/// What a planned spend sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedSpendAmount {
    /// Exactly this many credits reach the recipient; the fee comes on top.
    Exact(Credits),
    /// As much as the notes can send: the largest notes that add more than their action's fee,
    /// up to what one transition spends; the recipient gets their sum minus their fee.
    Sweep,
}

/// A spend's note selection made ahead of the spend, with the exact fee it pays.
///
/// Made by [`plan_spend`] from the same selection the spend runs; nothing is reserved. A spend
/// given the plan's [`digest`](Self::digest) refuses with
/// [`PlatformWalletError::ShieldedPlanChanged`] when its own selection differs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldedSpendPlan {
    pub kind: ShieldedSpendKind,
    /// What the spend reserves for the recipient: the amount sent, or for a withdrawal the
    /// reserve for Core, of which the Core fee is taken.
    pub amount: Credits,
    /// What the recipient receives. The amount, except for a withdrawal: there it is a quote
    /// at the plan's protocol version, in credits, of the output DPP pays for the reserve: the
    /// reserve truncated to whole duffs, with no Core fee taken from it at protocol versions 12
    /// and 13, and minus the Core fee at the kind's rate from 14. The spend checks `amount` and
    /// `fee`, not this: Drive-ABCI pays a queued withdrawal at the version of the block that
    /// pools it, so one pooled after an upgrade can pay a different output.
    pub recipient_amount: Credits,
    /// The exact fee for the selected notes.
    pub fee: Credits,
    /// The sum of the selected notes.
    pub total_input: Credits,
    /// The selected notes' nullifiers, sorted.
    pub nullifiers: Vec<[u8; 32]>,
    /// Commits to the protocol version the fee was priced at, the kind (a withdrawal's Core
    /// fee rate too), the amount, the fee and the selected notes.
    pub digest: [u8; 32],
}

/// The digest a plan commits to: everything its price depends on, the protocol version it was
/// priced at included, so that a spend at another version refuses it even at an equal fee.
/// Every field after the domain tag is fixed width. `nullifiers` must be sorted.
fn spend_digest(
    kind: ShieldedSpendKind,
    amount: Credits,
    fee: Credits,
    nullifiers: &[[u8; 32]],
    platform_version: &PlatformVersion,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"shielded-spend-plan");
    hasher.update(platform_version.protocol_version.to_le_bytes());
    hasher.update([kind.tag()]);
    if let ShieldedSpendKind::Withdrawal { core_fee_per_byte } = kind {
        hasher.update(core_fee_per_byte.to_le_bytes());
    }
    hasher.update(amount.to_le_bytes());
    hasher.update(fee.to_le_bytes());
    for nullifier in nullifiers {
        hasher.update(nullifier);
    }
    hasher.finalize().into()
}

/// Refuse a withdrawal `amount` (the reserve for Core) that DPP's shared preflight refuses at
/// `core_fee_per_byte` and `platform_version`: a rate that cannot execute, or a reserve outside
/// the bounds ([`PlatformWalletError::ShieldedWithdrawalAmountOutOfRange`]). Returns what the
/// recipient receives, the rounded output DPP pays; the reserve itself stays the gross debit.
/// Store-free, so callers can run it before reserving any note.
pub(crate) fn ensure_withdrawal_amount_in_range(
    amount: Credits,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    match preflight_shielded_withdrawal(amount, core_fee_per_byte, platform_version) {
        Ok(reserve) => Ok(reserve.output_credits()),
        Err(ConsensusError::BasicError(BasicError::WithdrawalBelowMinAmountError(error))) => {
            Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange {
                amount,
                min: error.min_amount(),
                max: error.max_amount(),
            })
        }
        Err(ConsensusError::BasicError(
            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error),
        )) => Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange {
            amount,
            min: error.min_amount(),
            max: error.max_amount(),
        }),
        Err(error) => Err(PlatformWalletError::ShieldedBuildError(error.to_string())),
    }
}

impl ShieldedSpendPlan {
    fn new(
        kind: ShieldedSpendKind,
        amount: Credits,
        recipient_amount: Credits,
        fee: Credits,
        total_input: Credits,
        mut nullifiers: Vec<[u8; 32]>,
        platform_version: &PlatformVersion,
    ) -> Self {
        nullifiers.sort_unstable();
        Self {
            kind,
            amount,
            recipient_amount,
            fee,
            total_input,
            digest: spend_digest(kind, amount, fee, &nullifiers, platform_version),
            nullifiers,
        }
    }

    /// How many notes the spend consumes.
    pub fn note_count(&self) -> usize {
        self.nullifiers.len()
    }

    /// What leaves the pool: the amount plus the fee (any rest returns as change).
    pub fn total_debited(&self) -> Credits {
        // Selection guarantees `amount + fee <= total_input`, so this cannot overflow.
        self.amount.saturating_add(self.fee)
    }
}

/// Plan a `kind` spend of `amount` from `unspent`: the notes the spend would select
/// ([`select_notes_with_fee`] at [`SPEND_MIN_ACTIONS`]) and their exact fee.
///
/// A [`ShieldedSpendAmount::Sweep`] sends the most the notes one transition can spend send after
/// their fee ([`sweep_amount`]); the plan selects exactly those notes. A withdrawal sweep is
/// capped at the largest withdrawal the protocol accepts.
///
/// The spend's transition must be active at `platform_version` ([`ensure_spend_kind_active`]).
///
/// A withdrawal must pass DPP's shared preflight ([`ensure_withdrawal_amount_in_range`]): a rate
/// that cannot execute is refused, and an amount outside the protocol bounds is
/// [`PlatformWalletError::ShieldedWithdrawalAmountOutOfRange`]. The plan's `amount` stays the
/// gross reserve, which the spend checks with the fee. Its `recipient_amount` is a quote of the
/// output DPP pays at `platform_version`, not checked by the spend: protocol versions 12 and 13
/// truncate the reserve to whole duffs and take no Core fee from it, 14 also takes the Core fee,
/// and a withdrawal still queued when a later version pools it is paid at that version.
///
/// Errors are the bare diagnostics, so their [`payment_delivery`](PlatformWalletError::payment_delivery)
/// is the variant's own class: a zero amount or a spend kind not active at `platform_version`
/// reads `MaybeSent`, although planning sends nothing. A caller that needs the operation's
/// delivery class calls [`PlatformWallet::shielded_plan_spend`](crate::PlatformWallet::shielded_plan_spend),
/// which reports every planning failure as `NotSent`.
pub fn plan_spend(
    unspent: &[ShieldedNote],
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
    platform_version: &PlatformVersion,
) -> Result<ShieldedSpendPlan, PlatformWalletError> {
    ensure_spend_kind_active(kind, platform_version)?;
    let fee_kind = kind.fee_kind();
    let amount = match amount {
        ShieldedSpendAmount::Exact(amount) => amount,
        ShieldedSpendAmount::Sweep => {
            let sweep = sweep_amount(unspent, fee_kind, platform_version)?;
            match kind {
                // Capped at the most a withdrawal may reserve at its rate, so the plan stays
                // executable.
                ShieldedSpendKind::Withdrawal { core_fee_per_byte } => sweep.min(
                    max_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
                        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?,
                ),
                ShieldedSpendKind::Transfer
                | ShieldedSpendKind::Unshield
                | ShieldedSpendKind::IdentityTopUp => sweep,
            }
        }
    };
    ensure_positive_amount(amount)?;
    let recipient_amount = match kind {
        ShieldedSpendKind::Withdrawal { core_fee_per_byte } => {
            ensure_withdrawal_amount_in_range(amount, core_fee_per_byte, platform_version)?
        }
        ShieldedSpendKind::Transfer
        | ShieldedSpendKind::Unshield
        | ShieldedSpendKind::IdentityTopUp => amount,
    };
    let (selected, total_input, fee) = select_notes_with_fee(
        unspent,
        amount,
        SPEND_MIN_ACTIONS,
        fee_kind,
        platform_version,
    )?;
    Ok(ShieldedSpendPlan::new(
        kind,
        amount,
        recipient_amount,
        fee,
        total_input,
        selected.iter().map(|n| n.nullifier).collect(),
        platform_version,
    ))
}

/// Refuse a spend whose fresh selection (`selected`, `fee` for `kind` and
/// `amount`, priced at `platform_version`) does not match the plan whose digest is `expected`.
/// Reads the borrowed selection only, so nothing is cloned for a selection it refuses.
pub(crate) fn ensure_plan_holds(
    expected: &[u8; 32],
    kind: ShieldedSpendKind,
    amount: Credits,
    fee: Credits,
    selected: &[&ShieldedNote],
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    if spend_digest(kind, amount, fee, &nullifiers, platform_version) != *expected {
        return Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: Some(ShieldedFreshSelection {
                fee,
                note_count: nullifiers.len(),
            }),
        });
    }
    Ok(())
}

/// Refuse a `kind` spend whose transition is not active at `platform_version`: consensus rejects
/// it there, so no plan or spend may be made for it. Store-free, so callers can run it before
/// reserving any note.
pub(crate) fn ensure_spend_kind_active(
    kind: ShieldedSpendKind,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let transition = kind.transition_type();
    let version = platform_version.protocol_version;
    // Every spend kind executes as a transition whose range does not depend on its contents, so
    // DPP answers before anything is built; an unanswered type is refused, never assumed active.
    let range = transition.fixed_active_version_range().ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "the active protocol versions of {transition} depend on its contents"
        ))
    })?;
    if !range.contains(&version) {
        // Below the range, its start is the version to reach; above it, its end is the last
        // version that accepts the transition, as Drive-ABCI reports it.
        let boundary = if version > *range.end() {
            *range.end()
        } else {
            *range.start()
        };
        return Err(PlatformWalletError::ShieldedBuildError(
            StateTransitionNotActiveError::new(transition.to_string(), version, boundary)
                .to_string(),
        ));
    }
    Ok(())
}

/// Reject a zero spend `amount`. Lock-free, so callers can run it before taking the store lock
/// or `shield_guard`.
pub(crate) fn ensure_positive_amount(amount: u64) -> Result<(), PlatformWalletError> {
    if amount == 0 {
        return Err(PlatformWalletError::ShieldedBuildError(
            "amount must be > 0".to_string(),
        ));
    }
    Ok(())
}

/// Reject a `denomination` outside the versioned `IdentityCreateFromShieldedPool` exit set.
///
/// Consensus only accepts members of that set, but rejects others at `validate_structure` — AFTER
/// the (expensive) Orchard build/prove — so callers gate here first. Every member is positive, so
/// this also rejects zero. Store-free, so callers can run it before taking the store lock.
pub(crate) fn ensure_allowed_denomination(
    denomination: u64,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    if !is_allowed_identity_create_denomination(denomination, platform_version) {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "denomination {denomination} is not a member of the allowed exit-denomination set \
             of protocol version {}",
            platform_version.protocol_version
        )));
    }
    Ok(())
}

/// Select notes for an `IdentityCreateFromShieldedPool` exit of exactly `denomination` credits.
///
/// Unlike [`select_notes_with_fee`], this uses the EXACT-EQUALITY model: the whole `denomination`
/// leaves the pool as the bundle's `value_balance`, and the metered fee is taken FROM the
/// denomination at execution (the new identity is created holding `denomination - fee`). So the
/// selection target is `denomination` itself — the fee is NOT added on top.
///
/// The function still computes the predicted `compute_shielded_identity_create_fee` (using the
/// resulting action count and `num_keys`) and rejects up-front if `denomination < predicted_fee`,
/// since that would create an identity with a negative/zero balance (consensus rejects
/// `total_fee >= denomination`). The predicted fee is informational — the authoritative fee is
/// metered at consensus — so a small drift between the predictor and the metered amount does not
/// affect selection (the full denomination is reserved regardless).
///
/// Returns the selected notes, total input value, and the predicted fee.
pub fn select_notes_for_denomination<'a>(
    unspent: &'a [ShieldedNote],
    denomination: u64,
    min_actions: usize,
    num_keys: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<&'a ShieldedNote>, u64, u64), PlatformWalletError> {
    ensure_allowed_denomination(denomination, platform_version)?;

    // Target the denomination exactly — no fee added on top (exact-equality model).
    let selected = select_notes(unspent, denomination, 0)?;
    let total: u64 = selected.iter().map(|n| n.value).sum();
    let num_actions = selected.len().max(min_actions);
    let predicted_fee = ShieldedFeeKind::IdentityCreate { num_keys }
        .compute(num_actions, platform_version)
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;

    // The denomination must cover the metered fee, or the new identity would be created with a
    // non-positive balance (consensus rejects `total_fee >= denomination`). Gate on the predictor.
    if denomination <= predicted_fee {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "denomination {denomination} does not exceed the predicted identity-create fee \
             {predicted_fee}; the new identity would be created with a non-positive balance"
        )));
    }

    Ok((selected, total, predicted_fee))
}

#[cfg(test)]
mod tests;
