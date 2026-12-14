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
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    SHIELDED_RECIPIENT_SIZE,
};
use crate::error::PlatformWalletError;
use crate::test_support::RecordingPersister;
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
        self.transactions
            .lock()
            .expect("recording broadcaster mutex")
            .push(transaction.clone());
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
        self.mutate.lock().expect("interleave mutex").is_none()
    }
}

impl PlatformWalletPersistence for InterleavedPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        let lookup = self
            .lookups
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if lookup == self.target_lookup {
            if let Some(mutate) = self.mutate.lock().expect("interleave mutex").take() {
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

/// A handle from a wallet that was removed and re-created from the same
/// seed resumes nothing: the row it would read is the replacement's, and
/// its dispatch claim would sit in a map the replacement's rejection
/// cleanup never consults. Two managers for one wallet id, each with its
/// own generation, not two clones of one manager.
#[tokio::test]
async fn should_refuse_to_resume_through_a_manager_of_a_replaced_generation() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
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

/// One pass, one error slot: a verdict is shown on arrival, the input-cap
/// refusal is held back behind it, a lock that could not be sent again
/// behind both, and the ordinary proof wait is not shown at all. The
/// class is read through the payment-class wrapper a resume adds.
#[test]
fn should_rank_catch_up_failures_for_a_host_with_one_error_slot() {
    use super::AssetLockCatchUpReport as Report;
    let out_point = OutPoint::new(Txid::from_byte_array([1u8; 32]), 0);
    let contested = || PlatformWalletError::AssetLockInputContested {
        out_point,
        input: OutPoint::new(Txid::from_byte_array([2u8; 32]), 1),
        spent_by: Txid::from_byte_array([3u8; 32]),
        height: None,
    };
    assert_eq!(Report::of_failure(&contested()), Report::AtOnce);
    assert_eq!(
        Report::of_failure(&PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: None,
            source: Box::new(contested()),
        }),
        Report::AtOnce
    );
    assert_eq!(
        Report::of_failure(&PlatformWalletError::AssetLockTooManyInputs {
            count: 101,
            max: 100,
            resumed: true,
        }),
        Report::AfterPass
    );
    assert_eq!(
        Report::of_failure(&PlatformWalletError::TransactionBroadcastUnconfirmed(
            "no peers".to_string()
        )),
        Report::AfterPassLast
    );
    assert_eq!(
        Report::of_failure(&PlatformWalletError::FinalityTimeout(out_point)),
        Report::NotReported
    );
    assert!(Report::AtOnce < Report::AfterPass && Report::AfterPass < Report::AfterPassLast);
}

#[tokio::test]
async fn built_resume_rebroadcasts_original_and_typed_failures_do_not_broadcast() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(RecordingPersister::default());
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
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
        .expect_err("no proof event should arrive");
    assert!(matches!(
        timed_out,
        PlatformWalletError::FinalityTimeout(actual) if actual == out_point
    ));
    {
        let broadcast = broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex");
        assert_eq!(broadcast.as_slice(), std::slice::from_ref(&transaction));
        assert_eq!(broadcast[0].txid(), out_point.txid);
    }

    // The real consume path leaves a terminal tombstone. That gives a
    // same-process retry a truthful typed error, while a foreign outpoint
    // remains distinguishable as never tracked.
    let consumed_changeset = manager
        .consume_asset_lock(&out_point)
        .await
        .expect("consume tracked lock");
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
        .expect_err("consumed lock must fail");
    assert!(matches!(
        consumed,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == out_point
    ));

    let foreign = OutPoint::new(Txid::all_zeros(), 7);
    let unknown = manager
        .resume_asset_lock(&foreign, Some(Duration::from_millis(10)))
        .await
        .expect_err("foreign outpoint must fail");
    assert!(matches!(
        unknown,
        PlatformWalletError::AssetLockNotTracked(actual) if actual == foreign
    ));
    assert_eq!(
        broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .len(),
        1,
        "terminal/foreign failures must not trigger another broadcast"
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
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    identity_recipient: None,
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
        .expect("wallet")
        .tracked_asset_locks
        .get(&out_point)
        .expect("lock stays tracked")
        .status
        .clone();
    (error, status, manager, signer)
}

/// An AMBIGUOUS re-broadcast must not end the resume. A lock sitting at
/// `Built` whose transaction was in fact already broadcast (app killed
/// between the send and the status advance) draws `MaybeSent` on every
/// retry, so failing on it pinned the lock at `Built` forever and the
/// top-up could never complete. It must advance to `Broadcast` and go on
/// to wait for the proof — here, until the 10ms test timeout.
#[tokio::test]
async fn built_resume_survives_an_ambiguous_rebroadcast_and_advances() {
    let (error, status, ..) = resume_built_lock_with(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "resume must reach the proof wait, not fail on the broadcast: {error:?}"
    );
    assert_eq!(
        status,
        AssetLockStatus::Broadcast,
        "an ambiguous re-broadcast must still advance the lock, or every \
             later pass repeats the same broadcast and the same failure"
    );
}

/// A DEFINITE rejection also fails the resume, but as an UNKNOWN
/// outcome — never as the definite-rejection contract.
///
/// `Rejected` is scoped to the attempt that produced it: the production
/// `SpvBroadcaster` reaches it only from an unstarted client and the
/// zero-connected-peers check, so it means "this send never left the
/// device". A row sits at `Built` after a SUCCESSFUL broadcast too (the
/// app killed between the send and the status advance), so an earlier
/// send may be in a mempool or already mined. `TransactionBroadcast` —
/// the FFI's code 26 — would tell the host that Core rejected the
/// transaction, that its inputs' reservation was released and that a
/// rebuild is safe; the resume releases nothing and keeps the row, so a
/// host honouring that would build a SECOND asset lock beside a
/// possibly-live one. Only the initial build path, which does untrack
/// and release, may emit 26.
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
    assert_eq!(
        status,
        AssetLockStatus::Built,
        "a send that never dispatched must leave the row resumable at \
             Built, with its inputs still reserved"
    );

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
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "the rejected resume must keep the funding reservation, leaving a \
             same-wallet rebuild zero available funds, got {rebuild:?}"
    );
}

