//! Broadcast-side UTXO reservation cleanup.

use dashcore::Transaction;
use key_wallet::account::AccountType;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Refuse consumption at 20 `last_processed_height` blocks, before key-wallet can sweep the
/// reservation at 24. The margin accommodates a lagging processed height. Releasing an expired
/// reservation by outpoint alone could free another attempt's inputs.
pub(crate) const RESERVATION_MAX_AGE_BLOCKS: u32 = 20;

/// Whether a reservation stamped at `registered_height` is too old to act on at
/// `current_height` (see [`RESERVATION_MAX_AGE_BLOCKS`]). The registration
/// height is mandatory on both surfaces — it is derived from the finalized
/// [`SignedCoreTransaction::reservation_height`](crate::SignedCoreTransaction)
/// (captured inside the funding critical section, before the potentially-slow
/// external signer ran), never sampled independently.
pub(crate) fn reservation_expired(registered_height: u32, current_height: Option<u32>) -> bool {
    match current_height {
        Some(current) => current.saturating_sub(registered_height) >= RESERVATION_MAX_AGE_BLOCKS,
        None => false,
    }
}

/// Release funding reservations after a definitive broadcast rejection.
///
/// Callers must remove resumability before this call and protection (the
/// in-broadcast fence) only after it returns. A caller holding a pin records
/// its released verdict on the pin before awaiting.
pub(crate) async fn release_reservation_after_rejected_broadcast(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    funding_accounts: &[AccountType],
    tx: &Transaction,
    reservation_token: Option<key_wallet::ReservationToken>,
) {
    let wm = wallet_manager.read().await;
    let Some((_, info)) = wm.get_wallet_and_info(wallet_id) else {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            ?funding_accounts,
            "could not release UTXO reservation after rejected broadcast: wallet not found"
        );
        return;
    };
    for funding_account in funding_accounts {
        match info.core_wallet.accounts.funds_account(funding_account) {
            Some(account) => match reservation_token {
                Some(token) => account.release_reservation_if_owner(tx, token),
                None => account.release_reservation(tx),
            },
            None => tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                ?funding_account,
                "could not release UTXO reservation after rejected broadcast: \
                 funds account not found"
            ),
        }
    }
}
