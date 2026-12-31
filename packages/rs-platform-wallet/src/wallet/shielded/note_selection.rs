//! Greedy note selection for shielded spending operations.

use super::store::ShieldedNote;
use crate::error::{PlatformWalletError, ShieldedFreshSelection};
use crate::WalletResult;
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::TokenAmount;
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::archive_fee::private_document_create_fee;
use dpp::shielded::builder::pricing::{PoolSpend, SpendAmount};
use dpp::shielded::shielded_transition_archive_fee;
use dpp::shielded::{
    compute_minimum_shielded_fee, compute_private_document_create_from_shielded_pool_fee,
    compute_private_document_create_targets_fee, compute_shielded_identity_balance_write_fee,
    compute_shielded_identity_create_fee, compute_shielded_identity_top_up_fee,
    compute_shielded_unshield_fee, compute_shielded_withdrawal_fee,
    compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, is_allowed_identity_create_denomination,
    max_shielded_actions_per_transition, SerializedAction,
};
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::methods::TokenShieldedTransferWithShieldedFeeTransitionMethodsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::methods::TokenUnshieldWithShieldedFeeTransitionMethodsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::{validate_state_transition_size, StateTransition, StateTransitionType};
use dpp::util::witness_signature::identity_entry_len;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::withdrawal::{max_withdrawal_amount_with_core_fee, preflight_shielded_withdrawal};
use dpp::ProtocolError;
use grovedb_commitment_tree::Proof;
use sha2::{Digest, Sha256};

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

pub(crate) fn ensure_token_purchase_count(token_count: TokenAmount) -> WalletResult<()> {
    if !TokenPurchaseFromShieldedPoolTransitionV0::is_valid_token_count(token_count) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a shielded token purchase buys from 1 to {MAX_DISTRIBUTION_PARAM} tokens, not \
             {token_count}"
        )));
    }
    Ok(())
}

