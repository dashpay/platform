use crate::test_support::noop_persistence;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::prelude::CoreBlockHeight;
use dashcore::{BlockHash, Network, OutPoint, Transaction, TxIn, Txid};
use key_wallet::account::account_collection::AccountCollection;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::{Account, AccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};

use super::{BROADCAST_TRANSPORT_READY_WAIT, DEFERRED_RESUME_TRANSPORT_WAIT};
use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::test_support::{
    cold_mock_sdk_on_network_at, funded_wallet_manager, AlwaysMaybeSentBroadcaster,
    AlwaysRejectedBroadcaster, WalletSigner,
};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::AssetLockFundingType;

/// Persistence stub that records every stored changeset so the test
/// can replay the registration rounds the way the FFI load path does.
#[derive(Default)]
struct RecordingPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
}

/// Captures the exact transaction passed to the resumed `Built` branch.
/// Recovery must never rebuild a replacement transaction/outpoint.
///
/// `reject` reproduces the production `SpvBroadcaster` before it is
/// connected: the send is recorded (it was attempted) and then refused
/// with the DEFINITE `Rejected`, which on that broadcaster means only
/// that this attempt never left the device.
#[derive(Default)]
struct RecordingBroadcaster {
    transactions: Mutex<Vec<Transaction>>,
    reject: bool,
}

#[async_trait]
impl TransactionBroadcaster for RecordingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.transactions.lock().unwrap().push(transaction.clone());
        if self.reject {
            return Err(BroadcastError::Rejected {
                reason: "simulated pre-send rejection".to_string(),
            });
        }
        Ok(transaction.txid())
    }
}

/// `Rejected` on every send — the production `SpvBroadcaster`'s verdict
/// for an unstarted client — while counting the sends it was asked for.
/// The count is what separates "completed from the local record" from
/// "retried the broadcast until something worked".
#[derive(Default)]
struct CountingRejectedBroadcaster {
    sends: AtomicU32,
}

impl CountingRejectedBroadcaster {
    fn sends(&self) -> u32 {
        self.sends.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl TransactionBroadcaster for CountingRejectedBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Err(BroadcastError::Rejected {
            reason: "SPV broadcast not sent: client not started".to_string(),
        })
    }
}

impl PlatformWalletPersistence for RecordingPersistence {
    fn store(
        &self,
        _wallet_id: crate::wallet::platform_wallet::WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(flush, load);
}

/// Persistence stub that mutates the wallet manager from inside the N-th
/// persister-backed record lookup, placing a change at an interleaving
/// no test can otherwise reach.
///
/// `wait_for_proof` reads the in-memory record under the wallet lock,
/// DROPS that guard, and only then falls back to the persister — so a
/// mutation applied here lands strictly after the probe's own read and
/// strictly before whatever the caller reads next. That is the exact gap
/// the verdict has to survive: finality (or a retraction) that becomes
/// visible between the probe and the snapshot the verdict is built from.
///
/// The lookup is synchronous, so the wallet is taken with `try_write` —
/// sound precisely because no wallet guard is held across it.
struct InterleavedPersistence {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    /// Zero-based index of the persister lookup to mutate on.
    target_lookup: usize,
    lookups: std::sync::atomic::AtomicUsize,
    #[allow(clippy::type_complexity)]
    mutate: Mutex<Option<Box<dyn FnOnce(&mut WalletManager<PlatformWalletInfo>, WalletId) + Send>>>,
}

impl InterleavedPersistence {
    fn new(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        target_lookup: usize,
        mutate: impl FnOnce(&mut WalletManager<PlatformWalletInfo>, WalletId) + Send + 'static,
    ) -> Self {
        Self {
            wallet_manager,
            wallet_id,
            target_lookup,
            lookups: std::sync::atomic::AtomicUsize::new(0),
            mutate: Mutex::new(Some(Box::new(mutate))),
        }
    }

    fn fired(&self) -> bool {
        self.mutate.lock().unwrap().is_none()
    }
}

impl PlatformWalletPersistence for InterleavedPersistence {
    noop_persistence!(store, flush, load);

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        let lookup = self
            .lookups
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if lookup == self.target_lookup {
            if let Some(mutate) = self.mutate.lock().unwrap().take() {
                let mut wm = loop {
                    if let Ok(guard) = self.wallet_manager.try_write() {
                        break guard;
                    }
                    std::thread::yield_now();
                };
                mutate(&mut wm, self.wallet_id);
            }
        }
        // This backend keeps no records of its own; the mutation above is
        // its whole purpose.
        Ok(None)
    }
}

/// File `record` into the wallet's BIP44 account 0 — the synchronous
/// twin of `ConflictFixture::file_record`, for use from inside
/// [`InterleavedPersistence`].
fn insert_record(info: &mut PlatformWalletInfo, record: TransactionRecord) {
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .insert(record.txid, record);
}

#[tokio::test]
async fn built_resume_rebroadcasts_original_and_typed_failures_do_not_broadcast() {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(RecordingPersistence::default());
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster),
        WalletPersister::new(wallet_id, persistence),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: transaction.clone(),
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 4,
                amount: 1_000_000,
                status: AssetLockStatus::Built,
                proof: None,
            },
        );
    }

    let timed_out = manager
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();
    std::assert_matches!(
        timed_out,
        PlatformWalletError::FinalityTimeout(actual) if actual == out_point);
    {
        let broadcast = broadcaster.transactions.lock().unwrap();
        assert_eq!(broadcast.as_slice(), std::slice::from_ref(&transaction));
        assert_eq!(broadcast[0].txid(), out_point.txid);
    }

    // The real consume path leaves a terminal tombstone. That gives a
    // same-process retry a truthful typed error, while a foreign outpoint
    // remains distinguishable as never tracked.
    let consumed_changeset = manager.consume_asset_lock(&out_point).await.unwrap();
    assert_eq!(
        consumed_changeset
            .asset_locks
            .get(&out_point)
            .expect("consumed snapshot")
            .status,
        AssetLockStatus::Consumed
    );
    {
        let wm = wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("consumed tombstone")
                .status,
            AssetLockStatus::Consumed
        );
    }
    let consumed = manager
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();
    std::assert_matches!(
        consumed,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == out_point);

    let foreign = OutPoint::new(Txid::all_zeros(), 7);
    let unknown = manager
        .resume_asset_lock(&foreign, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();
    std::assert_matches!(
        unknown,
        PlatformWalletError::AssetLockNotTracked(actual) if actual == foreign);
    assert_eq!(
        broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .len(),
        1
    );
}

/// Builds a tracked `Built`-status lock on a funded wallet and resumes it
/// through `broadcaster`, returning the resume error and the lock's status
/// afterwards. Shared by the two ambiguity/rejection cases below.
///
/// The manager and signer come back too, so a caller can attempt a second
/// build on the SAME wallet — the only way to observe from outside that
/// the funding inputs are still reserved.
async fn resume_built_lock_with(
    broadcaster: Arc<dyn TransactionBroadcaster>,
) -> (
    PlatformWalletError,
    AssetLockStatus,
    AssetLockManager<dyn TransactionBroadcaster>,
    WalletSigner,
) {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityTopUp,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Built,
                    proof: None,
                },
            );
    }

    let error = manager
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof event should arrive in either case");
    let status = wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .unwrap()
        .tracked_asset_locks
        .get(&out_point)
        .unwrap()
        .status
        .clone();
    (error, status, manager, signer)
}

#[tokio::test]
async fn built_resume_survives_an_ambiguous_rebroadcast_and_advances() {
    let (error, status, ..) = resume_built_lock_with(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "resume must reach the proof wait, not fail on the broadcast: {error:?}"
    );
    assert_eq!(status, AssetLockStatus::Broadcast);
}

#[tokio::test]
async fn built_resume_of_a_rejected_rebroadcast_reports_an_unknown_outcome() {
    let (error, status, manager, signer) =
        resume_built_lock_with(Arc::new(AlwaysRejectedBroadcaster)).await;

    let PlatformWalletError::TransactionBroadcastUnconfirmed(reason) = error.dispatched_source()
    else {
        panic!(
            "a rejection that never dispatched must not be reported as a \
             definite rejection, whose contract is that the inputs were \
             released and a rebuild is safe: {error:?}"
        );
    };
    assert!(
        reason.contains("rejected before dispatch"),
        "the failure must name the undispatched send: {reason}"
    );
    assert_eq!(status, AssetLockStatus::Built);

    // "Inputs still reserved" is half of the contract the non-terminal
    // verdict promises, and the status alone does not carry it: a resume
    // that kept the row at `Built` while releasing its reservation would
    // satisfy every assertion above and still hand the host exactly what
    // the definite-rejection code was rejected for — a wallet whose funds
    // look free for a rebuild while a possibly-live asset lock holds them.
    // A second build on the same wallet is what tells the two apart. The
    // fixture funds one UTXO, so the reservation leaves nothing to select
    // and the build fails with the typed shortfall rather than any
    // unrelated error.
    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            4,
            &signer,
        )
        .await;
    std::assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. }),
        "the rejected resume must keep the funding reservation, leaving a \
         same-wallet rebuild zero available funds, got {rebuild:?}"
    );
}