/// A lazily-created `IdentityTopUp` funding account must survive a
/// restart. Its persisted registration round (account xpub + pool
/// snapshot) is the ONLY record the load path can rebuild the account
/// from — the `account_registrations` / `account_address_pools`
/// changeset fields are not replayed by `apply_changeset` — so
/// without it, `resume_asset_lock` on a relaunched wallet fails at
/// `rederive_credit_output_path` ("Funding account IdentityTopUp not
/// found for re-derivation") and the already-broadcast top-up is
/// stranded.
#[tokio::test]
async fn topup_credit_output_path_rederives_after_restart() {
    const TOPUP_INDEX: u32 = 7;

    // --- Session 1: build a top-up asset lock. This lazily creates
    // the IdentityTopUp{7} account and must persist its registration.
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(RecordingPersister::default());
    // The mock SDK network must match the testnet wallet fixture:
    // `rederive_credit_output_path` decodes the credit-output address
    // against `sdk.network`.
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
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
        .expect("build top-up asset lock");

    let topup_account_type = AccountType::IdentityTopUp {
        registration_index: ChildIndex::new_const(TOPUP_INDEX),
    };
    let registrations: Vec<crate::changeset::AccountRegistrationEntry> = {
        let stored = persistence.stored_changesets();
        assert!(
            stored.iter().any(|cs| cs
                .account_address_pools
                .iter()
                .any(|p| p.account_type == topup_account_type && !p.addresses.is_empty())),
            "the lazily-created top-up account must persist a non-empty \
                 initial address-pool snapshot"
        );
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
        .expect("Account::from_xpub");
        accounts.insert(account).expect("insert restored account");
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
        identity_recipient: None,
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
    let restored_id = wm
        .insert_wallet(restored_wallet, restored_info)
        .expect("insert restored wallet");
    assert_eq!(
        restored_id, wallet_id,
        "external-signable restore must keep the persisted wallet id"
    );

    let restored_manager = AssetLockManager::new(
        sdk,
        Arc::new(RwLock::new(wm)),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, persistence as Arc<dyn PlatformWalletPersistence>),
        generation,
    );
    // Re-derive under a held read guard while a writer is queued behind
    // it — the shape `resume_asset_lock` step 4 runs in. tokio's
    // `RwLock` is fair, so a second `read()` inside the guard would park
    // behind that writer forever; the re-derivation must therefore
    // never take the lock itself.
    let queued_writer = {
        use std::future::Future;

        let wallet_manager = Arc::clone(&restored_manager.wallet_manager);
        let guard = restored_manager.wallet_manager.read().await;
        let mut writer = Box::pin(async move {
            let _w = wallet_manager.write().await;
        });
        // Queue the writer deterministically: poll it once by hand. The
        // read guard above is live, so the poll must return `Pending`
        // with the writer parked in the lock's queue — no scheduler
        // timing (`yield_now`) involved.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            writer.as_mut().poll(&mut cx).is_pending(),
            "the writer must queue behind the held read guard"
        );
        let info = guard
            .get_wallet_info(&wallet_id)
            .expect("restored wallet info");
        let rederived = restored_manager
            .rederive_credit_output_path(info, &lock)
            .expect(
                "credit-output path must re-derive from the persisted \
                     IdentityTopUp account after a restart",
            );
        assert_eq!(
            rederived, path,
            "re-derived credit-output path must match the build-time path"
        );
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
            let mut wm = restored_manager.wallet_manager.write().await;
            let tracked = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .tracked_asset_locks
                .get_mut(&out_point)
                .expect("tracked lock");
            tracked.status = AssetLockStatus::ChainLocked;
            tracked.proof = Some(chain_proof);
        }

        let contend = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let writer = {
            let wallet_manager = Arc::clone(&restored_manager.wallet_manager);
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
        assert_eq!(
            resumed_path, path,
            "the resumed credit-output path must match the build-time path"
        );

        contend.store(false, std::sync::atomic::Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), writer)
            .await
            .expect("the contending writer must finish")
            .expect("writer task");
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
            Arc::new(RecordingPersister::default())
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
        let (wallet_manager, wallet_id, generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let broadcaster = Arc::new(broadcaster);
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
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
            .expect("build asset lock");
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
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered");
        info.tracked_asset_locks.insert(
            self.out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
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
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered");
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
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered");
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
            .expect("wallet must remain registered")
            .update_last_processed_height(height);
    }

    /// Prime the screen's session memory directly, the way the load
    /// seeder or a prior resume would.
    async fn remember_conflict(&self, spender: Txid, height: u32) {
        let wm = self.manager.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id)
            .expect("wallet must remain registered");
        info.observed_input_conflicts
            .lock()
            .expect("test cache")
            .insert(
                self.funded_input(),
                crate::wallet::platform_wallet::ObservedInputConflict { spender, height },
            );
    }

    /// Remove `txid`'s record from the wallet's BIP44 account, the way
    /// `apply_chain_lock`'s promotion-eviction does under the default
    /// `keep-finalized-transactions = OFF` build.
    async fn evict_record(&self, txid: Txid) {
        let mut wm = self.manager.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered");
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .remove(&txid);
    }

    fn broadcast_count(&self) -> usize {
        self.broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .len()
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

/// The base case: a confirmed sibling spending the lock's input makes
/// the resume end in the contested variant — the screen's one verdict,
/// which carries no licence to discard the tracked lock. It arrives
/// after the resume has run its course, not instead of it.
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
    assert_eq!(
        fixture.broadcast_count(),
        1,
        "the screen must not refuse the defensive re-broadcast — the \
             sighting may be restored evidence nothing can retract"
    );
}

/// Regression: a conflict sighting must never cost the lock a proof
/// that has already arrived.
///
/// The screen reads history the load path rebuilt from persisted rows,
/// and such a record is never checked against the active chain — a
/// wallet offline while the spender's block was reorganized out
/// restores the sighting all the same, and no later event demotes a
/// transaction that is absent from both the replacement chain and every
/// mempool. Refusing to broadcast or wait on that evidence returned the
/// contested verdict on every resume and every launch for a lock whose
/// own funding transaction was sitting in history chain-locked, ready
/// to settle. The resume must run and take the proof — which it now
/// does before the transport is consulted at all, since the record is
/// already final; the sighting must not stand in the way of that either.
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

/// Regression: a `Built` row whose re-broadcast is refused before it
/// dispatches must still take a proof that has already arrived.
///
/// This is the launch catch-up shape: `catchUpStuckAssetLocks` resumes
/// a restored row before SPV connects, where every send draws the
/// DEFINITE `Rejected` (unstarted client / zero peers), while history
/// carries both a restored spender of the lock's input and the lock's
/// own chain-locked funding record. Returning the rejection there
/// skipped the record entirely — an already-final lock failed on every
/// launch until connectivity returned, and it failed as the FFI's code
/// 26, whose released-reservation contract this path does not honour.
/// The record is now read before a send is even considered, so this
/// fixture's rejecting broadcaster is never reached; what the test still
/// pins is that the standing sighting does not cost the lock the proof
/// its own record already holds.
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
        AssetLockStatus::ChainLocked,
        "the resume must advance the row exactly as a waited-for proof would"
    );
    // Completing from a local proof releases nothing either: the lock is
    // settled and its inputs stay spent by it, so a rebuild must still
    // find no candidates.
    let rebuild = fixture.rebuild().await;
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "a settled lock must keep its funding reservation, got {rebuild:?}"
    );
}

/// The same shape without a proof, over a broadcaster whose transport is
/// ready: the rejection must not pre-empt the bounded wait the sighting
/// exists to bound, and its expiry must be reported as the provisional
/// contested verdict — never as the definite-rejection code 26, which
/// promises a released reservation this path does not release.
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
    assert_eq!(
        fixture.broadcast_count(),
        1,
        "the re-broadcast is still attempted — the sighting bounds the resume, it \
             never refuses it"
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
        AssetLockStatus::Built,
        "a send rejected before dispatch must leave the row at Built"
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
        AssetLockStatus::Broadcast,
        "the second resume must start from the defensive Broadcast arm"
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
    assert_eq!(
        fixture.broadcast_count(),
        2,
        "each resume still attempts its own re-broadcast before reporting the conflict"
    );
    assert!(
        second_elapsed >= Duration::from_millis(10),
        "a ready transport with a standing conflict must still enter the bounded proof wait"
    );

    // The retained status is only half the invariant. A row that is
    // resumable while its inputs are re-spendable is exactly the state
    // the release gate exists to prevent, and only a rebuild attempt can
    // prove the reservation is still held: the fixture's whole balance
    // rides on the one UTXO this lock spends, so a released reservation
    // would let this build succeed and put a second asset lock on the
    // wire beside the first.
    let rebuild = fixture.rebuild().await;
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "the funding reservation must still be held after a rejected re-broadcast, \
             leaving a rebuild with zero spendable candidates, got {rebuild:?}"
    );
}

/// Regression: finality that lands BETWEEN the verdict's proof probe and
/// the snapshot the verdict is built from must still outrank the
/// standing sighting.
///
/// This is the narrowest interleaving the decision has to survive, and
/// the whole resume is driven through the public entry point to reach
/// it. The funding record is filed from inside the probe's own persister
/// lookup — after that probe has already read the in-memory map and
/// missed, before anything else is read. Finality arriving that way
/// never touches the tracked row (`LockNotifyHandler` wakes waiters
/// without advancing a status), so the row still says `Broadcast` with
/// no proof and the sibling is still sitting in history: reading the
/// record and the row in two separate snapshots reported a locally final
/// lock as contested.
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
                        .expect("built transaction slot")
                        .clone()
                        .expect("fixture files the transaction before resuming");
                    let info = wm
                        .get_wallet_info_mut(&wallet_id)
                        .expect("wallet must remain registered");
                    insert_record(info, record_for(transaction, chain_locked_at(1_500)));
                },
            ));
            *funding_tx.lock().expect("slot") = Some(built);
            *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let funding_tx = funding_tx.lock().expect("slot").take().expect("slot set");
    let interleave = interleave.lock().expect("slot").take().expect("slot set");
    *funding_tx.lock().expect("built transaction slot") = Some(fixture.transaction.clone());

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
    assert!(
        interleave.fired(),
        "the test proves nothing unless the finality actually landed inside the \
             verdict's probe"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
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
        AssetLockStatus::Broadcast,
        "suppressing the verdict must leave the row exactly where it was"
    );
}

