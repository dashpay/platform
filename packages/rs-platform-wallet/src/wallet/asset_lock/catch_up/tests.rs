use super::*;
use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
use crate::broadcaster::BroadcastError;
use crate::test_support::prelude::*;
use crate::test_support::{cold_mock_sdk_on_network_at, RecordingPersister};
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use async_trait::async_trait;
use dashcore::{Transaction, Txid};
use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use std::future::Future;
use std::sync::Mutex;
use tokio::sync::{watch, Notify, RwLock};
use AssetLockFundingType::{
    AssetLockAddressTopUp, AssetLockShieldedAddressTopUp, IdentityRegistration,
};
use AssetLockStatus::{Broadcast, Built, InstantSendLocked};

const POLICY: ResumePolicy = ResumePolicy::DEFAULT;
/// When the tests run their first pass.
const START: u64 = 1_800_000_000;

/// What the network does with a transaction it is sent.
#[derive(Clone, Copy)]
enum Answer {
    Accept,
    /// Refuses it before it is dispatched.
    Refuse,
    /// Never answers.
    Hang,
    /// Says nothing until the broadcaster gives up, as for a transaction the network refuses.
    Silence,
}

/// The Core network as a wallet's broadcaster sees it.
struct CoreNetwork {
    connected: watch::Sender<bool>,
    /// The run of a transport that keeps announcing what it was given.
    run: Mutex<Option<u64>>,
    answer: Mutex<Answer>,
    sent: Mutex<Vec<Txid>>,
}

impl CoreNetwork {
    fn sent(&self) -> Vec<Txid> {
        self.sent.lock().unwrap().clone()
    }

    fn answers(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn runs(&self, run: Option<u64>) {
        *self.run.lock().unwrap() = run;
    }
}

#[async_trait]
impl TransactionBroadcaster for CoreNetwork {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let refused = |reason: &str| {
            Err(BroadcastError::Rejected {
                reason: reason.to_string(),
            })
        };
        if !*self.connected.borrow() {
            return refused("no connected peers");
        }
        let txid = transaction.txid();
        self.sent.lock().unwrap().push(txid);
        let answer = *self.answer.lock().unwrap();
        match answer {
            Answer::Accept => Ok(txid),
            Answer::Refuse => refused("refused before dispatch"),
            Answer::Hang => std::future::pending().await,
            Answer::Silence => {
                seconds(60).await;
                Err(BroadcastError::MaybeSent {
                    reason: "no acceptance signal".to_string(),
                })
            }
        }
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        let mut connected = self.connected.subscribe();
        let ready = connected.wait_for(|connected| *connected);
        let ready = tokio::time::timeout(timeout, ready).await;
        ready.is_ok_and(|connection| connection.is_ok())
    }

    fn sending_run(&self) -> Option<u64> {
        *self.run.lock().unwrap()
    }
}

/// A wallet an earlier process left asset locks in.
struct Restarted {
    manager: AssetLockManager<dyn TransactionBroadcaster>,
    network: Arc<CoreNetwork>,
    wallets: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    lock_notify: Arc<Notify>,
}

impl Restarted {
    async fn wallet() -> Self {
        Self::wallet_on(mock_testnet()).await
    }

    async fn wallet_on(sdk: dash_sdk::Sdk) -> Self {
        let (wallets, wallet_id, generation, _signer) = fixtures::funded_bip44().await;
        let network = Arc::new(CoreNetwork {
            connected: watch::Sender::new(true),
            run: Mutex::new(Some(1)),
            answer: Mutex::new(Answer::Accept),
            sent: Mutex::default(),
        });
        let lock_notify = Arc::new(Notify::new());
        let manager = AssetLockManager::new(
            Arc::new(sdk),
            Arc::clone(&wallets),
            wallet_id,
            Arc::clone(&lock_notify),
            Arc::clone(&network) as Arc<dyn TransactionBroadcaster>,
            WalletPersister::new(wallet_id, Arc::new(RecordingPersister::new())),
            generation,
        );
        Self {
            manager,
            network,
            wallets,
            wallet_id,
            lock_notify,
        }
    }

