//! Harness-side reads and writes on a wallet's DIP-17 platform-payment
//! address pool.
//!
//! The wallet exposes no accessor for the pool's watermarks, gap limit or
//! cached balances, so the harness reaches the managed account through the
//! wallet manager.
//!
//! TODO: these read the deprecated `platform_payment_managed_account` pool.
//! Migrate once `PlatformPaymentAddressProvider` exposes a stateful pool.

#![allow(deprecated)]

use std::time::{SystemTime, UNIX_EPOCH};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use key_wallet::bip32::ChildIndex;
use key_wallet::ManagedPlatformAccount;
use key_wallet::PlatformP2PKHAddress;
use platform_wallet::{PlatformWallet, PlatformWalletError};

fn wallet_not_found(wallet: &PlatformWallet) -> PlatformWalletError {
    PlatformWalletError::WalletNotFound(format!(
        "wallet {} not in wallet manager",
        hex::encode(wallet.wallet_id())
    ))
}

fn no_account(account_index: u32) -> PlatformWalletError {
    PlatformWalletError::AddressSync(format!(
        "No platform payment account at index {account_index}"
    ))
}

async fn read_account<T>(
    wallet: &PlatformWallet,
    account_index: u32,
    read: impl FnOnce(&ManagedPlatformAccount) -> T,
) -> Result<T, PlatformWalletError> {
    let wm = wallet.wallet_manager().read().await;
    let info = wm
        .get_wallet_info(&wallet.wallet_id())
        .ok_or_else(|| wallet_not_found(wallet))?;
    let account = ChildIndex::new(account_index)
        .ok()
        .and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index(index)
        })
        .ok_or_else(|| no_account(account_index))?;
    Ok(read(account))
}

async fn write_account<T>(
    wallet: &PlatformWallet,
    account_index: u32,
    write: impl FnOnce(&mut ManagedPlatformAccount) -> T,
) -> Result<T, PlatformWalletError> {
    let mut wm = wallet.wallet_manager().write().await;
    let info = wm
        .get_wallet_info_mut(&wallet.wallet_id())
        .ok_or_else(|| wallet_not_found(wallet))?;
    let account = ChildIndex::new(account_index)
        .ok()
        .and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index_mut(index)
        })
        .ok_or_else(|| no_account(account_index))?;
    Ok(write(account))
}

/// Highest index the account's receive pool has derived, `None` for an
/// empty pool. Sizes the harness signers' key window.
pub async fn max_derived_index(
    wallet: &PlatformWallet,
    account_index: u32,
) -> Result<Option<u32>, PlatformWalletError> {
    read_account(wallet, account_index, |account| {
        account.addresses.highest_generated()
    })
    .await
}

/// Configured gap limit of the account's receive pool.
pub async fn gap_limit(
    wallet: &PlatformWallet,
    account_index: u32,
) -> Result<u32, PlatformWalletError> {
    read_account(wallet, account_index, |account| {
        account.addresses.gap_limit()
    })
    .await
}

/// Seed the wallet's cached credit balance for `address`, so a spend can
/// select it when BLAST sync misses an address a proof-verified fetch has
/// confirmed (DAPI replica divergence, issue #3611). The nonce is not
/// seeded: `transfer` fetches it at broadcast time.
pub async fn inject_address_balance(
    wallet: &PlatformWallet,
    account_index: u32,
    address: PlatformP2PKHAddress,
    balance: Credits,
) -> Result<(), PlatformWalletError> {
    write_account(wallet, account_index, |account| {
        account.set_address_credit_balance(address, balance, None)
    })
    .await
}

/// Reserve the pool entry of a handed-out `address`, so the wallet's next
/// `next_unused_receive_address` call returns a different one. The wallet's
/// hand-out does not reserve; a test drawing several fresh addresses needs
/// them distinct. A later sync promotes a funded reservation to used.
///
/// Returns whether the entry was reserved (`false` when the address is not
/// in the pool or no longer available).
pub async fn reserve_address(
    wallet: &PlatformWallet,
    account_index: u32,
    address: &PlatformAddress,
) -> Result<bool, PlatformWalletError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    write_account(wallet, account_index, |account| {
        let pool = &mut account.addresses;
        let core_address = pool
            .addresses()
            .values()
            .find(|info| PlatformAddress::try_from(info.address.clone()).ok() == Some(*address))
            .map(|info| info.address.clone());
        core_address.is_some_and(|core_address| pool.reserve(&core_address, now))
    })
    .await
}