#[tokio::test]
async fn topup_credit_output_path_rederives_after_restart() {
    const TOPUP_INDEX: u32 = 7;

    // --- Session 1: build a top-up asset lock. This lazily creates
    // the IdentityTopUp{7} account and must persist its registration.
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(RecordingPersistence::default());
    // The mock SDK network must match the testnet wallet fixture:
    // `rederive_credit_output_path` decodes the credit-output address
    // against `sdk.network`.
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let manager = AssetLockManager::new(
        Arc::clone(&sdk),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
    );
    let (tx, path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            TOPUP_INDEX,
            &signer,
        )
        .await
        .unwrap();

    let topup_account_type = AccountType::IdentityTopUp {
        registration_index: ChildIndex::new_const(TOPUP_INDEX),
    };
    let registrations: Vec<crate::changeset::AccountRegistrationEntry> = {
        let stored = persistence.stored.lock().unwrap();
        assert!(stored.iter().any(|cs| cs
            .account_address_pools
            .iter()
            .any(|p| p.account_type == topup_account_type && !p.addresses.is_empty())));
        stored
            .iter()
            .flat_map(|cs| cs.account_registrations.iter().cloned())
            .collect()
    };
    assert!(
        registrations
            .iter()
            .any(|r| r.account_type == topup_account_type),
        "the lazily-created top-up account must persist an \
         AccountRegistrationEntry, got {registrations:?}"
    );

    // --- "Restart": rebuild the wallet the way the FFI load path
    // does (`build_wallet_start_state`) — an external-signable
    // Wallet holding ONLY the persisted account registrations (pool
    // windows regenerate deterministically from each account xpub) —
    // and re-track the lock from its persisted row.
    let mut accounts = AccountCollection::new();
    for reg in &registrations {
        let account = Account::from_xpub(
            Some(wallet_id),
            reg.account_type,
            reg.account_xpub,
            Network::Testnet,
        )
        .unwrap();
        accounts.insert(account).unwrap();
    }
    let restored_wallet = Wallet::new_external_signable(Network::Testnet, wallet_id, accounts);
    let mut restored_info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ManagedWalletInfo::from_wallet(&restored_wallet, 0),
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    let out_point = OutPoint::new(tx.txid(), 0);
    let lock = TrackedAssetLock {
        operation_id: None,
        shielded_recipient: None,
        out_point,
        transaction: tx,
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityTopUp,
        identity_index: TOPUP_INDEX,
        amount: 1_000_000,
        status: AssetLockStatus::Built,
        proof: None,
    };
    restored_info
        .tracked_asset_locks
        .insert(out_point, lock.clone());

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let restored_id = wm.insert_wallet(restored_wallet, restored_info).unwrap();
    assert_eq!(restored_id, wallet_id);

    let restored_manager = AssetLockManager::new(
        sdk,
        Arc::new(RwLock::new(wm)),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, persistence as Arc<dyn PlatformWalletPersistence>),
    );
    // Re-derive under a held read guard while a writer is queued behind
    // it — the shape `resume_asset_lock` step 4 runs in. tokio's
    // `RwLock` is fair, so a second `read()` inside the guard would park
    // behind that writer forever; the re-derivation must therefore
    // never take the lock itself.
    let queued_writer = {
        use std::future::Future;

        let wallet_manager = Arc::clone(&restored_manager.core.wallet_manager);
        let guard = restored_manager.core.wallet_manager.read().await;
        let mut writer = Box::pin(async move {
            let _w = wallet_manager.write().await;
        });
        // Queue the writer deterministically: poll it once by hand. The
        // read guard above is live, so the poll must return `Pending`
        // with the writer parked in the lock's queue — no scheduler
        // timing (`yield_now`) involved.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(writer.as_mut().poll(&mut cx).is_pending());
        let info = guard.get_wallet_info(&wallet_id).unwrap();
        let rederived = restored_manager
            .rederive_credit_output_path(info, &lock)
            .expect(
                "credit-output path must re-derive from the persisted \
                 IdentityTopUp account after a restart",
            );
        assert_eq!(rederived, path);
        writer
    };
    tokio::time::timeout(Duration::from_secs(5), queued_writer)
        .await
        .expect("the queued writer must acquire the lock once the guard drops");

    // End to end through the call site the deadlock lived at: drive
    // `resume_asset_lock` itself while a writer repeatedly contends for
    // the wallet-manager lock. Step 4 holds a read guard across the
    // re-derivation, so any `read().await` reintroduced inside that
    // block parks behind a queued writer that in turn waits for the
    // guard — the permanent freeze this fix removed. A settled
    // chain-proof row is used so the resume reaches step 4 without a
    // network wait.
    {
        let chain_proof = dpp::prelude::AssetLockProof::Chain(
            dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                core_chain_locked_height: 1_234,
                out_point,
            },
        );
        {
            let mut wm = restored_manager.core.wallet_manager.write().await;
            let tracked = wm
                .get_wallet_info_mut(&wallet_id)
                .unwrap()
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap();
            tracked.status = AssetLockStatus::ChainLocked;
            tracked.proof = Some(chain_proof);
        }

        let contend = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let writer = {
            let wallet_manager = Arc::clone(&restored_manager.core.wallet_manager);
            let contend = Arc::clone(&contend);
            tokio::spawn(async move {
                while contend.load(std::sync::atomic::Ordering::Relaxed) {
                    {
                        let _w = wallet_manager.write().await;
                    }
                    tokio::task::yield_now().await;
                }
            })
        };

        let (_proof, resumed_path) = tokio::time::timeout(
            Duration::from_secs(10),
            restored_manager.resume_asset_lock(&out_point, Some(Duration::from_millis(10))),
        )
        .await
        .expect(
            "resume_asset_lock must complete while a writer contends for \
             the wallet-manager lock",
        )
        .expect("a chain-locked lock resumes from its own proof");
        assert_eq!(resumed_path, path);

        contend.store(false, std::sync::atomic::Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), writer)
            .await
            .expect("the contending writer must finish")
            .unwrap();
    }
}

// -----------------------------------------------------------------
// Input-conflict screen (double-spent asset locks)
// -----------------------------------------------------------------

/// Everything the input-conflict tests need: a funded wallet, a built
/// asset-lock transaction over its spendable UTXO, its outpoint, and a
/// manager whose broadcaster records every send so a test can prove
/// the screen fired *before* the (re-)broadcast rather than after it.
struct ConflictFixture {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    manager: AssetLockManager<RecordingBroadcaster>,
    broadcaster: Arc<RecordingBroadcaster>,
    transaction: Transaction,
    out_point: OutPoint,
    /// Kept so a test can attempt a REBUILD: the wallet's whole balance
    /// rides on the one UTXO this fixture's transaction spends, so a
    /// rebuild that fails at input selection is direct proof the funding
    /// reservation is still held.
    signer: crate::test_support::WalletSigner,
    /// The handle `LockNotifyHandler` fires on IS/ChainLock events, so
    /// a test can wake an in-flight proof wait the way the live wallet
    /// does.
    lock_notify: Arc<Notify>,
}

impl ConflictFixture {
    async fn new() -> Self {
        Self::with_broadcaster(RecordingBroadcaster::default()).await
    }

    /// The same fixture whose (re-)broadcast is refused before dispatch,
    /// the way an app-launch catch-up resume meets an SPV client that
    /// has not connected yet.
    async fn rejecting() -> Self {
        Self::with_broadcaster(RecordingBroadcaster {
            reject: true,
            ..Default::default()
        })
        .await
    }

    async fn with_broadcaster(broadcaster: RecordingBroadcaster) -> Self {
        Self::with_broadcaster_and_persistence(broadcaster, |_, _| {
            Arc::new(RecordingPersistence::default())
        })
        .await
    }

    /// The fixture wired to a caller-supplied persistence backend, built
    /// from the wallet handle so an interleaving stub can reach back into
    /// the wallet it is going to mutate.
    async fn with_broadcaster_and_persistence(
        broadcaster: RecordingBroadcaster,
        persistence: impl FnOnce(
            Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
            WalletId,
        ) -> Arc<dyn PlatformWalletPersistence>,
    ) -> Self {
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let broadcaster = Arc::new(broadcaster);
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        );
        let lock_notify = Arc::new(Notify::new());
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&lock_notify),
            Arc::clone(&broadcaster),
            WalletPersister::new(
                wallet_id,
                persistence(Arc::clone(&wallet_manager), wallet_id),
            ),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                4,
                &signer,
            )
            .await
            .unwrap();
        let out_point = OutPoint::new(transaction.txid(), 0);
        Self {
            wallet_manager,
            wallet_id,
            manager,
            broadcaster,
            transaction,
            out_point,
            signer,
            lock_notify,
        }
    }

    /// Attempt a fresh asset-lock build over the same wallet. The funded
    /// fixture holds exactly one spendable UTXO, so this can only succeed
    /// once that UTXO's reservation has been released.
    async fn rebuild(&self) -> Result<(), PlatformWalletError> {
        self.manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                5,
                &self.signer,
            )
            .await
            .map(|_| ())
    }

    /// The single outpoint the asset-lock transaction spends — the one
    /// a rescan-resurrected UTXO would have handed it a second time.
    fn funded_input(&self) -> OutPoint {
        self.transaction
            .input
            .first()
            .expect("asset lock spends at least one input")
            .previous_output
    }

    async fn track(&self, status: AssetLockStatus, proof: Option<dpp::prelude::AssetLockProof>) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
        info.tracked_asset_locks.insert(
            self.out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point: self.out_point,
                transaction: self.transaction.clone(),
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 4,
                amount: 1_000_000,
                status,
                proof,
            },
        );
    }

    /// Park the wallet's applied-chainlock watermark at `height`
    /// without running the promotion pass, so restored rows keep the
    /// pre-chainlock context they were persisted with.
    async fn set_chain_lock_boundary(&self, height: CoreBlockHeight) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
        info.core_wallet.metadata.last_applied_chain_lock = Some(ChainLock {
            block_height: height,
            block_hash: BlockHash::all_zeros(),
            signature: BLSSignature::from([0u8; 96]),
        });
    }

    /// File `record` in the wallet's BIP44 account by direct map
    /// insertion. Going through the detection pipeline instead would
    /// route the record by relevance and, for a chainlocked context,
    /// evict it again under the default `keep-finalized-transactions`
    /// build — the scan under test reads `transaction_history()`, so
    /// the record has to actually be there.
    async fn file_record(&self, record: TransactionRecord) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
    }

    /// Route `tx` through the wallet's real transaction pipeline at
    /// `context` — the same `check_core_transaction` path SPV drives,
    /// relevance routing, record bookkeeping and all. `file_record`
    /// bypasses that machinery, so only this can exercise how the
    /// wallet reacts to an observation rather than to a record.
    async fn observe(&self, tx: &Transaction, context: TransactionContext) {
        let mut wm = self.wallet_manager.write().await;
        wm.check_transaction_in_all_wallets(tx, context, true, true)
            .await;
    }

    /// Move the wallet's view of the chain to `height`, the way
    /// processing a block does.
    async fn advance_tip(&self, height: CoreBlockHeight) {
        let mut wm = self.wallet_manager.write().await;
        wm.get_wallet_info_mut(&self.wallet_id)
            .unwrap()
            .update_last_processed_height(height);
    }

    /// Prime the screen's session memory directly, the way the load
    /// seeder or a prior resume would.
    async fn remember_conflict(&self, spender: Txid, height: u32) {
        let wm = self.manager.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).unwrap();
        info.observed_input_conflicts.lock().unwrap().insert(
            self.funded_input(),
            crate::wallet::platform_wallet::ObservedInputConflict { spender, height },
        );
    }

    /// Remove `txid`'s record from the wallet's BIP44 account, the way
    /// `apply_chain_lock`'s promotion-eviction does under the default
    /// `keep-finalized-transactions = OFF` build.
    async fn evict_record(&self, txid: Txid) {
        let mut wm = self.manager.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .remove(&txid);
    }

    fn broadcast_count(&self) -> usize {
        self.broadcaster.transactions.lock().unwrap().len()
    }
}

