//! Greedy note selection and spend planning for shielded credit and token pools.

use std::cmp::Reverse;
use std::fmt::Display;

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

use super::store::ShieldedNote;
use super::token_pool::WalletResult;
use crate::error::{PlatformWalletError, ShieldedFreshSelection};

const TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS: usize = 2;

/// Minimum Orchard action count of an amount-based spend (padded to 2).
pub const SPEND_MIN_ACTIONS: usize = 2;

fn build_err(err: impl Display) -> PlatformWalletError {
    PlatformWalletError::ShieldedBuildError(err.to_string())
}

fn checked_add(a: u64, b: u64, msg: &str) -> WalletResult<u64> {
    a.checked_add(b).ok_or_else(|| build_err(msg))
}

fn ensure_token_range(ok: bool, what: &str, v: TokenAmount) -> WalletResult<()> {
    if ok {
        Ok(())
    } else {
        Err(PlatformWalletError::InvalidParameter(format!(
            "{what} from 1 to {MAX_DISTRIBUTION_PARAM} tokens, not {v}"
        )))
    }
}

/// Consensus fee for a `TokenPurchaseFromShieldedPool` (type 28) with `fee_actions` actions.
pub fn compute_token_purchase_from_pool_fee(
    fee_actions: usize,
    pv: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_token_purchase_from_shielded_pool_fee(
        TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS,
        fee_actions,
        pv,
    )
}

/// Refuse a `TokenPurchaseFromShieldedPool` count outside `1..=MAX_DISTRIBUTION_PARAM`.
pub(crate) fn ensure_token_purchase_count(count: TokenAmount) -> WalletResult<()> {
    let ok = TokenPurchaseFromShieldedPoolTransitionV0::is_valid_token_count(count);
    ensure_token_range(ok, "a shielded token purchase buys", count)
}

/// Refuse a `TokenUnshieldWithShieldedFee` amount outside `1..=MAX_DISTRIBUTION_PARAM`.
pub(crate) fn ensure_token_unshield_amount(amount: TokenAmount) -> WalletResult<()> {
    let ok = TokenUnshieldWithShieldedFeeTransitionV0::is_valid_amount(amount);
    ensure_token_range(ok, "a token unshield moves", amount)
}

/// A serialized action with every field at its largest size.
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

/// Maximum actions one shielded bundle may carry at `pv`.
pub(super) fn max_bundle_actions(pv: &PlatformVersion) -> usize {
    usize::from(pv.system_limits.max_shielded_transition_actions)
}

/// Largest note count in `1..=max_bundle_actions(pv)` whose worst-case wire size fits consensus.
pub(super) fn max_fitting_notes(
    pv: &PlatformVersion,
    mut wire_size: impl FnMut(usize) -> Result<u64, ProtocolError>,
) -> Result<usize, ProtocolError> {
    let mut fitting = 0;
    for notes in 1..=max_bundle_actions(pv) {
        if validate_state_transition_size(wire_size(notes)?, pv).is_err() {
            break;
        }
        fitting = notes;
    }
    Ok(fitting)
}

fn zero_proof(actions: usize) -> Vec<u8> {
    vec![0u8; Proof::expected_proof_size(actions)]
}

fn token_purchase_wire_size(fa: usize) -> Result<u64, ProtocolError> {
    let id = Identifier::from([0xFF; 32]);
    let st = StateTransition::TokenPurchaseFromShieldedPool(
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: id,
            token_contract_position: u16::MAX,
            token_id: id,
            token_count: u64::MAX,
            total_agreed_price: u64::MAX,
            token_actions: vec![largest_action(); TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS],
            token_anchor: [0xFF; 32],
            token_proof: zero_proof(TOKEN_PURCHASE_TOKEN_BUNDLE_ACTIONS),
            token_binding_signature: [0xFF; 64],
            fee_actions: vec![largest_action(); fa],
            fee_anchor: [0xFF; 32],
            fee_proof: zero_proof(fa),
            fee_binding_signature: [0xFF; 64],
            credit_amount: u64::MAX,
        }),
    );
    Ok(st.serialize_to_bytes()?.len() as u64)
}

/// Maximum credit pool notes a `TokenPurchaseFromShieldedPool` fee bundle may spend at `pv`.
pub fn max_token_purchase_fee_notes(pv: &PlatformVersion) -> Result<usize, ProtocolError> {
    max_fitting_notes(pv, |n| token_purchase_wire_size(n.max(2)))
}

/// Orchard action count of a token pool spend's token bundle for `token_notes` spent notes.
pub fn token_pool_spend_token_actions(token_notes: usize) -> usize {
    token_notes.max(2)
}

/// Token pool spend transition paid from the credit pool (types 26 and 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenPoolSpendKind {
    ShieldedTransfer,
    Unshield,
}

impl TokenPoolSpendKind {
    pub fn fee(self, ta: usize, fa: usize, pv: &PlatformVersion) -> Result<Credits, ProtocolError> {
        match self {
            Self::ShieldedTransfer => {
                compute_token_shielded_transfer_with_shielded_fee_fee(ta, fa, pv)
            }
            Self::Unshield => compute_token_unshield_with_shielded_fee_fee(ta, fa, pv),
        }
    }

