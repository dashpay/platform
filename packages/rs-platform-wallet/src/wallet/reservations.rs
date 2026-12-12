//! Broadcast-side UTXO reservation cleanup and lifetime checks.
//!
//! `TransactionBuilder::build_signed` / `build_unsigned_reserved` reserve selected
//! UTXOs in each contributing account's `ReservationSet` under one owner token.
//! Definitive pre-send rejection releases them for immediate retry; accepted or
//! ambiguous outcomes keep them (with the pending-spend fence in
//! `WalletGeneration` protecting inputs after key-wallet's TTL sweeps).

use std::sync::Arc;

use dashcore::Transaction;
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::ReservationToken;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Maximum age, in `last_processed_height` blocks, of a held funding
/// reservation before broadcast is refused. Kept strictly below key-wallet's
/// `RESERVATION_TTL_BLOCKS` (24) so the guard trips before a TTL sweep can
/// return the outpoints to the selectable pool for an unrelated build.
pub(crate) const RESERVATION_MAX_AGE_BLOCKS: u32 = 20;

// Deliberately no timeout constant for the broadcast input fence: neither
// chain height (fast-forwarded by catch-up) nor elapsed wall time proves a
// signed transaction was dropped. Pending fences end on observed spend only.

/// Whether a reservation stamped at `registered_height` is too old to act on
/// at `current_height` (see [`RESERVATION_MAX_AGE_BLOCKS`]).
///
/// `None` (wallet absent from manager) returns `false`; callers establish
/// liveness before checking expiry.
pub(crate) fn reservation_expired(registered_height: u32, current_height: Option<u32>) -> bool {
    match current_height {
        Some(current) => current.saturating_sub(registered_height) >= RESERVATION_MAX_AGE_BLOCKS,
        None => false,
    }
}

/// Release `tx`'s reservations across `funding_accounts` inside an already-held
/// wallet-manager guard. Uses owner-guarded release when `reservation_token` is
/// present, falling back to unconditional by-outpoint release otherwise.
pub(crate) fn release_in_accounts(
    accounts: &ManagedAccountCollection,
    funding_accounts: &[AccountType],
    tx: &Transaction,
    reservation_token: Option<ReservationToken>,
    log_wallet_id: Option<&WalletId>,
) {
    for account_type in funding_accounts {
        match accounts.funds_account(account_type) {
            Some(account) => match reservation_token {
                Some(token) => account.release_reservation_if_owner(tx, token),
                None => account.release_reservation(tx),
            },
            None => {
                if let Some(wallet_id) = log_wallet_id {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        account = %account_type,
                        "could not release UTXO reservation: funds account not found"
                    );
                }
            }
        }
    }
}

/// Unified reservation release across all contributing `funding_accounts`.
///
/// Acquires a read lock on `wallet_manager` (since `ReservationSet` uses
/// interior locking). When `expected_generation` is `Some`, validates under the
/// same lock hold that the registered wallet is still that exact generation,
/// refusing to touch a wallet re-created under the same id.
pub(crate) async fn release_reservations(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    expected_generation: Option<&Arc<WalletGeneration>>,
    funding_accounts: &[AccountType],
    tx: &Transaction,
    reservation_token: Option<ReservationToken>,
) {
    let wm = wallet_manager.read().await;
    let Some(info) = wm.get_wallet_info(wallet_id) else {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            ?funding_accounts,
            "could not release UTXO reservation: wallet not found"
        );
        return;
    };
    if expected_generation.is_some_and(|expected| !Arc::ptr_eq(&info.generation, expected)) {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            ?funding_accounts,
            "skipping reservation release: wallet was re-created under the same id"
        );
        return;
    }
    release_in_accounts(
        &info.core_wallet.accounts,
        funding_accounts,
        tx,
        reservation_token,
        Some(wallet_id),
    );
}

/// Release `funding_accounts`' UTXO reservations for `tx` after a definitive
/// [`BroadcastError::Rejected`](crate::broadcaster::BroadcastError::Rejected).
///
/// Ordering contract: remove resumability (e.g., untrack asset-lock row) BEFORE
/// awaiting this call, mark `InBroadcastPin::settle_released_on_drop` before
/// awaiting, and drop the pin only AFTER this call returns. Callers without a
/// `reservation_token` must hold the generation lifecycle gate and keep inputs
/// fenced across the call.
pub(crate) async fn release_reservation_after_rejected_broadcast(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    funding_accounts: &[AccountType],
    tx: &Transaction,
    reservation_token: Option<ReservationToken>,
) {
    release_reservations(
        wallet_manager,
        wallet_id,
        None,
        funding_accounts,
        tx,
        reservation_token,
    )
    .await;
}