/// Wrap `transaction` as a history record filed against BIP44 account 0.
fn record_for(transaction: Transaction, context: TransactionContext) -> TransactionRecord {
    TransactionRecord::new(
        transaction,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

/// A distinct transaction that spends `spends`. Its txid falls out of
/// the inputs, so it never collides with the asset lock's own.
fn transaction_spending(spends: OutPoint) -> Transaction {
    Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: spends,
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

fn confirmed_at(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::all_zeros(),
        1_700_000_000,
    ))
}

fn chain_locked_at(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::all_zeros(),
        1_700_000_000,
    ))
}

#[tokio::test]
async fn broadcast_resume_reports_a_contested_input_for_a_merely_in_block_spender() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a currently double-spent asset lock must fail, not wait");
    match error {
        PlatformWalletError::AssetLockInputContested {
            out_point,
            input,
            spent_by,
            height,
        } => {
            assert_eq!(out_point, fixture.out_point);
            assert_eq!(input, fixture.funded_input());
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
    assert_eq!(fixture.broadcast_count(), 1);
}

#[tokio::test]
async fn a_standing_conflict_never_costs_the_lock_a_proof_that_has_arrived() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    // The unreconciled sighting.
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;
    // ... and the lock's own funding transaction, chain-locked: the
    // proof `wait_for_proof` resolves from without touching the network.
    fixture
        .file_record(record_for(
            fixture.transaction.clone(),
            chain_locked_at(1_500),
        ))
        .await;

    let (proof, _path) = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect("a lock whose own record is chain-locked must resume despite the sighting");
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.out_point, fixture.out_point);
            assert_eq!(chain.core_chain_locked_height, 1_500);
        }
        other => panic!("expected a ChainAssetLockProof, got {other:?}"),
    }
}

#[tokio::test]
async fn a_rejected_rebroadcast_of_a_conflicted_built_lock_still_takes_an_arrived_proof() {
    let fixture = ConflictFixture::rejecting().await;
    fixture.track(AssetLockStatus::Built, None).await;

    // The unreconciled sighting...
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;
    // ... and the lock's own funding transaction, chain-locked.
    fixture
        .file_record(record_for(
            fixture.transaction.clone(),
            chain_locked_at(1_500),
        ))
        .await;

    let (proof, _path) = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect(
            "a locally-proven lock must resume despite a rejected re-broadcast and a \
             standing sighting",
        );
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.core_chain_locked_height, 1_500);
        }
        other => panic!("expected a ChainAssetLockProof, got {other:?}"),
    }
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::ChainLocked
    );
    // Completing from a local proof releases nothing either: the lock is
    // settled and its inputs stay spent by it, so a rebuild must still
    // find no candidates.
    let rebuild = fixture.rebuild().await;
    std::assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. }),
        "a settled lock must keep its funding reservation, got {rebuild:?}"
    );
}

#[tokio::test]
async fn a_rejected_rebroadcast_of_a_conflicted_built_lock_reports_the_contested_verdict() {
    let fixture = ConflictFixture::rejecting().await;
    fixture.track(AssetLockStatus::Built, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof exists, so the bounded wait must expire");
    match error {
        PlatformWalletError::AssetLockInputContested {
            out_point,
            input,
            spent_by,
            height,
        } => {
            assert_eq!(out_point, fixture.out_point);
            assert_eq!(input, fixture.funded_input());
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!(
            "a rejected re-broadcast must not pre-empt the sighting's bounded wait, \
             and must never surface the released-reservation contract, got {other:?}"
        ),
    }
    assert_eq!(fixture.broadcast_count(), 1);
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::Built
    );

    // Exercise the independent defensive-Broadcast path on the second
    // resume. This models a later send whose outcome was not definitely
    // undispatched advancing the same retained row.
    fixture.track(AssetLockStatus::Broadcast, None).await;
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::Broadcast
    );

    let second_started = tokio::time::Instant::now();
    let second_error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the standing conflict must keep bounding later resumes");
    let second_elapsed = second_started.elapsed();
    match second_error {
        PlatformWalletError::AssetLockInputContested {
            out_point,
            input,
            spent_by,
            height,
        } => {
            assert_eq!(out_point, fixture.out_point);
            assert_eq!(input, fixture.funded_input());
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!(
            "a rejected defensive re-broadcast must preserve the standing conflict's \
             verdict across resumes, got {other:?}"
        ),
    }
    assert_eq!(fixture.broadcast_count(), 2);
    assert!(second_elapsed >= Duration::from_millis(10));

    // The retained status is only half the invariant. A row that is
    // resumable while its inputs are re-spendable is exactly the state
    // the release gate exists to prevent, and only a rebuild attempt can
    // prove the reservation is still held: the fixture's whole balance
    // rides on the one UTXO this lock spends, so a released reservation
    // would let this build succeed and put a second asset lock on the
    // wire beside the first.
    let rebuild = fixture.rebuild().await;
    std::assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. }),
        "the funding reservation must still be held after a rejected re-broadcast, \
         leaving a rebuild with zero spendable candidates, got {rebuild:?}"
    );
}