    fn wire_size(self, ta: usize, fa: usize, pv: &PlatformVersion) -> Result<u64, ProtocolError> {
        let (id, a, s, u, m) = (
            Identifier::from([0xFF; 32]),
            [0xFF; 32],
            [0xFF; 64],
            u16::MAX,
            u64::MAX,
        );
        let (t, tp, f, fp) = (
            vec![largest_action(); ta],
            zero_proof(ta),
            vec![largest_action(); fa],
            zero_proof(fa),
        );
        let st = match self {
            Self::ShieldedTransfer => {
                TokenShieldedTransferWithShieldedFeeTransition::try_from_bundles(
                    id, u, id, t, a, tp, s, f, a, fp, s, m, pv,
                )?
            }
            Self::Unshield => TokenUnshieldWithShieldedFeeTransition::try_from_bundles(
                id, u, id, id, m, t, a, tp, s, f, a, fp, s, m, pv,
            )?,
        };
        Ok(st.serialize_to_bytes()?.len() as u64)
    }

    pub fn max_token_notes(self, pv: &PlatformVersion) -> Result<usize, ProtocolError> {
        max_fitting_notes(pv, |n| {
            self.wire_size(token_pool_spend_token_actions(n), 2, pv)
        })
    }

    pub fn max_fee_notes(self, ta: usize, pv: &PlatformVersion) -> Result<usize, ProtocolError> {
        max_fitting_notes(pv, |n| self.wire_size(ta, n.max(2), pv))
    }
}

/// Consensus fee formula a shielded spend reserves notes against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedFeeKind {
    Base,
    Unshield,
    Withdrawal,
    IdentityCreate {
        num_keys: usize,
    },
    IdentityTopUp,
    PrivateDocumentCreate {
        entry_count: usize,
        entry_size: u32,
    },
    TokenPurchase,
    TokenPoolSpend {
        kind: TokenPoolSpendKind,
        token_actions: usize,
    },
}

impl ShieldedFeeKind {
    pub(super) fn compute(self, n: usize, pv: &PlatformVersion) -> Result<Credits, ProtocolError> {
        match self {
            Self::Base => compute_minimum_shielded_fee(n, pv),
            Self::Unshield => compute_shielded_unshield_fee(n, pv),
            Self::Withdrawal => compute_shielded_withdrawal_fee(n, pv),
            Self::IdentityCreate { num_keys } => {
                compute_shielded_identity_create_fee(n, num_keys, pv)
            }
            Self::IdentityTopUp => compute_shielded_identity_top_up_fee(n, pv),
            Self::PrivateDocumentCreate {
                entry_count: c,
                entry_size: s,
            } => compute_private_document_create_from_shielded_pool_fee(n, c, s, pv),
            Self::TokenPurchase => compute_token_purchase_from_pool_fee(n, pv),
            Self::TokenPoolSpend {
                kind,
                token_actions,
            } => kind.fee(token_actions, n, pv),
        }
    }
}

/// Outcome of [`select_largest_first`].
pub(super) enum GreedySelection<T, M> {
    Selected(Vec<T>, u64, M),
    Insufficient(u64, u64),
}

/// Sort `candidates` by value descending (tie-broken by `tie_key` ascending) and return the
/// shortest non-empty prefix whose checked sum covers `target(count)`.
pub(super) fn select_largest_first<T, K: Ord, M>(
    mut candidates: Vec<T>,
    value: impl Fn(&T) -> u64,
    tie_key: impl Fn(&T) -> K,
    mut target: impl FnMut(usize) -> WalletResult<(u64, M)>,
) -> WalletResult<GreedySelection<T, M>> {
    candidates.sort_by(|a, b| {
        Reverse(value(a))
            .cmp(&Reverse(value(b)))
            .then_with(|| tie_key(a).cmp(&tie_key(b)))
    });
    let (mut total, mut last_req) = (0u64, 0u64);
    for (idx, item) in candidates.iter().enumerate() {
        total = checked_add(total, value(item), "shielded note values sum overflows u64")?;
        let count = idx + 1;
        let (req, meta) = target(count)?;
        last_req = req;
        if total >= req {
            candidates.truncate(count);
            return Ok(GreedySelection::Selected(candidates, total, meta));
        }
    }
    Ok(GreedySelection::Insufficient(total, last_req))
}

fn unspent_candidates(unspent: &[ShieldedNote]) -> WalletResult<Vec<&ShieldedNote>> {
    let c: Vec<&ShieldedNote> = unspent.iter().filter(|n| !n.is_spent).collect();
    if c.is_empty() {
        return Err(PlatformWalletError::ShieldedNoUnspentNotes);
    }
    Ok(c)
}

fn max_notes_per_transition(pv: &PlatformVersion) -> usize {
    usize::from(max_shielded_actions_per_transition(pv))
}

/// Select the fewest largest unspent notes covering `amount + fee`.
pub fn select_notes(
    unspent: &[ShieldedNote],
    amount: u64,
    fee: u64,
) -> Result<Vec<&ShieldedNote>, PlatformWalletError> {
    let c = unspent_candidates(unspent)?;
    let req = checked_add(amount, fee, "amount + fee overflows u64")?;
    match select_largest_first(c, |n| n.value, |n| n.nullifier, |_| Ok((req, ())))? {
        GreedySelection::Selected(notes, ..) => Ok(notes),
        GreedySelection::Insufficient(available, required) => {
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available,
                required,
            })
        }
    }
}