    /// Track a lock of `funding_type` at `status`, told apart by `nonce`.
    async fn track(
        &self,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
        nonce: u32,
    ) -> OutPoint {
        let mut wallets = self.wallets.write().await;
        let info = wallets.info_mut(&self.wallet_id);
        let lock = fixtures::asset_lock_of(&info.core_wallet, funding_type, status, nonce);
        let out_point = lock.out_point;
        info.tracked_asset_locks.insert(out_point, lock);
        out_point
    }

    /// The lock an earlier process left at `status`, as a load hands it to the loop.
    async fn interrupted(&self, status: AssetLockStatus, nonce: u32) -> OutPoint {
        let out_point = self.track(IdentityRegistration, status, nonce).await;
        self.manager.catch_up_on(BTreeSet::from([out_point]));
        out_point
    }

    async fn pass_at(&self, now: u64) {
        self.manager
            .catch_up_interrupted_locks(&POLICY, || now)
            .await;
    }

    /// Run a pass and `meanwhile` beside it, and drop the pass once `meanwhile` is over.
    async fn during_a_pass(&self, meanwhile: impl Future<Output = ()>) {
        tokio::select! {
            () = self.pass_at(START) => panic!("the pass ended"),
            () = meanwhile => {}
        }
    }

    /// The network locks the transaction of `out_point` with InstantSend, and the wallet sees it.
    async fn instant_lock_arrives(&self, out_point: OutPoint) {
        let mut wallets = self.wallets.write().await;
        let info = wallets.info_mut(&self.wallet_id);
        let transaction = info.tracked_asset_locks[&out_point].transaction.clone();
        fixtures::see_instant_lock(&mut info.core_wallet, transaction);
        drop(wallets);
        self.lock_notify.notify_waiters();
    }

    async fn status(&self, out_point: OutPoint) -> AssetLockStatus {
        self.wallets
            .read()
            .await
            .info(&self.wallet_id)
            .tracked_asset_locks[&out_point]
            .status
            .clone()
    }

    async fn reason(&self, out_point: OutPoint) -> Option<AssetLockStuckReason> {
        self.manager.asset_lock_stuck_reason(&out_point).await
    }

    fn open(&self) -> Vec<OutPoint> {
        self.manager.operations.interrupted_locks.open()
    }

    fn no_retry_is_deferred(&self) -> bool {
        let deferred = self.manager.operations.deferred_resumes.lock().unwrap();
        deferred.is_empty()
    }
}

