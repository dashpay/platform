use super::*;
use crate::broadcaster::{BroadcastError, SpvChannel};
use crate::changeset::{AssetLockEntry, ClientWalletStartState, IdentityManagerStartState};
use crate::test_support::core_fixtures::{outside, pay, spend_of, stored_utxo};
use crate::test_support::prelude::*;
use crate::test_support::{NoopTestEventHandler, RecordingPersister};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::AssetLockStuckReason;
use async_trait::async_trait;
use dash_spv::BroadcastResult;
use dashcore::{Transaction, Txid};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::{Seed, Wallet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use AssetLockStatus::{Broadcast, Built, InstantSendLocked};

/// A Core network that is always connected, and accepts what it is sent, or never answers.
#[derive(Default)]
struct CoreNetwork {
    hangs: bool,
    sent: Mutex<Vec<Txid>>,
}

impl CoreNetwork {
    fn sent(&self) -> Vec<Txid> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl SpvChannel for CoreNetwork {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.sent.lock().unwrap().push(transaction.txid());
        if self.hangs {
            std::future::pending::<()>().await;
        }
        Ok(BroadcastResult::Accepted { relayed_by: 1 })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

/// What the host stored of a wallet: `lock`, left by an earlier process.
struct Stored {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    lock: TrackedAssetLock,
}

impl Stored {
    fn with_a_lock_at(status: AssetLockStatus) -> Self {
        let wallet = Wallet::from_seed(
            Seed::new([5; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap();
        let managed = ManagedWalletInfo::from_wallet(&wallet, 0);
        let lock = fixtures::asset_lock_of(
            &managed,
            AssetLockFundingType::IdentityRegistration,
            status,
            1,
        );
        Self {
            wallet,
            managed,
            lock,
        }
    }

    /// The lock spent the wallet's only coin, and no block has the spend yet: a host still lists
    /// the coin.
    fn paid_with_a_coin_still_listed(mut self) -> Self {
        let account = self.managed.first_bip44_managed_account_mut().unwrap();
        let address = account.all_addresses()[0].clone();
        let funding = spend_of(&[outside(1)], vec![pay(1_001_000, &address)]);
        let coin = stored_utxo(&funding, 0, address);
        self.lock.transaction.input = spend_of(&[coin.outpoint], Vec::new()).input;
        self.lock.out_point = OutPoint::new(self.lock.transaction.txid(), 0);
        account.utxos.insert(coin.outpoint, coin);
        self
    }

    fn start_state(&self) -> ClientWalletStartState {
        ClientWalletStartState {
            wallet: self.wallet.clone(),
            wallet_info: self.managed.clone(),
            identity_manager: IdentityManagerStartState::default(),
            unused_asset_locks: BTreeMap::from([(
                0,
                BTreeMap::from([(self.lock.out_point, self.lock.clone())]),
            )]),
            unconfirmed_outgoing_txs: Vec::new(),
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }
}

/// A process that starts over what an earlier one stored.
struct Process {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    network: Arc<CoreNetwork>,
    wallet_id: WalletId,
    out_point: OutPoint,
    /// Set to make a load fail after it published the wallet.
    load_fails: Arc<AtomicBool>,
}

impl Process {
    fn over(stored: Stored, network: CoreNetwork) -> Self {
        let wallet_id = stored.wallet.compute_wallet_id();
        let out_point = stored.lock.out_point;
        let load_fails = Arc::new(AtomicBool::new(false));
        let fails = Arc::clone(&load_fails);
        let persister = RecordingPersister::new().loading(move || {
            let mut wallets = BTreeMap::from([(wallet_id, stored.start_state())]);
            if fails.load(Ordering::SeqCst) {
                // Its id is not the one its keys give, which a load refuses.
                wallets.insert([0xFF; 32], stored.start_state());
            }
            ClientStartState {
                wallets,
                ..Default::default()
            }
        });
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet()),
            Arc::new(persister),
            Arc::new(NoopTestEventHandler),
        ));
        let network = Arc::new(network);
        let channel: Arc<dyn SpvChannel> = Arc::clone(&network) as _;
        assert!(manager.test_spv_channel.set(channel).is_ok());
        Self {
            manager,
            network,
            wallet_id,
            out_point,
            load_fails,
        }
    }

    async fn started(status: AssetLockStatus, network: CoreNetwork) -> Self {
        Self::started_over(Stored::with_a_lock_at(status), network).await
    }

    async fn started_over(stored: Stored, network: CoreNetwork) -> Self {
        let process = Self::over(stored, network);
        process.manager.load_from_persistor().await.unwrap();
        process
    }

    fn loop_runs(&self) -> bool {
        self.manager.asset_lock_catch_up_manager.is_running()
    }

    async fn status(&self) -> AssetLockStatus {
        self.manager
            .wallet_manager
            .read()
            .await
            .info(&self.wallet_id)
            .tracked_asset_locks[&self.out_point]
            .status
            .clone()
    }

    /// The lock's row as the host got it last.
    fn stored_row(&self) -> Option<AssetLockEntry> {
        let stored = self.manager.persister.stored_changesets().into_iter();
        stored
            .filter_map(|changes| changes.asset_locks?.asset_locks.remove(&self.out_point))
            .next_back()
    }

    async fn holds_a_coin(&self) -> bool {
        let wallets = self.manager.wallet_manager.read().await;
        let accounts = &wallets.info(&self.wallet_id).core_wallet.accounts;
        accounts
            .all_funding_accounts()
            .iter()
            .any(|account| !account.utxos.is_empty())
    }

    async fn stuck_reason(&self) -> Option<AssetLockStuckReason> {
        let wallet = self.manager.registered_wallet(&self.wallet_id).await;
        let locks = Arc::clone(wallet.asset_locks());
        locks.asset_lock_stuck_reason(&self.out_point).await
    }

    /// The locks the loop still tries.
    async fn open(&self) -> Vec<OutPoint> {
        let wallet = self.manager.registered_wallet(&self.wallet_id).await;
        wallet.asset_locks().open_interrupted_locks()
    }

    async fn instant_lock_arrives(&self) {
        let mut wallets = self.manager.wallet_manager.write().await;
        let info = wallets.info_mut(&self.wallet_id);
        let transaction = info.tracked_asset_locks[&self.out_point]
            .transaction
            .clone();
        fixtures::see_instant_lock(&mut info.core_wallet, transaction);
        drop(wallets);
        self.manager.lock_notify.notify_waiters();
    }

    async fn sent_the_lock(&self) {
        eventually("the lock is sent", async || {
            self.network.sent() == [self.out_point.txid]
        })
        .await;
    }
}

async fn eventually(what: &str, holds: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !holds().await {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_finish_a_lock_after_a_load_without_a_host_call() {
    for status in [Built, Broadcast] {
        let process = Process::started(status.clone(), CoreNetwork::default()).await;

        process.sent_the_lock().await;
        eventually("the row says it was sent", async || {
            process.status().await == Broadcast
        })
        .await;
        process.instant_lock_arrives().await;
        eventually("the lock has its proof", async || {
            process.status().await == InstantSendLocked
        })
        .await;
        eventually("the host has the proof", async || {
            process
                .stored_row()
                .is_some_and(|row| row.status == InstantSendLocked && row.proof.is_some())
        })
        .await;

        assert_eq!(process.stuck_reason().await, None, "{status:?}");
        assert!(process.manager.shutdown().await.all_clean());
    }
}

/// The load takes the coins of an unfinished lock out of the wallet again. They are still the
/// lock's to spend, so its own replayed spend must not pass for another payment that took them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_a_lock_whose_spend_the_load_replayed() {
    for status in [Built, Broadcast] {
        let stored = Stored::with_a_lock_at(status.clone()).paid_with_a_coin_still_listed();
        let process = Process::started_over(stored, CoreNetwork::default()).await;
        assert!(!process.holds_a_coin().await, "the load replayed the spend");

        process.sent_the_lock().await;
        process.instant_lock_arrives().await;
        eventually("the lock has its proof", async || {
            process.status().await == InstantSendLocked
        })
        .await;

        assert_eq!(process.stuck_reason().await, None, "{status:?}");
        assert!(process.manager.shutdown().await.all_clean());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_start_no_loop_for_a_wallet_without_an_interrupted_lock() {
    let process = Process::started(AssetLockStatus::ChainLocked, CoreNetwork::default()).await;

    assert!(!process.loop_runs());
    assert!(process.manager.shutdown().await.all_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_a_send_at_shutdown_and_leave_the_lock_to_be_sent_again() {
    let process = Process::started(
        Built,
        CoreNetwork {
            hangs: true,
            ..Default::default()
        },
    )
    .await;
    process.sent_the_lock().await;

    let report = process.manager.shutdown().await;

    assert!(report.all_clean(), "{report:?}");
    assert!(!process.loop_runs());
    assert_eq!(process.status().await, Built);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hold_up_neither_pending_operations_nor_an_address_reset() {
    let process = Process::started(
        Broadcast,
        CoreNetwork {
            hangs: true,
            ..Default::default()
        },
    )
    .await;
    process.sent_the_lock().await;

    let operations = process.manager.pending_operations_resume();
    eventually("a pass over pending operations completes", async || {
        operations
            .settle_at_from(&*process.manager.sdk, now())
            .await
    })
    .await;
    process
        .manager
        .reset_platform_address_sync_state()
        .await
        .expect("the reset does not wait for the lock");

    assert!(process.manager.asset_lock_catch_up_manager.is_catching_up());
    assert!(process.manager.shutdown().await.all_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_nothing_for_a_load_that_fails() {
    let process = Process::over(Stored::with_a_lock_at(Built), CoreNetwork::default());
    process.load_fails.store(true, Ordering::SeqCst);

    process.manager.load_from_persistor().await.unwrap_err();

    assert!(!process.loop_runs());
    assert!(process.network.sent().is_empty());
}

/// A host loads again at will, over a store that may still have the lock as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_locks_of_a_registered_wallet_over_later_loads() {
    let process = Process::started(Built, CoreNetwork::default()).await;
    process.sent_the_lock().await;

    process.manager.load_from_persistor().await.unwrap();
    process.load_fails.store(true, Ordering::SeqCst);
    process.manager.load_from_persistor().await.unwrap_err();
    assert_eq!(process.open().await, [process.out_point], "none is lost");

    process.instant_lock_arrives().await;
    eventually("the loop is done with the lock", async || {
        process.open().await.is_empty()
    })
    .await;
    process.load_fails.store(false, Ordering::SeqCst);
    process.manager.load_from_persistor().await.unwrap();

    assert!(process.open().await.is_empty(), "none comes back");
    assert_eq!(process.status().await, InstantSendLocked);
    assert_eq!(process.network.sent(), [process.out_point.txid]);
    assert!(process.manager.shutdown().await.all_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_let_a_wallet_be_removed_while_its_lock_waits_for_a_proof() {
    let process = Process::started(Built, CoreNetwork::default()).await;
    process.sent_the_lock().await;
    eventually("the send is over", async || {
        process.status().await == Broadcast
    })
    .await;

    let removal = process.manager.remove_wallet(&process.wallet_id);
    tokio::time::timeout(Duration::from_secs(60), removal)
        .await
        .expect("the removal does not wait for the proof")
        .expect("the wallet is removed");

    assert!(process.manager.shutdown().await.all_clean());
}