/// Regression: a ChainLock that lands in that same gap must outrank the
/// sighting even though the promotion it performs takes the funding
/// record away.
///
/// Promotion is EVICTION under the default
/// `keep-finalized-transactions = OFF` build: `apply_chain_lock` drops
/// the record it has just promoted and keeps only its txid in the
/// account's finalized set. A snapshot that asks the record alone
/// therefore questions the one place finality no longer lives, and
/// condemns a locally final lock on the strength of a sibling the same
/// chainlock never buried. The chainlock here is applied for real —
/// the funding transaction is filed in a block below the lock height and
/// promoted by the wallet's own pass — so the eviction is the wallet's,
/// not the test's. The sibling sits in a HIGHER block on purpose: the
/// same pass must leave it standing, or there would be no conflict left
/// to suppress and the test would pass on any code.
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
                        .expect("built transaction slot")
                        .clone()
                        .expect("fixture files the transaction before resuming");
                    let info = wm
                        .get_wallet_info_mut(&wallet_id)
                        .expect("wallet must remain registered");
                    insert_record(info, record_for(transaction, confirmed_at(1_200)));
                    info.apply_chain_lock(ChainLock {
                        block_height: 1_220,
                        block_hash: BlockHash::all_zeros(),
                        signature: BLSSignature::from([0u8; 96]),
                    });
                },
            ));
            *funding_tx.lock().expect("slot") = Some(built);
            *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let funding_tx = funding_tx.lock().expect("slot").take().expect("slot set");
    let interleave = interleave.lock().expect("slot").take().expect("slot set");
    *funding_tx.lock().expect("built transaction slot") = Some(fixture.transaction.clone());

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
    assert!(
        interleave.fired(),
        "the test proves nothing unless the chainlock actually landed inside the \
             verdict's probe"
    );
    {
        let wm = fixture.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet must remain registered");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0");
        #[cfg(not(feature = "keep-finalized-transactions"))]
        assert!(
            !account.transactions().contains_key(&fixture.out_point.txid),
            "the interleaving under test is promotion-EVICTION: a record still \
                 sitting in the map would leave the resident-record check able to \
                 answer, and the eviction path untested"
        );
        assert!(
            account.transaction_is_finalized(&fixture.out_point.txid),
            "the finalized-txid set is where the promotion leaves the finality, \
                 and the only trace of it the verdict can still read"
        );
        assert!(
            info.core_wallet
                .transaction_history()
                .iter()
                .any(|record| record.txid != fixture.out_point.txid && record.is_confirmed()),
            "the sibling must survive the same chainlock, or there is no \
                 contested verdict left for the finality to suppress"
        );
    }
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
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
        AssetLockStatus::Broadcast,
        "suppressing the verdict must leave the row exactly where it was"
    );
}

/// The same precedence against a concurrent resume rather than against
/// the record: two overlapping resumes run under different budgets, and
/// the longer one attaches the proof and advances the row while the
/// shorter one is expiring. Driven end to end, with the settling landing
/// in the same probe-to-snapshot gap.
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
                        .expect("wallet must remain registered");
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
            *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let interleave = interleave.lock().expect("slot").take().expect("slot set");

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
    assert!(
        interleave.fired(),
        "the concurrent resume must actually have settled the row mid-verdict"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "a row another resume already settled must not be re-condemned by the \
             screen, got {error:?}"
    );
}

/// Regression: a caller that named its own deadline keeps
/// `FinalityTimeout` on the rejected-`Built` path too.
///
/// The re-typings on that path exist to stop an UNBOUNDED wait hanging
/// on a signal that cannot arrive; a caller that supplied a bound never
/// had that problem. The shielded seed pool reads `FinalityTimeout` as a
/// pacing signal and resumes the lock later, so handing it a
/// do-not-retry error instead — and one quoting the 180-second policy
/// cap rather than the bound it asked for — silently drops the lock out
/// of that flow. The conflict retracts mid-verdict so the contested
/// verdict is out of the way and the undispatched translation is the
/// only thing left that could win.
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
                        .expect("spender slot")
                        .clone()
                        .expect("fixture files the spender before resuming");
                    let info = wm
                        .get_wallet_info_mut(&wallet_id)
                        .expect("wallet must remain registered");
                    // A reorg drops the block; the record survives,
                    // demoted, which retracts the remembered sighting.
                    insert_record(info, record_for(transaction, TransactionContext::Mempool));
                },
            ));
            *spender.lock().expect("slot") = Some(demoted);
            *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
            stub as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    let spender_slot = spender.lock().expect("slot").take().expect("slot set");
    let interleave = interleave.lock().expect("slot").take().expect("slot set");

    fixture.track(AssetLockStatus::Built, None).await;
    let spender = transaction_spending(fixture.funded_input());
    *spender_slot.lock().expect("spender slot") = Some(spender.clone());
    fixture
        .file_record(record_for(spender, confirmed_at(1_234)))
        .await;

    let error = fixture
        .manager
        .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof exists, so the caller's bounded wait must expire");
    assert!(
        interleave.fired(),
        "the conflict must actually have retracted mid-verdict, or the contested \
             verdict would be doing the work this test is about"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "a caller-selected timeout must expire as FinalityTimeout, not be retyped \
             into the unknown-outcome contract that quotes the policy cap it never \
             asked for, got {error:?}"
    );
}

/// The same on the memory path: a remembered sighting whose record has
/// left history under a covering boundary still reports the
/// provisional verdict, never the discard-licensing terminal one. The
/// eviction attests a height-based promotion, not that the spender's
/// block is on the finalized branch.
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
    assert!(
        matches!(error, PlatformWalletError::AssetLockInputContested { .. }),
        "a remembered sighting must not upgrade on the boundary, got {error:?}"
    );
}

/// The memory must never condemn a lock with its own txid: two tracked
/// locks sharing an input cross-remember each other, and after the
/// winner's record is promotion-evicted a resume of the WINNER must
/// not read the memory as evidence against it — a lock's own spend is
/// not a conflict with itself.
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

/// The load-time seeder primes the memory before any resume runs, so
/// a chainlock dispatcher that promotion-evicts the restored spender
/// before the first catch-up still leaves the screen with evidence —
/// reported, like every other sighting, as the provisional verdict.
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
        let wm = fixture.manager.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&fixture.wallet_id)
            .expect("wallet must remain registered");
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
            assert_eq!(spent_by, spender_txid, "the seeded spender, provisionally");
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

/// Promotion is eviction: once a chainlock buries the spender's block,
/// `apply_chain_lock` removes its record from history. The screen's
/// session memory must carry the conflict across that disappearance
/// instead of letting the resume fall back into the proof wait — and it
/// must carry it as the SAME provisional verdict, because a
/// height-based promotion is not proof that the spender's block is on
/// the finalized branch.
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
    assert!(
        matches!(first, PlatformWalletError::AssetLockInputContested { .. }),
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
            assert_eq!(spent_by, spender_txid, "the remembered spender, unchanged");
        }
        other => panic!("expected AssetLockInputContested, got {other:?}"),
    }
}

/// KNOWN LIMITATION, pinned on purpose: an `InBlock` spender record
/// survives a later unconfirmed re-observation, so it keeps contesting
/// the lock.
///
/// Both sightings here go through the wallet's real transaction
/// checker, the only path the live app ever drives: the spender is
/// observed in a block, the wallet tip advances past that height, and
/// the same transaction is then observed again with a plain mempool
/// context. The checker accepts a context change only in the
/// strengthening direction and returns early for a transaction it
/// already holds whenever the incoming context is unconfirmed, so the
/// record stays `InBlock` and the screen goes on reading it as a live
/// conflict. (This models the observations a reorg would produce, not
/// a full reorg: no block is removed and no replacement chain is
/// processed here.)
///
/// The repair does not belong at this seam. A record demoted on its
/// own desyncs from the received UTXOs' confirmed flags and from the
/// balances derived from them, so record, UTXO and balance have to
/// move together at the key-wallet boundary that owns all three. Until
/// they do, a stale sighting does not free the lock; the resume's own
/// proof-wait backstop bounds it instead.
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
    assert!(matches!(
        first,
        PlatformWalletError::AssetLockInputContested { .. }
    ));

    // The tip advances past the spender's block and the spender is
    // observed again with only a mempool context — the observation
    // sequence a reorg would produce.
    fixture.advance_tip(1_240).await;
    fixture.observe(&spender, TransactionContext::Mempool).await;

    let still_confirmed = {
        let wm = fixture.wallet_manager.read().await;
        wm.get_wallet_info(&fixture.wallet_id)
            .expect("wallet must remain registered")
            .core_wallet
            .transaction_history()
            .into_iter()
            .find(|record| record.txid == spender_txid)
            .map(|record| (record.is_confirmed(), record.height()))
    };
    assert_eq!(
        still_confirmed,
        Some((true, Some(1_234))),
        "the unconfirmed re-observation does not reach the record: it is still \
             filed in the block the chain dropped"
    );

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
            assert_eq!(
                height,
                Some(1_234),
                "the verdict still quotes the reorged-away block"
            );
        }
        other => panic!("expected the standing AssetLockInputContested, got {other:?}"),
    }
}