pub(crate) fn ensure_token_unshield_amount(amount: TokenAmount) -> WalletResult<()> {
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
pub(crate) fn ensure_token_burn_from_pool_amount(amount: TokenAmount) -> WalletResult<()> {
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
    /// The flat fee before archive storage for these two action counts.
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

pub(super) fn max_bundle_actions(platform_version: &PlatformVersion) -> usize {
    usize::from(
        platform_version
            .system_limits
            .max_shielded_transition_actions,
    )
}

/// The most stores one private document create appends to
/// (`max_private_document_targets_per_transition`), which a saved [`ShieldedFeeKind`] holds.
const MAX_PRIVATE_DOCUMENT_TARGETS: usize = 4;

/// How many entries of which size a private document create appends to each of its stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateDocumentTargetSizes {
    sizes: [(u32, u32); MAX_PRIVATE_DOCUMENT_TARGETS],
    len: usize,
}

impl PrivateDocumentTargetSizes {
    /// `sizes`, each store's entry count and entry size in order. `None` for none, or for more
    /// stores than a transition appends to.
    pub fn new(sizes: impl IntoIterator<Item = (u32, u32)>) -> Option<Self> {
        let mut kept = Self {
            sizes: [(0, 0); MAX_PRIVATE_DOCUMENT_TARGETS],
            len: 0,
        };
        for size in sizes {
            *kept.sizes.get_mut(kept.len)? = size;
            kept.len += 1;
        }
        (kept.len > 0).then_some(kept)
    }

    /// Each store's entry count and entry size, in order.
    pub fn as_slice(&self) -> &[(u32, u32)] {
        &self.sizes[..self.len]
    }
}

/// Which consensus fee formula the wallet must reserve notes against for a spend.
///
/// The flat shielded fee charged at execution time differs by transition: ShieldedTransfer is
/// carved with [`compute_minimum_shielded_fee`] (the base), Unshield with
/// [`compute_shielded_unshield_fee`] (the base PLUS the flat `AddBalanceToAddress` output-write
/// cost), and ShieldedWithdrawal with [`compute_shielded_withdrawal_fee`] (the base PLUS the flat
/// Core withdrawal-document storage cost and, from protocol version 16, the charge for the quorum's
/// threshold signature). Note selection must reserve against the SAME formula the
/// builder/consensus will charge, otherwise it under-funds the spend (the builder then rejects
/// it, or — in debug — the `fee_used == exact_fee` assertion fails).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedFeeKind {
    /// `compute_minimum_shielded_fee` — ShieldedTransfer (the base).
    Base,
    /// `compute_shielded_unshield_fee` — Unshield (adds the flat `AddBalanceToAddress` output-write cost).
    Unshield,
    /// `compute_shielded_withdrawal_fee` — ShieldedWithdrawal (adds the flat withdrawal-document cost
    /// and, from protocol version 16, the charge for the quorum's threshold signature).
    Withdrawal,
    /// `compute_shielded_identity_create_fee` — IdentityCreateFromShieldedPool.
    IdentityCreate {
        /// Number of public keys in the new identity (the fee scales per key).
        num_keys: usize,
    },
    /// `compute_shielded_identity_top_up_fee`: IdentityTopUpFromShieldedPool (base plus the flat
    /// identity-balance write cost, the Unshield model with an identity as the output).
    IdentityTopUp,
    /// `compute_private_document_create_from_shielded_pool_fee`:
    /// PrivateDocumentCreateFromShieldedPool (base plus, per entry, its storage and the flat
    /// processing fee).
    PrivateDocumentCreate {
        /// How many entries the transition appends.
        entry_count: usize,
        /// The bytes of each, the private type's `entrySize`.
        entry_size: u32,
    },
    /// `compute_private_document_create_targets_fee`: a PrivateDocumentCreateFromShieldedPool
    /// appending to several stores (the base once, plus each store's entries as they pay alone).
    PrivateDocumentCreateForTargets(PrivateDocumentTargetSizes),
    /// [`compute_token_purchase_from_pool_fee`]: TokenPurchaseFromShieldedPool.
    ///
    /// [`compute_token_purchase_from_pool_fee`]: TokenPurchaseFromShieldedPool. The action count
    TokenPurchase,
    /// A token pool spend paid from the credit pool (types 26 and 27,
    /// [`TokenPoolSpendKind::fee`]).
    TokenPoolSpend {
        /// Which spend it is.
        kind: TokenPoolSpendKind,
        /// The token bundle's action count ([`token_pool_spend_token_actions`]).
        token_actions: usize,
    },
}

fn ensure_estimate_fits(needed: usize, max: usize) -> WalletResult<()> {
    if needed > max {
        return Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max });
    }
    Ok(())
}

/// The identity-funded shield pays its own metered fee outside the pool.
pub fn estimate_shield_from_identity_fee(n: usize, pv: &PlatformVersion) -> WalletResult<Credits> {
    ensure_estimate_fits(n, max_notes_per_transition(pv))?;
    let protocol_error = |error| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(error));
    let flat = compute_shielded_identity_balance_write_fee(n, pv).map_err(protocol_error)?;
    if pv.dpp.methods.archive_fee.is_none() {
        return Ok(flat);
    }
    // An action-count estimate has neither the funding key nor the final nonce.
    let signature_len = KeyType::PRIVATE_KEY_SIGNING_TYPES
        .into_iter()
        .filter_map(identity_entry_len)
        .max()
        .unwrap_or_default();
    let template = ShieldFromIdentityTransitionV0 {
        identity_id: Identifier::default(),
        amount: i64::MAX as u64,
        actions: vec![largest_action(); n],
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce: u64::MAX,
        user_fee_increase: 0,
        signature_public_key_id: u32::MAX,
        signature: vec![0; signature_len].into(),
    };
    let archive =
        shielded_transition_archive_fee(&template.into(), StateTransitionForm::Legacy, pv)
            .map_err(protocol_error)?;
    Ok(flat.saturating_add(archive))
}

