//! Wallet-level accounting of a Core transaction record: the ownership
//! predicate ([`is_owned`]), the direction rule ([`wallet_direction`]) and
//! the net formula ([`wallet_accounting`]). The live projection
//! (`fold_same_txid_records`) and the SQLite repair
//! (`platform-wallet-storage`'s `core_history`) both call them, so a row
//! cannot change accounting when storage repairs it; they differ only on
//! an `i64` overflow (live saturates, repair errors).

use std::collections::BTreeSet;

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
/// An asset lock is `Internal` whenever nothing leaves the wallet, even
/// with no change output: its OP_RETURN value becomes the wallet's own
/// Platform credits. The Swift SDK's
/// `PersistentTransaction.reconciledAccounting` applies the same rule;
/// keep them in step. The case table
/// shared with Swift lives in `platform-wallet-storage`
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