#[tokio::test]
async fn finality_landing_between_the_probe_and_the_snapshot_outranks_the_conflict() {
    let funding_tx = Mutex::new(None);
    let interleave = Mutex::new(None);
    let fixture = ConflictFixture::with_broadcaster_and_persistence(
        RecordingBroadcaster::default(),
        |wallet_manager, wallet_id| {
            // The lock's own transaction is only known once the fixture
            // has built it, so the stub reads it back out of the shared
            // slot the fixture fills in below.
            let built = Arc::new(Mutex::new(None::<Transaction>));
            let handle = Arc::clone(&built);
            let stub = Arc::new(InterleavedPersistence::new(
                wallet_manager,
                wallet_id,
                // Lookup 0 is the pre-transport local-finality probe's
                // miss and lookup 1 is the expiring proof wait's own;
                // lookup 2 is the verdict's probe, the gap under test.
                2,
                move |wm, wallet_id| {
                    let transaction = handle
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("fixture files the transaction before resuming");
                    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
                    insert_record(info, record_for(transaction, chain_locked_at(1_500)));
                },
            ));
            *funding_tx.lock().unwrap() = Some(built);
            *interleave.lock().unwrap() = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let funding_tx = funding_tx.lock().unwrap().take().unwrap();
    let interleave = interleave.lock().unwrap().take().unwrap();
    *funding_tx.lock().unwrap() = Some(fixture.transaction.clone());

    fixture.track(AssetLockStatus::Broadcast, None).await;
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the proof arrives too late for this wait to return it");
    assert!(interleave.fired());
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a lock whose own record reached finality during the probe must not be \
         reported as contested on the strength of a sibling still sitting in \
         history — the caller keeps its expiry and the next resume returns the \
         proof, got {error:?}"
    );
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn a_chainlock_evicting_the_funding_record_mid_verdict_outranks_the_conflict() {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let funding_tx = Mutex::new(None);
    let interleave = Mutex::new(None);
    let fixture = ConflictFixture::with_broadcaster_and_persistence(
        RecordingBroadcaster::default(),
        |wallet_manager, wallet_id| {
            let built = Arc::new(Mutex::new(None::<Transaction>));
            let handle = Arc::clone(&built);
            let stub = Arc::new(InterleavedPersistence::new(
                wallet_manager,
                wallet_id,
                // Lookup 0 is the pre-transport local-finality probe's
                // miss and lookup 1 is the expiring proof wait's own;
                // lookup 2 is the verdict's probe, the gap under test.
                2,
                move |wm, wallet_id| {
                    let transaction = handle
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("fixture files the transaction before resuming");
                    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
                    insert_record(info, record_for(transaction, confirmed_at(1_200)));
                    info.apply_chain_lock(ChainLock {
                        block_height: 1_220,
                        block_hash: BlockHash::all_zeros(),
                        signature: BLSSignature::from([0u8; 96]),
                    });
                },
            ));
            *funding_tx.lock().unwrap() = Some(built);
            *interleave.lock().unwrap() = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let funding_tx = funding_tx.lock().unwrap().take().unwrap();
    let interleave = interleave.lock().unwrap().take().unwrap();
    *funding_tx.lock().unwrap() = Some(fixture.transaction.clone());

    fixture.track(AssetLockStatus::Broadcast, None).await;
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the chainlock arrives too late for this wait to return a proof");
    assert!(interleave.fired());
    {
        let wm = fixture.wallet_manager.read().await;
        let info = wm.get_wallet_info(&fixture.wallet_id).unwrap();
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0");
        #[cfg(not(feature = "keep-finalized-transactions"))]
        assert!(!account.transactions().contains_key(&fixture.out_point.txid));
        assert!(account.transaction_is_finalized(&fixture.out_point.txid));
        assert!(info
            .core_wallet
            .transaction_history()
            .iter()
            .any(|record| record.txid != fixture.out_point.txid && record.is_confirmed()));
    }
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a lock whose funding transaction was chainlocked during the probe must \
         not be reported as contested because the promotion evicted the record \
         that said so — the caller keeps its expiry and the next resume returns \
         the proof, got {error:?}"
    );
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn a_concurrent_resume_that_settled_the_lock_suppresses_the_contested_verdict() {
    let interleave = Mutex::new(None);
    let fixture = ConflictFixture::with_broadcaster_and_persistence(
        RecordingBroadcaster::default(),
        |wallet_manager, wallet_id| {
            let stub = Arc::new(InterleavedPersistence::new(
                wallet_manager,
                wallet_id,
                // Lookup 0 is the pre-transport local-finality probe's
                // miss and lookup 1 is the expiring proof wait's own;
                // lookup 2 is the verdict's probe, the gap the settling
                // has to land in.
                2,
                |wm, wallet_id| {
                    let info = wm
                        .get_wallet_info_mut(&wallet_id)
                        .unwrap();
                    let (out_point, lock) = info
                        .tracked_asset_locks
                        .iter_mut()
                        .next()
                        .map(|(out_point, lock)| (*out_point, lock))
                        .expect("the lock under resume is tracked");
                    lock.status = AssetLockStatus::ChainLocked;
                    lock.proof = Some(dpp::prelude::AssetLockProof::Chain(
                        dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                            core_chain_locked_height: 1_500,
                            out_point,
                        },
                    ));
                },
            ));
            *interleave.lock().unwrap() = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let interleave = interleave.lock().unwrap().take().unwrap();

    fixture.track(AssetLockStatus::Broadcast, None).await;
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("this resume's own wait found no proof before its deadline");
    assert!(interleave.fired());
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a row another resume already settled must not be re-condemned by the \
         screen, got {error:?}"
    );
}

#[tokio::test]
async fn a_rejected_built_rebroadcast_keeps_an_explicit_timeout_as_finality_timeout() {
    let spender = Mutex::new(None);
    let interleave = Mutex::new(None);
    let fixture = ConflictFixture::with_broadcaster_and_persistence(
        RecordingBroadcaster {
            reject: true,
            ..Default::default()
        },
        |wallet_manager, wallet_id| {
            let demoted = Arc::new(Mutex::new(None::<Transaction>));
            let handle = Arc::clone(&demoted);
            let stub = Arc::new(InterleavedPersistence::new(
                wallet_manager,
                wallet_id,
                // Lookup 0 is the pre-transport local-finality probe's
                // miss, lookup 1 the rejection's own local-proof probe,
                // lookup 2 the expiring wait, lookup 3 the verdict's
                // probe — the gap the retraction has to land in.
                3,
                move |wm, wallet_id| {
                    let transaction = handle
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("fixture files the spender before resuming");
                    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
                    // A reorg drops the block; the record survives,
                    // demoted, which retracts the remembered sighting.
                    insert_record(info, record_for(transaction, TransactionContext::Mempool));
                },
            ));
            *spender.lock().unwrap() = Some(demoted);
            *interleave.lock().unwrap() = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let spender_slot = spender.lock().unwrap().take().unwrap();
    let interleave = interleave.lock().unwrap().take().unwrap();

    fixture.track(AssetLockStatus::Built, None).await;
    let spender = transaction_spending(fixture.funded_input());
    *spender_slot.lock().unwrap() = Some(spender.clone());
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof exists, so the caller's bounded wait must expire");
    assert!(interleave.fired());
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a caller-selected timeout must expire as FinalityTimeout, not be retyped \
         into the unknown-outcome contract that quotes the policy cap it never \
         asked for, got {error:?}"
    );
}

#[tokio::test]
async fn a_remembered_spender_evicted_under_the_boundary_stays_provisional() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender_txid = transaction_spending(fixture.funded_input()).txid();
    fixture.remember_conflict(spender_txid, 1_234).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the remembered conflict still stops the wait");
    std::assert_matches!(
        error,
        PlatformWalletError::AssetLockInputContested { .. },
        "a remembered sighting must not upgrade on the boundary, got {error:?}"
    );
}

#[tokio::test]
async fn remembered_evidence_never_condemns_the_lock_itself() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    fixture
        .remember_conflict(fixture.transaction.txid(), 1_234)
        .await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof means the resume runs and then times out");
    assert!(
        !matches!(
            error,
            PlatformWalletError::AssetLockInputConflict { .. }
                | PlatformWalletError::AssetLockInputContested { .. }
        ),
        "a lock's own remembered spend must never condemn it, got {error:?}"
    );
}

#[tokio::test]
async fn seeding_survives_a_pre_resume_promotion_eviction() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;
    // The load path's seeding pass, then the dispatcher's promotion
    // eviction — all before the first resume.
    {
        let wm = fixture.manager.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&fixture.wallet_id).unwrap();
        super::seed_observed_input_conflicts(info);
    }
    fixture.evict_record(spender_txid).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the seeded conflict must stop the wait");
    match error {
        PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
            assert_eq!(spent_by, spender_txid);
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

#[tokio::test]
async fn a_chainlock_evicted_spender_keeps_the_remembered_verdict_provisional() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;

    // First resume: the screen reports and remembers the sighting.
    let first = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a currently double-spent asset lock must fail, not wait");
    std::assert_matches!(
        first,
        PlatformWalletError::AssetLockInputContested { .. },
        "the screen's one verdict is provisional, got {first:?}"
    );

    // The chainlock lands: boundary moves past the spender's height and
    // the promotion evicts its record.
    fixture.evict_record(spender_txid).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let second = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a chainlock-settled double spend must fail, not wait");
    match second {
        PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
            assert_eq!(spent_by, spender_txid);
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

#[tokio::test]
async fn an_in_block_spender_record_survives_an_unconfirmed_reobservation() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture.observe(&spender, confirmed_at(1_234)).await;
    let first = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a currently double-spent asset lock must fail, not wait");
    std::assert_matches!(first, PlatformWalletError::AssetLockInputContested { .. });

    // The tip advances past the spender's block and the spender is
    // observed again with only a mempool context — the observation
    // sequence a reorg would produce.
    fixture.advance_tip(1_240).await;
    fixture.observe(&spender, TransactionContext::Mempool).await;

    let still_confirmed = {
        let wm = fixture.wallet_manager.read().await;
        wm.get_wallet_info(&fixture.wallet_id)
            .unwrap()
            .core_wallet
            .transaction_history()
            .into_iter()
            .find(|record| record.txid == spender_txid)
            .map(|record| (record.is_confirmed(), record.height()))
    };
    assert_eq!(still_confirmed, Some((true, Some(1_234))));

    match fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the stale confirmation still condemns the lock")
    {
        PlatformWalletError::AssetLockInputContested {
            spent_by, height, ..
        } => {
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!("expected the standing AssetLockInputContested, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_sibling_confirming_after_the_snapshot_still_ends_the_resume() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Built, None).await;

    // Unconfirmed when the screen looks: a competing candidate, not a
    // conflict, so the resume enters the wait with no caller-provided
    // bound and no conflict cap — the recovery backstop applies.
    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture.observe(&spender, TransactionContext::Mempool).await;

    // The sibling confirms while the wait is running, and the lock
    // notification that accompanies a block wakes the waiter.
    let confirming = {
        let wallet_manager = Arc::clone(&fixture.wallet_manager);
        let wallet_id = fixture.wallet_id;
        let lock_notify = Arc::clone(&fixture.lock_notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            {
                let mut wm = wallet_manager.write().await;
                let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
                info.core_wallet
                    .accounts
                    .standard_bip44_accounts
                    .get_mut(&ChildIndex::ZERO)
                    .expect("funded fixture has BIP44 account 0")
                    .transactions_mut()
                    .get_mut(&spender_txid)
                    .expect("the mempool sighting filed a record")
                    .update_context(confirmed_at(1_234));
            }
            lock_notify.notify_waiters();
        })
    };

    let outcome = tokio::time::timeout(
        Duration::from_secs(600),
        fixture.manager.resume_asset_lock(&fixture.out_point, None),
    )
    .await
    .expect(
        "a resumed Built lock must run under a finite backstop; without one \
         the wait outlives any bound a caller could impose",
    );
    confirming.await.unwrap();

    match outcome.expect_err("no proof exists, so the resume cannot succeed") {
        PlatformWalletError::AssetLockInputContested {
            out_point,
            input,
            spent_by,
            height,
        } => {
            assert_eq!(out_point, fixture.out_point);
            assert_eq!(input, fixture.funded_input());
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn an_accepted_rebroadcast_still_ends_a_boundless_resume() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Built, None).await;

    let outcome = tokio::time::timeout(
        Duration::from_secs(600),
        fixture.manager.resume_asset_lock(&fixture.out_point, None),
    )
    .await
    .expect("an accepted re-broadcast must not license an unbounded wait");

    std::assert_matches!(
        outcome
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_)),
        "expected the unknown-outcome contract, got {outcome:?}"
    );
    // The row survives in the tracked list; an unknown outcome names no
    // lock.
    let error = outcome.as_ref().unwrap_err();
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable());
    let status = {
        let wm = fixture.wallet_manager.read().await;
        wm.get_wallet_info(&fixture.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(status, AssetLockStatus::Broadcast);
}

#[tokio::test]
async fn an_evicted_spender_without_a_covering_boundary_stays_provisional() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;
    let _ = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await;
    fixture.evict_record(spender_txid).await;

    let second = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("the remembered conflict still stops the wait");
    std::assert_matches!(
        second,
        PlatformWalletError::AssetLockInputContested { .. },
        "no boundary, no terminal claim, got {second:?}"
    );
}

#[tokio::test]
async fn a_live_spender_below_the_boundary_stays_contested() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a double-spent asset lock must fail, not wait");
    match error {
        PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
            assert_eq!(spent_by, spender_txid);
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

#[tokio::test]
async fn a_chain_locked_spender_still_reports_only_the_contested_verdict() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture
        .file_record(record_for(spender, chain_locked_at(1_234)))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a double-spent asset lock must fail, not wait");
    let rendered = error.to_string();
    match error {
        PlatformWalletError::AssetLockInputContested {
            spent_by, height, ..
        } => {
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
    assert!(
        rendered.contains("provisional"),
        "the rendered Display must say the verdict is provisional: {rendered}"
    );
    assert_eq!(fixture.broadcast_count(), 1);
}

#[tokio::test]
async fn broadcast_resume_ignores_an_unconfirmed_spend_of_the_same_input() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            TransactionContext::Mempool,
        ))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof event should arrive within the deadline");
    assert!(
        !matches!(
            error,
            PlatformWalletError::AssetLockInputConflict { .. }
                | PlatformWalletError::AssetLockInputContested { .. }
        ),
        "an unconfirmed conflict must not condemn the lock, got {error:?}"
    );
    assert_eq!(fixture.broadcast_count(), 1);
}

#[tokio::test]
async fn resume_does_not_treat_the_locks_own_confirmed_record_as_a_conflict() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    fixture
        .file_record(record_for(fixture.transaction.clone(), confirmed_at(1_234)))
        .await;

    let outcome = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await;
    assert!(
        !matches!(
            outcome,
            Err(PlatformWalletError::AssetLockInputConflict { .. })
                | Err(PlatformWalletError::AssetLockInputContested { .. })
        ),
        "a lock's own record must never condemn it under either variant, got {outcome:?}"
    );
}

#[tokio::test]
async fn settled_locks_keep_their_outcome_despite_a_confirmed_conflicting_record() {
    let fixture = ConflictFixture::new().await;
    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;

    let chain_proof = dpp::prelude::AssetLockProof::Chain(
        dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
            core_chain_locked_height: 1_234,
            out_point: fixture.out_point,
        },
    );
    fixture
        .track(AssetLockStatus::ChainLocked, Some(chain_proof.clone()))
        .await;
    let (resumed_proof, _path) = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect("a chain-locked lock resumes from its own proof");
    assert_eq!(resumed_proof, chain_proof);

    fixture.track(AssetLockStatus::Consumed, None).await;
    let consumed = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a consumed lock must stay terminal");
    std::assert_matches!(
            consumed,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point,
        "expected AssetLockAlreadyConsumed, got {consumed:?}");
    assert_eq!(fixture.broadcast_count(), 0);
}

/// A tracked lock at `status` on a funded wallet, plus the manager that
/// resumes it through `broadcaster` and the handles a test needs to
/// read the row back afterwards.
struct TrackedLockFixture {
    manager: AssetLockManager<dyn TransactionBroadcaster>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
}

impl TrackedLockFixture {
    /// The lock's tracked status right now (`None` = untracked).
    async fn status(&self) -> Option<AssetLockStatus> {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get(&self.out_point)
            .map(|lock| lock.status.clone())
    }

    /// The lock's attached proof right now.
    async fn proof(&self) -> Option<dpp::prelude::AssetLockProof> {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get(&self.out_point)
            .and_then(|lock| lock.proof.clone())
    }

    /// Whether a readiness-deferred retry is currently registered for
    /// the lock.
    fn retry_deferred(&self) -> bool {
        self.manager
            .operations
            .deferred_resumes
            .lock()
            .unwrap()
            .contains(&self.out_point)
    }
}

/// Builds a tracked lock at `status` on a funded wallet and resumes it
/// through `broadcaster` with the given `timeout`, returning the resume
/// error and the lock's tracked state afterwards (`None` = untracked).
async fn resume_lock_at(
    broadcaster: Arc<dyn TransactionBroadcaster>,
    status: AssetLockStatus,
    timeout: Option<Duration>,
) -> (PlatformWalletError, Option<AssetLockStatus>) {
    let fixture = tracked_lock_at(broadcaster, status).await;
    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, timeout)
        .await
        .expect_err("no proof event is ever delivered in these cases");
    let tracked = fixture.status().await;
    (error, tracked)
}