impl ShieldedFeeKind {
    /// Upper bound for APIs that only know the action count. Assume the largest
    /// supported public fields. Note reservation uses the actual transition.
    pub fn estimate(self, n: usize, pv: &PlatformVersion) -> WalletResult<Credits> {
        let max = match self {
            Self::TokenPurchase => max_token_purchase_fee_notes(pv)
                .map_err(|error| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(error)))?,
            _ => max_notes_per_transition(pv),
        };
        ensure_estimate_fits(n, max)?;
        let script = CoreScript::new_p2pkh([0; 20]);
        let spend = match self {
            Self::Withdrawal => Some(PoolSpend::Withdrawal {
                script: &script,
                rate: u32::MAX,
                pooling: Pooling::Never,
            }),
            Self::TokenPurchase => Some(PoolSpend::Purchase {
                actions: TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS,
                position: u16::MAX,
                count: i64::MAX as u64,
                price: i64::MAX as u64,
            }),
            _ => None,
        };
        SelectionFee(self, spend)
            .fee(n, SpendAmount::Gross(i64::MAX as u64), pv)
            .map_err(|error| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(error)))
    }

    fn ensure_action_limit(self, needed: usize, pv: &PlatformVersion) -> WalletResult<()> {
        let max = if self.capped_per_transition() {
            max_notes_per_transition(pv)
        } else {
            max_bundle_actions(pv)
        };
        if needed > max {
            if !self.capped_per_transition() {
                return Err(PlatformWalletError::ShieldedTooManyNotes {
                    required_notes: needed,
                    max_notes: max,
                });
            }
            return Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max });
        }
        Ok(())
    }

    fn capped_per_transition(self) -> bool {
        matches!(
            self,
            ShieldedFeeKind::Base
                | ShieldedFeeKind::Unshield
                | ShieldedFeeKind::Withdrawal
                | ShieldedFeeKind::IdentityTopUp
        )
    }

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
            ShieldedFeeKind::PrivateDocumentCreateForTargets(targets) => {
                let sizes: Vec<(usize, u32)> = targets
                    .as_slice()
                    .iter()
                    .map(|(entry_count, entry_size)| (*entry_count as usize, *entry_size))
                    .collect();
                compute_private_document_create_targets_fee(num_actions, &sizes, platform_version)
            }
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

/// The flat formula and, when known, the actual variable-width fields of this payment.
#[derive(Clone, Copy)]
pub(super) struct SelectionFee<'a>(pub ShieldedFeeKind, pub Option<PoolSpend<'a>>);

impl From<ShieldedFeeKind> for SelectionFee<'_> {
    fn from(kind: ShieldedFeeKind) -> Self {
        Self(kind, None)
    }
}