/// A sibling that confirms only AFTER the pre-broadcast screen ran
/// must still end the resume.
///
/// The screen runs once, before the broadcast, and a mempool sibling
/// is not a verdict there — either transaction can still win — so the
/// wait starts with no conflict recorded and, from a caller that
/// declined to name a bound, no deadline of the caller's own. Nothing
/// inside the wait can notice the sibling turning confirmed: a lock
/// notification only sends it back to re-read the tracked funding
/// transaction, which is exactly what can no longer confirm. The
/// backstop every resumed lock runs under is the only thing that ends
/// it, and the verdict is then re-read from live history — provisional,
/// because a merely-in-block spender proves nothing about finality.
///
/// Time is virtual: the backstop is 180s, so a real-clock version of
/// this test would be unrunnable, and the unbounded wait it pins would
/// hang the suite rather than fail it. The outer bound makes the hang
/// an assertion failure instead.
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
                let info = wm
                    .get_wallet_info_mut(&wallet_id)
                    .expect("wallet must remain registered");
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
    confirming.await.expect("confirming task");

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

/// The backstop stands on its own: with no sibling anywhere and an
/// accepted re-broadcast, a caller that declined to name a bound still
/// gets an answer instead of a parked thread. Acceptance says the
/// transaction reached the network, never that it can still confirm,
/// and the row is left at `Broadcast` so a proof arriving afterwards is
/// returned by the very next resume.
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

    assert!(
        matches!(
            outcome
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ),
        "expected the unknown-outcome contract, got {outcome:?}"
    );
    // The row survives in the tracked list; an unknown outcome names no
    // lock.
    let error = outcome.as_ref().expect_err("unknown outcome");
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable());
    let status = {
        let wm = fixture.wallet_manager.read().await;
        wm.get_wallet_info(&fixture.wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("the row must survive the expiry")
            .status
            .clone()
    };
    assert_eq!(
        status,
        AssetLockStatus::Broadcast,
        "the dispatched send advanced the row, and the expiry must leave it there"
    );
}

/// The memory outlives the record with no applied chainlock in sight:
/// the conflict is still reported, still provisionally. The boundary
/// is not consulted at all — with or without one, the screen has the
/// same evidence and gives the same answer.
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
    assert!(
        matches!(second, PlatformWalletError::AssetLockInputContested { .. }),
        "no boundary, no terminal claim, got {second:?}"
    );
}

/// The applied chainlock watermark is NOT an ancestry proof, so a live
/// in-block record sitting at or below it earns no promotion. The
/// watermark is height-based, and the SPV chainlock manager counts a
/// missing header as a passing block-hash check, so a chainlock landing
/// on a replacement branch ahead of its headers can move it past a
/// record that sits on the losing branch. The verdict stays contested.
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

/// The strongest evidence the wallet can hold — a spender whose own
/// record carries a chain-locked context — still buys no upgrade. That
/// context is set by the same height-based promotion, so it attests a
/// chainlock at the record's height, not that the record's block is on
/// the branch the chainlock covers. The terminal variant has no
/// emitter; the resume reports the provisional one here too.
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
    assert_eq!(
        fixture.broadcast_count(),
        1,
        "not even a chain-locked-looking spender may refuse the resume"
    );
}

/// An unconfirmed sibling spending the same outpoint is a competing
/// candidate, not a verdict — either transaction can still win, and
/// condemning the tracked lock on a mempool record would discard a
/// perfectly live funding attempt. The resume must take its normal
/// course (re-broadcast, then wait) instead.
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
    assert_eq!(
        fixture.broadcast_count(),
        1,
        "the resume must still reach its defensive re-broadcast"
    );
}

/// The asset-lock transaction is itself filed in wallet history once
/// it is seen on chain, and it necessarily spends every outpoint it
/// spends. Matching on the outpoints alone would therefore make every
/// confirmed lock report itself as its own double spend; the txid
/// guard is what prevents that.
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

/// Settled locks are decided by evidence the screen has no standing to
/// overturn: a `Consumed` tombstone records a completed Platform spend,
/// and a proof-carrying lock holds finality the network already granted.
/// Both must return exactly what they returned before the screen
/// existed, even with a confirmed conflicting record sitting in history
/// — and neither may broadcast.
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
    assert!(
        matches!(
            consumed,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
        ),
        "expected AssetLockAlreadyConsumed, got {consumed:?}"
    );
    assert_eq!(
        fixture.broadcast_count(),
        0,
        "settled locks never re-enter the broadcast path"
    );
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
            .expect("wallet")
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
            .expect("wallet")
            .tracked_asset_locks
            .get(&self.out_point)
            .and_then(|lock| lock.proof.clone())
    }

    /// Whether a readiness-deferred retry is currently registered for
    /// the lock.
    fn retry_deferred(&self) -> bool {
        self.manager
            .deferred_resumes
            .lock()
            .expect("deferred set mutex")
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
        .expect("mock sdk");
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
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let manager = AssetLockManager::new(
        Arc::new(sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(wallet_id, Arc::new(RecordingPersister::default())),
        Arc::clone(&generation),
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(1_000_000, 0, funding_type, 4, &signer)
        .await
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    identity_recipient: None,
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
        let info = wm
            .get_wallet_info_mut(&fixture.wallet_id)
            .expect("wallet must remain registered");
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
    let sent = broadcaster
        .transactions
        .lock()
        .expect("recording broadcaster mutex")
        .clone();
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
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ),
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
    assert!(
        matches!(caught_up.result, Ok(None)),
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

/// A platform-address funding's row does not record its recipients, and
/// its flow credits P2PKH addresses only. When resuming it would
/// broadcast its Core transaction, the catch-up asks the network's
/// version afresh: on a network proven at 15, where Platform credits a
/// P2PKH address, the lock is sent as before; at 16, where it no longer
/// does, the lock is left exactly as it is.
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

/// A shielded funding's row does not record its surplus output, which
/// its flow lets be of any type, so a catch-up that would broadcast its
/// Core transaction would need the network to have and credit every
/// address type, which no protocol version does: before 16 the
/// post-quantum types do not exist, from 16 the ECDSA types are
/// refused. So catch-up leaves it, at 15 and at 16, for an explicit
/// resume that names its surplus.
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

/// A lock whose transaction the wallet's record already proves final
/// needs no broadcast: the resume completes from that proof and locks
/// nothing new. The catch-up completes it as before, on a network proven
/// at 16 too, with nothing sent.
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
            assert!(
                matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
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

/// When the network's version cannot be read (its only node refuses the
/// connection), a catch-up that would broadcast leaves the row exactly as
/// it is and sends nothing; the next catch-up asks again.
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

/// A platform-address funding's lock whose resume sends no Core
/// transaction is resumed by the catch-up as before: a consumed one is
/// reported consumed, with nothing sent.
#[tokio::test]
async fn should_resume_an_address_crediting_lock_on_catch_up_once_it_needs_no_send() {
    let caught_up = catch_up_lock_with(
        cold_mock_sdk_on_network_at(16),
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockStatus::Consumed,
        false,
    )
    .await;

    let error = caught_up.result.expect_err("the resume ran");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockAlreadyConsumed(_)
        ),
        "{error:?}"
    );
    assert!(caught_up.sent.is_empty());
    assert_eq!(caught_up.status, Some(AssetLockStatus::Consumed));
}

/// A lock funding an identity credits no platform address, so no
/// protocol version can refuse its payment for one, and the catch-up of
/// a `Built` one sends it as before, with no round trip: here through an
/// SDK whose every query fails in transport. The row moves to
/// `Broadcast`, and the call ends at the proof wait's bound.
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

/// A transport that misses the bounded wait must not strand the lock
/// for the session. The in-tree hosts start the catch-up only while
/// loading a wallet, so a resume that spent its one send into a dead
/// transport and reported the unknown outcome used to leave the row
/// exactly as it was — the original failure, back again, whenever SPV
/// startup took longer than the ceiling. The resume keeps its bounded
/// wait (the host thread cannot afford more) and hands the lock to a
/// retry off that thread, which sends once the transport is up.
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
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ),
        "the caller still gets the attempt's own verdict: {error:?}"
    );
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1, "the bounded attempt spends its one send");
    assert!(
        !attempts[0].1,
        "and that send went into the transport as it was"
    );
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    assert!(
        fixture.retry_deferred(),
        "a row that still needs a send after a missed wait has a retry deferred"
    );

    // Let the paused clock run the deferred retry: the transport comes
    // up a few seconds in, and the retry sends into it.
    tokio::time::sleep(Duration::from_secs(60)).await;

    let attempts = broadcaster.attempts();
    assert_eq!(
        attempts.len(),
        2,
        "the deferred retry makes exactly one further send"
    );
    assert!(
        attempts[1].1,
        "and holds it until the transport is actually up"
    );
    assert_eq!(
        attempts[1].0, attempts[0].0,
        "the retry re-sends the ORIGINAL transaction, never a rebuild"
    );
    assert_eq!(
        fixture.status().await,
        Some(AssetLockStatus::Broadcast),
        "a send that dispatched advances the row"
    );
    assert_eq!(
        broadcaster.readiness_budgets(),
        vec![
            BROADCAST_TRANSPORT_READY_WAIT,
            DEFERRED_RESUME_TRANSPORT_WAIT,
            BROADCAST_TRANSPORT_READY_WAIT,
        ],
        "the host's wait keeps its ceiling; only the off-thread retry \
             waits under the longer one, and its own resume then finds the \
             transport ready at once"
    );

    // The retry's proof wait runs out the caller's budget and the task
    // ends, releasing the outpoint for a later deferral.
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert!(
        !fixture.retry_deferred(),
        "a finished retry no longer holds the outpoint"
    );
    assert_eq!(
        broadcaster.attempts().len(),
        2,
        "and nothing sends again on its own"
    );
}