/// Select the fewest largest unspent notes covering `amount` plus the consensus fee for
/// `max(selected, min_actions)` actions. Returns `(selected, total_input, exact_fee)`.
pub fn select_notes_with_fee<'a>(
    unspent: &'a [ShieldedNote],
    amount: u64,
    min_actions: usize,
    fee_kind: ShieldedFeeKind,
    pv: &PlatformVersion,
) -> Result<(Vec<&'a ShieldedNote>, u64, u64), PlatformWalletError> {
    let c = unspent_candidates(unspent)?;
    let max_notes = max_notes_per_transition(pv);
    let target = |count: usize| {
        let actions = count.max(min_actions);
        let fee = fee_kind.compute(actions, pv).map_err(build_err)?;
        Ok((
            checked_add(amount, fee, "amount + fee overflows u64")?,
            (actions, fee),
        ))
    };
    let capped = matches!(
        fee_kind,
        ShieldedFeeKind::Base
            | ShieldedFeeKind::Unshield
            | ShieldedFeeKind::Withdrawal
            | ShieldedFeeKind::IdentityTopUp
    );
    match select_largest_first(c, |n| n.value, |n| n.nullifier, target)? {
        GreedySelection::Selected(_, _, (needed, _)) if capped && needed > max_notes => {
            Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                needed,
                max: max_notes,
            })
        }
        GreedySelection::Selected(notes, total, (_, fee)) => Ok((notes, total, fee)),
        GreedySelection::Insufficient(available, required) => {
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available,
                required,
            })
        }
    }
}

fn sweep_amount(
    unspent: &[ShieldedNote],
    fk: ShieldedFeeKind,
    pv: &PlatformVersion,
) -> WalletResult<Credits> {
    let mut sorted = unspent_candidates(unspent)?;
    sorted.sort_by(|a, b| b.value.cmp(&a.value).then(a.nullifier.cmp(&b.nullifier)));
    let max_notes = max_notes_per_transition(pv);
    let (mut total, mut best) = (0u64, None::<Credits>);
    for (i, n) in sorted.iter().take(max_notes).enumerate() {
        total = checked_add(total, n.value, "shielded note values sum overflows u64")?;
        let actions = (i + 1).max(SPEND_MIN_ACTIONS);
        if actions > max_notes {
            break;
        }
        let fee = fk.compute(actions, pv).map_err(build_err)?;
        if let Some(sent) = total.checked_sub(fee).filter(|&s| s > 0) {
            if best.is_none_or(|p| sent > p) {
                best = Some(sent);
            }
        }
    }
    match best {
        Some(amount) => Ok(amount),
        None => {
            let fee = fk.compute(SPEND_MIN_ACTIONS, pv).map_err(build_err)?;
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available: total,
                required: fee.saturating_add(1),
            })
        }
    }
}

/// Amount-based spend from the credit shielded pool whose fee depends on selected notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedSpendKind {
    Transfer,
    Unshield,
    Withdrawal { core_fee_per_byte: u32 },
    IdentityTopUp,
}

impl ShieldedSpendKind {
    pub fn fee_kind(self) -> ShieldedFeeKind {
        match self {
            Self::Transfer => ShieldedFeeKind::Base,
            Self::Unshield => ShieldedFeeKind::Unshield,
            Self::Withdrawal { .. } => ShieldedFeeKind::Withdrawal,
            Self::IdentityTopUp => ShieldedFeeKind::IdentityTopUp,
        }
    }
}

/// Target amount for [`plan_spend`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldedSpendAmount {
    Exact(Credits),
    Sweep,
}

/// Pre-computed note selection, exact fee, and commitment digest for a shielded spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldedSpendPlan {
    pub kind: ShieldedSpendKind,
    pub amount: Credits,
    pub recipient_amount: Credits,
    pub fee: Credits,
    pub total_input: Credits,
    pub nullifiers: Vec<[u8; 32]>,
    pub digest: [u8; 32],
}

fn spend_digest(
    kind: ShieldedSpendKind,
    amount: Credits,
    fee: Credits,
    nullifiers: &[[u8; 32]],
    pv: &PlatformVersion,
) -> [u8; 32] {
    let tag = match kind {
        ShieldedSpendKind::Transfer => 0u8,
        ShieldedSpendKind::Unshield => 1,
        ShieldedSpendKind::Withdrawal { .. } => 2,
        ShieldedSpendKind::IdentityTopUp => 3,
    };
    let mut h = Sha256::new();
    h.update(b"shielded-spend-plan");
    h.update(pv.protocol_version.to_le_bytes());
    h.update([tag]);
    if let ShieldedSpendKind::Withdrawal { core_fee_per_byte } = kind {
        h.update(core_fee_per_byte.to_le_bytes());
    }
    h.update(amount.to_le_bytes());
    h.update(fee.to_le_bytes());
    for nf in nullifiers {
        h.update(nf);
    }
    h.finalize().into()
}