impl SelectionFee<'_> {
    fn fee(
        self,
        n: usize,
        amount: SpendAmount,
        pv: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        if let Self(
            ShieldedFeeKind::PrivateDocumentCreate {
                entry_count,
                entry_size,
            },
            Some(PoolSpend::Document {
                name, bucket: None, ..
            }),
        ) = self
        {
            return private_document_create_fee(n, name, entry_count, entry_size, pv);
        }
        let flat = self.0.compute(n, pv)?;
        if pv.dpp.methods.archive_fee.is_none() {
            return Ok(flat);
        }
        let script = CoreScript::new_p2pkh([0; 20]);
        let spend = match self.1 {
            Some(actual) => actual,
            None => match self.0 {
                ShieldedFeeKind::Base => PoolSpend::Transfer,
                ShieldedFeeKind::IdentityTopUp => PoolSpend::TopUp,
                ShieldedFeeKind::Unshield => PoolSpend::Unshield(PlatformAddress::P2pqkh([0; 32])),
                ShieldedFeeKind::Withdrawal => PoolSpend::Withdrawal {
                    script: &script,
                    rate: 1,
                    pooling: Pooling::Never,
                },
                ShieldedFeeKind::TokenPurchase => PoolSpend::Purchase {
                    actions: TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS,
                    position: u16::MAX,
                    count: i64::MAX as u64,
                    price: match amount {
                        SpendAmount::Net(n) | SpendAmount::Gross(n) => n,
                    },
                },
                _ => {
                    return Err(ProtocolError::ShieldedBuildError(
                        "missing public fields for archive pricing".into(),
                    ))
                }
            },
        };
        let amount = match spend {
            PoolSpend::Transfer
            | PoolSpend::Document { .. }
            | PoolSpend::DocumentTargets(_)
            | PoolSpend::TokenTransfer { .. }
            | PoolSpend::TokenUnshield { .. } => SpendAmount::Net(0),
            PoolSpend::Unshield(_)
            | PoolSpend::TopUp
            | PoolSpend::Withdrawal { .. }
            | PoolSpend::Create { .. }
            | PoolSpend::Purchase { .. } => amount,
        };
        Ok(spend
            .quote(n, flat, amount, StateTransitionForm::Legacy, pv)?
            .fee)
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
) -> WalletResult<Vec<&ShieldedNote>> {
    let unspent_only: Vec<&ShieldedNote> = unspent.iter().filter(|n| !n.is_spent).collect();

    if unspent_only.is_empty() {
        return Err(PlatformWalletError::ShieldedNoUnspentNotes);
    }

    let required = amount.checked_add(fee).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError("amount + fee overflows u64".to_string())
    })?;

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

    let mut sorted = unspent_only;
    sorted.sort_by_key(|note| std::cmp::Reverse(note.value));

    let mut selected = Vec::new();
    let mut accumulated = 0u64;

    for note in sorted {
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
/// `fee_kind` selects which consensus fee formula to reserve against: pass
/// [`ShieldedFeeKind::Withdrawal`] for a ShieldedWithdrawal (so the flat Core
/// withdrawal-document cost and the quorum's signing charge are reserved too), [`ShieldedFeeKind::Unshield`] for an Unshield (so the
/// flat `AddBalanceToAddress` output-write cost is reserved too), and [`ShieldedFeeKind::Base`] for
/// ShieldedTransfer. The preview assumes a PQ address or a standard P2PKH Core
/// output. Reservation supplies the actual fields for the final quote.
pub fn select_notes_with_fee<'a>(
    unspent: &'a [ShieldedNote],
    amount: u64,
    min_actions: usize,
    fee_kind: ShieldedFeeKind,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<&'a ShieldedNote>, u64, u64)> {
    select_priced_notes(
        unspent,
        amount,
        min_actions,
        fee_kind.into(),
        platform_version,
    )
}

pub(super) fn select_priced_notes<'a>(
    unspent: &'a [ShieldedNote],
    amount: Credits,
    min_actions: usize,
    fee_kind: SelectionFee<'_>,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<&'a ShieldedNote>, u64, u64)> {
    let sorted = spendable_largest_first(unspent)?;
    let mut total = 0u64;
    let mut required = amount;
    for (index, note) in sorted.iter().enumerate() {
        total = total.checked_add(note.value).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "shielded note values sum overflows u64".to_string(),
            )
        })?;
        let count = index + 1;
        let actions = count.max(min_actions);
        // Never construct an oversized template. If even all remaining notes
        // fall short of the last legal quote, report insufficient funds.
        if let Err(limit) = fee_kind.0.ensure_action_limit(actions, platform_version) {
            let available = sorted
                .iter()
                .skip(count)
                .try_fold(total, |sum, n| sum.checked_add(n.value))
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(
                        "shielded note values sum overflows u64".into(),
                    )
                })?;
            if available < required {
                return Err(PlatformWalletError::ShieldedInsufficientBalance {
                    available,
                    required,
                });
            }
            return Err(limit);
        }
        let fee = fee_kind
            .fee(actions, SpendAmount::Net(amount), platform_version)
            .map_err(PlatformWalletError::shielded_build)?;
        required = amount.checked_add(fee).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError("amount + fee overflows u64".to_string())
        })?;
        if total >= required {
            // At a varint boundary a whole-note gross and a slightly smaller gross
            // with change can deliver the same net. Prefer spending the whole note.
            let fee = if total > required
                && platform_version.dpp.methods.archive_fee.is_some()
                && matches!(
                    fee_kind.0,
                    ShieldedFeeKind::Unshield
                        | ShieldedFeeKind::IdentityTopUp
                        | ShieldedFeeKind::Withdrawal
                ) {
                let whole = fee_kind
                    .fee(actions, SpendAmount::Gross(total), platform_version)
                    .map_err(PlatformWalletError::shielded_build)?;
                if total.checked_sub(whole) == Some(amount) {
                    whole
                } else {
                    fee
                }
            } else {
                fee
            };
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

fn spendable_largest_first(unspent: &[ShieldedNote]) -> WalletResult<Vec<&ShieldedNote>> {
    let mut sorted: Vec<&ShieldedNote> = unspent.iter().filter(|n| !n.is_spent).collect();
    if sorted.is_empty() {
        return Err(PlatformWalletError::ShieldedNoUnspentNotes);
    }
    sorted.sort_by(|a, b| b.value.cmp(&a.value).then(a.nullifier.cmp(&b.nullifier)));
    Ok(sorted)
}

fn max_notes_per_transition(platform_version: &PlatformVersion) -> usize {
    usize::from(max_shielded_actions_per_transition(platform_version))
}

fn sweep_amount(
    unspent: &[ShieldedNote],
    fee_kind: SelectionFee<'_>,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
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
        let fee = match fee_kind.fee(actions, SpendAmount::Gross(total), platform_version) {
            Ok(fee) => fee,
            Err(ProtocolError::ShieldedBuildError(_)) => continue,
            Err(e) => return Err(PlatformWalletError::ShieldedBuildError(e.to_string())),
        };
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
                .fee(SPEND_MIN_ACTIONS, SpendAmount::Net(1), platform_version)
                .map_err(PlatformWalletError::shielded_build)?;
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available: total,
                required: fee.saturating_add(1),
            })
        }
    }
}

