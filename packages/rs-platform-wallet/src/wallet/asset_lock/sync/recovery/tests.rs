use crate::changeset::{PlatformAddressRecipients, SHIELDED_RECIPIENT_SIZE};
use crate::error::payment_delivery_tests::table;
use crate::wallet::core::WalletGeneration;
use crate::{test_support::prelude::*, WalletResult};
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dpp::{
    identity::state_transition::asset_lock_proof::{
        chain::ChainAssetLockProof, InstantAssetLockProof,
    },
    prelude::AssetLockProof,
};
use key_wallet::bip32::DerivationPath;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Mutex,
};

use async_trait::async_trait;
use dashcore::{
    bls_sig_utils::BLSSignature, ephemerealdata::chain_lock::ChainLock, prelude::CoreBlockHeight,
    BlockHash, OutPoint, Transaction, TxIn, Txid,
};
use futures::FutureExt;
use key_wallet::{
    account::{account_collection::AccountCollection, Account},
    managed_account::transaction_record::{TransactionDirection, TransactionRecord},
    transaction_checking::TransactionType,
    wallet::{managed_wallet_info::ManagedWalletInfo, Wallet},
};
use tokio::sync::{Notify, RwLock};

use super::{BROADCAST_TRANSPORT_READY_WAIT, DEFERRED_RESUME_TRANSPORT_WAIT};
use crate::{
    broadcast_outcome::test_sdks::cold_sdk_refusing_connections,
    broadcaster::{BroadcastError, TransactionBroadcaster},
    test_support::{
        cold_mock_sdk_on_network_at, AlwaysMaybeSentBroadcaster, AlwaysRejectedBroadcaster,
        RecordingPersister, UnansweredBroadcaster, WalletSigner,
    },
    wallet::asset_lock::{
        catch_up::{AssetLockStuckReason, CatchUpAttempt},
        manager::AssetLockManager,
        tracked::{AssetLockStatus, TrackedAssetLock},
    },
    AssetLockFundingType, PaymentDelivery,
};

/// Captures the exact transaction passed to the resumed `Built` branch.
/// Recovery must never rebuild a replacement transaction/outpoint.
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

/// `Rejected` on every send — the production `SpvBroadcaster`'s verdict for an unstarted client —
/// while counting the sends it was asked for. The count is what separates "completed from the local
/// record" from "retried the broadcast until something worked".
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

/// Persistence stub that mutates the wallet manager from inside the N-th persister-backed record
/// lookup, placing a change at an interleaving no test can otherwise reach.
struct InterleavedPersistence {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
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
    noop_persistence!(store, load);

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
        Ok(None)
    }
}

fn insert_record(info: &mut PlatformWalletInfo, record: TransactionRecord) {
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .insert(record.txid, record);
}

/// A handle from a wallet that was removed and re-created from the same
/// seed resumes nothing: the row it would read is the replacement's, and
/// its dispatch claim would sit in a map the replacement's rejection
/// cleanup never consults. Two managers for one wallet id, each with its
/// own generation, not two clones of one manager.
#[tokio::test]
async fn should_refuse_to_resume_through_a_manager_of_a_replaced_generation() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let current_broadcaster = Arc::new(RecordingBroadcaster::default());
    let current = AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&current_broadcaster),
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
    );
    let stale_broadcaster = Arc::new(RecordingBroadcaster::default());
    let stale = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&stale_broadcaster),
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::new(WalletGeneration::new()),
    );
    let (transaction, _path) = current
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            4,
            &signer,
        )
        .await
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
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

    let refused = stale
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("a replaced generation must not resume");
    assert!(
        matches!(refused, PlatformWalletError::WalletNotFound(_)),
        "unexpected error: {refused:?}"
    );
    assert!(stale_broadcaster
        .transactions
        .lock()
        .expect("recording broadcaster mutex")
        .is_empty());
    assert!(
        stale
            .operations
            .resume_dispatch_claims
            .lock()
            .expect("claims mutex")
            .is_empty(),
        "the stale manager must not claim the replacement's lock"
    );

    // The manager of the current generation still resumes it.
    let timed_out = current
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof event should arrive");
    assert!(matches!(timed_out, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(
        current_broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .len(),
        1
    );
}

/// Pins why each failure leaves a lock stuck: the listed ones have a reason of their own, every
/// other is `Other`. The reason is that of the error a payment-class wrapper carries.
#[test]
fn should_name_a_reason_for_exactly_the_listed_failures() {
    use AssetLockStuckReason::{InputContested, Other, SendUnconfirmed, TooManyInputs};
    use PlatformWalletError as E;
    let mut named = 0;
    for (error, _) in table() {
        let source = error.dispatched_source();
        let expected = if matches!(
            source,
            E::AssetLockInputConflict { .. }
                | E::AssetLockInputContested { .. }
                | E::TransactionSuperseded { .. }
        ) {
            InputContested
        } else if matches!(source, E::AssetLockTooManyInputs { .. }) {
            TooManyInputs
        } else if matches!(source, E::TransactionBroadcastUnconfirmed(_)) {
            SendUnconfirmed
        } else {
            Other
        };
        assert_eq!(
            AssetLockStuckReason::of_failure(&error),
            expected,
            "{error:?}"
        );
        if expected != Other {
            named += 1;
        }
    }
    // The input-cap refusal has two rows (a new build and a resume).
    assert_eq!(named, 6);
}

#[test]
fn should_name_the_reason_of_the_failure_a_payment_class_wrapper_carries() {
    let wrapped = PlatformWalletError::PaymentAlreadyDispatched {
        held_lock: None,
        source: Box::new(PlatformWalletError::AssetLockTooManyInputs {
            count: 101,
            max: 100,
            resumed: true,
        }),
    };
    assert_eq!(
        AssetLockStuckReason::of_failure(&wrapped),
        AssetLockStuckReason::TooManyInputs
    );
}

#[tokio::test]
async fn built_resume_rebroadcasts_original_and_typed_failures_do_not_broadcast() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(RecordingPersister::default());
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster),
        WalletPersister::new(wallet_id, persistence),
        Arc::clone(&generation),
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
        let info = wm.info_mut(&wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
    assert_matches!(
        timed_out,
        PlatformWalletError::FinalityTimeout(actual) if actual == out_point);
    {
        let broadcast = broadcaster.transactions.lock().unwrap();
        assert_eq!(broadcast.as_slice(), std::slice::from_ref(&transaction));
        assert_eq!(broadcast[0].txid(), out_point.txid);
    }

    let consumed_changeset = manager.consume_asset_lock(&out_point).await.unwrap();
    assert_eq!(
        consumed_changeset
            .asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::Consumed
    );
    {
        let wm = wallet_manager.read().await;
        assert_eq!(
            wm.info(&wallet_id)
                .tracked_asset_locks
                .get(&out_point)
                .unwrap()
                .status,
            AssetLockStatus::Consumed
        );
    }
    let consumed = manager
        .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();
    assert_matches!(
        consumed,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == out_point);

    let foreign = OutPoint::new(Txid::all_zeros(), 7);
    let unknown = manager
        .resume_asset_lock(&foreign, Some(Duration::from_millis(10)))
        .await
        .unwrap_err();
    assert_matches!(
        unknown,
        PlatformWalletError::AssetLockNotTracked(actual) if actual == foreign);
    assert_eq!(broadcaster.transactions.lock().unwrap().len(), 1);
}

