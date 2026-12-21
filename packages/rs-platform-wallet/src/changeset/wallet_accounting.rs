//! Wallet-level accounting of a Core transaction record: the ownership
//! predicate ([`is_owned`]), the direction rule ([`wallet_direction`]), the
//! net formula ([`wallet_accounting`]) and the fee rule ([`wallet_fee`]).
//! The live projection (`fold_same_txid_records`) and the SQLite repair
//! (`platform-wallet-storage`'s `core_history`) both call them, so a row
//! cannot change accounting when storage repairs it; they differ only on
//! an `i64` overflow (live saturates, repair errors).

use std::collections::{BTreeMap, BTreeSet};

use dashcore::Transaction;
use key_wallet::managed_account::transaction_record::{
    OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::transaction_router::TransactionType;

/// Classify a transaction from the wallet's point of view.
///
/// - `spends_ours`: at least one input spends a wallet-owned output.
/// - `has_ours`: at least one output is wallet-owned (`Received`/`Change`).
/// - `has_external`: at least one output is neither wallet-owned nor an
///   OP_RETURN burn, so value leaves the wallet.
///
/// An asset lock is `Internal` whenever nothing leaves the wallet, even with no change output: its
/// OP_RETURN value becomes the wallet's own Platform credits. The Swift SDK's
/// `PersistentTransaction.reconciledAccounting` applies the same rule; keep them in step. The case
/// table shared with Swift lives in `platform-wallet-storage`
/// (`should_classify_repaired_direction_like_the_swift_sdk`).
pub fn wallet_direction(
    transaction_type: TransactionType,
    spends_ours: bool,
    has_ours: bool,
    has_external: bool,
) -> TransactionDirection {
    if transaction_type == TransactionType::CoinJoin {
        TransactionDirection::CoinJoin
    } else if !spends_ours {
        TransactionDirection::Incoming
    } else if !has_external && (has_ours || transaction_type == TransactionType::AssetLock) {
        TransactionDirection::Internal
    } else {
        TransactionDirection::Outgoing
    }
}

pub(crate) fn apply_wallet_accounting(record: &mut TransactionRecord) {
    if record.input_details.is_empty() && record.output_details.is_empty() {
        return;
    }
    let (net, direction) = wallet_accounting(record);
    record.net_amount = i64::try_from(net).unwrap_or(if net < 0 { i64::MIN } else { i64::MAX });
    record.direction = direction;
    // key-wallet leaves every record's fee unset; hosts store this one.
    record.fee = wallet_fee(record);
}

/// The fee `record`'s transaction paid, when the wallet funded every one of
/// its inputs; `None` otherwise, because the wallet cannot know the value of
/// an input it did not fund (a receipt, a CoinJoin mix, a payment another
/// wallet co-funded).
///
/// Run it on the wallet-level record the live projection folds from every
/// account's slice: one account's slice names only that account's inputs, so
/// a payment funded from two accounts of the wallet has a fee only once
/// folded.
pub fn wallet_fee(record: &TransactionRecord) -> Option<u64> {
    let inputs = record.transaction.input.len();
    // One value per input index the wallet funded, so a repeated detail
    // cannot stand in for an input it did not fund.
    let funded: BTreeMap<u32, u64> = record
        .input_details
        .iter()
        .filter(|detail| (detail.index as usize) < inputs)
        .map(|detail| (detail.index, detail.value))
        .collect();
    let funded: Vec<u64> = funded.into_values().collect();
    fee_of_wallet_funded(&record.transaction, &funded)
}

/// What `transaction`'s inputs bring in and its outputs (OP_RETURN burns
/// included) do not pay out, given `funded`, the value of each input the
/// wallet funded. `None` unless `funded` covers every input, or when the
/// values do not add up (more paid out than brought in, or an overflow).
fn fee_of_wallet_funded(transaction: &Transaction, funded: &[u64]) -> Option<u64> {
    if funded.is_empty() || funded.len() != transaction.input.len() {
        return None;
    }
    let brought_in = funded
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))?;
    let paid_out = transaction
        .output
        .iter()
        .try_fold(0u64, |sum, output| sum.checked_add(output.value))?;
    brought_in.checked_sub(paid_out)
}

/// Wallet-level net amount and direction of `record`, from its details.
pub fn wallet_accounting(record: &TransactionRecord) -> (i128, TransactionDirection) {
    let owned: i128 = record
        .output_details
        .iter()
        .filter(|d| is_owned(d.role))
        .map(|d| i128::from(d.value))
        .sum();
    let spent: i128 = record
        .input_details
        .iter()
        .map(|d| i128::from(d.value))
        .sum();
    let has_ours = record.output_details.iter().any(|d| is_owned(d.role));
    let accounted: BTreeSet<usize> = record
        .output_details
        .iter()
        .filter(|d| is_owned(d.role) || d.role == OutputRole::Unspendable)
        .map(|d| d.index as usize)
        .collect();
    let has_external = record
        .transaction
        .output
        .iter()
        .enumerate()
        .any(|(index, output)| !output.script_pubkey.is_op_return() && !accounted.contains(&index));
    let direction = wallet_direction(
        record.transaction_type,
        !record.input_details.is_empty(),
        has_ours,
        has_external,
    );
    (owned - spent, direction)
}

/// Whether an output with this role belongs to the wallet.
pub fn is_owned(role: OutputRole) -> bool {
    matches!(role, OutputRole::Received | OutputRole::Change)
}

#[cfg(test)]
mod wallet_fee_tests;