/// The fee of a shielded transfer that spends one note, at `platform_version`. A note that holds no
/// more cannot be spent without another.
pub(super) fn lone_note_transfer_fee(platform_version: &PlatformVersion) -> WalletResult<Credits> {
    SelectionFee::from(ShieldedFeeKind::Base)
        .fee(SPEND_MIN_ACTIONS, SpendAmount::Net(1), platform_version)
        .map_err(PlatformWalletError::shielded_build)
}

/// What a shielded transfer sweeping `unspent` delivers at `platform_version`
/// ([`ShieldedSpendAmount::Sweep`]): 0 when there is nothing to send, or the fee takes all of it.
pub(super) fn transferable_amount(
    unspent: &[ShieldedNote],
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    match sweep_amount(unspent, ShieldedFeeKind::Base.into(), platform_version) {
        Err(
            PlatformWalletError::ShieldedNoUnspentNotes
            | PlatformWalletError::ShieldedInsufficientBalance { .. },
        ) => Ok(0),
        amount => amount,
    }
}

/// The minimum Orchard action count of an amount-based spend: one spend plus the recipient
/// output, so a single note is still charged for two actions.
pub const SPEND_MIN_ACTIONS: usize = 2;

/// An amount-based spend from the shielded pool, whose fee depends on the notes it selects.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldedSpendPlan {
    pub kind: ShieldedSpendKind,
    /// What the spend reserves for the recipient: the amount sent, or for a withdrawal the
    /// reserve for Core, of which the Core fee is taken.
    pub amount: Credits,
    /// What the recipient receives.
    pub recipient_amount: Credits,
    /// The exact fee for the selected notes.
    pub fee: Credits,
    /// The sum of the selected notes.
    pub total_input: Credits,
    /// The selected notes' nullifiers, sorted; each note once, as the store holds it once.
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

pub(crate) fn ensure_withdrawal_amount_in_range(
    amount: Credits,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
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
        self.amount.saturating_add(self.fee)
    }
}