async fn resume_built_lock_with(
    broadcaster: Arc<dyn TransactionBroadcaster>,
) -> (
    PlatformWalletError,
    AssetLockStatus,
    AssetLockManager<dyn TransactionBroadcaster>,
    WalletSigner,
) {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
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
        wm.info_mut(&wallet_id).tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
        .info(&wallet_id)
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

    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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

    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            4,
            &signer,
        )
        .await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

#[tokio::test]
async fn topup_credit_output_path_rederives_after_restart() {
    const TOPUP_INDEX: u32 = 7;

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(RecordingPersister::default());
    let sdk = Arc::new(mock_testnet());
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
        Arc::clone(&generation),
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
        let stored = persistence.stored_changesets();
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
    let mut restored_info =
        PlatformWalletInfo::fixture(ManagedWalletInfo::from_wallet(&restored_wallet, 0));
    let out_point = OutPoint::new(tx.txid(), 0);
    let lock = TrackedAssetLock {
        identity_recipient: None,
        platform_address_recipients: None,
        operation_id: None,
        shielded_recipient: None,
        minimum_recipient_credits: None,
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

    let generation = Arc::clone(&restored_info.generation);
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
        generation,
    );
    let queued_writer = {
        use std::future::Future;

        let wallet_manager = Arc::clone(&restored_manager.core.wallet_manager);
        let guard = restored_manager.core.wallet_manager.read().await;
        let mut writer = Box::pin(async move {
            let _w = wallet_manager.write().await;
        });
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(writer.as_mut().poll(&mut cx).is_pending());
        let info = guard.info(&wallet_id);
        let rederived = restored_manager
            .rederive_credit_output_path(info, &lock)
            .unwrap();
        assert_eq!(rederived, path);
        writer
    };
    tokio::time::timeout(Duration::from_secs(5), queued_writer)
        .await
        .unwrap();

    // End to end through the call site the deadlock lived at: drive
    // `resume_asset_lock` itself while a writer repeatedly contends for
    // the wallet-manager lock. Step 4 holds a read guard across the
    // re-derivation, so any `read().await` reintroduced inside that
    // block parks behind a queued writer that in turn waits for the
    // guard — the permanent freeze this fix removed. A settled
    // chain-proof row is used so the resume reaches step 4 without a
    // network wait.
    {
        let chain_proof = AssetLockProof::Chain(
            dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                core_chain_locked_height: 1_234,
                out_point,
            },
        );
        {
            let mut wm = restored_manager.core.wallet_manager.write().await;
            let tracked = wm
                .info_mut(&wallet_id)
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
        .unwrap()
        .unwrap();
        assert_eq!(resumed_path, path);

        contend.store(false, std::sync::atomic::Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), writer)
            .await
            .unwrap()
            .unwrap();
    }
}

/// Everything the input-conflict tests need: a funded wallet, a built asset-lock transaction over
/// its spendable UTXO, its outpoint, and a manager whose broadcaster records every send so a test
/// can prove the screen fired *before* the (re-)broadcast rather than after it.
struct ConflictFixture {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    manager: AssetLockManager<RecordingBroadcaster>,
    broadcaster: Arc<RecordingBroadcaster>,
    transaction: Transaction,
    out_point: OutPoint,
    signer: WalletSigner,
    lock_notify: Arc<Notify>,
}

impl ConflictFixture {
    async fn resume_within_ms(
        &self,
        timeout: u64,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        self.manager
            .resume_asset_lock(&self.out_point, Some(Duration::from_millis(timeout)))
            .await
    }

    async fn new() -> Self {
        Self::with_broadcaster(RecordingBroadcaster::default()).await
    }

    async fn rejecting() -> Self {
        Self::with_broadcaster(RecordingBroadcaster {
            reject: true,
            ..Default::default()
        })
        .await
    }

    async fn with_broadcaster(broadcaster: RecordingBroadcaster) -> Self {
        Self::with_broadcaster_and_persistence(broadcaster, |_, _| {
            Arc::new(RecordingPersister::default())
        })
        .await
    }