/// Builds a tracked lock at `status` on a funded wallet, resumable
/// through `broadcaster`.
async fn tracked_lock_at(
    broadcaster: Arc<dyn TransactionBroadcaster>,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .unwrap();
    tracked_lock_with(
        sdk,
        broadcaster,
        AssetLockFundingType::AssetLockAddressTopUp,
        status,
    )
    .await
}

/// Builds a tracked lock of `funding_type` at `status` on a funded
/// wallet, resumable through `broadcaster` by a manager on `sdk`.
async fn tracked_lock_with(
    sdk: dash_sdk::Sdk,
    broadcaster: Arc<dyn TransactionBroadcaster>,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let manager = AssetLockManager::new(
        Arc::new(sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(1_000_000, 0, funding_type, 4, &signer)
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type,
                    identity_index: 4,
                    amount: 1_000_000,
                    status,
                    proof: None,
                },
            );
    }
    TrackedLockFixture {
        manager,
        wallet_manager,
        wallet_id,
        out_point,
    }
}

/// The catch-up of a lock of `funding_type` at `status`, by a manager on
/// `sdk`, through a broadcaster that accepts every send and records it.
/// With `locally_final`, the wallet's record of the lock's transaction
/// already holds an InstantSend lock, as when the proof arrived while
/// nothing waited for it. Returns the call's result, the transactions
/// sent, the row's status and proof afterwards, and whether a
/// readiness-deferred retry waits.
async fn catch_up_lock_with(
    sdk: dash_sdk::Sdk,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
    locally_final: bool,
) -> CaughtUp {
    use dashcore::ephemerealdata::instant_lock::InstantLock;

    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let fixture = tracked_lock_with(sdk, broadcaster.clone(), funding_type, status).await;
    if locally_final {
        let mut wm = fixture.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&fixture.wallet_id).unwrap();
        let transaction = info.tracked_asset_locks[&fixture.out_point]
            .transaction
            .clone();
        insert_record(
            info,
            TransactionRecord::new(
                transaction,
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InstantSend(InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            ),
        );
    }
    let result = fixture
        .manager
        .catch_up_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await;
    let sent = broadcaster.transactions.lock().unwrap().clone();
    CaughtUp {
        result,
        sent,
        status: fixture.status().await,
        proof: fixture.proof().await,
        retry_deferred: fixture.retry_deferred(),
    }
}

/// What [`catch_up_lock_with`] observed.
struct CaughtUp {
    result: Result<
        Option<(
            dpp::prelude::AssetLockProof,
            key_wallet::bip32::DerivationPath,
        )>,
        PlatformWalletError,
    >,
    sent: Vec<Transaction>,
    status: Option<AssetLockStatus>,
    proof: Option<dpp::prelude::AssetLockProof>,
    retry_deferred: bool,
}

/// `caught_up` sent the lock's Core transaction once and went on to the
/// proof wait, which ends at its bound.
fn assert_sent(caught_up: &CaughtUp, context: &str) {
    let Err(error) = &caught_up.result else {
        panic!("{context}: no proof arrives: {:?}", caught_up.result);
    };
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityTimeout(_),
        "{context}: the resume reached the proof wait: {error:?}"
    );
    assert_eq!(caught_up.sent.len(), 1, "{context}: the lock is sent");
    assert_eq!(
        caught_up.status,
        Some(AssetLockStatus::Broadcast),
        "{context}"
    );
}

/// `caught_up` left a row that was at `status` exactly as it was: nothing
/// sent, nothing written, no retry deferred.
fn assert_left(caught_up: &CaughtUp, status: AssetLockStatus, context: &str) {
    std::assert_matches!(
        caught_up.result,
        Ok(None),
        "{context}: left as it is: {:?}",
        caught_up.result
    );
    assert!(caught_up.sent.is_empty(), "{context}: nothing sent");
    assert_eq!(
        caught_up.status,
        Some(status),
        "{context}: the row is as it was"
    );
    assert!(caught_up.proof.is_none(), "{context}: no proof written");
    assert!(!caught_up.retry_deferred, "{context}: no retry deferred");
}

#[tokio::test]
async fn should_send_a_platform_address_lock_on_catch_up_only_while_the_network_credits_its_recipient_type(
) {
    let funding_type = AssetLockFundingType::AssetLockAddressTopUp;
    let at_15 = catch_up_lock_with(
        cold_mock_sdk_on_network_at(15),
        funding_type,
        AssetLockStatus::Built,
        false,
    )
    .await;
    assert_sent(&at_15, "Built on 15");

    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let at_16 = catch_up_lock_with(
            cold_mock_sdk_on_network_at(16),
            funding_type,
            status.clone(),
            false,
        )
        .await;
        assert_left(&at_16, status.clone(), &format!("{status:?} on 16"));
    }
}

#[tokio::test]
async fn should_leave_a_shielded_lock_needing_a_broadcast_for_an_explicit_resume() {
    let funding_type = AssetLockFundingType::AssetLockShieldedAddressTopUp;
    for network in [15, 16] {
        let caught_up = catch_up_lock_with(
            cold_mock_sdk_on_network_at(network),
            funding_type,
            AssetLockStatus::Built,
            false,
        )
        .await;
        assert_left(
            &caught_up,
            AssetLockStatus::Built,
            &format!("Built on {network}"),
        );
    }
}

#[tokio::test]
async fn should_complete_an_already_final_lock_on_catch_up_without_a_broadcast() {
    for funding_type in [
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
    ] {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let context = format!("{funding_type:?} at {status:?} on 16");
            let caught_up =
                catch_up_lock_with(cold_mock_sdk_on_network_at(16), funding_type, status, true)
                    .await;

            let (proof, _path) = caught_up
                .result
                .unwrap_or_else(|error| panic!("{context}: {error:?}"))
                .unwrap_or_else(|| panic!("{context}: completed, not left"));
            std::assert_matches!(
                proof,
                dpp::prelude::AssetLockProof::Instant(_),
                "{context}: the proof comes from the record: {proof:?}"
            );
            assert!(caught_up.sent.is_empty(), "{context}: nothing sent");
            assert_eq!(
                caught_up.status,
                Some(AssetLockStatus::InstantSendLocked),
                "{context}"
            );
        }
    }
}

#[tokio::test]
async fn should_leave_the_lock_unsent_on_catch_up_when_the_network_cannot_be_asked() {
    for funding_type in [
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
    ] {
        let (sdk, _port) = cold_sdk_refusing_connections();
        let caught_up = catch_up_lock_with(sdk, funding_type, AssetLockStatus::Built, false).await;

        assert_left(
            &caught_up,
            AssetLockStatus::Built,
            &format!("{funding_type:?}"),
        );
    }
}

#[tokio::test]
async fn should_resume_an_address_crediting_lock_on_catch_up_once_it_needs_no_send() {
    let caught_up = catch_up_lock_with(
        cold_mock_sdk_on_network_at(16),
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockStatus::Consumed,
        false,
    )
    .await;

    let error = caught_up.result.unwrap_err();
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockAlreadyConsumed(_)
    );
    assert!(caught_up.sent.is_empty());
    assert_eq!(caught_up.status, Some(AssetLockStatus::Consumed));
}

#[tokio::test]
async fn should_send_a_built_identity_lock_on_catch_up_without_asking_the_network() {
    for funding_type in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
    ] {
        let (sdk, _port) = cold_sdk_refusing_connections();
        let caught_up = catch_up_lock_with(sdk, funding_type, AssetLockStatus::Built, false).await;

        assert_sent(&caught_up, &format!("{funding_type:?}"));
    }
}