/// Validate a withdrawal reserve against DPP's shared preflight and return net output credits.
pub(crate) fn ensure_withdrawal_amount_in_range(
    amount: Credits,
    core_fee_per_byte: u32,
    pv: &PlatformVersion,
) -> WalletResult<Credits> {
    let out =
        |min, max| PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { amount, min, max };
    match preflight_shielded_withdrawal(amount, core_fee_per_byte, pv) {
        Ok(reserve) => Ok(reserve.output_credits()),
        Err(ConsensusError::BasicError(BasicError::WithdrawalBelowMinAmountError(e))) => {
            Err(out(e.min_amount(), e.max_amount()))
        }
        Err(ConsensusError::BasicError(
            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(e),
        )) => Err(out(e.min_amount(), e.max_amount())),
        Err(error) => Err(build_err(error)),
    }
}

impl ShieldedSpendPlan {
    pub fn note_count(&self) -> usize {
        self.nullifiers.len()
    }

    pub fn total_debited(&self) -> Credits {
        self.amount.saturating_add(self.fee)
    }
}

/// Plan a `kind` spend of `amount` from `unspent` without reserving any notes.
pub fn plan_spend(
    unspent: &[ShieldedNote],
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
    pv: &PlatformVersion,
) -> Result<ShieldedSpendPlan, PlatformWalletError> {
    ensure_spend_kind_active(kind, pv)?;
    let fk = kind.fee_kind();
    let amount = match amount {
        ShieldedSpendAmount::Exact(a) => a,
        ShieldedSpendAmount::Sweep => {
            let sw = sweep_amount(unspent, fk, pv)?;
            match kind {
                ShieldedSpendKind::Withdrawal {
                    core_fee_per_byte: r,
                } => sw.min(max_withdrawal_amount_with_core_fee(r, pv).map_err(build_err)?),
                _ => sw,
            }
        }
    };
    ensure_positive_amount(amount)?;
    let recipient_amount = match kind {
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: r,
        } => ensure_withdrawal_amount_in_range(amount, r, pv)?,
        _ => amount,
    };
    let (sel, total_input, fee) =
        select_notes_with_fee(unspent, amount, SPEND_MIN_ACTIONS, fk, pv)?;
    let mut nullifiers: Vec<[u8; 32]> = sel.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    let digest = spend_digest(kind, amount, fee, &nullifiers, pv);
    Ok(ShieldedSpendPlan {
        kind,
        amount,
        recipient_amount,
        fee,
        total_input,
        nullifiers,
        digest,
    })
}

/// Verify that a fresh selection still matches a prior plan's `expected` digest.
pub(crate) fn ensure_plan_holds(
    expected: &[u8; 32],
    kind: ShieldedSpendKind,
    amount: Credits,
    fee: Credits,
    selected: &[&ShieldedNote],
    pv: &PlatformVersion,
) -> WalletResult<()> {
    let mut nfs: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nfs.sort_unstable();
    if spend_digest(kind, amount, fee, &nfs, pv) != *expected {
        let fresh = ShieldedFreshSelection {
            fee,
            note_count: nfs.len(),
        };
        return Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: Some(fresh),
        });
    }
    Ok(())
}

/// Refuse a `kind` spend whose transition is not active at `pv`.
pub(crate) fn ensure_spend_kind_active(
    kind: ShieldedSpendKind,
    pv: &PlatformVersion,
) -> WalletResult<()> {
    let st = match kind {
        ShieldedSpendKind::Transfer => StateTransitionType::ShieldedTransfer,
        ShieldedSpendKind::Unshield => StateTransitionType::Unshield,
        ShieldedSpendKind::Withdrawal { .. } => StateTransitionType::ShieldedWithdrawal,
        ShieldedSpendKind::IdentityTopUp => StateTransitionType::IdentityTopUpFromShieldedPool,
    };
    let v = pv.protocol_version;
    let range = st.fixed_active_version_range().ok_or_else(|| {
        build_err(format!(
            "the active protocol versions of {st} depend on its contents"
        ))
    })?;
    if !range.contains(&v) {
        let bound = if v > *range.end() {
            *range.end()
        } else {
            *range.start()
        };
        return Err(build_err(StateTransitionNotActiveError::new(
            st.to_string(),
            v,
            bound,
        )));
    }
    Ok(())
}

/// Reject a zero spend `amount`.
pub(crate) fn ensure_positive_amount(amount: u64) -> WalletResult<()> {
    if amount == 0 {
        return Err(build_err("amount must be > 0"));
    }
    Ok(())
}

/// Reject a `denomination` outside the versioned `IdentityCreateFromShieldedPool` exit set.
pub(crate) fn ensure_allowed_denomination(
    denomination: u64,
    pv: &PlatformVersion,
) -> WalletResult<()> {
    if !is_allowed_identity_create_denomination(denomination, pv) {
        return Err(build_err(format!(
            "denomination {denomination} is not a member of the allowed exit-denomination set \
             of protocol version {}",
            pv.protocol_version
        )));
    }
    Ok(())
}