    async fn with_broadcaster_and_persistence(
        broadcaster: RecordingBroadcaster,
        persistence: impl FnOnce(
            Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
            WalletId,
        ) -> Arc<dyn PlatformWalletPersistence>,
    ) -> Self {
        let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
        let broadcaster = Arc::new(broadcaster);
        let sdk = Arc::new(mock_testnet());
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
            Arc::clone(&generation),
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

    async fn rebuild(&self) -> WalletResult<()> {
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

    fn funded_input(&self) -> OutPoint {
        self.transaction
            .input
            .first()
            .expect("asset lock spends at least one input")
            .previous_output
    }

    async fn track(&self, status: AssetLockStatus, proof: Option<AssetLockProof>) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.info_mut(&self.wallet_id);
        info.tracked_asset_locks.insert(
            self.out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

    async fn set_chain_lock_boundary(&self, height: CoreBlockHeight) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.info_mut(&self.wallet_id);
        info.core_wallet.metadata.last_applied_chain_lock = Some(ChainLock {
            block_height: height,
            block_hash: BlockHash::all_zeros(),
            signature: BLSSignature::from([0u8; 96]),
        });
    }

    async fn file_record(&self, record: TransactionRecord) {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.info_mut(&self.wallet_id);
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
    }

    async fn observe(&self, tx: &Transaction, context: TransactionContext) {
        let mut wm = self.wallet_manager.write().await;
        wm.check_transaction_in_all_wallets(tx, context, true, true)
            .await;
    }

    async fn advance_tip(&self, height: CoreBlockHeight) {
        let mut wm = self.wallet_manager.write().await;
        wm.info_mut(&self.wallet_id)
            .update_last_processed_height(height);
    }

    async fn remember_conflict(&self, spender: Txid, height: u32) {
        let wm = self.manager.core.wallet_manager.read().await;
        let info = wm.info(&self.wallet_id);
        info.observed_input_conflicts.lock().unwrap().insert(
            self.funded_input(),
            crate::wallet::platform_wallet::ObservedInputConflict { spender, height },
        );
    }

    async fn evict_record(&self, txid: Txid) {
        let mut wm = self.manager.core.wallet_manager.write().await;
        let info = wm.info_mut(&self.wallet_id);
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

fn record_for(transaction: Transaction, context: TransactionContext) -> TransactionRecord {
    TransactionRecord::new(
        transaction,
        fixtures::BIP44,
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

fn transaction_spending(spends: OutPoint) -> Transaction {
    fixtures::transaction(
        1,
        vec![TxIn {
            previous_output: spends,
            ..Default::default()
        }],
        Vec::new(),
    )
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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

    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;
    fixture
        .file_record(record_for(
            fixture.transaction.clone(),
            chain_locked_at(1_500),
        ))
        .await;

    let (proof, _path) = fixture.resume_within_ms(10).await.unwrap();
    match proof {
        AssetLockProof::Chain(chain) => {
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

    fixture
        .file_record(record_for(
            transaction_spending(fixture.funded_input()),
            confirmed_at(1_234),
        ))
        .await;
    fixture
        .file_record(record_for(
            fixture.transaction.clone(),
            chain_locked_at(1_500),
        ))
        .await;

    let (proof, _path) = fixture.resume_within_ms(10).await.unwrap();
    match proof {
        AssetLockProof::Chain(chain) => {
            assert_eq!(chain.core_chain_locked_height, 1_500);
        }
        other => panic!("expected a ChainAssetLockProof, got {other:?}"),
    }
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .info(&fixture.wallet_id)
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .status,
        AssetLockStatus::ChainLocked
    );
    let rebuild = fixture.rebuild().await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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
            .info(&fixture.wallet_id)
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .status,
        AssetLockStatus::Built
    );

    fixture.track(AssetLockStatus::Broadcast, None).await;
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .info(&fixture.wallet_id)
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .status,
        AssetLockStatus::Broadcast
    );

    let second_started = tokio::time::Instant::now();
    let second_error = fixture.resume_within_ms(10).await.unwrap_err();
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
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

#[tokio::test]
async fn finality_landing_between_the_probe_and_the_snapshot_outranks_the_conflict() {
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
                2,
                move |wm, wallet_id| {
                    let transaction = handle.lock().unwrap().clone().unwrap();
                    let info = wm.info_mut(&wallet_id);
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
    assert!(interleave.fired());
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .info(&fixture.wallet_id)
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .status,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn a_chainlock_evicting_the_funding_record_mid_verdict_outranks_the_conflict() {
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
                2,
                move |wm, wallet_id| {
                    let transaction = handle.lock().unwrap().clone().unwrap();
                    let info = wm.info_mut(&wallet_id);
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
    assert!(interleave.fired());
    {
        let wm = fixture.wallet_manager.read().await;
        let info = wm.info(&fixture.wallet_id);
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .unwrap();
        #[cfg(not(feature = "keep-finalized-transactions"))]
        assert!(!account.transactions().contains_key(&fixture.out_point.txid));
        assert!(account.transaction_is_finalized(&fixture.out_point.txid));
        assert!(info
            .core_wallet
            .transaction_history()
            .iter()
            .any(|record| record.txid != fixture.out_point.txid && record.is_confirmed()));
    }
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(
        fixture
            .wallet_manager
            .read()
            .await
            .info(&fixture.wallet_id)
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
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
                2,
                |wm, wallet_id| {
                    let info = wm
                        .info_mut(&wallet_id);
                    let (out_point, lock) = info
                        .tracked_asset_locks
                        .iter_mut()
                        .next()
                        .map(|(out_point, lock)| (*out_point, lock))
                        .unwrap();
                    lock.status = AssetLockStatus::ChainLocked;
                    lock.proof = Some(AssetLockProof::Chain(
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
        .resume_within_ms(10)
        .await
        .expect_err("this resume's own wait found no proof before its deadline");
    assert!(interleave.fired());
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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
                3,
                move |wm, wallet_id| {
                    let transaction = handle.lock().unwrap().clone().unwrap();
                    let info = wm.info_mut(&wallet_id);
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
    assert!(interleave.fired());
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
}

#[tokio::test]
async fn a_remembered_spender_evicted_under_the_boundary_stays_provisional() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    let spender_txid = transaction_spending(fixture.funded_input()).txid();
    fixture.remember_conflict(spender_txid, 1_234).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture.resume_within_ms(10).await.unwrap_err();
    assert_matches!(error, PlatformWalletError::AssetLockInputContested { .. });
}

#[tokio::test]
async fn remembered_evidence_never_condemns_the_lock_itself() {
    let fixture = ConflictFixture::new().await;
    fixture.track(AssetLockStatus::Broadcast, None).await;

    fixture
        .remember_conflict(fixture.transaction.txid(), 1_234)
        .await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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
    {
        let wm = fixture.manager.core.wallet_manager.read().await;
        let info = wm.info(&fixture.wallet_id);
        super::seed_observed_input_conflicts(info);
    }
    fixture.evict_record(spender_txid).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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

    let first = fixture.resume_within_ms(10).await.unwrap_err();
    assert_matches!(first, PlatformWalletError::AssetLockInputContested { .. });

    fixture.evict_record(spender_txid).await;
    fixture.set_chain_lock_boundary(1_300).await;

    let second = fixture.resume_within_ms(10).await.unwrap_err();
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
    let first = fixture.resume_within_ms(10).await.unwrap_err();
    assert_matches!(first, PlatformWalletError::AssetLockInputContested { .. });

    fixture.advance_tip(1_240).await;
    fixture.observe(&spender, TransactionContext::Mempool).await;

    let still_confirmed = {
        let wm = fixture.wallet_manager.read().await;
        wm.info(&fixture.wallet_id)
            .core_wallet
            .transaction_history()
            .into_iter()
            .find(|record| record.txid == spender_txid)
            .map(|record| (record.is_confirmed(), record.height()))
    };
    assert_eq!(still_confirmed, Some((true, Some(1_234))));

    match fixture.resume_within_ms(10).await.unwrap_err() {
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

    let spender = transaction_spending(fixture.funded_input());
    let spender_txid = spender.txid();
    fixture.observe(&spender, TransactionContext::Mempool).await;

    let confirming = {
        let wallet_manager = Arc::clone(&fixture.wallet_manager);
        let wallet_id = fixture.wallet_id;
        let lock_notify = Arc::clone(&fixture.lock_notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            {
                let mut wm = wallet_manager.write().await;
                let info = wm.info_mut(&wallet_id);
                info.core_wallet
                    .accounts
                    .standard_bip44_accounts
                    .get_mut(&ChildIndex::ZERO)
                    .unwrap()
                    .transactions_mut()
                    .get_mut(&spender_txid)
                    .unwrap()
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
    .unwrap();
    confirming.await.unwrap();

    match outcome.unwrap_err() {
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
    .unwrap();

    assert_matches!(
        outcome
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );
    let error = outcome.as_ref().unwrap_err();
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable());
    let status = {
        let wm = fixture.wallet_manager.read().await;
        wm.info(&fixture.wallet_id)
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
    let _ = fixture.resume_within_ms(10).await;
    fixture.evict_record(spender_txid).await;

    let second = fixture.resume_within_ms(10).await.unwrap_err();
    assert_matches!(second, PlatformWalletError::AssetLockInputContested { .. });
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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

    let error = fixture.resume_within_ms(10).await.unwrap_err();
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
        .resume_within_ms(10)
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

    let outcome = fixture.resume_within_ms(10).await;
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

    let chain_proof = AssetLockProof::Chain(
        dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
            core_chain_locked_height: 1_234,
            out_point: fixture.out_point,
        },
    );
    fixture
        .track(AssetLockStatus::ChainLocked, Some(chain_proof.clone()))
        .await;
    let (resumed_proof, _path) = fixture.resume_within_ms(10).await.unwrap();
    assert_eq!(resumed_proof, chain_proof);

    fixture.track(AssetLockStatus::Consumed, None).await;
    let consumed = fixture.resume_within_ms(10).await.unwrap_err();
    assert_matches!(
            consumed,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point);
    assert_eq!(fixture.broadcast_count(), 0);
}

/// A tracked lock at `status` on a funded wallet, plus the manager that resumes it through
/// `broadcaster` and the handles a test needs to read the row back afterwards.
struct TrackedLockFixture {
    manager: AssetLockManager<dyn TransactionBroadcaster>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
    persister: Arc<RecordingPersister>,
}

impl TrackedLockFixture {
    fn chain_proof(&self, height: u32) -> AssetLockProof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point: self.out_point,
        })
    }

    async fn instant_proof(&self) -> AssetLockProof {
        let transaction = self
            .wallet_manager
            .read()
            .await
            .info(&self.wallet_id)
            .tracked_asset_locks[&self.out_point]
            .transaction
            .clone();
        AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            transaction,
            0,
        ))
    }

    /// Put the row at `status` holding `proof`, as an earlier write left it.
    async fn set(&self, status: AssetLockStatus, proof: AssetLockProof) {
        self.manager
            .advance_asset_lock_status(&self.out_point, status, Some(proof))
            .await
            .unwrap();
    }

    fn stored(&self) -> usize {
        self.persister.stored_changesets().len()
    }

    async fn status(&self) -> Option<AssetLockStatus> {
        self.wallet_manager
            .read()
            .await
            .info(&self.wallet_id)
            .tracked_asset_locks
            .get(&self.out_point)
            .map(|lock| lock.status.clone())
    }

    async fn proof(&self) -> Option<AssetLockProof> {
        self.wallet_manager
            .read()
            .await
            .info(&self.wallet_id)
            .tracked_asset_locks
            .get(&self.out_point)
            .and_then(|lock| lock.proof.clone())
    }

    fn retry_deferred(&self) -> bool {
        self.manager
            .operations
            .deferred_resumes
            .lock()
            .unwrap()
            .contains(&self.out_point)
    }
}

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

async fn tracked_lock_at(
    broadcaster: Arc<dyn TransactionBroadcaster>,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let sdk = mock_testnet();
    tracked_lock_with(
        sdk,
        broadcaster,
        AssetLockFundingType::AssetLockAddressTopUp,
        status,
    )
    .await
}

async fn tracked_lock_with(
    sdk: dash_sdk::Sdk,
    broadcaster: Arc<dyn TransactionBroadcaster>,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let persister = RecordingPersister::default();
    tracked_lock_stored_by(persister, sdk, broadcaster, funding_type, status).await
}

async fn tracked_lock_stored_by(
    persister: RecordingPersister,
    sdk: dash_sdk::Sdk,
    broadcaster: Arc<dyn TransactionBroadcaster>,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persister = Arc::new(persister);
    let manager = AssetLockManager::new(
        Arc::new(sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(1_000_000, 0, funding_type, 4, &signer)
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        wm.info_mut(&wallet_id).tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
        persister,
    }
}

async fn catch_up_lock_with(
    sdk: dash_sdk::Sdk,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
    locally_final: bool,
) -> CaughtUp {
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let fixture = tracked_lock_with(sdk, broadcaster.clone(), funding_type, status).await;
    catch_up_fixture(fixture, &broadcaster, locally_final).await
}

/// Catch up a platform-address lock on a network at protocol version `network`, of a wallet
/// whose backend attests `capabilities`. Its row records `recipients`.
async fn catch_up_address_lock(
    network: u32,
    status: AssetLockStatus,
    recipients: Option<PlatformAddressRecipients>,
    capabilities: PersistenceCapabilities,
) -> CaughtUp {
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let fixture = tracked_lock_stored_by(
        RecordingPersister::default().attesting(capabilities),
        cold_mock_sdk_on_network_at(network),
        broadcaster.clone(),
        AssetLockFundingType::AssetLockAddressTopUp,
        status,
    )
    .await;
    {
        let mut wm = fixture.wallet_manager.write().await;
        let locks = &mut wm.info_mut(&fixture.wallet_id).tracked_asset_locks;
        let lock = locks.get_mut(&fixture.out_point).unwrap();
        lock.platform_address_recipients = recipients;
    }
    catch_up_fixture(fixture, &broadcaster, false).await
}

async fn catch_up_fixture(
    fixture: TrackedLockFixture,
    broadcaster: &RecordingBroadcaster,
    locally_final: bool,
) -> CaughtUp {
    if locally_final {
        let mut wm = fixture.wallet_manager.write().await;
        let info = wm.info_mut(&fixture.wallet_id);
        let transaction = info.tracked_asset_locks[&fixture.out_point]
            .transaction
            .clone();
        insert_record(
            info,
            TransactionRecord::new(
                transaction,
                fixtures::BIP44,
                TransactionContext::InstantSend(InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            ),
        );
    }
    let attempt = fixture
        .manager
        .catch_up_asset_lock(
            &fixture.out_point,
            Duration::from_millis(10),
            &mut None,
            || async { true },
        )
        .await;
    let sent = broadcaster.transactions.lock().unwrap().clone();
    CaughtUp {
        attempt,
        sent,
        status: fixture.status().await,
        proof: fixture.proof().await,
        retry_deferred: fixture.retry_deferred(),
    }
}

/// What [`catch_up_lock_with`] observed.
struct CaughtUp {
    attempt: CatchUpAttempt,
    sent: Vec<Transaction>,
    status: Option<AssetLockStatus>,
    proof: Option<AssetLockProof>,
    retry_deferred: bool,
}

fn assert_sent(caught_up: &CaughtUp, context: &str) {
    assert_matches!(
        caught_up.attempt,
        CatchUpAttempt::AwaitingProof,
        "{context}: the resume reached the proof wait"
    );
    assert_eq!(caught_up.sent.len(), 1, "{context}: the lock is sent");
    assert_eq!(
        caught_up.status,
        Some(AssetLockStatus::Broadcast),
        "{context}"
    );
}

fn assert_left(caught_up: &CaughtUp, status: AssetLockStatus, context: &str) {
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
async fn should_send_an_external_platform_address_lock_on_catch_up_only_while_the_network_credits_its_recipients(
) {
    let p2pkh = PlatformAddress::P2pkh([1; 20]);
    let p2pqkh = PlatformAddress::P2pqkh([2; 32]);
    let to = |recipients: &[PlatformAddress]| {
        let explicit = recipients.iter().map(|address| (*address, Some(1_000)));
        let remainder = PlatformAddress::P2pqkh([3; 32]);
        PlatformAddressRecipients::new(explicit.chain([(remainder, None)]).collect()).unwrap()
    };
    let old = PlatformAddressRecipients::new([(p2pkh, None)].into()).unwrap();
    for (network, recipients, credited) in [
        (15, old.clone(), true),
        (15, to(&[p2pqkh]), false),
        (16, old, false),
        (16, to(&[p2pqkh]), true),
        (16, to(&[p2pkh, p2pqkh]), false),
    ] {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let context = format!("{status:?} on {network} to {recipients:?}");
            let caught_up = catch_up_address_lock(
                network,
                status.clone(),
                Some(recipients.clone()),
                PersistenceCapabilities::NONE,
            )
            .await;
            if credited {
                assert_sent(&caught_up, &context);
            } else {
                assert_matches!(caught_up.attempt, CatchUpAttempt::NotCredited, "{context}");
                assert_left(&caught_up, status, &context);
            }
        }
    }
}

/// Its row names no address: the resume pays one the wallet holds, of a type the network credits.
#[tokio::test]
async fn should_send_an_owned_platform_address_lock_on_catch_up_only_while_the_wallet_can_hold_an_address_the_network_credits(
) {
    let stores_p2pqkh = PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES;
    for (network, capabilities, credited) in [
        (15, PersistenceCapabilities::NONE, true),
        (15, stores_p2pqkh, true),
        (16, PersistenceCapabilities::NONE, false),
        (16, stores_p2pqkh, true),
    ] {
        let context = format!("on {network} with {capabilities:?}");
        let caught_up =
            catch_up_address_lock(network, AssetLockStatus::Built, None, capabilities).await;
        if credited {
            assert_sent(&caught_up, &context);
        } else {
            assert_matches!(caught_up.attempt, CatchUpAttempt::NotCredited, "{context}");
            assert_left(&caught_up, AssetLockStatus::Built, &context);
        }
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
        assert_matches!(caught_up.attempt, CatchUpAttempt::NotCredited);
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

            assert_matches!(caught_up.attempt, CatchUpAttempt::Settled, "{context}");
            assert_matches!(
                caught_up.proof,
                Some(AssetLockProof::Instant(_)),
                "{context}: the proof comes from the record"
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

        assert_matches!(
            caught_up.attempt,
            CatchUpAttempt::Failed(PlatformWalletError::Sdk(_))
        );
        assert_left(
            &caught_up,
            AssetLockStatus::Built,
            &format!("{funding_type:?}"),
        );
    }
}

#[tokio::test]
async fn should_leave_a_used_lock_alone_on_catch_up() {
    let caught_up = catch_up_lock_with(
        cold_mock_sdk_on_network_at(16),
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockStatus::Consumed,
        false,
    )
    .await;

    assert_matches!(caught_up.attempt, CatchUpAttempt::Settled);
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
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1);
    assert!(!attempts[0].1);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    assert!(fixture.retry_deferred());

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

/// The deferred retry resumes only the lock its first resume authorized.
/// If that row is replaced meanwhile by one for another recipient at the
/// same outpoint, still `Built` (cleanup removed it, and a build for
/// another identity recreated it), the retry sends nothing.
#[tokio::test(start_paused = true)]
async fn should_stand_down_a_deferred_retry_when_the_row_was_replaced_meanwhile() {
    // The replacement records another identity recipient, another
    // shielded one, other Platform addresses, or no Platform addresses
    // where the approved row recorded some.
    let payees = |tag: u8| {
        PlatformAddressRecipients::new([(PlatformAddress::P2pkh([tag; 20]), None)].into()).unwrap()
    };
    for replaced in [
        "identity",
        "shielded",
        "platform addresses",
        "no platform addresses",
    ] {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_THE_CEILING,
        ));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

        if replaced == "no platform addresses" {
            let mut wm = fixture.wallet_manager.write().await;
            wm.get_wallet_info_mut(&fixture.wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .get_mut(&fixture.out_point)
                .expect("tracked")
                .platform_address_recipients = Some(payees(0x0e));
        }
        let _ = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)))
            .await;
        assert!(fixture.retry_deferred());
        assert_eq!(broadcaster.attempts().len(), 1);

        {
            let mut wm = fixture.wallet_manager.write().await;
            let lock = wm
                .get_wallet_info_mut(&fixture.wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .get_mut(&fixture.out_point)
                .expect("tracked");
            match replaced {
                "identity" => {
                    lock.identity_recipient = Some(dpp::prelude::Identifier::from([0x0b; 32]));
                }
                "shielded" => {
                    lock.shielded_recipient = Some([0x0c; SHIELDED_RECIPIENT_SIZE]);
                }
                "no platform addresses" => lock.platform_address_recipients = None,
                _ => lock.platform_address_recipients = Some(payees(0x0d)),
            }
            assert_eq!(lock.status, AssetLockStatus::Built);
        }

        tokio::time::sleep(Duration::from_secs(400)).await;
        assert_eq!(
            broadcaster.attempts().len(),
            1,
            "replaced {replaced}: the retry saw another lock at the \
                 outpoint and sent nothing"
        );
        assert!(!fixture.retry_deferred());
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    }
}

#[tokio::test(start_paused = true)]
async fn should_end_funding_without_dispatch_if_teardown_queued_before_reconnect() {
    for (status, reconnect) in [
        (AssetLockStatus::Built, true),
        (AssetLockStatus::Broadcast, true),
        (AssetLockStatus::Built, false),
    ] {
        let broadcaster = Arc::new(if reconnect {
            StartingUpBroadcaster::comes_up_after(2)
        } else {
            StartingUpBroadcaster::never_comes_up()
        });
        let fixture = tracked_lock_with(
            mock_testnet(),
            broadcaster.clone(),
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            status.clone(),
        )
        .await;
        fixture
            .manager
            .core
            .sdk
            .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();
        let mut resume = Box::pin(fixture.manager.resume_asset_lock(&fixture.out_point, None));
        assert!(futures::poll!(resume.as_mut()).is_pending());
        let generation = fixture.manager.core.generation();
        let binding = generation.payment_guard().await;
        let mut removal = Box::pin(generation.teardown_guard());
        assert!(futures::poll!(removal.as_mut()).is_pending());
        let error = tokio::time::timeout(
            BROADCAST_TRANSPORT_READY_WAIT + Duration::from_secs(1),
            resume,
        )
        .await
        .expect("reconnect does not wait on teardown")
        .unwrap_err();
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::WalletRemovedBeforeSend(_)
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
        assert_eq!(broadcaster.ready.load(Ordering::SeqCst), reconnect);
        assert!(broadcaster.attempts().is_empty());
        assert_eq!(fixture.status().await, Some(status));
        assert!(!fixture.retry_deferred());
        drop(binding);
        drop(removal.await);
    }
}

#[tokio::test(start_paused = true)]
async fn should_not_dispatch_a_previous_registrations_lock_after_reconnecting() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(2));
        let fixture = tracked_lock_at(broadcaster.clone(), status.clone()).await;
        let mut resume = Box::pin(
            fixture
                .manager
                .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(30))),
        );
        assert!(futures::poll!(resume.as_mut()).is_pending());
        assert_eq!(broadcaster.readiness_budgets().len(), 1);
        fixture
            .wallet_manager
            .write()
            .await
            .info_mut(&fixture.wallet_id)
            .generation = Arc::default();
        assert!(resume.await.is_err());
        assert!(broadcaster.attempts().is_empty());
        assert_eq!(fixture.status().await, Some(status));
        assert!(!fixture.retry_deferred());
    }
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
        tokio::time::sleep(Duration::from_millis(1)).await;
        fixture
            .manager
            .consume_asset_lock(&fixture.out_point)
            .await
            .unwrap()
    };
    let (outcome, _) = tokio::join!(resume, consume_meanwhile);

    let error = outcome.unwrap_err();
    assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
    assert!(fixture.proof().await.is_none());
    assert!(fixture
        .manager
        .operations
        .resume_dispatch_claims
        .lock()
        .unwrap()
        .is_empty());
    assert!(!fixture.retry_deferred());
}

#[tokio::test]
async fn a_consumed_tombstone_absorbs_every_later_status_advance() {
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

    let proof = AssetLockProof::Chain(ChainAssetLockProof {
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
        .unwrap_err();
    assert_matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point);
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
    assert!(fixture.proof().await.is_none());
}

#[tokio::test]
async fn a_conditional_advance_leaves_a_row_that_moved_on_alone() {
    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Built,
    )
    .await;
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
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
        .unwrap();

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

/// A resume that read the row as recovered from the chain finds a live flow's `ChainLocked` at
/// its final write: the row stays `ChainLocked` instead of going back to recovered.
#[tokio::test]
async fn should_leave_the_status_where_it_is_when_the_row_moved_on_during_the_final_advance() {
    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Broadcast,
    )
    .await;
    fixture
        .set(AssetLockStatus::ChainLocked, fixture.chain_proof(78))
        .await;

    fixture
        .manager
        .record_flow_proof(
            &fixture.out_point,
            &AssetLockStatus::RecoveredFromChain,
            &fixture.chain_proof(78),
        )
        .await
        .unwrap();

    assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
}

/// A resume that read a row already holding a proof finds a consumption-unknown mark at its final
/// write. The chain adapter never touches a row with a proof, so the mark is another flow's and
/// stays, whichever proof this resume brings.
#[tokio::test]
async fn should_not_overwrite_a_recovered_from_chain_mark_with_an_earlier_status() {
    for seen in [
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
    ] {
        let fixture = tracked_lock_at(
            Arc::new(RecordingBroadcaster::default()),
            AssetLockStatus::Broadcast,
        )
        .await;
        let mark = fixture.chain_proof(78);
        fixture
            .set(AssetLockStatus::RecoveredFromChain, mark.clone())
            .await;

        let instant = fixture.instant_proof().await;
        fixture
            .manager
            .record_flow_proof(&fixture.out_point, &seen, &instant)
            .await
            .unwrap();
        assert_eq!(
            fixture.status().await,
            Some(AssetLockStatus::RecoveredFromChain),
            "{seen:?}"
        );
        assert_eq!(fixture.proof().await, Some(mark), "{seen:?}");
        assert_eq!(fixture.stored(), 0, "{seen:?}: nothing to persist");

        let newer = fixture.chain_proof(90);
        fixture
            .manager
            .record_flow_proof(&fixture.out_point, &seen, &newer)
            .await
            .unwrap();
        assert_eq!(
            fixture.status().await,
            Some(AssetLockStatus::RecoveredFromChain),
            "{seen:?}"
        );
        assert_eq!(fixture.proof().await, Some(newer), "{seen:?}");
        assert_eq!(
            fixture.stored(),
            1,
            "{seen:?}: the newer proof is persisted"
        );
    }
}

/// The build's final write (it left the row at `Broadcast`) arrives with an InstantSend proof
/// after another flow attached a ChainLock proof: the row keeps the ChainLock proof.
#[tokio::test]
async fn should_keep_the_chain_proof_when_a_final_advance_brings_a_late_instant_proof() {
    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Broadcast,
    )
    .await;
    let chain = fixture.chain_proof(78);
    fixture
        .set(AssetLockStatus::ChainLocked, chain.clone())
        .await;

    let instant = fixture.instant_proof().await;
    fixture
        .manager
        .record_flow_proof(&fixture.out_point, &AssetLockStatus::Broadcast, &instant)
        .await
        .unwrap();

    assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
    assert_eq!(fixture.proof().await, Some(chain));
    assert_eq!(fixture.stored(), 0);
}

/// A resume of a `Built` row keeps its cleanup exclusion past its own drop, for the write that
/// takes the row off `Built` to release. When that write finds the row already past `Built` and
/// leaves it alone, the exclusion is released all the same.
#[tokio::test]
async fn should_release_a_built_resumes_claim_when_the_final_advance_leaves_the_row_alone() {
    let fixture = tracked_lock_at(
        Arc::new(RecordingBroadcaster::default()),
        AssetLockStatus::Built,
    )
    .await;
    let mut claim = fixture.manager.claim_resume_dispatch(fixture.out_point);
    claim.preserve_on_drop();
    drop(claim);
    assert!(fixture.manager.resume_cleanup_excluded(&fixture.out_point));
    {
        // The row leaves `Built` by a write that does not release the claim, as a restored
        // changeset or the chain adapter makes it.
        let mut wm = fixture.wallet_manager.write().await;
        let row = wm
            .info_mut(&fixture.wallet_id)
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .unwrap();
        row.status = AssetLockStatus::ChainLocked;
        row.proof = Some(fixture.chain_proof(78));
    }

    let instant = fixture.instant_proof().await;
    fixture
        .manager
        .record_flow_proof(&fixture.out_point, &AssetLockStatus::Built, &instant)
        .await
        .unwrap();

    assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
    assert!(!fixture.manager.resume_cleanup_excluded(&fixture.out_point));
}

#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_an_ambiguous_rebroadcast_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        None,
    )
    .await;

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

/// It ends at once, without waiting for a proof that cannot come, and takes the row with it.
#[tokio::test]
async fn should_end_a_resume_whose_transaction_was_superseded() {
    let winner = Txid::from_byte_array([0xee; 32]);
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let broadcaster = Arc::new(UnansweredBroadcaster::default());
        let network = Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>;
        let fixture = tracked_lock_at(network, status.clone()).await;
        broadcaster.sweep_meanwhile(fixture.manager.core.generation(), winner);

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, None)
            .await
            .unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::TransactionSuperseded { by, .. } if by == winner
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(fixture.status().await, None);
        assert!(!fixture.manager.resume_cleanup_excluded(&fixture.out_point));
    }
}

/// A wallet removed between the send and the removal of the row would leave the row stored, for the
/// wallet added again under the same id to resume.
#[tokio::test(start_paused = true)]
async fn should_not_let_the_wallet_go_before_the_row_of_a_superseded_lock() {
    let broadcaster = Arc::new(UnansweredBroadcaster::default());
    let network = Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>;
    let fixture = tracked_lock_at(network, AssetLockStatus::Built).await;
    let generation = Arc::clone(fixture.manager.core.generation());
    let (sends, wallets) = (Arc::clone(&generation), Arc::clone(&fixture.wallet_manager));
    let (hold, held) = tokio::sync::oneshot::channel();
    broadcaster.meanwhile(move |lock| async move {
        let winner = Txid::from_byte_array([0xee; 32]);
        sends.sends_in_flight().note_swept(&[lock.txid()], winner);
        // Someone else reads the wallets, so the removal of the row has to wait.
        assert!(hold.send(wallets.read_owned().await).is_ok());
    });

    let mut resume = Box::pin(fixture.manager.resume_asset_lock(&fixture.out_point, None));
    tokio::time::timeout(Duration::from_secs(1), &mut resume)
        .await
        .unwrap_err();
    assert!(generation.teardown_guard().now_or_never().is_none());
    drop(held.await);

    assert_matches!(
        resume.await,
        Err(PlatformWalletError::TransactionSuperseded { .. })
    );
    assert_eq!(fixture.status().await, None);
    assert!(generation.teardown_guard().now_or_never().is_some());
}

/// The block of the winner can still be replaced, and then the lock confirms, so the resume waits
/// for the proof as after any unknown outcome.
#[tokio::test(start_paused = true)]
async fn should_not_remove_a_lock_swept_for_a_winner_that_is_only_in_a_block() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let broadcaster = Arc::new(UnansweredBroadcaster::default());
        let network = Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>;
        let fixture = tracked_lock_at(network, status).await;
        let core = Arc::clone(&fixture.manager.core);
        broadcaster.meanwhile(move |lock| async move {
            let winner = fixtures::transaction(2, lock.input.clone(), Vec::new());
            let block = BlockInfo::new(7, BlockHash::from([7; 32]), 1_700_000_000);
            fixtures::observe(core.ledger(), &lock, TransactionContext::Mempool).await;
            fixtures::observe(core.ledger(), &winner, TransactionContext::InBlock(block)).await;
        });

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(1)))
            .await
            .unwrap_err();

        assert_matches!(error, PlatformWalletError::FinalityTimeout(out_point) if out_point == fixture.out_point);
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Broadcast));
        let stored = fixture.persister.stored_changesets();
        assert!(stored
            .iter()
            .filter_map(|changes| changes.asset_locks.as_ref())
            .all(|locks| locks.removed.is_empty()));
    }
}