/// Readiness polls before a transport that misses the bounded wait
/// comes up: the ceiling is `BROADCAST_TRANSPORT_READY_WAIT` of 5ms
/// polls, and this lands a little after it.
const TRANSPORT_COMES_UP_AFTER_THE_CEILING: u32 =
    (BROADCAST_TRANSPORT_READY_WAIT.as_millis() / 5) as u32 + 600;

#[tokio::test(start_paused = true)]
async fn a_missed_transport_wait_defers_a_retry_until_the_transport_comes_up() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_THE_CEILING,
    ));
    let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
    let caller_budget = Some(Duration::from_secs(300));

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, caller_budget)
        .await
        .expect_err("the transport is down for the whole bounded wait");
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_),
        "the caller still gets the attempt's own verdict: {error:?}"
    );
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    assert!(!attempts[0].1);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    assert!(fixture.retry_deferred());

    // Let the paused clock run the deferred retry: the transport comes
    // up a few seconds in, and the retry sends into it.
    tokio::time::sleep(Duration::from_secs(60)).await;

    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[1].1);
    assert_eq!(attempts[1].0, attempts[0].0);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Broadcast));
    assert_eq!(
        broadcaster.readiness_budgets(),
        vec![
            BROADCAST_TRANSPORT_READY_WAIT,
            DEFERRED_RESUME_TRANSPORT_WAIT,
            BROADCAST_TRANSPORT_READY_WAIT,
        ]
    );

    // The retry's proof wait runs out the caller's budget and the task
    // ends, releasing the outpoint for a later deferral.
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert!(!fixture.retry_deferred());
    assert_eq!(broadcaster.attempts().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_deferred_retry_stands_down_when_the_row_moved_on_meanwhile() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_THE_CEILING,
    ));
    let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

    let _ = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)))
        .await;
    assert!(fixture.retry_deferred());

    // A second host-driven resume before the retry's own wait has
    // observed readiness: its bounded wait is what sees the transport
    // come up, and its send advances the row.
    let _ = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)))
        .await;
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Broadcast));
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[1].1);

    tokio::time::sleep(Duration::from_secs(400)).await;
    assert_eq!(broadcaster.attempts().len(), 2);
    assert!(!fixture.retry_deferred());
}

#[tokio::test(start_paused = true)]
async fn a_lock_consumed_while_the_resume_awaits_the_transport_keeps_its_tombstone() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_POLLS,
    ));
    let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

    let resume = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)));
    let consume_meanwhile = async {
        // One poll into the transport wait: the resume has taken its
        // snapshot and is suspended.
        tokio::time::sleep(Duration::from_millis(1)).await;
        fixture
            .manager
            .consume_asset_lock(&fixture.out_point)
            .await
            .unwrap()
    };
    let (outcome, _) = tokio::join!(resume, consume_meanwhile);

    let error = outcome.unwrap_err();
    std::assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point,
        "expected AssetLockAlreadyConsumed, got {error:?}");
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
    assert!(fixture.proof().await.is_none());
    assert!(fixture
        .manager
        .operations
        .resume_dispatch_claims
        .lock()
        .expect("claims mutex")
        .is_empty());
    assert!(!fixture.retry_deferred());
}

#[tokio::test]
async fn a_consumed_tombstone_absorbs_every_later_status_advance() {
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;

    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Broadcast,
    )
    .await;
    fixture
        .manager
        .consume_asset_lock(&fixture.out_point)
        .await
        .unwrap();

    let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 78,
        out_point: fixture.out_point,
    });
    let error = fixture
        .manager
        .advance_asset_lock_status(
            &fixture.out_point,
            AssetLockStatus::ChainLocked,
            Some(proof),
        )
        .await
        .expect_err("a tombstone is never overwritten");
    std::assert_matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
    assert!(fixture.proof().await.is_none());
}

#[tokio::test]
async fn a_conditional_advance_leaves_a_row_that_moved_on_alone() {
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;

    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Built,
    )
    .await;
    let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 78,
        out_point: fixture.out_point,
    });
    fixture
        .manager
        .advance_asset_lock_status(
            &fixture.out_point,
            AssetLockStatus::ChainLocked,
            Some(proof.clone()),
        )
        .await
        .expect("the concurrent resume's proof lands first");

    let advanced = fixture
        .manager
        .advance_asset_lock_status_if(
            &fixture.out_point,
            |current| *current == AssetLockStatus::Built,
            AssetLockStatus::Broadcast,
            None,
        )
        .await
        .unwrap();
    assert!(advanced.is_none());
    assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
    assert_eq!(fixture.proof().await, Some(proof));

    let advanced = fixture
        .manager
        .advance_asset_lock_status_if(
            &fixture.out_point,
            |current| *current == AssetLockStatus::ChainLocked,
            AssetLockStatus::ChainLocked,
            None,
        )
        .await
        .unwrap();
    assert!(advanced.is_some());
}

#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_an_ambiguous_rebroadcast_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        None,
    )
    .await;

    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_),
        "an unbounded resume whose re-broadcast was ambiguous must end as a \
         broadcast-unconfirmed failure rather than hang, got {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn bounded_resume_of_an_ambiguous_rebroadcast_still_reports_finality_timeout() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        Some(Duration::from_millis(10)),
    )
    .await;

    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn rejected_defensive_rebroadcast_is_not_a_rejection_of_the_original_transaction() {
    let (error, tracked) = resume_lock_at(
        Arc::new(AlwaysRejectedBroadcaster),
        AssetLockStatus::Broadcast,
        None,
    )
    .await;

    assert!(
        !matches!(error, PlatformWalletError::TransactionBroadcast(_)),
        "a re-broadcast that never left the device is not evidence the original \
         transaction was rejected, so it must not claim the definite-rejection \
         contract, got {error:?}"
    );
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_),
        "a rejected defensive re-broadcast must fail the resume as an unknown \
         outcome instead of falling through to a proof wait, got {error:?}"
    );
    assert_eq!(tracked, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn definite_rejection_on_a_broadcast_lock_yields_the_local_proof() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        // The finality that arrived while nobody was waiting: an
        // IS-locked record for the funding tx, filed under the BIP44
        // account the lock was built from.
        let record = TransactionRecord::new(
            transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InstantSend(InstantLock::default()),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded wallet has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                identity_index: 4,
                amount: 1_000_000,
                status: AssetLockStatus::Broadcast,
                proof: None,
            },
        );
    }

    let (proof, _path) = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect("a locally-proven lock must survive a rejected re-broadcast");
    std::assert_matches!(
        proof,
        dpp::prelude::AssetLockProof::Instant(_),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::InstantSendLocked
    );
}

#[tokio::test]
async fn definite_rejection_on_a_built_lock_yields_the_local_proof() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let broadcaster = Arc::new(CountingRejectedBroadcaster::default());
    let persistence = Arc::new(RecordingPersistence::default());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
        WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        // The finality that arrived while nobody was waiting: an
        // IS-locked record for the funding tx, filed under the BIP44
        // account the lock was built from.
        let record = TransactionRecord::new(
            transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InstantSend(InstantLock::default()),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded wallet has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                identity_index: 4,
                amount: 1_000_000,
                status: AssetLockStatus::Built,
                proof: None,
            },
        );
    }

    let (proof, _path) = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect("a locally-proven Built lock must survive a rejected re-broadcast");
    std::assert_matches!(
        proof,
        dpp::prelude::AssetLockProof::Instant(_),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::InstantSendLocked
    );
    assert_eq!(broadcaster.sends(), 0);
    let persisted: Vec<AssetLockStatus> = persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .filter_map(|al| al.asset_locks.get(&out_point))
        .map(|entry| entry.status.clone())
        .collect();
    assert_eq!(persisted, vec![AssetLockStatus::InstantSendLocked]);
}

#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_a_broadcast_row_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Broadcast,
        None,
    )
    .await;

    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_),
        "an unbounded resume of a Broadcast row must end as a \
         broadcast-unconfirmed failure rather than hang, got {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn bounded_resume_of_a_broadcast_row_still_reports_finality_timeout() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Broadcast,
        Some(Duration::from_millis(10)),
    )
    .await;

    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_a_proofless_recovered_row_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysRejectedBroadcaster),
        AssetLockStatus::RecoveredFromChain,
        None,
    )
    .await;

    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityTimeout(_),
        "a proof-less RecoveredFromChain resume must terminate, got {error:?}"
    );
    // Consumption-unknown: Platform may already have spent the lock, so
    // the timeout names none to resume.
    assert_eq!(error.held_asset_lock(), None, "{error:?}");
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(status, Some(AssetLockStatus::RecoveredFromChain));
}
/// How long the fake transport takes to "come up", expressed in
/// readiness polls so the tests stay deterministic under a paused clock.
const TRANSPORT_COMES_UP_AFTER_POLLS: u32 = 3;

/// Broadcaster whose transport comes up partway through the resume, the
/// way the SPV client does while an app is launching.
///
/// Until it is up, `broadcast` reproduces `SpvRuntime`'s pre-send
/// verdict for an unstarted client: `Rejected` — definitively never
/// sent. Each attempt is recorded together with the readiness state at
/// the moment it was made, so a test can tell "held the send until the
/// transport was up" apart from "sent into a dead transport and got
/// lucky".
struct StartingUpBroadcaster {
    /// Readiness polls before the transport comes up; `None` never
    /// comes up at all.
    comes_up_after: Option<u32>,
    polls: AtomicU32,
    ready: AtomicBool,
    /// Every budget handed to `wait_until_ready`, in call order.
    readiness_budgets: Mutex<Vec<Duration>>,
    attempts: Mutex<Vec<(Transaction, bool)>>,
}

impl StartingUpBroadcaster {
    fn comes_up_after(polls: u32) -> Self {
        Self {
            comes_up_after: Some(polls),
            polls: AtomicU32::new(0),
            ready: AtomicBool::new(false),
            readiness_budgets: Mutex::new(Vec::new()),
            attempts: Mutex::new(Vec::new()),
        }
    }

    fn never_comes_up() -> Self {
        Self {
            comes_up_after: None,
            polls: AtomicU32::new(0),
            ready: AtomicBool::new(false),
            readiness_budgets: Mutex::new(Vec::new()),
            attempts: Mutex::new(Vec::new()),
        }
    }

    fn readiness_budgets(&self) -> Vec<Duration> {
        self.readiness_budgets.lock().unwrap().clone()
    }