/// The deferred retry acts only on a row that is exactly as the
/// deferring resume left it. A host that resumed the same lock again
/// meanwhile — with a transport that had come up by then — made the
/// send itself and advanced the row, and the retry must not add a
/// send of its own on top of that.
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
    assert!(
        attempts[1].1,
        "the second resume's send waited for the transport"
    );

    tokio::time::sleep(Duration::from_secs(400)).await;
    assert_eq!(
        broadcaster.attempts().len(),
        2,
        "the deferred retry saw a row that had moved on and sent nothing"
    );
    assert!(!fixture.retry_deferred());
}

/// The deferred retry resumes only the lock its first resume authorized.
/// If that row is replaced meanwhile by one for another recipient at the
/// same outpoint, still `Built` (cleanup removed it, and a build for
/// another identity recreated it), the retry sends nothing.
#[tokio::test(start_paused = true)]
async fn should_stand_down_a_deferred_retry_when_the_row_was_replaced_meanwhile() {
    // The replacement records another identity recipient, or another
    // shielded one.
    for replace_shielded in [false, true] {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_THE_CEILING,
        ));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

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
            if replace_shielded {
                lock.shielded_recipient = Some([0x0c; SHIELDED_RECIPIENT_SIZE]);
            } else {
                lock.identity_recipient = Some(dpp::prelude::Identifier::from([0x0b; 32]));
            }
            assert_eq!(lock.status, AssetLockStatus::Built);
        }

        tokio::time::sleep(Duration::from_secs(400)).await;
        assert_eq!(
            broadcaster.attempts().len(),
            1,
            "replace_shielded={replace_shielded}: the retry saw another lock at the \
                 outpoint and sent nothing"
        );
        assert!(!fixture.retry_deferred());
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    }
}

/// A lock consumed while its resume is suspended stays consumed.
///
/// The resume snapshots the row at `Built`, then waits for the
/// transport; an explicit funding flow can consume the same lock in
/// that interval. The stale resume's `Built` → `Broadcast` advance
/// must not overwrite the tombstone — a `Consumed` row that reads
/// `Broadcast` again is a spent lock the wallet would offer for reuse
/// until the next restart — and the resume must report the lock as
/// consumed rather than hand out a proof for it.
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
            .expect("consume")
    };
    let (outcome, _) = tokio::join!(resume, consume_meanwhile);

    let error = outcome.expect_err("a consumed lock yields no proof");
    assert!(
        matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
        ),
        "expected AssetLockAlreadyConsumed, got {error:?}"
    );
    assert_eq!(
        fixture.status().await,
        Some(AssetLockStatus::Consumed),
        "the tombstone survives the stale resume's status advance"
    );
    assert!(
        fixture.proof().await.is_none(),
        "and no proof is re-attached to a consumed lock"
    );
    assert!(
        fixture
            .manager
            .resume_dispatch_claims
            .lock()
            .expect("claims mutex")
            .is_empty(),
        "consumption releases the resume's dispatch claim — there is no \
             cleanup left for it to exclude"
    );
    assert!(
        !fixture.retry_deferred(),
        "a consumed lock is not a lock that needs a send"
    );
}

/// `Consumed` absorbs every later transition, whatever proof it comes
/// with: the proof-attaching advance a resume makes after its wait is
/// the other place a stale resume could resurrect a spent lock.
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
        .expect("consume");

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
    assert!(matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
    ));
    assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
    assert!(fixture.proof().await.is_none());
}

/// A conditional advance whose premise no longer holds leaves the row
/// alone: a resume recording "this send dispatched" must not regress a
/// row a concurrent resume already carried to a proof-bearing status.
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
        .expect("a stale premise is not an error");
    assert!(
        advanced.is_none(),
        "nothing to persist for a skipped advance"
    );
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
        .expect("a premise that holds applies");
    assert!(advanced.is_some());
}

/// Regression: an ambiguous re-broadcast on the UNBOUNDED resume path
/// must not hang.
///
/// `MaybeSent` is the broadcaster's verdict for a genuinely rejected
/// transaction as much as for an accepted one — `DapiBroadcaster`
/// classifies every failure that way, and the SPV broadcaster reaches
/// `Rejected` only on `NotConnected`. So advancing to `Broadcast` and
/// then waiting with `wait_for_proof(None)` — which is what the three
/// `resume_asset_lock(.., None)` production call sites do — would turn a
/// broadcast failure into a wait that never ends, because no proof can
/// arrive for a tx that was never accepted.
///
/// `start_paused` auto-advances the substituted bound, so this asserts
/// termination *and* that the caller gets the typed error back.
#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_an_ambiguous_rebroadcast_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        None,
    )
    .await;

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ),
        "an unbounded resume whose re-broadcast was ambiguous must end as a \
             broadcast-unconfirmed failure rather than hang, got {error:?}"
    );
    assert_eq!(
        status,
        Some(AssetLockStatus::Broadcast),
        "the advance itself is still correct — the row stays resumable so a \
             later pass can pick up a proof that does eventually arrive"
    );
}

/// The bounded callers must be untouched by the fix above. The shielded
/// seed pool passes its own timeout and treats `FinalityTimeout` as a
/// pacing signal (pause, resume the lock later), so re-typing the error
/// for every caller would have broken a working flow to fix a different
/// one.
#[tokio::test]
async fn bounded_resume_of_an_ambiguous_rebroadcast_still_reports_finality_timeout() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Built,
        Some(Duration::from_millis(10)),
    )
    .await;

    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