/// Select notes for an `IdentityCreateFromShieldedPool` exit of `denomination` credits
/// under the exact-equality model. Returns `(selected, total_input, predicted_fee)`.
pub fn select_notes_for_denomination<'a>(
    unspent: &'a [ShieldedNote],
    denomination: u64,
    min_actions: usize,
    num_keys: usize,
    pv: &PlatformVersion,
) -> Result<(Vec<&'a ShieldedNote>, u64, u64), PlatformWalletError> {
    ensure_allowed_denomination(denomination, pv)?;
    let selected = select_notes(unspent, denomination, 0)?;
    let total: u64 = selected.iter().map(|n| n.value).sum();
    let fee = ShieldedFeeKind::IdentityCreate { num_keys }
        .compute(selected.len().max(min_actions), pv)
        .map_err(build_err)?;
    if denomination <= fee {
        return Err(build_err(format!(
            "denomination {denomination} does not exceed the predicted identity-create fee \
             {fee}; the new identity would be created with a non-positive balance"
        )));
    }
    Ok((selected, total, fee))
}

#[cfg(test)]
mod tests {
    use dpp::withdrawal::{core_fee_in_credits, min_withdrawal_amount_with_core_fee};

    use super::*;
    use crate::error::PlatformWalletError as E;
    use crate::wallet::shielded::test_kit::note as kit_note;
    use ShieldedFeeKind as FK;
    use ShieldedSpendKind as SK;
    use TokenPoolSpendKind as TK;

    const NOTE: u64 = 100_000_000_000;

    macro_rules! err {
        ($r:expr, $p:pat $(if $g:expr)?) => {
            assert!(matches!($r, Err($p) $(if $g)?), "got {:?}", $r);
        };
    }

    fn tn(v: u64, p: u64) -> ShieldedNote {
        kit_note(p, v, 0)
    }

    fn notes_of(n: u64, v: u64) -> Vec<ShieldedNote> {
        (0..n).map(|i| tn(v, i)).collect()
    }

    fn wd(r: u32) -> SK {
        SK::Withdrawal {
            core_fee_per_byte: r,
        }
    }

    fn ex(
        n: &[ShieldedNote],
        k: SK,
        a: Credits,
        pv: &PlatformVersion,
    ) -> Result<ShieldedSpendPlan, E> {
        plan_spend(n, k, ShieldedSpendAmount::Exact(a), pv)
    }

    fn sw(n: &[ShieldedNote], k: SK, pv: &PlatformVersion) -> Result<ShieldedSpendPlan, E> {
        plan_spend(n, k, ShieldedSpendAmount::Sweep, pv)
    }

    #[test]
    fn should_bound_token_pool_spends_and_purchases_as_consensus_does() {
        let pv = PlatformVersion::latest();
        for k in [TK::ShieldedTransfer, TK::Unshield] {
            let mt = k.max_token_notes(pv).expect("limit");
            let ta = token_pool_spend_token_actions(mt);
            assert!(mt >= 1 && k.max_fee_notes(ta, pv).expect("f") >= 1);
            let fk = FK::TokenPoolSpend {
                kind: k,
                token_actions: 3,
            };
            assert_eq!(fk.compute(2, pv).expect("f"), k.fee(3, 2, pv).expect("c"));
        }
        assert_eq!(token_pool_spend_token_actions(1), 2);
        assert_eq!(token_pool_spend_token_actions(3), 3);
        let uf = compute_token_unshield_with_shielded_fee_fee(2, 2, pv).expect("f");
        assert_eq!(TK::Unshield.fee(2, 2, pv).expect("f"), uf);
        let tf = compute_token_shielded_transfer_with_shielded_fee_fee(2, 2, pv).expect("f");
        assert_eq!(TK::ShieldedTransfer.fee(2, 2, pv).expect("f"), tf);

        let cap = max_bundle_actions(pv);
        let max_sz = pv.system_limits.max_state_transition_size;
        assert_eq!(max_token_purchase_fee_notes(pv).expect("b"), cap);
        assert!(token_purchase_wire_size(cap).expect("s") <= max_sz);
        for v in [14, 15] {
            let ver = PlatformVersion::get(v).expect("v");
            let m = ver.system_limits.max_state_transition_size;
            assert_eq!(max_token_purchase_fee_notes(ver).expect("b"), 3);
            let s3 = token_purchase_wire_size(3).expect("s");
            let s4 = token_purchase_wire_size(4).expect("s");
            assert!(s3 <= m && s4 > m);
        }
        let pf = Proof::expected_proof_size(2) + Proof::expected_proof_size(4);
        assert_eq!(pf, 19_072);

        for ok in [1, MAX_DISTRIBUTION_PARAM] {
            assert!(ensure_token_purchase_count(ok).is_ok());
            assert!(ensure_token_unshield_amount(ok).is_ok());
        }
        for bad in [0, MAX_DISTRIBUTION_PARAM + 1, u64::MAX] {
            err!(ensure_token_purchase_count(bad), E::InvalidParameter(_));
            err!(ensure_token_unshield_amount(bad), E::InvalidParameter(_));
        }
    }

