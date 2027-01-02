//! Core wallet functionality: balance, UTXOs, addresses, transaction history.

use crate::WalletResult;
use std::sync::Arc;

use super::balance::WalletBalance;
use super::generation::WalletGeneration;

use dashcore::Address as DashAddress;
use tokio::sync::{RwLock, RwLockReadGuard};
use tokio_util::sync::CancellationToken;

use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::KeySource;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet_manager::WalletManager;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::outbox::Outbox;
use crate::wallet::ledger::{WalletLedger, WalletRead, WalletWrite};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Core wallet providing UTXO, balance, and address functionality.
pub struct CoreWallet<B: TransactionBroadcaster + ?Sized> {
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    #[cfg(test)]
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) wallet_id: WalletId,
    pub(crate) broadcaster: Arc<B>,
    generation: Arc<WalletGeneration>,
    ledger: Arc<WalletLedger>,
    /// The operations this wallet sent and does not know the outcome of. A store of its own
    /// until the manager hands the wallet its own ([`Self::with_outbox`]).
    pub(crate) outbox: Arc<Outbox>,
    /// Cancelled once the manager that built this wallet is shut down. A token of its own, which
    /// nothing cancels, until the manager hands the wallet its own ([`Self::with_closing`]).
    closing: CancellationToken,
    /// Where a transaction is stored before it is sent. `None` until the wallet is given one
    /// ([`Self::with_persister`]): nothing is stored then.
    persister: Option<WalletPersister>,
}

enum AddressBranch {
    Receive,
    Change,
}