    fn attempts(&self) -> Vec<(Transaction, bool)> {
        self.attempts.lock().unwrap().clone()
    }
}

#[async_trait]
impl TransactionBroadcaster for StartingUpBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let ready = self.ready.load(Ordering::SeqCst);
        self.attempts
            .lock()
            .unwrap()
            .push((transaction.clone(), ready));
        if !ready {
            return Err(BroadcastError::Rejected {
                reason: "SPV broadcast not sent: client not started".to_string(),
            });
        }
        Ok(transaction.txid())
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        self.readiness_budgets.lock().unwrap().push(timeout);
        tokio::time::timeout(timeout, async {
            let comes_up_after = match self.comes_up_after {
                Some(polls) => polls,
                // Never comes up. Park rather than spin, so a paused
                // clock jumps straight to the budget's expiry however
                // large that budget is.
                None => match std::future::pending::<std::convert::Infallible>().await {},
            };
            loop {
                let polls = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
                if polls >= comes_up_after {
                    self.ready.store(true, Ordering::SeqCst);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .is_ok()
    }
}

#[tokio::test(start_paused = true)]
async fn built_resume_holds_the_broadcast_until_the_transport_is_up() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_POLLS,
    ));
    let (error, status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::Built,
        Some(Duration::from_secs(300)),
    )
    .await;

    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    let (_broadcast_tx, was_ready) = &attempts[0];
    assert!(was_ready);
    assert_eq!(
        status,
        Some(AssetLockStatus::Broadcast),
        "a send that actually dispatched must advance the row: {error:?}"
    );
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "the resume must go on to the proof wait, not fail on the \
         broadcast: {error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn transport_wait_is_bounded_even_when_the_caller_named_no_timeout() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let (error, status) = resume_lock_at(broadcaster.clone(), AssetLockStatus::Built, None).await;

    assert_eq!(
        broadcaster.readiness_budgets().first(),
        Some(&BROADCAST_TRANSPORT_READY_WAIT)
    );
    let PlatformWalletError::TransactionBroadcastUnconfirmed(reason) = error.dispatched_source()
    else {
        panic!(
            "once the wait expires the send is attempted anyway, and the \
             pre-dispatch rejection it draws must surface as an unknown \
             outcome — never as the definite rejection whose contract is \
             that the inputs were released and a rebuild is safe: {error:?}"
        );
    };
    assert!(
        reason.contains("rejected before dispatch"),
        "the failure must name the undispatched send, so it is not \
         confused with the proof wait running out on a send that did \
         dispatch: {reason}"
    );
    assert_eq!(status, Some(AssetLockStatus::Built));
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    assert!(!attempts[0].1);
}

#[tokio::test(start_paused = true)]
async fn offline_broadcast_resume_with_a_conflict_skips_the_dead_proof_wait() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Broadcast).await;

    let (funded_input, spender_txid) = {
        let mut wm = fixture.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&fixture.wallet_id).unwrap();
        let funded_input = info
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .transaction
            .input
            .first()
            .expect("asset lock spends at least one input")
            .previous_output;
        let spender = transaction_spending(funded_input);
        let spender_txid = spender.txid();
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(spender_txid, record_for(spender, confirmed_at(1_234)));
        (funded_input, spender_txid)
    };

    let started = tokio::time::Instant::now();
    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, None)
        .await
        .expect_err("the standing conflict must explain the offline resume");
    let elapsed = started.elapsed();

    match error {
        PlatformWalletError::AssetLockInputContested {
            out_point,
            input,
            spent_by,
            height,
        } => {
            assert_eq!(out_point, fixture.out_point);
            assert_eq!(input, funded_input);
            assert_eq!(spent_by, spender_txid);
            assert_eq!(height, Some(1_234));
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
    assert_eq!(
        broadcaster.readiness_budgets(),
        vec![BROADCAST_TRANSPORT_READY_WAIT]
    );
    assert_eq!(elapsed, BROADCAST_TRANSPORT_READY_WAIT);
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    assert!(!attempts[0].1);
}

#[tokio::test(start_paused = true)]
async fn offline_broadcast_resume_refreshes_finality_before_reporting_a_conflict() {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let transaction_slot = Arc::new(Mutex::new(None::<Transaction>));
    let mutation_slot = Arc::clone(&transaction_slot);
    let persistence = Arc::new(InterleavedPersistence::new(
        Arc::clone(&wallet_manager),
        wallet_id,
        // Lookup 0 is the pre-transport proof probe. Lookup 1 injects
        // finality during the post-rejection probe, before the refreshed
        // conflict verdict is chosen.
        1,
        move |wm, wallet_id| {
            let transaction = mutation_slot
                .lock()
                .unwrap()
                .clone()
                .expect("asset-lock transaction was built");
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            insert_record(info, record_for(transaction, chain_locked_at(1_500)));
        },
    ));
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        ),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    *transaction_slot.lock().unwrap() = Some(transaction.clone());

    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        insert_record(
            info,
            record_for(
                transaction_spending(transaction.input[0].previous_output),
                confirmed_at(1_234),
            ),
        );
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 4,
                amount: 1_000_000,
                status: AssetLockStatus::Broadcast,
                proof: None,
            },
        );
    }

    let started = tokio::time::Instant::now();
    let (proof, _path) = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect("fresh local finality must outrank the stale conflict snapshot");
    let elapsed = started.elapsed();

    assert!(persistence.fired());
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.out_point, out_point);
            assert_eq!(chain.core_chain_locked_height, 1_500);
        }
        other => panic!("expected a ChainAssetLockProof, got {other:?}"),
    }
    assert_eq!(
        broadcaster.readiness_budgets(),
        vec![BROADCAST_TRANSPORT_READY_WAIT]
    );
    assert_eq!(elapsed, BROADCAST_TRANSPORT_READY_WAIT);
}

#[tokio::test(start_paused = true)]
async fn offline_broadcast_resume_preserves_wallet_removal_during_refresh() {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(InterleavedPersistence::new(
        Arc::clone(&wallet_manager),
        wallet_id,
        // Lookup 0 is the pre-transport proof probe. Lookup 1 removes the
        // wallet during the post-rejection probe.
        1,
        move |wm, wallet_id| {
            wm.remove_wallet(&wallet_id)
                .expect("wallet removal must win the interleaving");
        },
    ));
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        ),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);

    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        insert_record(
            info,
            record_for(
                transaction_spending(transaction.input[0].previous_output),
                confirmed_at(1_234),
            ),
        );
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 4,
                amount: 1_000_000,
                status: AssetLockStatus::Broadcast,
                proof: None,
            },
        );
    }

    let started = tokio::time::Instant::now();
    let error = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect_err("a removed wallet must stop the resume");
    let elapsed = started.elapsed();

    assert!(persistence.fired());
    std::assert_matches!(
        error,
        PlatformWalletError::WalletNotFound(_),
        "a removed wallet must report WalletNotFound, got {error:?}"
    );
    assert_eq!(elapsed, BROADCAST_TRANSPORT_READY_WAIT);
}

#[tokio::test(start_paused = true)]
async fn transport_wait_is_capped_and_deducted_from_the_caller_budget() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let caller_budget = Duration::from_secs(300);
    let started = tokio::time::Instant::now();
    let (_error, _status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::Broadcast,
        Some(caller_budget),
    )
    .await;
    let elapsed = started.elapsed();

    assert_eq!(
        broadcaster.readiness_budgets().first(),
        Some(&BROADCAST_TRANSPORT_READY_WAIT)
    );
    assert!(
        elapsed <= caller_budget,
        "the transport wait must come out of the caller's budget, not \
         on top of it: {elapsed:?} > {caller_budget:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_ready_transport_leaves_the_rest_of_the_budget_to_the_proof_wait() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_POLLS,
    ));
    let caller_budget = Duration::from_secs(300);
    let started = tokio::time::Instant::now();
    let (error, _status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::Built,
        Some(caller_budget),
    )
    .await;
    let elapsed = started.elapsed();

    assert!(broadcaster
        .attempts()
        .first()
        .is_some_and(|(_, ready)| *ready));
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "and that proof wait is what ran out, not the broadcast: {error:?}"
    );
    assert_eq!(elapsed, caller_budget);
}

#[tokio::test(start_paused = true)]
async fn a_caller_budget_under_the_ceiling_is_the_whole_transport_wait() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let caller_budget = Duration::from_secs(5);
    let started = tokio::time::Instant::now();
    let (error, _status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::Built,
        Some(caller_budget),
    )
    .await;
    let elapsed = started.elapsed();

    assert_eq!(
        broadcaster.readiness_budgets().first(),
        Some(&caller_budget)
    );
    assert_eq!(
        elapsed, caller_budget,
        "and the resume ends inside that budget rather than at the \
         ceiling: {error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn broadcast_resume_also_holds_its_rebroadcast_for_the_transport() {
    let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
        TRANSPORT_COMES_UP_AFTER_POLLS,
    ));
    let (error, status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::Broadcast,
        Some(Duration::from_secs(300)),
    )
    .await;

    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    assert!(attempts[0].1);
    std::assert_matches!(
        error,
        PlatformWalletError::FinalityTimeout(_),
        "a dispatched re-broadcast leaves the resume in the proof wait: \
         {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

#[tokio::test(start_paused = true)]
async fn a_resume_that_broadcasts_nothing_never_waits_for_the_transport() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let (error, _status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::RecoveredFromChain,
        None,
    )
    .await;

    assert!(broadcaster.readiness_budgets().is_empty());
    assert!(broadcaster.attempts().is_empty());
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityTimeout(_),
        "unchanged verdict for a record that never becomes final: {error:?}"
    );
    // Consumption-unknown: no lock is named for resume.
    assert_eq!(error.held_asset_lock(), None);
}