    #[test]
    fn should_select_notes_for_exact_fee_and_denomination_targets() {
        let pv = PlatformVersion::latest();
        let (a, b) = (tn(10 * NOTE, 1), tn(10 * NOTE, 2));
        let fwd = ex(&[a.clone(), b.clone()], SK::Transfer, 1_000, pv).expect("fwd");
        let rev = ex(&[b, a.clone()], SK::Transfer, 1_000, pv).expect("rev");
        assert_eq!((&fwd.nullifiers, fwd.digest), (&rev.nullifiers, rev.digest));
        assert_eq!(fwd.nullifiers, vec![a.nullifier]);

        let n1 = [tn(100, 0), tn(200, 1), tn(300, 2)];
        let s1 = select_notes(&n1, 300, 0).expect("1");
        assert_eq!((s1.len(), s1[0].value), (1, 300));
        let nm = [tn(100, 0), tn(200, 1), tn(150, 2)];
        let sm = select_notes(&nm, 300, 0).expect("m");
        assert!(sm.len() == 2 && sm.iter().map(|n| n.value).sum::<u64>() >= 300);
        let nf = [tn(500, 0), tn(300, 1)];
        let sf = select_notes(&nf, 400, 50).expect("f");
        assert_eq!((sf.len(), sf[0].value), (1, 500));

        let ni = [tn(100, 0), tn(200, 1)];
        let ins = select_notes(&ni, 400, 0);
        err!(
            ins,
            E::ShieldedInsufficientBalance {
                available: 300,
                required: 400
            }
        );
        err!(select_notes(&[], 100, 0), E::ShieldedNoUnspentNotes);
        assert!(select_notes(&[tn(100, 0)], u64::MAX, 1).is_err());

        let d = 10_000_000_000u64;
        fn sd<'a>(
            n: &'a [ShieldedNote],
            amt: u64,
            k: usize,
            pv: &PlatformVersion,
        ) -> Result<(Vec<&'a ShieldedNote>, u64, u64), E> {
            select_notes_for_denomination(n, amt, 2, k, pv)
        }
        err!(sd(&[tn(u64::MAX / 2, 0)], 12_345, 1, pv), E::ShieldedBuildError(ref m) if m.contains("not a member"));
        let nd = [tn(d, 0)];
        let (sel, tot, f1) = sd(&nd, d, 1, pv).expect("ok");
        let ef = compute_shielded_identity_create_fee(2, 1, pv).expect("f");
        assert_eq!((sel.len(), tot, f1), (1, d, ef));
        assert!(f1 < d);
        let k1 = sd(&[tn(NOTE, 0)], NOTE, 1, pv).expect("k1").2;
        let k5 = sd(&[tn(NOTE, 0)], NOTE, 5, pv).expect("k5").2;
        assert!(k5 > k1);
        err!(sd(&[tn(f1, 0)], f1, 1, pv), E::ShieldedBuildError(_));
        err!(
            sd(&[tn(d - 1, 0)], d, 1, pv),
            E::ShieldedInsufficientBalance { .. }
        );
    }

    #[test]
    fn should_price_each_fee_kind_for_single_and_multi_note_selections() {
        let pv = PlatformVersion::latest();
        let b2 = compute_minimum_shielded_fee(2, pv).expect("b");
        let u2 = compute_shielded_unshield_fee(2, pv).expect("u");
        let w2 = compute_shielded_withdrawal_fee(2, pv).expect("w");
        assert!(u2 > b2 && w2 > b2);

        let pdoc = 114_140_000 + (589 + 32) * 27_400 + 10_000_000;
        let pf = compute_private_document_create_from_shielded_pool_fee(2, 1, 589, pv).expect("p");
        assert_eq!(pf, pdoc);
        let tp2 = compute_token_purchase_from_pool_fee(2, pv).expect("tp");
        let pd = FK::PrivateDocumentCreate {
            entry_count: 1,
            entry_size: 589,
        };
        let cases = [
            (FK::Base, 1_000_000, b2),
            (FK::Unshield, 1_000_000, u2),
            (FK::Withdrawal, 1_000_000, w2),
            (FK::TokenPurchase, 5_000_000, tp2),
            (pd, 0, pdoc),
        ];
        for (k, amt, ef) in cases {
            let n = [tn(amt + ef, 0), tn(amt + ef - 1, 1)];
            let (s, tot, f) = select_notes_with_fee(&n, amt, 2, k, pv).expect("ok");
            assert_eq!((s.len(), tot, f), (1, amt + ef, ef));
            let r = select_notes_with_fee(&n[1..], amt, 2, k, pv);
            err!(r, E::ShieldedInsufficientBalance { .. });
        }
        for fa in [2, 3, 7] {
            let got = FK::TokenPurchase.compute(fa, pv).expect("f");
            let exp = compute_token_purchase_from_shielded_pool_fee(2, fa, pv).expect("c");
            assert_eq!(got, exp);
        }
        type FeeFn = fn(usize, &PlatformVersion) -> u64;

        let many = notes_of(20, 60_000_000);
        let fns: [(FK, FeeFn); 2] = [
            (FK::Base, |c, v| {
                compute_minimum_shielded_fee(c, v).expect("f")
            }),
            (FK::TokenPurchase, |c, v| {
                compute_token_purchase_from_shielded_pool_fee(2, c, v).expect("f")
            }),
        ];
        let multi_amt = 10_000_000;
        for (k, ef) in fns {
            let (s, tot, f) = select_notes_with_fee(&many, multi_amt, 2, k, pv).expect("m");
            assert!(s.len() > 2 && tot >= multi_amt + f && f == ef(s.len().max(2), pv));
        }
    }

    #[test]
    fn should_plan_exact_sweep_caps_and_digests_across_versions() {
        let pv = PlatformVersion::latest();
        let (n6, amt) = (notes_of(6, NOTE), 4 * NOTE + 1);
        let p = ex(&n6, SK::Transfer, amt, pv).expect("5");
        let f5 = compute_minimum_shielded_fee(5, pv).expect("f5");
        assert_eq!((p.fee, p.note_count(), p.amount), (f5, 5, amt));
        assert_eq!((p.total_input, p.total_debited()), (5 * NOTE, amt + f5));
        let (sel, tot, f) = select_notes_with_fee(&n6, amt, 2, FK::Base, pv).expect("s");
        let mut nfs: Vec<[u8; 32]> = sel.iter().map(|n| n.nullifier).collect();
        nfs.sort_unstable();
        assert_eq!((p.nullifiers, p.total_input, p.fee), (nfs, tot, f));

        let kinds = [SK::Transfer, SK::Unshield, wd(1), SK::IdentityTopUp];
        for k in kinds {
            let p = ex(&[tn(NOTE, 0)], k, NOTE / 2, pv).expect("p");
            let ef = k.fee_kind().compute(2, pv).expect("f");
            assert_eq!((p.kind, p.note_count(), p.fee), (k, 1, ef));
        }

        let mut sn: Vec<_> = (0..3).map(|i| tn(NOTE + i, i)).collect();
        sn.push(ShieldedNote {
            is_spent: true,
            ..tn(NOTE, 9)
        });
        let sp = sw(&sn, SK::Unshield, pv).expect("sw");
        let u3 = compute_shielded_unshield_fee(3, pv).expect("u3");
        assert_eq!(
            (sp.note_count(), sp.fee, sp.amount),
            (3, u3, 3 * NOTE + 3 - u3)
        );
        assert_eq!(sp.total_debited(), 3 * NOTE + 3);

        let b2 = compute_minimum_shielded_fee(2, pv).expect("b2");
        let dust = [tn(150_000_000, 0), tn(1, 1), tn(1, 2), tn(1, 3)];
        assert!(compute_minimum_shielded_fee(4, pv).expect("b4") > 150_000_003);
        let dp = sw(&dust, SK::Transfer, pv).expect("dp");
        assert_eq!(
            (dp.note_count(), dp.fee, dp.amount),
            (2, b2, 150_000_001 - b2)
        );
        assert!(dp.total_debited() == dp.total_input && dp.nullifiers.contains(&dust[0].nullifier));

        let d2 = [tn(NOTE, 0), tn(NOTE, 1), tn(NOTE, 2), tn(1_000, 3)];
        let dp2 = sw(&d2, SK::Transfer, pv).expect("dp2");
        let b3 = compute_minimum_shielded_fee(3, pv).expect("b3");
        assert_eq!(
            (dp2.note_count(), dp2.fee, dp2.amount),
            (3, b3, 3 * NOTE - b3)
        );
        assert_eq!(dp2.total_debited(), dp2.total_input);

        err!(
            sw(&[tn(b2, 0)], SK::Transfer, pv),
            E::ShieldedInsufficientBalance { .. }
        );
        err!(sw(&[], SK::Transfer, pv), E::ShieldedNoUnspentNotes);
        err!(
            ex(&[tn(NOTE, 0)], SK::Transfer, 0, pv),
            E::ShieldedBuildError(_)
        );

        let base = notes_of(3, NOTE);
        let p = ex(&base, SK::Transfer, 2 * NOTE, pv).expect("p");
        let (same, _, sf) = select_notes_with_fee(&base, 2 * NOTE, 2, FK::Base, pv).expect("s");
        ensure_plan_holds(&p.digest, SK::Transfer, 2 * NOTE, sf, &same, pv).expect("holds");
        let mut grown = base.clone();
        grown.push(tn(10 * NOTE, 7));
        let (mv, _, mf) = select_notes_with_fee(&grown, 2 * NOTE, 2, FK::Base, pv).expect("m");
        let r1 = ensure_plan_holds(&p.digest, SK::Transfer, 2 * NOTE, mf, &mv, pv);
        err!(
            r1,
            E::ShieldedPlanChanged {
                fresh_selection: Some(ShieldedFreshSelection { note_count: 1, .. })
            }
        );
        let r2 = ensure_plan_holds(&p.digest, SK::Transfer, 2 * NOTE - 1, p.fee, &same, pv);
        err!(r2, E::ShieldedPlanChanged { .. });

        let v15 = PlatformVersion::get(15).expect("v15");
        for (ver, cap) in [(v15, 6usize), (pv, 16usize)] {
            assert_eq!(max_notes_per_transition(ver), cap);
            let n = notes_of(cap as u64 + 4, NOTE);
            let over = cap as u64 * NOTE;
            for k in kinds {
                let s = sw(&n, k, ver).expect("sw");
                let f = k.fee_kind().compute(cap, ver).expect("f");
                assert_eq!((s.note_count(), s.fee, s.amount), (cap, f, over - f));
                let e1 = ex(&n, k, over, ver);
                err!(e1, E::ShieldedSpendTooManyNotes { needed, max } if needed == cap + 1 && max == cap);
                let e2 = select_notes_with_fee(&n, over, 2, k.fee_kind(), ver);
                err!(e2, E::ShieldedSpendTooManyNotes { needed, max } if needed == cap + 1 && max == cap);
                assert_eq!(
                    ex(&n, k, (cap as u64 - 1) * NOTE, ver)
                        .expect("fit")
                        .note_count(),
                    cap
                );
            }
        }
        let (max, big) = (max_notes_per_transition(pv), [tn(1_000 * NOTE, 0)]);
        let e = select_notes_with_fee(&big, NOTE, max + 1, FK::Base, pv);
        err!(e, E::ShieldedSpendTooManyNotes { needed, max: l } if needed == max + 1 && l == max);
        assert!(select_notes_with_fee(&big, NOTE, max, FK::Base, pv).is_ok());
    }

    #[test]
    fn should_quote_round_and_bound_withdrawals_and_gate_activation_versions() {
        let pv = PlatformVersion::latest();
        let v14 = PlatformVersion::get(14).expect("v14");
        let v13 = PlatformVersion::get(13).expect("v13");
        let one = [tn(NOTE, 0)];

        let w = ex(&one, wd(5), NOTE / 2, pv).expect("w");
        let cf5 = core_fee_in_credits(5).expect("c");
        assert_eq!((w.amount, w.recipient_amount), (NOTE / 2, NOTE / 2 - cf5));
        assert_eq!(
            ex(&one, SK::Transfer, NOTE / 2, pv)
                .expect("t")
                .recipient_amount,
            NOTE / 2
        );
        assert_eq!(
            ex(&one, wd(5), NOTE / 2, v13)
                .expect("v13")
                .recipient_amount,
            NOTE / 2
        );

        let e14 = ex(&one, wd(1), 1_000_000_001, v14).expect("e14");
        assert_eq!(
            (e14.amount, e14.recipient_amount),
            (1_000_000_001, 999_810_000)
        );
        assert_eq!(e14.total_debited(), 1_000_000_001 + e14.fee);
        let wf14 = compute_shielded_withdrawal_fee(2, v14).expect("f");
        let s14 = sw(&[tn(wf14 + 2_000_000_999, 0)], wd(1), v14).expect("s14");
        assert_eq!(
            (s14.amount, s14.recipient_amount),
            (2_000_000_999, (2_000_000 - 190) * 1_000)
        );
        let e13 = ex(&one, wd(5), 1_000_000_999, v13).expect("e13");
        assert_eq!(
            (e13.amount, e13.recipient_amount),
            (1_000_000_999, 1_000_000_000)
        );

        let r1 = ex(&one, wd(1), NOTE / 2, pv).expect("1");
        let r5 = ex(&one, wd(5), NOTE / 2, pv).expect("5");
        assert_ne!(r1.digest, r5.digest);
        let refs: Vec<&ShieldedNote> = one.iter().collect();
        ensure_plan_holds(&r1.digest, wd(1), r1.amount, r1.fee, &refs, pv).expect("holds");
        let r = ensure_plan_holds(&r1.digest, wd(5), r1.amount, r1.fee, &refs, pv);
        err!(r, E::ShieldedPlanChanged { .. });

        let min = min_withdrawal_amount_with_core_fee(5, pv);
        let max = max_withdrawal_amount_with_core_fee(5, pv).expect("m");
        let huge = [tn(2 * max, 0)];
        for bad in [1, min - 1, max + 1] {
            let r = ex(&huge, wd(5), bad, pv);
            err!(r, E::ShieldedWithdrawalAmountOutOfRange { amount: a, min: lo, max: hi } if (a, lo, hi) == (bad, min, max));
        }
        assert!(ex(&huge, wd(5), min, pv).is_ok() && ex(&huge, wd(5), max, pv).is_ok());
        let cap_sw = sw(&huge, wd(5), pv).expect("cap");
        assert_eq!((cap_sw.amount, cap_sw.note_count()), (max, 1));
        let wf = compute_shielded_withdrawal_fee(2, pv).expect("f");
        let r = sw(&[tn(wf + 1, 0)], wd(5), pv);
        err!(r, E::ShieldedWithdrawalAmountOutOfRange { amount: 1, .. });

        let cap = pv.system_limits.max_core_fee_per_byte.expect("cap");
        err!(
            ex(&one, wd(cap + 1), NOTE / 2, pv),
            E::ShieldedBuildError(_)
        );
        assert!(ex(&one, wd(10_946), NOTE / 2, v13).is_ok());
        for ver in [v13, v14] {
            for r in [0, 4] {
                err!(ex(&one, wd(r), NOTE / 2, ver), E::ShieldedBuildError(_));
                err!(sw(&one, wd(r), ver), E::ShieldedBuildError(_));
            }
        }
        let gates = [
            (SK::Transfer, 11, 12),
            (SK::Unshield, 11, 12),
            (wd(1), 11, 12),
            (SK::IdentityTopUp, 13, 14),
        ];
        for (k, off, on_v) in gates {
            let vo = PlatformVersion::get(off).expect("v");
            let vn = PlatformVersion::get(on_v).expect("v");
            err!(ex(&one, k, NOTE / 2, vo), E::ShieldedBuildError(_));
            assert!(ex(&one, k, NOTE / 2, vn).is_ok());
        }
    }
}
