//! Core wallet handle: balance, addresses, gap limits, and generation identity.

use std::sync::Arc;

use dashcore::Address as DashAddress;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::KeySource;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockReadGuard};

use super::balance::WalletBalance;
use super::generation::WalletGeneration;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Lightweight, cheaply cloneable Core wallet handle over a shared
/// `WalletManager<PlatformWalletInfo>`. Generic over broadcaster `B` for static dispatch.
pub struct CoreWallet<B: TransactionBroadcaster + ?Sized> {
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) wallet_id: WalletId,
    pub(crate) broadcaster: Arc<B>,
    generation: Arc<WalletGeneration>,
}

fn next_bip44_address(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    account_index: u32,
    change: bool,
) -> Result<DashAddress, PlatformWalletError> {
    let (wallet, info) = wm.get_wallet_and_info_mut(wallet_id).ok_or_else(|| {
        PlatformWalletError::WalletNotFound("Wallet not found in wallet manager".to_string())
    })?;
    let index = ChildIndex::new(account_index).ok();
    let xpub = index
        .and_then(|i| wallet.accounts.standard_bip44_accounts.get(&i))
        .map(|a| a.account_xpub)
        .ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!("BIP-44 account {account_index} not found"))
        })?;
    let account = index
        .and_then(|i| {
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&i)
        })
        .ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "BIP-44 managed account {account_index} not found"
            ))
        })?;
    let result = if change {
        account.next_change_address(Some(&xpub))
    } else {
        account.next_receive_address(Some(&xpub))
    };
    result.map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        broadcaster: Arc<B>,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            sdk,
            wallet_manager,
            wallet_id,
            broadcaster,
            generation,
        }
    }

    /// Lock-free balance snapshot for UI reads.
    pub fn balance(&self) -> &WalletBalance {
        self.generation.balance()
    }

    /// Wallet id this `CoreWallet` operates on.
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Whether `self` and `other` name the same live wallet generation (aliases
    /// share the same `Arc<WalletGeneration>`; remove-and-recreate mints a fresh one).
    pub fn is_same_generation<O: TransactionBroadcaster + ?Sized>(
        &self,
        other: &CoreWallet<O>,
    ) -> bool {
        self.wallet_id == other.wallet_id
            && Arc::ptr_eq(&self.wallet_manager, &other.wallet_manager)
            && Arc::ptr_eq(&self.generation, &other.generation)
    }

    pub(crate) fn generation(&self) -> &Arc<WalletGeneration> {
        &self.generation
    }

    /// Enter this generation's shared lifecycle gate (see [`WalletGeneration::payment_guard`]).
    pub async fn generation_payment_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.generation.payment_guard().await
    }

    /// Clone of this handle's generation marker for `SignedCoreTransaction::new_for_test`.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn test_generation_marker(&self) -> Arc<WalletGeneration> {
        Arc::clone(&self.generation)
    }

    pub async fn set_gap_limit(
        &self,
        account_type: AccountTypePreference,
        account_index: u32,
        gap_limit: u32,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_and_info_mut(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound("Wallet not found in wallet manager".to_string())
        })?;
        let index = ChildIndex::new(account_index).map_err(|e| {
            PlatformWalletError::InvalidParameter(format!("account index {account_index}: {e}"))
        })?;
        let concrete = account_type.account_type(index).ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "{account_type:?} names a set of accounts; set a gap limit per account"
            ))
        })?;
        let xpub = wallet
            .accounts
            .account_of_type(concrete)
            .map(|a| a.account_xpub)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(format!(
                    "wallet account {account_type:?} #{account_index} not found"
                ))
            })?;
        let account = info
            .core_wallet
            .accounts
            .funds_account_mut(&concrete)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(format!(
                    "managed account {account_type:?} #{account_index} not found"
                ))
            })?;
        account
            .set_gap_limit(gap_limit, &KeySource::Public(xpub))
            .map(|_| ())
            .map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))
    }

    /// Get the next unused BIP-44 external (receive) address for a specific account.
    pub async fn next_receive_address_for_account(
        &self,
        account_index: u32,
    ) -> Result<DashAddress, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        next_bip44_address(&mut wm, &self.wallet_id, account_index, false)
    }

    /// Blocking version of [`next_receive_address_for_account`](Self::next_receive_address_for_account).
    pub fn next_receive_address_for_account_blocking(
        &self,
        account_index: u32,
    ) -> Result<DashAddress, PlatformWalletError> {
        let mut wm = self.wallet_manager.blocking_write();
        next_bip44_address(&mut wm, &self.wallet_id, account_index, false)
    }

    /// Get the next unused BIP-44 internal (change) address for a specific account.
    pub async fn next_change_address_for_account(
        &self,
        account_index: u32,
    ) -> Result<DashAddress, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        next_bip44_address(&mut wm, &self.wallet_id, account_index, true)
    }

    /// Blocking version of [`next_change_address_for_account`](Self::next_change_address_for_account).
    pub fn next_change_address_for_account_blocking(
        &self,
        account_index: u32,
    ) -> Result<DashAddress, PlatformWalletError> {
        let mut wm = self.wallet_manager.blocking_write();
        next_bip44_address(&mut wm, &self.wallet_id, account_index, true)
    }

    /// Get the network from the SDK.
    pub fn network(&self) -> key_wallet::Network {
        self.sdk.network
    }

    /// Current `last_processed_height` (the monotonic clock reservations are stamped with),
    /// or `None` if the wallet is no longer registered.
    pub(crate) async fn last_processed_height(&self) -> Option<u32> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_and_info(&self.wallet_id)
            .map(|(_, info)| info.core_wallet.last_processed_height())
    }

    /// Whether this handle's generation is still the one registered under `wallet_id`.
    /// Callers requiring atomicity against teardown must hold
    /// [`generation_payment_guard`](Self::generation_payment_guard) across check and action.
    pub async fn is_current_generation(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, self.generation()))
    }
}

impl<B: TransactionBroadcaster + ?Sized> std::fmt::Debug for CoreWallet<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreWallet")
            .field("network", &self.sdk.network)
            .finish()
    }
}

impl<B: TransactionBroadcaster + ?Sized> Clone for CoreWallet<B> {
    fn clone(&self) -> Self {
        Self {
            sdk: Arc::clone(&self.sdk),
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            broadcaster: Arc::clone(&self.broadcaster),
            generation: Arc::clone(&self.generation),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use key_wallet::account::account_type::StandardAccountType;

    use super::{CoreWallet, WalletGeneration};
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::test_support::funded_wallet_manager;
    use crate::wallet::core::test_helpers::mock_sdk;

    #[tokio::test]
    async fn is_same_generation_distinguishes_recreation_from_aliases() {
        let (manager, wallet_id, generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = mock_sdk();
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting());

        let gen_a = CoreWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&manager),
            wallet_id,
            Arc::clone(&broadcaster),
            generation,
        );
        let alias = gen_a.clone();
        assert!(gen_a.is_same_generation(&alias));
        assert!(alias.is_same_generation(&gen_a));

        let gen_b = CoreWallet::new(
            sdk,
            Arc::clone(&manager),
            wallet_id,
            broadcaster,
            Arc::new(WalletGeneration::new()),
        );
        assert!(!gen_a.is_same_generation(&gen_b));
        assert_eq!(gen_a.wallet_id(), gen_b.wallet_id());
        assert!(Arc::ptr_eq(&gen_a.wallet_manager, &gen_b.wallet_manager));
    }
}