/// A rejected defensive re-broadcast must not be reported as a rejection
/// of the ORIGINAL transaction — and the row SURVIVES it.
///
/// With the production `SpvBroadcaster`, `Rejected` means an unstarted
/// client or zero connected peers: a fact about the re-broadcast attempt,
/// not proof that every attempt represented by the `Broadcast` row failed.
/// Two things followed from reading it as a verdict on the row.
///
/// The first revision untracked the row here. `catchUpStuckAssetLocks`
/// resumes every `statusRaw < 2` row on each wallet load with no
/// SPV-connected gate, so that untrack deleted tracking for
/// possibly-mined asset locks on ordinary offline relaunches, with no
/// path back (reconstruction re-inserts only on a fresh detection event).
///
/// The second was the error type. `TransactionBroadcast` is the FFI's
/// code 26, which promises the host that Core rejected the transaction,
/// its UTXO reservation was released and a rebuild is safe — while this
/// arm deliberately keeps both the row and its reservation because an
/// earlier attempt may still confirm. A host honouring code 26 would rebuild
/// from other UTXOs and create a SECOND asset lock alongside a live one.
/// The non-terminal `TransactionBroadcastUnconfirmed` (code 20) is the
/// contract that matches what this arm actually knows: outcome unknown,
/// do not retry.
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
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ),
        "a rejected defensive re-broadcast must fail the resume as an unknown \
             outcome instead of falling through to a proof wait, got {error:?}"
    );
    assert_eq!(
        tracked,
        Some(AssetLockStatus::Broadcast),
        "a re-broadcast that never left the device says nothing about any \
             earlier attempt — the row must survive, unchanged, for a later resume"
    );
}

/// A resume must consult the LOCAL record rather than fail on a
/// transport that cannot carry a send it does not need.
///
/// A row can sit at `Broadcast` while its transaction record already
/// carries finality: `LockNotifyHandler` only wakes waiters, so an
/// IS/CL event that arrives with no waiter active enriches the record
/// but never advances the tracked status, and `enrich_from_record`
/// upgrades only `InChainLockedBlock` records on scan paths — an
/// `InstantSend` context is invisible to it. On the next launch
/// `catchUpStuckAssetLocks` resumes the row before SPV connects, where
/// every send draws `Rejected` (unstarted client / zero peers), and the
/// pre-fix arm failed the resume even though `wait_for_proof` would have
/// returned the proof on its first iteration, straight from the record,
/// without any network at all. The record is now read before the send is
/// even considered, so this broadcaster's rejection is never reached —
/// the outcome the test pins is the same one either ordering owes the
/// caller.
#[tokio::test]
async fn definite_rejection_on_a_broadcast_lock_yields_the_local_proof() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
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
                identity_recipient: None,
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
    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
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
        AssetLockStatus::InstantSendLocked,
        "the resume must advance the row exactly as a waited-for proof would"
    );
}

/// The `Built` twin of the test above — the same offline relaunch, one
/// status earlier.
///
/// A row sits at `Built` after a successful broadcast too, whenever the
/// app died between the send and the status advance; the finality that
/// followed is then filed on the funding account by the ordinary SPV scan
/// while nothing is waiting for it. On the next launch the catch-up
/// resumes the row before SPV connects, where every send draws
/// `Rejected` (unstarted client), and the resume must complete from the
/// record it already holds instead of failing a lock that is finished.
///
/// What it must NOT do on the way is send at all, or advance the row to
/// `Broadcast` first. That advance is the record of a send that reached
/// the network, and the only send this pass made never left the device —
/// writing it would tell the next reader that an undispatched attempt
/// was broadcast. The final status is no evidence either way, since a
/// `Broadcast` step would be overwritten by the same
/// `InstantSendLocked` a moment later, so it is the persisted trail that
/// is asserted.
#[tokio::test]
async fn definite_rejection_on_a_built_lock_yields_the_local_proof() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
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
                identity_recipient: None,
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
    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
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
        AssetLockStatus::InstantSendLocked,
        "the resume must advance the row exactly as a waited-for proof would"
    );
    assert_eq!(
        broadcaster.sends(),
        0,
        "an already-final row needs no send at all: the record is read \
             before the transport is even consulted, so nothing is dispatched \
             and nothing waits for a transport to dispatch it"
    );
    let persisted: Vec<AssetLockStatus> = persistence
        .stored_changesets()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .filter_map(|al| al.asset_locks.get(&out_point))
        .map(|entry| entry.status.clone())
        .collect();
    assert_eq!(
        persisted,
        vec![AssetLockStatus::InstantSendLocked],
        "the row must go straight to its proven status: an intermediate \
             Broadcast write would durably claim a send that never left the \
             device"
    );
}

/// Regression: the `Broadcast` arm's proof wait must terminate on the
/// UNBOUNDED resume path too.
///
/// The first revision of this fix bounded only the `Built` arm. Its own
/// retained behavior — advance an ambiguous `Built` lock to `Broadcast`
/// and leave the row there — routes exactly that lock into this arm on
/// the next resume pass, where a bare `wait_for_proof(None)` waits on
/// `Notify` forever. The hang was deferred by one pass, not removed, and
/// under the FFI's `runtime().block_on(...)` it pins a host thread.
///
/// `start_paused` auto-advances the substituted bound, so this asserts
/// termination *and* the typed error the caller gets on expiry.
#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_a_broadcast_row_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Broadcast,
        None,
    )
    .await;

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ),
        "an unbounded resume of a Broadcast row must end as a \
             broadcast-unconfirmed failure rather than hang, got {error:?}"
    );
    assert_eq!(
        status,
        Some(AssetLockStatus::Broadcast),
        "the row must stay exactly where it was so a proof arriving after the \
             bound is picked up by the next resume"
    );
}

/// The bounded callers of the `Broadcast` arm keep their semantics, the
/// same way the `Built` arm's do: `or` is the identity on `Some`, and the
/// re-typing is gated on the caller having asked for an unbounded wait.
#[tokio::test]
async fn bounded_resume_of_a_broadcast_row_still_reports_finality_timeout() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysMaybeSentBroadcaster),
        AssetLockStatus::Broadcast,
        Some(Duration::from_millis(10)),
    )
    .await;

    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

/// The `RecoveredFromChain` proof-less fallback is bounded for the same
/// reason, even though its wait resolves immediately whenever the
/// chain-locked record it reads is still present. The accident that
/// leaves a `RecoveredFromChain` row without its persisted proof can take
/// the record too, and then the "resolves immediately by construction"
/// argument yields an unbounded `Notify` loop. No re-typing: nothing is
/// broadcast on this arm, so `FinalityTimeout` is the honest verdict.
#[tokio::test(start_paused = true)]
async fn unbounded_resume_of_a_proofless_recovered_row_terminates() {
    let (error, status) = resume_lock_at(
        Arc::new(AlwaysRejectedBroadcaster),
        AssetLockStatus::RecoveredFromChain,
        None,
    )
    .await;

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ),
        "a proof-less RecoveredFromChain resume must terminate, got {error:?}"
    );
    // Consumption-unknown: Platform may already have spent the lock, so
    // the timeout names none to resume.
    assert_eq!(error.held_asset_lock(), None, "{error:?}");
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(
        status,
        Some(AssetLockStatus::RecoveredFromChain),
        "the row keeps its status — the resume proved nothing new about it"
    );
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
        self.readiness_budgets
            .lock()
            .expect("readiness budget mutex")
            .clone()
    }

    fn attempts(&self) -> Vec<(Transaction, bool)> {
        self.attempts.lock().expect("attempts mutex").clone()
    }
}

#[async_trait]
impl TransactionBroadcaster for StartingUpBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let ready = self.ready.load(Ordering::SeqCst);
        self.attempts
            .lock()
            .expect("attempts mutex")
            .push((transaction.clone(), ready));
        if !ready {
            return Err(BroadcastError::Rejected {
                reason: "SPV broadcast not sent: client not started".to_string(),
            });
        }
        Ok(transaction.txid())
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        self.readiness_budgets
            .lock()
            .expect("readiness budget mutex")
            .push(timeout);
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

/// The launch catch-up resumes a `Built` lock while the SPV client is
/// still starting. The resume gets exactly one send, and a send into an
/// unstarted client draws `Rejected` — the never-sent verdict, which
/// ends the `Built` arm. Nothing reschedules the catch-up, so a lock
/// that loses that race stays at `Built` with its funds behind it, and
/// every later session repeats the identical race. The send has to be
/// held until the transport is actually up.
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
    assert_eq!(attempts.len(), 1, "the resume gets exactly one send");
    let (_broadcast_tx, was_ready) = &attempts[0];
    assert!(
        was_ready,
        "the send must land after the transport came up, not into a \
             client that cannot dispatch it"
    );
    assert_eq!(
        status,
        Some(AssetLockStatus::Broadcast),
        "a send that actually dispatched must advance the row: {error:?}"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "the resume must go on to the proof wait, not fail on the \
             broadcast: {error:?}"
    );
}