/// Plan a `kind` spend of `amount` from `unspent`: the notes the spend would select
/// ([`select_notes_with_fee`] at [`SPEND_MIN_ACTIONS`]) and their exact fee.
///
/// The spend's transition must be active at `platform_version` ([`ensure_spend_kind_active`]).
///
/// V0 unshields, identity top-ups and withdrawals authorize the gross debit
/// (`amount` plus the quoted pool fee). If the fee schedule changes while
/// queued, the execution block's fee determines the recipient credit or
/// withdrawal reserve. The plan only checks the quote through dispatch.
///
/// A withdrawal must pass DPP's shared preflight ([`ensure_withdrawal_amount_in_range`]): a rate
/// that cannot execute is refused, and an amount outside the protocol bounds is
/// [`PlatformWalletError::ShieldedWithdrawalAmountOutOfRange`]. The plan's `amount` stays the
/// gross reserve, which the spend checks with the fee. Its `recipient_amount` is a quote of the
/// output DPP pays at `platform_version`, not checked by the spend: protocol versions 12 and 13
/// truncate the reserve to whole duffs and take no Core fee from it, 14 also takes the Core fee,
/// and a withdrawal still queued when a later version pools it is paid at that version.
///
/// A destination-free withdrawal assumes P2PKH. Use [`plan_withdrawal`] for a
/// confirmed plan when the destination can have another script length.
pub fn plan_spend(
    unspent: &[ShieldedNote],
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
    platform_version: &PlatformVersion,
) -> WalletResult<ShieldedSpendPlan> {
    plan_with_script(
        unspent,
        kind,
        amount,
        &CoreScript::new_p2pkh([0; 20]),
        platform_version,
    )
}

/// Plan an executable withdrawal with the exact script used for submission.
pub fn plan_withdrawal(
    unspent: &[ShieldedNote],
    script: &CoreScript,
    amount: ShieldedSpendAmount,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<ShieldedSpendPlan> {
    plan_with_script(
        unspent,
        ShieldedSpendKind::Withdrawal { core_fee_per_byte },
        amount,
        script,
        platform_version,
    )
}

pub(super) fn withdrawal_shape(script: &CoreScript, rate: u32) -> PoolSpend<'_> {
    PoolSpend::Withdrawal {
        script,
        rate,
        pooling: Pooling::Never,
    }
}

fn plan_with_script(
    unspent: &[ShieldedNote],
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
    script: &CoreScript,
    platform_version: &PlatformVersion,
) -> WalletResult<ShieldedSpendPlan> {
    ensure_spend_kind_active(kind, platform_version)?;
    let fee_kind = SelectionFee(
        kind.fee_kind(),
        match kind {
            ShieldedSpendKind::Withdrawal { core_fee_per_byte } => {
                Some(withdrawal_shape(script, core_fee_per_byte))
            }
            _ => None,
        },
    );
    let amount = match amount {
        ShieldedSpendAmount::Exact(amount) => amount,
        ShieldedSpendAmount::Sweep => {
            let sweep = sweep_amount(unspent, fee_kind, platform_version)?;
            match kind {
                ShieldedSpendKind::Withdrawal { core_fee_per_byte } => sweep.min(
                    max_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
                        .map_err(PlatformWalletError::shielded_build)?,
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
    let (selected, total_input, fee) = select_priced_notes(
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

pub(crate) fn ensure_plan_holds(
    expected: &[u8; 32],
    kind: ShieldedSpendKind,
    amount: Credits,
    fee: Credits,
    selected: &[&ShieldedNote],
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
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

pub(crate) fn ensure_spend_kind_active(
    kind: ShieldedSpendKind,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let transition = kind.transition_type();
    let version = platform_version.protocol_version;
    let range = transition.fixed_active_version_range().ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "the active protocol versions of {transition} depend on its contents"
        ))
    })?;
    if !range.contains(&version) {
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

pub(crate) fn ensure_positive_amount(amount: u64) -> WalletResult<()> {
    if amount == 0 {
        return Err(PlatformWalletError::ShieldedBuildError(
            "amount must be > 0".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn ensure_allowed_denomination(
    denomination: u64,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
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
pub fn select_notes_for_denomination<'a>(
    unspent: &'a [ShieldedNote],
    denomination: u64,
    min_actions: usize,
    num_keys: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<&'a ShieldedNote>, u64, u64)> {
    ensure_allowed_denomination(denomination, platform_version)?;

    let selected = select_notes(unspent, denomination, 0)?;
    let total: u64 = selected.iter().map(|n| n.value).sum();
    let num_actions = selected.len().max(min_actions);
    let predicted_fee = ShieldedFeeKind::IdentityCreate { num_keys }
        .compute(num_actions, platform_version)
        .map_err(PlatformWalletError::shielded_build)?;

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