fn not_in_manager() -> PlatformWalletError {
    PlatformWalletError::WalletNotFound("Wallet not found in wallet manager".to_string())
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        broadcaster: Arc<B>,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        let ledger = Arc::new(WalletLedger::new(
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&generation),
        ));
        Self {
            sdk,
            #[cfg(test)]
            wallet_manager,
            wallet_id,
            broadcaster,
            generation,
            ledger,
            outbox: Arc::new(Outbox::in_memory()),
            closing: CancellationToken::new(),
            persister: None,
        }
    }

    /// The owner of this registration's state: the one way wallet code reads or changes it.
    pub(crate) fn ledger(&self) -> &Arc<WalletLedger> {
        &self.ledger
    }

    /// The wallet keeping its pending operations in `outbox`, the manager's: one store for every
    /// wallet of the manager, purged of a wallet's records when the wallet is removed.
    pub(crate) fn with_outbox(mut self, outbox: Arc<Outbox>) -> Self {
        self.outbox = outbox;
        self
    }

    /// Shares the manager's `closing` token with this wallet.
    pub(crate) fn with_closing(mut self, closing: CancellationToken) -> Self {
        self.closing = closing;
        self
    }

    /// Stores every payment of this wallet through `persister` before sending it, if its backend
    /// can ([`CoreWallet::send_stored`]).
    pub(crate) fn with_persister(mut self, persister: WalletPersister) -> Self {
        self.persister = Some(persister);
        self
    }

    pub(super) fn persister(&self) -> Option<&WalletPersister> {
        self.persister.as_ref()
    }

    /// Cancelled once the manager that built this wallet is shut down, see
    /// [`PlatformWalletManager::end_asset_lock_waits_without_deadline`](crate::PlatformWalletManager::end_asset_lock_waits_without_deadline).
    pub(crate) fn closing(&self) -> &CancellationToken {
        &self.closing
    }

    /// Lock-free balance snapshot for UI reads.
    pub fn balance(&self) -> &WalletBalance {
        self.generation.balance()
    }

    /// Wallet id this `CoreWallet` operates on. Exposed so FFI callers that need to construct a
    /// per-call `Signer` (e.g. `MnemonicResolverCoreSigner`) can thread the same wallet id the
    /// resolver callback will receive.
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Whether `self` and `other` are handles to the same wallet *generation* —
    /// the same logical wallet AND the same live in-memory instance.
    ///
    /// Two aliases of one generation (the `Arc<PlatformWallet>` clones handed out by
    /// `PlatformWalletManager::get_wallet`) share the per-generation
    /// [`Arc<WalletGeneration>`](WalletGeneration); a wallet removed and re-created under the same
    /// `wallet_id` gets a fresh one. `Arc::ptr_eq` on it therefore distinguishes generations that
    /// `wallet_id` — and the shared multi-wallet `WalletManager` `Arc` — alone cannot (both are
    /// equal across a remove-then-recreate). While either handle is held that `Arc` cannot be
    /// freed, so its address can never be reused for a different generation, which makes the
    /// pointer comparison sound (the same soundness argument the registry already relies on for
    /// `Arc::ptr_eq` on the manager).
    pub fn is_same_generation<O: TransactionBroadcaster + ?Sized>(
        &self,
        other: &CoreWallet<O>,
    ) -> bool {
        self.wallet_id == other.wallet_id
            && self.ledger.shares_registry_with(&other.ledger)
            && Arc::ptr_eq(&self.generation, &other.generation)
    }

    pub(crate) fn generation(&self) -> &Arc<WalletGeneration> {
        &self.generation
    }

    pub(crate) async fn read_info(&self) -> WalletResult<WalletRead<'_>> {
        self.ledger.read().await
    }

    pub(crate) async fn write_info(&self) -> WalletResult<WalletWrite<'_>> {
        self.ledger.write().await
    }

    pub(crate) async fn try_asset_lock_dispatch_guard(
        &self,
    ) -> WalletResult<RwLockReadGuard<'_, ()>> {
        let refused = || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id));
        let guard = self.generation.try_payment_guard().ok_or_else(refused)?;
        self.is_current_generation()
            .await
            .then_some(guard)
            .ok_or_else(refused)
    }

    /// Enter THIS generation's lifecycle gate as a payment operation — see
    /// [`WalletGeneration::payment_guard`].
    ///
    /// Every path that publishes an ownership handle for this generation (a registry token, a V2
    /// finalized-transaction handle) or pushes one of its transactions to the network must hold
    /// this across both its [`is_current_generation`](Self::is_current_generation) check and the
    /// action that check authorizes. Without it the check is a bare point-in-time observation and a
    /// teardown can complete in the gap.
    ///
    /// Scoped to this generation, so holding it across a slow SPV send blocks
    /// only this wallet's teardown — never an unrelated wallet's.
    pub async fn generation_payment_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.generation.payment_guard().await
    }

    /// This handle's per-generation identity marker, cloned — for tests (and downstream FFI-crate
    /// tests via `test-utils`) that build a finalized
    /// [`SignedCoreTransaction`](crate::SignedCoreTransaction) with
    /// [`new_for_test`](crate::SignedCoreTransaction::new_for_test) and must stamp it with the SAME
    /// generation they then register it against, exactly as the production `finalize_transaction`
    /// path binds a token to the finalizing wallet.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn test_generation_marker(&self) -> Arc<WalletGeneration> {
        Arc::clone(&self.generation)
    }

    pub async fn set_gap_limit(
        &self,
        account_type: AccountTypePreference,
        account_index: u32,
        gap_limit: u32,
    ) -> WalletResult<()> {
        let mut state = self.ledger.write().await.map_err(|_| not_in_manager())?;
        let (wallet, info) = state.wallet_and_info_mut();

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
    ) -> WalletResult<DashAddress> {
        let state = self.ledger.write().await;
        self.next_address(state, account_index, AddressBranch::Receive)
    }

    /// Blocking version of `next_receive_address_for_account`.
    pub fn next_receive_address_for_account_blocking(
        &self,
        account_index: u32,
    ) -> WalletResult<DashAddress> {
        let state = self.ledger.blocking_write();
        self.next_address(state, account_index, AddressBranch::Receive)
    }

    /// Get the next unused BIP-44 internal (change) address for a specific account.
    pub async fn next_change_address_for_account(
        &self,
        account_index: u32,
    ) -> WalletResult<DashAddress> {
        let state = self.ledger.write().await;
        self.next_address(state, account_index, AddressBranch::Change)
    }

    /// Blocking version of `next_change_address_for_account`.
    pub fn next_change_address_for_account_blocking(
        &self,
        account_index: u32,
    ) -> WalletResult<DashAddress> {
        let state = self.ledger.blocking_write();
        self.next_address(state, account_index, AddressBranch::Change)
    }

    fn next_address(
        &self,
        state: WalletResult<WalletWrite<'_>>,
        account_index: u32,
        branch: AddressBranch,
    ) -> WalletResult<DashAddress> {
        let mut state = state.map_err(|_| not_in_manager())?;
        let (wallet, info) = state.wallet_and_info_mut();

        let index = ChildIndex::new(account_index).ok();
        let xpub = index
            .and_then(|index| wallet.accounts.standard_bip44_accounts.get(&index))
            .map(|a| a.account_xpub)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(format!(
                    "BIP-44 account {} not found",
                    account_index
                ))
            })?;

        let account = index
            .and_then(|index| {
                info.core_wallet
                    .accounts
                    .standard_bip44_accounts
                    .get_mut(&index)
            })
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(format!(
                    "BIP-44 managed account {} not found",
                    account_index
                ))
            })?;

        match branch {
            AddressBranch::Receive => account.next_receive_address(Some(&xpub)),
            AddressBranch::Change => account.next_change_address(Some(&xpub)),
        }
        .map_err(|error| PlatformWalletError::AddressOperation(error.to_string()))
    }

    /// Get the network from the SDK.
    pub fn network(&self) -> key_wallet::Network {
        self.sdk.network
    }

    pub(crate) async fn last_processed_height(&self) -> Option<u32> {
        let state = self.ledger.read().await.ok()?;
        Some(state.core_wallet.last_processed_height())
    }

    /// Whether the generation this handle names is STILL the one registered
    /// under its `wallet_id` in the manager.
    ///
    /// [`is_same_generation`](Self::is_same_generation) compares two *handles*
    /// and therefore cannot see either way a generation stops being current:
    ///
    /// * **Removed** (`platform_wallet_manager_remove_wallet`). A retained
    ///   handle keeps `wallet_id`, the shared manager `Arc`, and its own
    ///   [`WalletGeneration`] `Arc` alive, so two handles to the removed
    ///   generation still compare equal to each other. Only a lookup against the
    ///   manager can tell that nothing is registered under the id any more.
    /// * **Re-created** under the same id. `wallet_id` and the manager `Arc` are
    ///   preserved; only the `WalletGeneration` `Arc` is fresh.
    ///
    /// Both cases mean the same thing to a deferred payment: the accounts — and therefore the
    /// `ReservationSet` holding its funding inputs — that this handle names are no longer the
    /// wallet's live state, so acting on them would spend against state the manager no longer owns.
    /// Callers that must be atomic against a concurrent teardown take
    /// [`generation_payment_guard`](Self::generation_payment_guard) around the check and the action
    /// it gates; on its own this is a point-in-time observation.
    pub async fn is_current_generation(&self) -> bool {
        self.ledger.is_current().await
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
            #[cfg(test)]
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            broadcaster: Arc::clone(&self.broadcaster),
            generation: Arc::clone(&self.generation),
            ledger: Arc::clone(&self.ledger),
            outbox: Arc::clone(&self.outbox),
            closing: self.closing.clone(),
            persister: self.persister.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use key_wallet::account::account_type::StandardAccountType;

    use super::WalletGeneration;
    use crate::test_support::{funded_spv_core_wallet, funded_wallet_manager, AlwaysOkBroadcaster};
    use crate::wallet::core::CoreWallet;

    #[tokio::test]
    async fn should_select_the_same_address_branches_for_blocking_and_async_callers() {
        let (core, _) = funded_spv_core_wallet(StandardAccountType::BIP44Account).await;
        let receive = core.next_receive_address_for_account(0).await.unwrap();
        let change = core.next_change_address_for_account(0).await.unwrap();
        assert_ne!(receive, change);
        let async_error = core.next_receive_address_for_account(42).await.unwrap_err();
        tokio::task::spawn_blocking(move || {
            assert_eq!(
                core.next_receive_address_for_account_blocking(0).unwrap(),
                receive
            );
            assert_eq!(
                core.next_change_address_for_account_blocking(0).unwrap(),
                change
            );
            assert_eq!(
                core.next_receive_address_for_account_blocking(42)
                    .unwrap_err()
                    .to_string(),
                async_error.to_string()
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn is_same_generation_distinguishes_recreation_from_aliases() {
        let (manager, wallet_id, generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let broadcaster = Arc::new(AlwaysOkBroadcaster);

        let generation_a = CoreWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&manager),
            wallet_id,
            Arc::clone(&broadcaster),
            Arc::clone(&generation),
        );

        let alias = generation_a.clone();
        assert!(generation_a.is_same_generation(&alias));
        assert!(alias.is_same_generation(&generation_a));

        let generation_b = CoreWallet::new(
            sdk,
            Arc::clone(&manager),
            wallet_id,
            broadcaster,
            Arc::new(WalletGeneration::new()),
        );
        assert!(!generation_a.is_same_generation(&generation_b));
        assert_eq!(generation_a.wallet_id(), generation_b.wallet_id());
        assert!(Arc::ptr_eq(
            &generation_a.wallet_manager,
            &generation_b.wallet_manager
        ));
        manager
            .write()
            .await
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .generation = Arc::clone(generation_b.generation());
        assert!(generation_a.read_info().await.is_err());
        assert!(alias.write_info().await.is_err());
        assert!(generation_a.try_asset_lock_dispatch_guard().await.is_err());
        assert!(generation_b.read_info().await.is_ok());
        assert!(generation_b.write_info().await.is_ok());
    }
}