/// Resume a row at `status` whose funding record is ALREADY IS-locked,
/// over a transport that never comes up, and report what the resume
/// cost in virtual time.
///
/// The IS-locked record is the ordinary state of a lock whose proof
/// arrived while nothing was waiting for it: `LockNotifyHandler` only
/// wakes waiters, so the record is enriched and the tracked status is
/// left where it was.
async fn locally_final_resume_over_a_down_transport(
    status: AssetLockStatus,
) -> (
    dpp::prelude::AssetLockProof,
    Duration,
    Arc<StartingUpBroadcaster>,
    AssetLockStatus,
) {
    use dashcore::ephemerealdata::instant_lock::InstantLock;

    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let record = TransactionRecord::new(
            transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InstantSend(InstantLock::default()),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded wallet has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                identity_index: 4,
                amount: 1_000_000,
                status,
                proof: None,
            },
        );
    }

    let started = tokio::time::Instant::now();
    let (proof, _path) = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect("an already-final lock must resume with no transport at all");
    let elapsed = started.elapsed();
    let tracked = wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .unwrap()
        .tracked_asset_locks
        .get(&out_point)
        .unwrap()
        .status
        .clone();
    (proof, elapsed, broadcaster, tracked)
}

/// Broadcaster whose transport comes up carrying the finality the record
/// was missing, and whose sends never leave the device anyway.
///
/// This is the second half of the launch window: the resume's opening
/// probe reads a record with no proof in it, SPV connects and delivers
/// the lock event while the resume is waiting for exactly that, and the
/// send that follows still draws the pre-dispatch rejection because the
/// client has no peers yet. Filing the record from inside
/// `wait_until_ready` is what puts finality in that gap deterministically.
struct FinalityArrivesWithTheTransport {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    transaction: Mutex<Option<Transaction>>,
    sends: AtomicU32,
}

impl FinalityArrivesWithTheTransport {
    fn sends(&self) -> u32 {
        self.sends.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl TransactionBroadcaster for FinalityArrivesWithTheTransport {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Err(BroadcastError::Rejected {
            reason: "SPV broadcast not sent: no connected peers".to_string(),
        })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        let transaction = self
            .transaction
            .lock()
            .unwrap()
            .clone()
            .expect("the fixture files the transaction before resuming");
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
        insert_record(
            info,
            record_for(
                transaction,
                TransactionContext::InstantSend(
                    dashcore::ephemerealdata::instant_lock::InstantLock::default(),
                ),
            ),
        );
        true
    }
}

/// Regression: finality that lands DURING the transport wait must still
/// complete the resume, even though the send it makes afterwards is
/// rejected before dispatch.
///
/// The opening probe is not the only place a proof can appear. The
/// transport wait is what SPV needs in order to connect, and connecting
/// is what delivers the lock event — so on the launch pass the record is
/// routinely enriched inside the very wait that precedes the send, while
/// the send itself still draws the never-sent verdict from a client with
/// no peers. Reading the record again after that rejection is the only
/// thing standing between an already-final lock and a resume that fails
/// it every launch.
async fn finality_landing_in_the_transport_wait_completes_the_resume(status: AssetLockStatus) {
    let (wallet_manager, wallet_id, _balance, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let broadcaster = Arc::new(FinalityArrivesWithTheTransport {
        wallet_manager: Arc::clone(&wallet_manager),
        wallet_id,
        transaction: Mutex::new(None),
        sends: AtomicU32::new(0),
    });
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            4,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    *broadcaster.transaction.lock().unwrap() = Some(transaction.clone());
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    identity_index: 4,
                    amount: 1_000_000,
                    status,
                    proof: None,
                },
            );
    }

    let (proof, _path) = manager
        .resume_asset_lock(&out_point, None)
        .await
        .expect("a lock made final during the transport wait must still resume");
    std::assert_matches!(
        proof,
        dpp::prelude::AssetLockProof::Instant(_),
        "the proof must come from the record the transport wait filed: {proof:?}"
    );
    assert_eq!(broadcaster.sends(), 1);
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("lock stays tracked")
            .status,
        AssetLockStatus::InstantSendLocked
    );
}

#[tokio::test(start_paused = true)]
async fn finality_landing_in_the_transport_wait_completes_a_built_resume() {
    finality_landing_in_the_transport_wait_completes_the_resume(AssetLockStatus::Built).await;
}

#[tokio::test(start_paused = true)]
async fn finality_landing_in_the_transport_wait_completes_a_broadcast_resume() {
    finality_landing_in_the_transport_wait_completes_the_resume(AssetLockStatus::Broadcast).await;
}

#[tokio::test(start_paused = true)]
async fn a_locally_final_built_row_completes_without_touching_the_transport() {
    let (proof, elapsed, broadcaster, status) =
        locally_final_resume_over_a_down_transport(AssetLockStatus::Built).await;

    std::assert_matches!(
        proof,
        dpp::prelude::AssetLockProof::Instant(_),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert!(
        broadcaster.readiness_budgets().is_empty(),
        "a row that needs no send must not wait for a transport to carry \
         it: readiness was consulted with {:?}",
        broadcaster.readiness_budgets()
    );
    assert!(broadcaster.attempts().is_empty());
    assert_eq!(elapsed, Duration::ZERO);
    assert_eq!(status, AssetLockStatus::InstantSendLocked);
}

#[tokio::test(start_paused = true)]
async fn a_locally_final_broadcast_row_completes_without_touching_the_transport() {
    let (proof, elapsed, broadcaster, status) =
        locally_final_resume_over_a_down_transport(AssetLockStatus::Broadcast).await;

    std::assert_matches!(
        proof,
        dpp::prelude::AssetLockProof::Instant(_),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert!(
        broadcaster.readiness_budgets().is_empty(),
        "the defensive re-broadcast is skipped outright, so its transport \
         wait must be skipped with it: readiness was consulted with {:?}",
        broadcaster.readiness_budgets()
    );
    assert!(broadcaster.attempts().is_empty());
    assert_eq!(elapsed, Duration::ZERO);
    assert_eq!(status, AssetLockStatus::InstantSendLocked);
}

// -----------------------------------------------------------------
// Input cap on resume (dashpay/platform#5714)
// -----------------------------------------------------------------

/// A tracked row whose transaction was built by the build-only API:
/// `coins` coins of 1 000 000 duffs under a recording broadcaster and
/// persister, with the lock tracked at `status` the way a row from before
/// the pre-broadcast check is restored. key-wallet refuses to build an
/// asset lock over 100 inputs, so `padding` unsigned inputs appended
/// after the build stand in for a row built before that cap.
struct SmallCoinRow {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    manager: AssetLockManager<RecordingBroadcaster>,
    broadcaster: Arc<RecordingBroadcaster>,
    persistence: Arc<RecordingPersistence>,
    transaction: Transaction,
    out_point: OutPoint,
}

impl SmallCoinRow {
    async fn tracked(
        coins: usize,
        amount_duffs: u64,
        padding: u8,
        status: AssetLockStatus,
    ) -> Self {
        let (wallet_manager, wallet_id, _generation, signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &vec![1_000_000; coins],
            )
            .await;
        let broadcaster = Arc::new(RecordingBroadcaster::default());
        let persistence = Arc::new(RecordingPersistence::default());
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        );
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster),
            WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
        );
        let (mut transaction, _path) = manager
            .build_asset_lock_transaction(
                amount_duffs,
                0,
                AssetLockFundingType::IdentityRegistration,
                4,
                &signer,
            )
            .await
            .unwrap();
        transaction.input.extend((0..padding).map(|byte| TxIn {
            previous_output: OutPoint::new(Txid::from_byte_array([byte; 32]), 0),
            ..Default::default()
        }));
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .unwrap()
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        out_point,
                        transaction: transaction.clone(),
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 4,
                        amount: amount_duffs,
                        status,
                        proof: None,
                        shielded_recipient: None,
                    },
                );
        }
        Self {
            wallet_manager,
            wallet_id,
            manager,
            broadcaster,
            persistence,
            transaction,
            out_point,
        }
    }

    /// A row over the cap: a lock of exactly 100 inputs plus two padding
    /// inputs.
    async fn oversized(status: AssetLockStatus) -> Self {
        let row = Self::tracked(100, 98_000_000, 2, status).await;
        assert!(row.transaction.input.len() > 100);
        row
    }

    async fn file_record(&self, context: TransactionContext) {
        let record = record_for(self.transaction.clone(), context);
        let mut wm = self.wallet_manager.write().await;
        wm.get_wallet_info_mut(&self.wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
    }

    async fn status(&self) -> Option<AssetLockStatus> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get(&self.out_point)
            .map(|lock| lock.status.clone())
    }

    fn sends(&self) -> usize {
        self.broadcaster.transactions.lock().unwrap().len()
    }

    fn persisted_removal(&self) -> bool {
        self.persistence
            .stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .any(|cs| cs.removed.contains(&self.out_point))
    }
}

async fn assert_refused_on_resume(status: AssetLockStatus) {
    let row = SmallCoinRow::oversized(status.clone()).await;

    let error = row
        .manager
        .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("an oversized lock must not resume");

    std::assert_matches!(
            error,
            PlatformWalletError::AssetLockTooManyInputs {
                count,
                max: 100,
                resumed: true,
            } if count > 100);
    // An earlier attempt may have sent the row: ambiguous, not `NotSent`.
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(row.sends(), 0);
    assert_eq!(row.status().await, Some(status));
    assert!(!row.persisted_removal());
}

#[tokio::test]
async fn should_refuse_to_resume_an_oversized_built_row_without_sending() {
    assert_refused_on_resume(AssetLockStatus::Built).await;
}

#[tokio::test]
async fn should_refuse_to_resume_an_oversized_broadcast_row_without_sending() {
    assert_refused_on_resume(AssetLockStatus::Broadcast).await;
}

#[tokio::test]
async fn should_still_re_broadcast_a_resumed_lock_of_exactly_100_inputs() {
    let row = SmallCoinRow::tracked(100, 98_000_000, 0, AssetLockStatus::Built).await;
    assert_eq!(row.transaction.input.len(), 100);

    let error = row
        .manager
        .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();

    std::assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(row.sends(), 1);
    assert_eq!(row.status().await, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn should_complete_an_oversized_row_from_a_local_proof() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;

    let row = SmallCoinRow::oversized(AssetLockStatus::Built).await;
    row.file_record(TransactionContext::InstantSend(InstantLock::default()))
        .await;

    let (proof, _path) = row
        .manager
        .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
        .await
        .expect("a locally final lock completes, cap or no cap");

    std::assert_matches!(proof, dpp::prelude::AssetLockProof::Instant(_));
    assert_eq!(row.sends(), 0);
    assert_eq!(row.status().await, Some(AssetLockStatus::InstantSendLocked));
    assert!(!row.persisted_removal());
}
