//! This wallet's Core balance in each of its accounts.
//!
//! One rule for every reader: the live per-account read
//! (`PlatformWalletManager::account_balances_blocking`) and the balances the
//! event adapter hands the store for its account rows
//! (`CoreChangeSet::account_balances`) both come from here, so a stored row
//! and the live read never disagree on what an account holds.

use std::collections::BTreeMap;

use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::managed_account::{ManagedAccountRef, ManagedCoreFundsAccount};
use key_wallet::WalletCoreBalance;

/// This wallet's balance in `account`, or `None` when the account holds no coins of this wallet:
/// a keys-only account (identity, asset lock, provider keys), or a contact's account the wallet
/// only watches to pay it, whose coins belong to the contact (rust-dashcore#926).
pub(crate) fn own_account_balance(
    account: ManagedAccountRef<'_>,
    last_processed_height: u32,
) -> Option<WalletCoreBalance> {
    let account_type = account.managed_account_type().to_account_type();
    account
        .as_funds()
        .filter(|_| !account_type.is_contact_owned())
        .map(|funds| computed_core_balance(funds, last_processed_height))
}

/// The balance of every account that holds this wallet's own coins, keyed by account. Accounts
/// [`own_account_balance`] gives `None` for are left out.
pub(crate) fn own_account_balances(
    accounts: &ManagedAccountCollection,
    last_processed_height: u32,
) -> BTreeMap<AccountType, WalletCoreBalance> {
    accounts
        .all_accounts()
        .into_iter()
        .filter_map(|account| {
            own_account_balance(account, last_processed_height)
                .map(|balance| (account.managed_account_type().to_account_type(), balance))
        })
        .collect()
}

/// The account's balance computed from its live UTXOs, bucket by bucket, never from its cached
/// `balance` field: that cache is refreshed only by upstream's own balance updates and goes stale
/// when a coin is spent or locked outside them (an asset-lock build, a lock by hand).
pub(crate) fn computed_core_balance(
    account: &ManagedCoreFundsAccount,
    last_processed_height: u32,
) -> WalletCoreBalance {
    let mut confirmed = 0u64;
    let mut unconfirmed = 0u64;
    let mut immature = 0u64;
    let mut locked = 0u64;
    for utxo in account.utxos.values() {
        let value = utxo.txout.value;
        if utxo.is_locked {
            locked += value;
        } else if !utxo.is_mature(last_processed_height) {
            immature += value;
        } else if utxo.is_confirmed || utxo.is_instantlocked || utxo.is_trusted {
            confirmed += value;
        } else {
            unconfirmed += value;
        }
    }
    WalletCoreBalance::new(confirmed, unconfirmed, immature, locked)
}