/// The transport wait must stay a delay and never become a park.
///
/// Hosts drive the catch-up through the FFI's blocking entry point,
/// several locks at a time, on a fixed-width thread pool — the same
/// pool the host needs in order to reach `start_spv` and bring the
/// transport up. A wait with no ceiling there parks the transport's own
/// start, and the `None` these production call sites pass would be
/// exactly that ceiling-free wait if the caller's budget were the only
/// bound. `None` must draw the constant instead, and the resume must
/// still terminate with the verdict it would have reported without any
/// wait at all.
///
/// That verdict is the non-terminal one. A pre-dispatch rejection says
/// only that *this* attempt never left the device: a row sits at `Built`
/// after a successful broadcast too, so an earlier send may be in a
/// mempool or already mined. The resume keeps the row and its input
/// reservation, which is exactly what the definite-rejection code
/// promises it has released — a host honouring that promise would
/// rebuild from other UTXOs and create a second asset lock beside a
/// possibly-live one.
#[tokio::test(start_paused = true)]
async fn transport_wait_is_bounded_even_when_the_caller_named_no_timeout() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let (error, status) = resume_lock_at(broadcaster.clone(), AssetLockStatus::Built, None).await;

    assert_eq!(
        broadcaster.readiness_budgets().first(),
        Some(&BROADCAST_TRANSPORT_READY_WAIT),
        "an unbounded caller must still hand the transport wait a ceiling"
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
    assert_eq!(
        status,
        Some(AssetLockStatus::Built),
        "the row and its reservation stay exactly as they were — the \
             attempt proved nothing about any earlier send"
    );
    let attempts = broadcaster.attempts();
    assert_eq!(
        attempts.len(),
        1,
        "an expired wait still costs exactly ONE send. A second attempt \
             here would be a retry of a send whose outcome is unknown, which \
             is the double-broadcast this arm's contract exists to prevent"
    );
    assert!(
        !attempts[0].1,
        "and that one send goes into the transport as it actually is — \
             still down. The ceiling bounds the race, it does not resolve it"
    );
}

/// Regression: an offline `Broadcast` resume with a standing conflict
/// must return after the transport-readiness wait, rejected send, and
/// fresh local verdict reads. The unavailable transport cannot deliver a
/// new proof, so the deferred retry owns the next wait for connectivity.
///
/// A 10ms caller timeout cannot catch this delay: both the immediate path
/// and an accidental proof wait finish inside that short explicit bound.
/// Using `None` exercises the production proof-wait default, while paused
/// time makes it practical to prove that only the 15s readiness wait ran.
#[tokio::test(start_paused = true)]
async fn offline_broadcast_resume_with_a_conflict_skips_the_dead_proof_wait() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Broadcast).await;

    let (funded_input, spender_txid) = {
        let mut wm = fixture.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&fixture.wallet_id)
            .expect("wallet must remain registered");
        let funded_input = info
            .tracked_asset_locks
            .get(&fixture.out_point)
            .expect("lock stays tracked")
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
        vec![BROADCAST_TRANSPORT_READY_WAIT],
        "the foreground attempt gets exactly one bounded readiness wait"
    );
    assert_eq!(
        elapsed, BROADCAST_TRANSPORT_READY_WAIT,
        "the offline foreground resume must not add the default proof wait"
    );
    let attempts = broadcaster.attempts();
    assert_eq!(attempts.len(), 1, "the foreground resume gets one send");
    assert!(
        !attempts[0].1,
        "the send is rejected before dispatch because readiness was missed"
    );
}

/// Finality that lands while the post-rejection local probe is reading
/// must outrank the conflict seen before the transport wait. The probe's
/// persister fallback creates the narrow interleaving: it installs the
/// chain-locked record after the probe's in-memory miss, then returns no
/// record itself, so only a fresh read can observe the proof.
///
/// The exact elapsed-time assertion also keeps this finality refresh from
/// restoring the default proof wait to an offline `Broadcast` resume.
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
                .expect("transaction slot")
                .clone()
                .expect("asset-lock transaction was built");
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            insert_record(info, record_for(transaction, chain_locked_at(1_500)));
        },
    ));
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let manager = AssetLockManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock SDK"),
        ),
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
        .expect("build asset-lock transaction");
    let out_point = OutPoint::new(transaction.txid(), 0);
    *transaction_slot.lock().expect("transaction slot") = Some(transaction.clone());

    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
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
                identity_recipient: None,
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

    assert!(
        persistence.fired(),
        "finality must land during the post-rejection proof probe"
    );
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.out_point, out_point);
            assert_eq!(chain.core_chain_locked_height, 1_500);
        }
        other => panic!("expected a ChainAssetLockProof, got {other:?}"),
    }
    assert_eq!(
        broadcaster.readiness_budgets(),
        vec![BROADCAST_TRANSPORT_READY_WAIT],
        "the foreground attempt gets exactly one bounded readiness wait"
    );
    assert_eq!(
        elapsed, BROADCAST_TRANSPORT_READY_WAIT,
        "refreshing finality must not restore the default proof wait"
    );
}

/// Removing a wallet while an offline resume is suspended invalidates
/// every claim about its tracked row. The post-rejection refresh must
/// preserve that lookup error instead of reporting an unknown broadcast
/// outcome whose contract says the row and reservation still exist.
#[tokio::test(start_paused = true)]
async fn offline_broadcast_resume_preserves_wallet_removal_during_refresh() {
    let (wallet_manager, wallet_id, generation, signer) =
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
                .expect("mock SDK"),
        ),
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
        .expect("build asset-lock transaction");
    let out_point = OutPoint::new(transaction.txid(), 0);

    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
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
                identity_recipient: None,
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

    assert!(
        persistence.fired(),
        "the wallet-removal interleaving must run"
    );
    assert!(
        matches!(error, PlatformWalletError::WalletNotFound(_)),
        "a removed wallet must report WalletNotFound, got {error:?}"
    );
    assert_eq!(
        elapsed, BROADCAST_TRANSPORT_READY_WAIT,
        "wallet removal must not restore the default proof wait"
    );
}

/// A caller that named its own budget keeps it: the transport wait is
/// capped by the constant, and whatever it consumes is deducted so the
/// resume's total stays inside what the caller asked for.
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
        Some(&BROADCAST_TRANSPORT_READY_WAIT),
        "the caller's 300s must not become a 300s transport wait"
    );
    assert!(
        elapsed <= caller_budget,
        "the transport wait must come out of the caller's budget, not \
             on top of it: {elapsed:?} > {caller_budget:?}"
    );
}

/// The deduction is only observable once the transport actually comes
/// up: the resume then goes on to the proof wait, and what that wait
/// gets is the caller's budget MINUS what readiness spent.
///
/// Without the subtraction the proof wait starts a fresh full budget
/// and the resume overruns the bound its caller asked for — by the
/// transport wait's whole length, up to 15s of a budget the host sized
/// for its own timeout. Under a paused clock the total is exact, so it
/// is the total that is asserted: readiness plus proof, inside the
/// caller's budget, to the millisecond.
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

    assert!(
        broadcaster
            .attempts()
            .first()
            .is_some_and(|(_, ready)| *ready),
        "the premise: the transport came up and the send dispatched, so \
             the resume reached the proof wait this test measures"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "and that proof wait is what ran out, not the broadcast: {error:?}"
    );
    assert_eq!(
        elapsed, caller_budget,
        "readiness plus proof must total exactly the caller's budget — \
             a proof wait handed the undiminished budget overruns it by \
             however long readiness took"
    );
}

/// A caller whose budget is already below the ceiling gets its own
/// number, not the ceiling.
///
/// `min(caller, 15s)` is the whole policy: the constant is an upper
/// bound on the wait, never a floor under it. A host that asks for a 5s
/// resume has usually sized that against something of its own — a
/// foreground refresh, a watchdog — and spending 15s in the transport
/// wait alone would blow through it three times over before the send is
/// even attempted.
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
        Some(&caller_budget),
        "a caller under the ceiling hands the transport wait its own \
             budget — the constant caps the wait, it never extends it"
    );
    assert_eq!(
        elapsed, caller_budget,
        "and the resume ends inside that budget rather than at the \
             ceiling: {error:?}"
    );
}