async fn seconds(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

#[tokio::test]
async fn should_take_only_the_locks_a_load_finds_without_a_proof() {
    let wallet = Restarted::wallet().await;
    let built = wallet.track(IdentityRegistration, Built, 1).await;
    let broadcast = wallet.track(IdentityRegistration, Broadcast, 2).await;
    for (nonce, status) in [
        (3, InstantSendLocked),
        (4, AssetLockStatus::ChainLocked),
        (5, AssetLockStatus::Consumed),
        (6, AssetLockStatus::RecoveredFromChain),
        (7, AssetLockStatus::DrainCompleted),
        (8, AssetLockStatus::Refunded),
    ] {
        wallet.track(IdentityRegistration, status, nonce).await;
    }

    let wallets = wallet.wallets.read().await;
    let locks = &wallets.info(&wallet.wallet_id).tracked_asset_locks;
    assert_eq!(interrupted_locks(locks), BTreeSet::from([built, broadcast]));
}

#[tokio::test(start_paused = true)]
async fn should_send_an_interrupted_lock_and_store_its_proof_once_it_arrives() {
    for status in [Built, Broadcast] {
        let wallet = Restarted::wallet().await;
        let out_point = wallet.interrupted(status.clone(), 1).await;

        tokio::join!(wallet.pass_at(START), async {
            seconds(20).await;
            assert_eq!(wallet.network.sent(), [out_point.txid], "{status:?}");
            assert_eq!(wallet.status(out_point).await, Broadcast);
            wallet.instant_lock_arrives(out_point).await;
        });

        assert_eq!(wallet.status(out_point).await, InstantSendLocked);
        assert!(wallet.open().is_empty());
        assert_eq!(wallet.reason(out_point).await, None);
    }
}

#[tokio::test(start_paused = true)]
async fn should_drop_a_lock_once_its_transaction_was_superseded() {
    let wallet = Restarted::wallet().await;
    let out_point = wallet.interrupted(Built, 1).await;
    wallet.network.answers(Answer::Silence);

    tokio::join!(wallet.pass_at(START), async {
        seconds(20).await;
        let sends = wallet.manager.core.generation().sends_in_flight();
        sends.note_swept(&[out_point.txid], Txid::from_byte_array([0xee; 32]));
    });

    let row = wallet.manager.tracked_resume_metadata(&out_point).await;
    assert!(row.is_none());
    assert!(wallet.open().is_empty());
    assert_eq!(wallet.reason(out_point).await, None);
    assert_eq!(wallet.network.sent(), [out_point.txid]);
}

/// The load recorded the lock's transaction, so the wallet can sweep it before the resume sends it.
#[tokio::test(start_paused = true)]
async fn should_not_send_a_lock_superseded_while_the_resume_waits_for_a_connection() {
    let wallet = Restarted::wallet().await;
    let out_point = wallet.track(IdentityRegistration, Built, 1).await;
    wallet.network.connected.send_replace(false);

    let resume = wallet.manager.resume_asset_lock(&out_point, None);
    let (resumed, ()) = tokio::join!(resume, async {
        seconds(5).await;
        let sends = wallet.manager.core.generation().sends_in_flight();
        sends.note_swept(&[out_point.txid], Txid::from_byte_array([0xee; 32]));
        wallet.network.connected.send_replace(true);
    });

    assert_matches!(
        resumed,
        Err(PlatformWalletError::TransactionSuperseded { .. })
    );
    assert!(wallet.network.sent().is_empty());
}

/// Its own flow sends it: a second send would turn a clean refusal of the first into an unknown
/// outcome.
#[tokio::test(start_paused = true)]
async fn should_leave_a_lock_built_in_this_process_alone() {
    let wallet = Restarted::wallet().await;
    let ours = wallet.track(IdentityRegistration, Built, 1).await;
    let interrupted = wallet.interrupted(Built, 2).await;

    wallet.pass_at(START).await;

    assert_eq!(wallet.network.sent(), [interrupted.txid]);
    assert_eq!(wallet.status(ours).await, Built);
    assert_eq!(wallet.reason(ours).await, None);
}

#[tokio::test(start_paused = true)]
async fn should_send_a_lock_once_a_run_of_a_transport_that_keeps_announcing_it() {
    let wallet = Restarted::wallet().await;
    let out_point = wallet.interrupted(Built, 1).await;

    wallet.pass_at(START).await;
    assert_eq!(wallet.reason(out_point).await, None, "waiting is no fault");
    wallet.pass_at(START).await;
    assert_eq!(wallet.network.sent(), [out_point.txid], "it only waits");

    wallet.network.runs(Some(2));
    wallet.pass_at(START).await;
    assert_eq!(wallet.network.sent(), [out_point.txid; 2], "a new run");

    // An attempt that only waits takes the proof as well.
    tokio::join!(wallet.pass_at(START), async {
        seconds(20).await;
        wallet.instant_lock_arrives(out_point).await;
    });
    assert_eq!(wallet.network.sent(), [out_point.txid; 2]);
    assert_eq!(wallet.status(out_point).await, InstantSendLocked);
}

/// The transport forgets a transaction it announced for a day, in the same run.
#[tokio::test(start_paused = true)]
async fn should_send_a_lock_again_once_the_transport_stopped_announcing_it() {
    let wallet = Restarted::wallet().await;
    let out_point = wallet.interrupted(Built, 1).await;
    wallet.pass_at(START).await;

    tokio::time::advance(Duration::from_secs(24 * 60 * 60)).await;
    wallet.pass_at(START).await;
    assert_eq!(wallet.network.sent(), [out_point.txid], "still announced");

    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    wallet.pass_at(START).await;
    assert_eq!(wallet.network.sent(), [out_point.txid; 2]);

    wallet.pass_at(START).await;
    assert_eq!(wallet.network.sent(), [out_point.txid; 2], "once a day");
}

#[tokio::test(start_paused = true)]
async fn should_send_a_lock_in_every_pass_over_a_transport_that_forgets_it() {
    let wallet = Restarted::wallet().await;
    wallet.network.runs(None);
    let out_point = wallet.interrupted(Built, 1).await;

    wallet.pass_at(START).await;
    wallet.pass_at(START).await;

    assert_eq!(wallet.network.sent(), [out_point.txid; 2]);
}

#[tokio::test(start_paused = true)]
async fn should_keep_one_stuck_lock_from_delaying_the_others() {
    let wallet = Restarted::wallet().await;
    let mut locks = [
        wallet.interrupted(Broadcast, 1).await,
        wallet.interrupted(Broadcast, 2).await,
    ];
    // A pass takes them in this order, so the stuck one comes first.
    locks.sort();
    let [stuck, other] = locks;

    wallet
        .during_a_pass(async {
            seconds(1).await;
            wallet.instant_lock_arrives(other).await;
            seconds(1).await;
            assert_eq!(wallet.status(other).await, InstantSendLocked);
        })
        .await;

    assert_eq!(wallet.open(), [stuck]);
}

#[tokio::test(start_paused = true)]
async fn should_send_nothing_without_a_connection_and_send_as_soon_as_there_is_one() {
    let wallet = Restarted::wallet().await;
    wallet.network.connected.send_replace(false);
    let locks = [
        wallet.interrupted(Built, 1).await,
        wallet.interrupted(Broadcast, 2).await,
    ];

    wallet.pass_at(START).await;

    assert!(wallet.network.sent().is_empty());
    assert!(wallet.no_retry_is_deferred());
    for lock in locks {
        assert_eq!(
            wallet.reason(lock).await,
            Some(AssetLockStuckReason::NotConnected)
        );
    }

    // No wait was added, and the reason does not outlive the missing connection.
    wallet
        .during_a_pass(async {
            seconds(5).await;
            wallet.network.connected.send_replace(true);
            seconds(1).await;
            assert_eq!(wallet.network.sent().len(), 2);
            for lock in locks {
                assert_eq!(wallet.reason(lock).await, None);
            }
        })
        .await;
}

/// One wait for the connection serves the pass, however many locks there are.
#[tokio::test(start_paused = true)]
async fn should_wait_for_a_connection_once_a_pass() {
    let wallet = Restarted::wallet().await;
    wallet.network.connected.send_replace(false);
    for nonce in 0..3 * LOCKS_AT_ONCE as u32 {
        wallet.interrupted(Built, nonce).await;
    }

    let began = tokio::time::Instant::now();
    wallet.pass_at(START).await;

    assert!(began.elapsed() < 2 * BROADCAST_TRANSPORT_READY_WAIT);
}

#[tokio::test(start_paused = true)]
async fn should_get_the_proof_of_an_already_final_lock_without_a_connection() {
    for funding_type in [IdentityRegistration, AssetLockShieldedAddressTopUp] {
        let wallet = Restarted::wallet().await;
        wallet.network.connected.send_replace(false);
        let out_point = wallet.track(funding_type, Built, 1).await;
        wallet.manager.catch_up_on(BTreeSet::from([out_point]));
        wallet.instant_lock_arrives(out_point).await;

        wallet.pass_at(START).await;

        assert_eq!(wallet.status(out_point).await, InstantSendLocked);
        assert!(wallet.network.sent().is_empty(), "{funding_type:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn should_space_out_a_lock_that_keeps_failing() {
    let wallet = Restarted::wallet().await;
    wallet.network.answers(Answer::Refuse);
    let out_point = wallet.interrupted(Broadcast, 1).await;

    let mut sent_at = Vec::new();
    for second in 0..=120 {
        let before = wallet.network.sent().len();
        wallet.pass_at(START + second).await;
        if wallet.network.sent().len() > before {
            sent_at.push(second);
        }
    }

    assert_eq!(sent_at, [0, 15, 45, 105]);
    assert_eq!(
        wallet.reason(out_point).await,
        Some(AssetLockStuckReason::SendUnconfirmed)
    );
}

#[tokio::test]
async fn should_never_try_again_a_lock_platform_would_not_credit() {
    let wallet = Restarted::wallet_on(cold_mock_sdk_on_network_at(16)).await;
    let out_point = wallet.track(AssetLockShieldedAddressTopUp, Built, 1).await;
    wallet.manager.catch_up_on(BTreeSet::from([out_point]));

    wallet.pass_at(START).await;

    assert!(wallet.open().is_empty(), "nothing is asked again");
    assert!(wallet.network.sent().is_empty());
    assert_eq!(
        wallet.reason(out_point).await,
        Some(AssetLockStuckReason::NotCredited)
    );
}

#[tokio::test]
async fn should_back_off_when_the_network_version_cannot_be_read() {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let wallet = Restarted::wallet_on(sdk).await;
    let out_point = wallet.track(AssetLockShieldedAddressTopUp, Built, 1).await;
    wallet.manager.catch_up_on(BTreeSet::from([out_point]));

    wallet.pass_at(START).await;

    let locks = &wallet.manager.operations.interrupted_locks;
    assert!(locks.due(START + 14).is_empty());
    assert_eq!(locks.due(START + 15), [out_point]);
    assert!(wallet.network.sent().is_empty());
    assert_eq!(
        wallet.reason(out_point).await,
        Some(AssetLockStuckReason::Other)
    );
}

/// What Platform credits decides about a send, and this lock needs none.
#[tokio::test(start_paused = true)]
async fn should_wait_for_the_proof_of_a_sent_lock_without_asking_what_platform_credits() {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let wallet = Restarted::wallet_on(sdk).await;
    let out_point = wallet.track(AssetLockAddressTopUp, Broadcast, 1).await;
    wallet.manager.catch_up_on(BTreeSet::from([out_point]));
    let locks = &wallet.manager.operations.interrupted_locks;
    let sent = wallet.network.sending_run().map(Sent::in_run);
    locks.ledger().open.get_mut(&out_point).unwrap().sent = sent;

    tokio::join!(wallet.pass_at(START), async {
        seconds(20).await;
        wallet.instant_lock_arrives(out_point).await;
    });

    assert_eq!(wallet.status(out_point).await, InstantSendLocked);
    assert!(wallet.network.sent().is_empty());
}

/// A shutdown drops the pass wherever it is.
#[tokio::test(start_paused = true)]
async fn should_send_a_built_lock_again_whose_send_was_cut_off() {
    let wallet = Restarted::wallet().await;
    wallet.network.answers(Answer::Hang);
    let out_point = wallet.interrupted(Built, 1).await;
    wallet.during_a_pass(seconds(1)).await;
    assert_eq!(wallet.status(out_point).await, Built);

    wallet.network.answers(Answer::Accept);
    wallet.during_a_pass(seconds(1)).await;

    assert_eq!(wallet.network.sent(), [out_point.txid; 2]);
    assert_eq!(wallet.status(out_point).await, Broadcast);
}

#[tokio::test(start_paused = true)]
async fn should_let_a_resume_of_the_user_run_beside_the_loop() {
    let wallet = Restarted::wallet().await;
    let out_point = wallet.interrupted(Built, 1).await;

    let (resumed, (), ()) = tokio::join!(
        wallet
            .manager
            .resume_asset_lock(&out_point, Some(Duration::from_secs(60))),
        wallet.pass_at(START),
        async {
            seconds(1).await;
            wallet.instant_lock_arrives(out_point).await;
        }
    );

    let (proof, _path) = resumed.expect("the resume of the user gets the proof");
    assert!(matches!(proof, AssetLockProof::Instant(_)));
    assert!(wallet
        .network
        .sent()
        .iter()
        .all(|txid| *txid == out_point.txid));
    assert!(wallet.open().is_empty());
}

/// The reason is the loop's last word on a lock another flow may settle meanwhile.
#[tokio::test(start_paused = true)]
async fn should_show_no_reason_for_a_lock_another_flow_settled() {
    let wallet = Restarted::wallet().await;
    wallet.network.answers(Answer::Refuse);
    let out_point = wallet.interrupted(Broadcast, 1).await;
    wallet.pass_at(START).await;
    assert!(wallet.reason(out_point).await.is_some());

    wallet.instant_lock_arrives(out_point).await;
    wallet
        .manager
        .resume_asset_lock(&out_point, Some(Duration::ZERO))
        .await
        .expect("the record proves the lock final");
    assert_eq!(wallet.reason(out_point).await, None);

    // The next pass drops the lock, though it is not due an attempt.
    wallet.pass_at(START).await;
    assert!(wallet.open().is_empty());
}