/// The wallet never recorded the transaction of such a lock, so no sweep would ever name it, and
/// the row would stand against every new registration or top-up.
#[tokio::test]
async fn should_remove_a_lock_that_had_lost_its_coin_before_the_resume() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let broadcaster = Arc::new(UnansweredBroadcaster::default());
        let network = Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>;
        let fixture = tracked_lock_at(network, status).await;
        {
            let mut wallets = fixture.wallet_manager.write().await;
            let info = wallets.info_mut(&fixture.wallet_id);
            let lock = &info.tracked_asset_locks[&fixture.out_point];
            let winner = fixtures::transaction(2, lock.transaction.input.clone(), Vec::new());
            fixtures::see_instant_lock(&mut info.core_wallet, winner);
        }

        let resumed = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, None)
            .await;

        assert_matches!(
            resumed,
            Err(PlatformWalletError::TransactionSuperseded { .. })
        );
        assert_eq!(broadcaster.sent(), 0);
        assert_eq!(fixture.status().await, None);
        let stored = fixture.persister.stored_changesets();
        assert!(stored
            .iter()
            .filter_map(|changes| changes.asset_locks.as_ref())
            .any(|locks| locks.removed.contains(&fixture.out_point)));
    }
}

#[tokio::test]
async fn bounded_resume_of_an_ambiguous_rebroadcast_still_reports_finality_timeout() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        Some(Duration::from_millis(10)),
    )
    .await;

    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
    assert_eq!(tracked, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn definite_rejection_on_a_broadcast_lock_yields_the_local_proof() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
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
        let info = wm.info_mut(&wallet_id);
        let record = TransactionRecord::new(
            transaction.clone(),
            fixtures::BIP44,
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
            .unwrap()
            .transactions_mut()
            .insert(record.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

    let (proof, _path) = manager.resume_asset_lock(&out_point, None).await.unwrap();
    assert_matches!(proof, AssetLockProof::Instant(_));
    assert_eq!(
        wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::InstantSendLocked
    );
}

#[tokio::test]
async fn definite_rejection_on_a_built_lock_yields_the_local_proof() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let broadcaster = Arc::new(CountingRejectedBroadcaster::default());
    let persistence = Arc::new(RecordingPersister::default());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
        WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
        Arc::clone(&generation),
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
        let info = wm.info_mut(&wallet_id);
        let record = TransactionRecord::new(
            transaction.clone(),
            fixtures::BIP44,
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
            .unwrap()
            .transactions_mut()
            .insert(record.txid, record);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

    let (proof, _path) = manager.resume_asset_lock(&out_point, None).await.unwrap();
    assert_matches!(proof, AssetLockProof::Instant(_));
    assert_eq!(
        wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::InstantSendLocked
    );
    assert_eq!(broadcaster.sends(), 0);
    let persisted: Vec<AssetLockStatus> = persistence
        .stored_changesets()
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

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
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

    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityTimeout(_)
    );
    assert_eq!(error.held_asset_lock(), None);
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(status, Some(AssetLockStatus::RecoveredFromChain));
}

const TRANSPORT_COMES_UP_AFTER_POLLS: u32 = 3;

/// Broadcaster whose transport comes up partway through the resume, the
/// way the SPV client does while an app is launching.
struct StartingUpBroadcaster {
    comes_up_after: Option<u32>,
    polls: AtomicU32,
    ready: AtomicBool,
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
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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
        let info = wm.info_mut(&fixture.wallet_id);
        let funded_input = info
            .tracked_asset_locks
            .get(&fixture.out_point)
            .unwrap()
            .transaction
            .input
            .first()
            .unwrap()
            .previous_output;
        let spender = transaction_spending(funded_input);
        let spender_txid = spender.txid();
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(spender_txid, record_for(spender, confirmed_at(1_234)));
        (funded_input, spender_txid)
    };

    let started = tokio::time::Instant::now();
    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, None)
        .await
        .unwrap_err();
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
    let (wallet_manager, wallet_id, _balance, signer) = fixtures::funded_bip44().await;
    let transaction_slot = Arc::new(Mutex::new(None::<Transaction>));
    let mutation_slot = Arc::clone(&transaction_slot);
    let persistence = Arc::new(InterleavedPersistence::new(
        Arc::clone(&wallet_manager),
        wallet_id,
        1,
        move |wm, wallet_id| {
            let transaction = mutation_slot.lock().unwrap().clone().unwrap();
            let info = wm.info_mut(&wallet_id);
            insert_record(info, record_for(transaction, chain_locked_at(1_500)));
        },
    ));
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        crate::test_support::wallet_generation(&wallet_manager, &wallet_id),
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
        let info = wm.info_mut(&wallet_id);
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
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
    let (proof, _path) = manager.resume_asset_lock(&out_point, None).await.unwrap();
    let elapsed = started.elapsed();

    assert!(persistence.fired());
    match proof {
        AssetLockProof::Chain(chain) => {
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
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(InterleavedPersistence::new(
        Arc::clone(&wallet_manager),
        wallet_id,
        1,
        move |wm, wallet_id| {
            wm.remove_wallet(&wallet_id).unwrap();
        },
    ));
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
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
        let info = wm.info_mut(&wallet_id);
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
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
        .unwrap_err();
    let elapsed = started.elapsed();

    assert!(persistence.fired());
    assert_matches!(error, PlatformWalletError::WalletNotFound(_));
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
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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
    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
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
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityTimeout(_)
    );
    assert_eq!(error.held_asset_lock(), None);
}