/// The `Broadcast` arm's defensive re-broadcast is worth attempting only
/// once the transport can carry it: rejected before dispatch it proves
/// nothing, ends the resume as an unknown outcome, and leaves the row to
/// be retried on some later launch. It has to wait too.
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
    assert_eq!(attempts.len(), 1, "one defensive re-broadcast");
    assert!(
        attempts[0].1,
        "the defensive re-broadcast must wait for the transport too — \
             rejected before dispatch it proves nothing and only ends the \
             resume early"
    );
    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "a dispatched re-broadcast leaves the resume in the proof wait: \
             {error:?}"
    );
    assert_eq!(status, Some(AssetLockStatus::Broadcast));
}

/// An arm that broadcasts nothing must not consult the transport at all.
///
/// The proof-less `RecoveredFromChain` fallback resolves from an
/// already chain-locked record, and four production call sites reach it
/// with `timeout: None`. Gating it would buy nothing and cost every one
/// of them the full transport wait on a device whose SPV client is
/// down.
#[tokio::test(start_paused = true)]
async fn a_resume_that_broadcasts_nothing_never_waits_for_the_transport() {
    let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
    let (error, _status) = resume_lock_at(
        broadcaster.clone(),
        AssetLockStatus::RecoveredFromChain,
        None,
    )
    .await;

    assert!(
        broadcaster.readiness_budgets().is_empty(),
        "a proof-only arm must not wait on a transport it never uses"
    );
    assert!(
        broadcaster.attempts().is_empty(),
        "a proof-only arm must not broadcast"
    );
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ),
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

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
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
                identity_recipient: None,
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
        .expect("wallet")
        .tracked_asset_locks
        .get(&out_point)
        .expect("lock stays tracked")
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
            .expect("funding transaction slot")
            .clone()
            .expect("the fixture files the transaction before resuming");
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered");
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
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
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
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    *broadcaster
        .transaction
        .lock()
        .expect("funding transaction slot") = Some(transaction.clone());
    {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    identity_recipient: None,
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
    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
        "the proof must come from the record the transport wait filed: {proof:?}"
    );
    assert_eq!(
        broadcaster.sends(),
        1,
        "the resume must have gone through the send — this is the arm that \
             reads the record AFTER a rejection, not the opening probe"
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
        AssetLockStatus::InstantSendLocked,
        "the resume must advance the row exactly as a waited-for proof would"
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

/// Regression: a `Built` row that is already final locally must complete
/// offline, without paying the transport-readiness ceiling first.
///
/// This is the canonical launch shape — `catchUpStuckAssetLocks` resumes
/// rows before `start_spv` — and for a row whose proof is already in the
/// record there is nothing for the transport to carry. Consulting
/// readiness first cost that resume the full ceiling on every launch of
/// an offline device and then completed it from the same record anyway.
///
/// `start_paused` makes the cost measurable: the assertion is that
/// virtual time does not advance at all, which no arrangement of a
/// sleeping wait can satisfy.
#[tokio::test(start_paused = true)]
async fn a_locally_final_built_row_completes_without_touching_the_transport() {
    let (proof, elapsed, broadcaster, status) =
        locally_final_resume_over_a_down_transport(AssetLockStatus::Built).await;

    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert!(
        broadcaster.readiness_budgets().is_empty(),
        "a row that needs no send must not wait for a transport to carry \
             it: readiness was consulted with {:?}",
        broadcaster.readiness_budgets()
    );
    assert!(
        broadcaster.attempts().is_empty(),
        "and it must not broadcast either — the transaction is already final"
    );
    assert_eq!(
        elapsed,
        Duration::ZERO,
        "the whole resume must cost no time at all; anything else is the \
             readiness ceiling being paid by a lock that is already finished"
    );
    assert_eq!(
        status,
        AssetLockStatus::InstantSendLocked,
        "the row is advanced exactly as a waited-for proof would advance it"
    );
}

/// The `Broadcast` twin: the defensive re-broadcast exists to revive a
/// transaction no node still holds, which an already-final record proves
/// is not this one.
#[tokio::test(start_paused = true)]
async fn a_locally_final_broadcast_row_completes_without_touching_the_transport() {
    let (proof, elapsed, broadcaster, status) =
        locally_final_resume_over_a_down_transport(AssetLockStatus::Broadcast).await;

    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
        "the proof must come from the record's InstantSend context: {proof:?}"
    );
    assert!(
        broadcaster.readiness_budgets().is_empty(),
        "the defensive re-broadcast is skipped outright, so its transport \
             wait must be skipped with it: readiness was consulted with {:?}",
        broadcaster.readiness_budgets()
    );
    assert!(
        broadcaster.attempts().is_empty(),
        "nothing to revive: the record already holds finality"
    );
    assert_eq!(
        elapsed,
        Duration::ZERO,
        "the whole resume must cost no time at all; anything else is the \
             readiness ceiling being paid by a lock that is already finished"
    );
    assert_eq!(
        status,
        AssetLockStatus::InstantSendLocked,
        "the row is advanced exactly as a waited-for proof would advance it"
    );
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
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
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
            .expect("the lock fits the input cap");
        transaction.input.extend((0..padding).map(|byte| TxIn {
            previous_output: OutPoint::new(Txid::from_byte_array([byte; 32]), 0),
            ..Default::default()
        }));
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered")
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
                        identity_recipient: None,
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
        assert!(
            row.transaction.input.len() > 100,
            "fixture must exceed the cap"
        );
        row
    }

    async fn file_record(&self, context: TransactionContext) {
        let record = record_for(self.transaction.clone(), context);
        let mut wm = self.wallet_manager.write().await;
        wm.get_wallet_info_mut(&self.wallet_id)
            .expect("wallet must remain registered")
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
            .expect("wallet")
            .tracked_asset_locks
            .get(&self.out_point)
            .map(|lock| lock.status.clone())
    }

    fn sends(&self) -> usize {
        self.broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .len()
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

    assert!(
        matches!(
            error,
            PlatformWalletError::AssetLockTooManyInputs {
                count,
                max: 100,
                resumed: true,
            } if count > 100
        ),
        "{error:?}"
    );
    // An earlier attempt may have sent the row: ambiguous, not `NotSent`.
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(row.sends(), 0, "nothing may be sent: every peer drops it");
    assert_eq!(
        row.status().await,
        Some(status),
        "the row stays: an older node may have mined the lock"
    );
    assert!(!row.persisted_removal(), "nothing is removed");
}

/// A `Built` row over the cap, built before the pre-broadcast check
/// existed, is refused on resume: no send, the row untouched, and the
/// host gets the typed refusal it can act on.
#[tokio::test]
async fn should_refuse_to_resume_an_oversized_built_row_without_sending() {
    assert_refused_on_resume(AssetLockStatus::Built).await;
}

/// The `Broadcast` twin: the earlier send was dropped silently, so the
/// defensive re-broadcast would be too.
#[tokio::test]
async fn should_refuse_to_resume_an_oversized_broadcast_row_without_sending() {
    assert_refused_on_resume(AssetLockStatus::Broadcast).await;
}

/// Exactly the cap still re-sends: the check is `>`, as on the build.
#[tokio::test]
async fn should_still_re_broadcast_a_resumed_lock_of_exactly_100_inputs() {
    let row = SmallCoinRow::tracked(100, 98_000_000, 0, AssetLockStatus::Built).await;
    assert_eq!(row.transaction.input.len(), 100);

    let error = row
        .manager
        .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
        .await
        .expect_err("no proof arrives");

    assert!(
        matches!(error, PlatformWalletError::FinalityTimeout(_)),
        "{error:?}"
    );
    assert_eq!(row.sends(), 1, "a lock that fits is re-sent as before");
    assert_eq!(row.status().await, Some(AssetLockStatus::Broadcast));
}

/// A proof outranks the cap: a node from before the relay rule may have
/// mined the lock, and the record then already proves it. The resume
/// completes from that proof.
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

    assert!(
        matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
        "{proof:?}"
    );
    assert_eq!(row.sends(), 0);
    assert_eq!(row.status().await, Some(AssetLockStatus::InstantSendLocked));
    assert!(!row.persisted_removal());
}