async fn locally_final_resume_over_a_down_transport(
    status: AssetLockStatus,
) -> (
    AssetLockProof,
    Duration,
    Arc<StartingUpBroadcaster>,
    AssetLockStatus,
) {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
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
        let info = wm.info_mut(&wallet_id);
        let record = TransactionRecord::new(
            transaction.clone(),
            fixtures::BIP44,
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
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
        .info(&wallet_id)
        .tracked_asset_locks
        .get(&out_point)
        .unwrap()
        .status
        .clone();
    (proof, elapsed, broadcaster, tracked)
}

/// Broadcaster whose transport comes up carrying the finality the record
/// was missing, and whose sends never leave the device anyway.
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
        let info = wm.info_mut(&self.wallet_id);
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

async fn finality_landing_in_the_transport_wait_completes_the_resume(status: AssetLockStatus) {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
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
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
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
        wm.info_mut(&wallet_id).tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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
    assert_matches!(proof, AssetLockProof::Instant(_));
    assert_eq!(broadcaster.sends(), 1);
    assert_eq!(
        wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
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

    assert_matches!(proof, AssetLockProof::Instant(_));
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

    assert_matches!(proof, AssetLockProof::Instant(_));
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

/// A tracked row whose transaction was built by the build-only API: `coins` coins of 1 000 000
/// duffs under a recording broadcaster and persister, with the lock tracked at `status` the way a
/// row from before the pre-broadcast check is restored. key-wallet refuses to build an asset lock
/// over 100 inputs, so `padding` unsigned inputs appended after the build stand in for a row built
/// before that cap.
struct SmallCoinRow {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    manager: AssetLockManager<RecordingBroadcaster>,
    broadcaster: Arc<RecordingBroadcaster>,
    persistence: Arc<RecordingPersister>,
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
        let (wallet_manager, wallet_id, generation, signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &vec![1_000_000; coins],
            )
            .await;
        let broadcaster = Arc::new(RecordingBroadcaster::default());
        let persistence = Arc::new(RecordingPersister::default());
        let sdk = Arc::new(mock_testnet());
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster),
            WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
            Arc::clone(&generation),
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
            wm.info_mut(&wallet_id).tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    identity_recipient: None,
                    platform_address_recipients: None,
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
                    minimum_recipient_credits: None,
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

    async fn oversized(status: AssetLockStatus) -> Self {
        let row = Self::tracked(100, 98_000_000, 2, status).await;
        assert!(row.transaction.input.len() > 100);
        row
    }

    async fn file_record(&self, context: TransactionContext) {
        let record = record_for(self.transaction.clone(), context);
        let mut wm = self.wallet_manager.write().await;
        wm.info_mut(&self.wallet_id)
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
        wm.info(&self.wallet_id)
            .tracked_asset_locks
            .get(&self.out_point)
            .map(|lock| lock.status.clone())
    }

    fn sends(&self) -> usize {
        self.broadcaster.transactions.lock().unwrap().len()
    }

    fn persisted_removal(&self) -> bool {
        self.persistence
            .stored_changesets()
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

    assert_matches!(
            error,
            PlatformWalletError::AssetLockTooManyInputs {
                count,
                max: 100,
                resumed: true,
            } if count > 100);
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

    assert_matches!(error, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(row.sends(), 1);
    assert_eq!(row.status().await, Some(AssetLockStatus::Broadcast));
}

#[tokio::test]
async fn should_complete_an_oversized_row_from_a_local_proof() {
    let row = SmallCoinRow::oversized(AssetLockStatus::Built).await;
    row.file_record(TransactionContext::InstantSend(InstantLock::default()))
        .await;

    let (proof, _path) = row
        .manager
        .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
        .await
        .unwrap();

    assert_matches!(proof, AssetLockProof::Instant(_));
    assert_eq!(row.sends(), 0);
    assert_eq!(row.status().await, Some(AssetLockStatus::InstantSendLocked));
    assert!(!row.persisted_removal());
}
