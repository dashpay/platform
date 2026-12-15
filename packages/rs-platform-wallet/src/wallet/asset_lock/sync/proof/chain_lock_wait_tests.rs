use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::{BlockHash, InstantLock, Network, OutPoint, Transaction, TxIn, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::sync::{Notify, RwLock};

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::test_support::AlwaysOkBroadcaster;
use crate::test_support::{funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::orchestration::{AssetLockFunding, FundingResolution};
use crate::wallet::asset_lock::sync::locate::{HeaderLookup, Located, MinedHeightLocator};
use crate::wallet::asset_lock::sync::proof::tests::FakeRecordStore;
use crate::wallet::asset_lock::sync::reconstruction::enrich_tracked_asset_locks_from_chain_lock;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use key_wallet_manager::WalletManager;

/// A distinct block hash per `byte`.
fn hash(byte: u8) -> BlockHash {
    BlockHash::from_byte_array([byte; 32])
}

/// A verified placement at `height` in the block `hash(7)`.
fn mined(height: u32) -> Located {
    Located::Mined {
        height,
        block_hash: hash(7),
    }
}

/// The SPV headers a script implies: each `Mined` answer's block at its height.
fn headers_for(script: &[Located]) -> HashMap<u32, HeaderLookup> {
    script
        .iter()
        .filter_map(|located| match located {
            Located::Mined { height, block_hash } => {
                Some((*height, HeaderLookup::Found(*block_hash)))
            }
            _ => None,
        })
        .collect()
}

/// Answers from a script: each call takes the front answer while more
/// than one is left, then keeps repeating the last. Its SPV header store
/// holds every scripted `Mined` block until a test changes it.
struct ScriptedLocator {
    script: Mutex<Vec<Located>>,
    calls: AtomicUsize,
    headers: Mutex<HashMap<u32, HeaderLookup>>,
    stall_headers: AtomicBool,
}

impl ScriptedLocator {
    /// A locator that answers `script`; it must not be empty.
    fn new(script: Vec<Located>) -> Arc<Self> {
        assert!(!script.is_empty());
        Arc::new(Self {
            headers: Mutex::new(headers_for(&script)),
            script: Mutex::new(script),
            calls: AtomicUsize::new(0),
            stall_headers: AtomicBool::new(false),
        })
    }

    /// Make header reads hang (`true`) or answer again (`false`). A read
    /// already hanging stays hung; the next one sees the new setting.
    fn stall_headers(&self, stalled: bool) {
        self.stall_headers.store(stalled, Ordering::SeqCst);
    }

    /// Replace the remaining script, adding its `Mined` blocks to the headers.
    fn set(&self, script: Vec<Located>) {
        self.headers.lock().unwrap().extend(headers_for(&script));
        *self.script.lock().unwrap() = script;
    }

    /// Put `hash` at `height` in the SPV header store.
    fn set_header(&self, height: u32, hash: BlockHash) {
        self.headers
            .lock()
            .unwrap()
            .insert(height, HeaderLookup::Found(hash));
    }

    /// Drop the SPV header at `height`: the store holds nothing there.
    fn remove_header(&self, height: u32) {
        self.headers.lock().unwrap().remove(&height);
    }

    /// Make the header at `height` unreadable rather than absent.
    fn set_header_unreadable(&self, height: u32) {
        self.headers.lock().unwrap().insert(
            height,
            HeaderLookup::Unreadable("scripted read failure".to_string()),
        );
    }

    /// How many lookups the wait has made.
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MinedHeightLocator for ScriptedLocator {
    async fn locate(&self, _txid: &Txid) -> Located {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut script = self.script.lock().unwrap();
        if script.len() > 1 {
            script.remove(0)
        } else {
            script[0].clone()
        }
    }

    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        if self.stall_headers.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.headers
            .lock()
            .unwrap()
            .get(&height)
            .cloned()
            .unwrap_or(HeaderLookup::Absent)
    }
}

/// Never answers: a lookup stalled on an unresponsive DAPI node.
struct HangingLocator;

#[async_trait]
impl MinedHeightLocator for HangingLocator {
    async fn locate(&self, _txid: &Txid) -> Located {
        std::future::pending().await
    }

    async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
        HeaderLookup::NoSource
    }
}

/// Stalls on its first call, then answers `answer`; records when each
/// call started.
struct HangThenScript {
    answer: Located,
    call_times: Mutex<Vec<tokio::time::Instant>>,
}

impl HangThenScript {
    /// A locator whose second and later calls answer `answer`.
    fn new(answer: Located) -> Arc<Self> {
        Arc::new(Self {
            answer,
            call_times: Mutex::new(Vec::new()),
        })
    }

    /// When each lookup started.
    fn call_times(&self) -> Vec<tokio::time::Instant> {
        self.call_times.lock().unwrap().clone()
    }
}

#[async_trait]
impl MinedHeightLocator for HangThenScript {
    async fn locate(&self, _txid: &Txid) -> Located {
        let first = {
            let mut times = self.call_times.lock().unwrap();
            times.push(tokio::time::Instant::now());
            times.len() == 1
        };
        if first {
            std::future::pending::<()>().await;
        }
        self.answer.clone()
    }

    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        headers_for(std::slice::from_ref(&self.answer))
            .get(&height)
            .cloned()
            .unwrap_or(HeaderLookup::Absent)
    }
}

/// The manager under test plus the wallet state the tests reach into.
struct Ctx {
    manager: Arc<AssetLockManager<AlwaysRejectedBroadcaster>>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    notify: Arc<Notify>,
    out_point: OutPoint,
    // Read by the rejected-proof revert tests.
    instant_proof: AssetLockProof,
}

/// A funded testnet wallet with one tracked, IS-locked asset lock whose
/// funding record is in `context`.
async fn ctx(
    context: TransactionContext,
    sdk_network: Network,
    locator: Option<Arc<dyn MinedHeightLocator>>,
) -> Ctx {
    ctx_with_persister(context, sdk_network, locator, |_| {
        Arc::new(NoopTestPersister)
    })
    .await
}

/// [`ctx`] over the persister `persister` builds from the funding record.
async fn ctx_with_persister(
    context: TransactionContext,
    sdk_network: Network,
    locator: Option<Arc<dyn MinedHeightLocator>>,
    persister: impl FnOnce(&TransactionRecord) -> Arc<dyn PlatformWalletPersistence>,
) -> Ctx {
    let (wallet_manager, wallet_id, _generation, _signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(sdk_network)
            .build()
            .expect("mock sdk"),
    );
    let notify = Arc::new(Notify::new());

    let transaction = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    let out_point = OutPoint::new(transaction.txid(), 0);
    let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        transaction.clone(),
        0,
    ));
    let record = TransactionRecord::new(
        transaction.clone(),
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
    );
    let mut manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::clone(&notify),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, persister(&record)),
    );
    if let Some(locator) = locator {
        manager = manager.with_mined_height_locator(locator);
    }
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
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::InstantSendLocked,
                proof: Some(instant_proof.clone()),
            },
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(out_point.txid, record);
    }

    Ctx {
        manager: Arc::new(manager),
        wallet_manager,
        wallet_id,
        notify,
        out_point,
        instant_proof,
    }
}

/// The same fixture with a broadcaster that accepts, for the paths that
/// re-broadcast before waiting. `Ctx` pins the rejecting broadcaster in its
/// type, so the accepting one needs its own fixture rather than a flag.
struct OkCtx {
    manager: Arc<AssetLockManager<AlwaysOkBroadcaster>>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
    signer: crate::test_support::WalletSigner,
}

/// A funded testnet wallet with one tracked lock at `status` (carrying
/// `proof`), whose funding record is in `context`.
async fn ok_ctx(
    context: TransactionContext,
    status: AssetLockStatus,
    proof: Option<AssetLockProof>,
    locator: Option<Arc<dyn MinedHeightLocator>>,
) -> OkCtx {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let mut manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysOkBroadcaster),
        WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
    );
    if let Some(locator) = locator {
        manager = manager.with_mined_height_locator(locator);
    }

    // A real asset-lock transaction: the resume path derives the
    // credit-output key from its special-transaction payload, so a
    // hand-built transaction cannot stand in here.
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    let record = TransactionRecord::new(
        transaction.clone(),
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
    );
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
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                identity_index: 0,
                amount: 1_000_000,
                status,
                proof,
            },
        );
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(out_point.txid, record);
    }

    OkCtx {
        manager: Arc::new(manager),
        wallet_manager,
        wallet_id,
        out_point,
        signer,
    }
}

/// The tracked row of an [`OkCtx`].
async fn ok_tracked_row(ctx: &OkCtx) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("row")
        .clone()
}

/// Set an [`OkCtx`] wallet's applied ChainLock to `height`.
async fn set_ok_wallet_chain_lock(ctx: &OkCtx, height: u32) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .core_wallet
        .metadata
        .last_applied_chain_lock = Some(ChainLock {
        block_height: height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    });
}

/// Set the wallet's applied ChainLock to `height`.
async fn set_wallet_chain_lock(ctx: &Ctx, height: u32) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .core_wallet
        .metadata
        .last_applied_chain_lock = Some(ChainLock {
        block_height: height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    });
}

/// Move the funding record to `context`.
async fn set_record_context(ctx: &Ctx, context: TransactionContext) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .get_mut(&ctx.out_point.txid)
        .expect("funding record")
        .update_context(context);
}

/// The record shape with a lock and no block: `InstantSend`.
fn instant_send_context() -> TransactionContext {
    TransactionContext::InstantSend(InstantLock::default())
}

/// The height of a ChainLock proof; panics on any other proof.
fn chain_proof_height(proof: AssetLockProof) -> u32 {
    match proof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height,
            ..
        }) => core_chain_locked_height,
        other => panic!("expected a ChainLock proof, got {other:?}"),
    }
}

/// The IS→CL fallback of the funding flows: the upgraded proof is on the
/// tracked row, at `ChainLocked`, before the caller submits it.
#[tokio::test(start_paused = true)]
async fn should_attach_the_upgraded_chain_proof_to_the_row_before_it_is_submitted() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    let store = Arc::new(FakeRecordStore::with_records([]));
    let ctx = ctx_with_persister(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        {
            let store = Arc::clone(&store);
            move |_| store as Arc<dyn PlatformWalletPersistence>
        },
    )
    .await;
    store.stored.lock().unwrap().clear();
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_persisted_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(row.proof, Some(proof.clone()));
    assert_eq!(chain_proof_height(proof.clone()), 100);

    // The same update was handed to the persister before the helper
    // returned.
    let stored = store.stored.lock().unwrap();
    let entry = stored
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .find_map(|locks| locks.asset_locks.get(&ctx.out_point))
        .expect("the advanced row is queued");
    assert_eq!(entry.status, AssetLockStatus::ChainLocked);
    assert_eq!(entry.proof, Some(proof));
}

/// The shared IS → ChainLock submit of the funding flows
/// (`submit_with_chain_lock_fallback`), driven by a scripted submit.
mod chain_lock_fallback_submit {
    use super::*;
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
    use dpp::consensus::ConsensusError;
    use std::collections::VecDeque;

    /// The SDK's pre-broadcast refusal of a transition one byte over the
    /// limit: the InstantSend proof is far larger than a ChainLock proof.
    fn oversized() -> dash_sdk::Error {
        ConsensusError::from(StateTransitionMaxSizeExceededError::new(20_481, 20_480)).into()
    }

    /// One submission: the proof it carried and whether the persister
    /// already held the row at `ChainLocked` when it was made.
    type Call = (AssetLockProof, bool);

    type Outcome = Result<(Result<u32, dash_sdk::Error>, AssetLockProof), PlatformWalletError>;

    async fn run(script: Vec<Result<u32, dash_sdk::Error>>) -> (Ctx, Outcome, Vec<Call>) {
        run_within(script, Duration::from_secs(5), |ctx| {
            ctx.instant_proof.clone()
        })
        .await
    }

    /// [`run`] with `bound` on the (paused) time the call may take (the
    /// ChainLock height retry sleeps between its attempts), starting from
    /// the proof `first` gives for the tracked outpoint.
    async fn run_within(
        script: Vec<Result<u32, dash_sdk::Error>>,
        bound: Duration,
        first: impl FnOnce(&Ctx) -> AssetLockProof,
    ) -> (Ctx, Outcome, Vec<Call>) {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let store = Arc::new(FakeRecordStore::with_records([]));
        let ctx = ctx_with_persister(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
            {
                let store = Arc::clone(&store);
                move |_| store as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;
        store.stored.lock().unwrap().clear();

        let script = Mutex::new(VecDeque::from(script));
        let calls: Mutex<Vec<Call>> = Mutex::new(Vec::new());
        let out_point = ctx.out_point;
        let first = first(&ctx);
        let submit = |proof: AssetLockProof, _settings: Option<PutSettings>| {
            let stored_chain_locked = store
                .stored
                .lock()
                .unwrap()
                .iter()
                .filter_map(|cs| cs.asset_locks.as_ref())
                .filter_map(|locks| locks.asset_locks.get(&out_point))
                .any(|entry| entry.status == AssetLockStatus::ChainLocked);
            calls.lock().unwrap().push((proof, stored_chain_locked));
            let result = script
                .lock()
                .unwrap()
                .pop_front()
                .expect("script exhausted");
            async move { result }
        };
        let result = tokio::time::timeout(
            bound,
            ctx.manager
                .submit_with_chain_lock_fallback(first, None, None, "test", submit),
        )
        .await
        .expect("resolves without waiting");
        let calls = calls.into_inner().unwrap();
        (ctx, result, calls)
    }

    /// A size refusal of the InstantSend proof is resubmitted with the
    /// ChainLock proof for the same outpoint, which the persister already
    /// holds on the row when the resubmit is made.
    #[tokio::test(start_paused = true)]
    async fn should_resubmit_a_size_refusal_with_the_persisted_chain_proof() {
        let (ctx, result, calls) = run(vec![Err(oversized()), Ok(7)]).await;

        let (submitted, effective) = result.expect("no local error");
        assert_eq!(submitted.expect("the resubmit lands"), 7);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], (ctx.instant_proof.clone(), false));
        assert!(matches!(
            &calls[1].0,
            AssetLockProof::Chain(chain) if chain.out_point == ctx.out_point
        ));
        assert!(
            calls[1].1,
            "the ChainLock row is stored before the resubmit"
        );
        assert_eq!(effective, calls[1].0);
    }

    /// After the InstantSend attempt, a resubmit the SDK refuses as never
    /// sent (the signer's key missing) is reported as the unconfirmed
    /// outcome of the earlier attempt: `MaybeSent`, so the funded-lock
    /// seam names no held lock for a lock that attempt may have spent.
    #[tokio::test(start_paused = true)]
    async fn should_report_a_never_sent_resubmit_as_the_earlier_attempts_unconfirmed_outcome() {
        let key_unavailable = || {
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                "{}no key",
                crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
            )))
        };
        assert_eq!(
            PlatformWalletError::Sdk(key_unavailable()).payment_delivery(),
            crate::PaymentDelivery::NotSent
        );
        let (_ctx, result, calls) = run(vec![Err(oversized()), Err(key_unavailable())]).await;

        assert_eq!(calls.len(), 2);
        let (submitted, _) = result.expect("no local error");
        let error = submitted.expect_err("the resubmit is refused");
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        let error = PlatformWalletError::Sdk(error);
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        let out_point = crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0);
        assert_eq!(
            crate::wallet::asset_lock::orchestration::hold_resumable_lock(error, Some(out_point))
                .held_asset_lock(),
            None
        );
    }

    fn key_unavailable() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
            "{}no key",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        )))
    }

    /// Platform's refusal of the proof's ChainLock height (10506), which
    /// the SDK retries re-signed.
    fn cl_height_too_low() -> dash_sdk::Error {
        use dpp::consensus::basic::identity::InvalidAssetLockProofCoreChainHeightError;
        use dpp::consensus::basic::BasicError;
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::BasicError(BasicError::InvalidAssetLockProofCoreChainHeightError(
                InvalidAssetLockProofCoreChainHeightError::new(100, 99),
            )),
        )))
    }

    /// The held lock a funded flow would report for `error`.
    fn held_lock(error: dash_sdk::Error, calls: &[Call]) -> Option<OutPoint> {
        let out_point = crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0);
        crate::wallet::asset_lock::orchestration::hold_resumable_lock(
            PlatformWalletError::Sdk(error),
            Some(out_point),
        )
        .held_asset_lock()
    }

    /// The rule holds for the ChainLock height retry as for the fallback:
    /// after Platform refused one signed attempt (10506), a re-signed
    /// attempt the signer refuses is that attempt's unconfirmed outcome,
    /// and no held lock is named. Platform raises 10506 for a ChainLock
    /// proof above its committed Core height, so the funding starts from
    /// one, and the retry resubmits that same proof.
    #[tokio::test(start_paused = true)]
    async fn should_report_a_never_sent_height_retry_as_the_refused_attempts_unconfirmed_outcome() {
        let (ctx, result, calls) = run_within(
            vec![Err(cl_height_too_low()), Err(key_unavailable())],
            Duration::from_secs(600),
            |ctx| chain_proof_at(ctx, 140),
        )
        .await;

        assert_eq!(calls.len(), 2);
        let chain_proof = chain_proof_at(&ctx, 140);
        assert_eq!(
            calls[0].0, chain_proof,
            "the first attempt carries the ChainLock proof"
        );
        assert_eq!(calls[1].0, chain_proof, "the height retry resubmits it");
        let error = result
            .expect("no local error")
            .0
            .expect_err("the re-signed attempt is refused");
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(held_lock(error, &calls), None);
    }

    /// A call whose only attempt the SDK refused as never sent keeps that
    /// class, so the funded-lock seam still names the lock as held.
    #[tokio::test(start_paused = true)]
    async fn should_keep_a_never_sent_first_attempt_resumable() {
        let (_ctx, result, calls) = run(vec![Err(key_unavailable())]).await;

        assert_eq!(calls.len(), 1);
        let error = result
            .expect("no local error")
            .0
            .expect_err("the attempt is refused");
        assert!(!error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(
            held_lock(error, &calls),
            Some(crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0))
        );
    }

    /// A failed resubmit leaves the lock tracked at `ChainLocked` with the
    /// ChainLock proof, so a resume submits that proof rather than the
    /// refused InstantSend one.
    #[tokio::test(start_paused = true)]
    async fn should_leave_the_lock_resumable_when_the_chain_proof_resubmit_fails() {
        let (ctx, result, calls) = run(vec![
            Err(oversized()),
            Err(dash_sdk::Error::Generic("transport failure".into())),
        ])
        .await;

        let (submitted, effective) = result.expect("no local error");
        assert!(submitted.is_err());
        assert_eq!(calls.len(), 2);
        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(row.proof, Some(effective));
    }
}

/// A chain proof already on the tracked row resolves the wait even when the
/// funding record never leaves the mempool and nothing can locate it.
#[tokio::test(start_paused = true)]
async fn should_resolve_the_chain_lock_wait_from_the_tracked_rows_chain_proof() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    ctx.manager
        .advance_asset_lock_status(
            &ctx.out_point,
            AssetLockStatus::RecoveredFromChain,
            Some(chain_proof_at(&ctx, 120)),
        )
        .await
        .expect("advance");

    let proof = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
        .await
        .expect("the row's chain proof resolves the wait");
    assert_eq!(chain_proof_height(proof), 120);
}

/// The record shape a promotion wait can never satisfy: without a
/// locator it still times out, as before.
#[tokio::test(start_paused = true)]
async fn instant_send_record_without_a_locator_cannot_resolve() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
        .await
        .expect_err("nothing can place the transaction");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(op) if op == ctx.out_point));
}

/// A verified placement covered by the wallet's ChainLock resolves at once.
#[tokio::test(start_paused = true)]
async fn instant_send_record_builds_chain_proof_from_located_height() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

/// A placement the SPV headers contradict is ignored until one matches.
#[tokio::test(start_paused = true)]
async fn mismatched_header_is_not_trusted_until_a_later_lookup_matches() {
    let locator = ScriptedLocator::new(vec![Located::HeaderMismatch { height: 100 }, mined(100)]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    // No lock event is ever sent: only the retry tick can bring the
    // second lookup.
    let proof = tokio::time::timeout(
        Duration::from_secs(3600),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("the retry tick re-runs the lookup")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 2);
}

/// A placement above the wallet's ChainLock waits for the ChainLock, not DAPI.
#[tokio::test(start_paused = true)]
async fn located_height_above_wallet_chain_lock_waits_then_builds() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 90).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        !wait.is_finished(),
        "the wallet's ChainLock is below the block"
    );

    set_wallet_chain_lock(&ctx, 120).await;
    ctx.notify.notify_waiters();
    let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
        .await
        .expect("resolves once the ChainLock covers the block")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    // The placement is reused; only the wallet's ChainLock had to move.
    assert_eq!(locator.calls(), 1);
}

/// A wallet ChainLock from another network never backs a looked-up proof.
#[tokio::test(start_paused = true)]
async fn network_mismatch_refuses_lookup_path() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    let ctx = ctx(
        instant_send_context(),
        Network::Mainnet,
        Some(locator as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
        .await
        .expect_err("a ChainLock from another network must not back the proof");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
}

/// An unmined transaction is the reason the wait has no deadline: it keeps
/// waiting, re-running the lookup on the retry tick alone, and resolves
/// once the transaction is placed.
#[tokio::test(start_paused = true)]
async fn unmined_tx_keeps_waiting_with_no_timeout() {
    let locator = ScriptedLocator::new(vec![Located::NotMined]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    assert!(
        !wait.is_finished(),
        "an unmined transaction must not fail the wait"
    );
    let calls = locator.calls();
    assert!(
        (15..=25).contains(&calls),
        "one lookup per retry tick over 20 minutes, got {calls}"
    );

    locator.set(vec![mined(140)]);
    let proof = tokio::time::timeout(Duration::from_secs(5 * 60), wait)
        .await
        .expect("resolves on the next tick")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 140);
}

/// A record re-injected at `InBlock` after the promotion event already
/// passed resolves from the wallet's applied ChainLock.
#[tokio::test(start_paused = true)]
async fn chain_lock_wait_accepts_in_block_record_covered_by_wallet_chain_lock() {
    // The SPV header at that height is the block the record names.
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: BlockHash::all_zeros(),
    }]);
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(
        locator.calls(),
        0,
        "the record answered; no lookup was needed"
    );
}

/// A record that already has a height never costs a DAPI lookup.
#[tokio::test(start_paused = true)]
async fn record_with_a_height_never_triggers_a_lookup() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 90).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(300)))
        .await
        .expect_err("the wallet's ChainLock never reaches the block");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(locator.calls(), 0);
}

/// The tx-height consensus error is told apart from the IS-signature one.
#[test]
fn transaction_height_rejection_is_recognised() {
    use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;
    use dpp::consensus::ConsensusError;

    let height_error = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
    )));
    assert!(crate::error::is_asset_lock_proof_transaction_height_invalid(&height_error));
    assert!(!crate::error::is_instant_lock_proof_invalid(&height_error));
}

/// A stalled lookup cannot push a bounded wait past its deadline.
#[tokio::test(start_paused = true)]
async fn stalled_lookup_does_not_extend_a_bounded_wait() {
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::new(HangingLocator)),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(20)))
        .await
        .expect_err("nothing can place the transaction");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert!(
        started.elapsed() <= Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

/// With less than the attempt cap left, the lookup gets only what remains.
#[tokio::test(start_paused = true)]
async fn lookup_attempt_is_capped_by_the_remaining_deadline() {
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::new(HangingLocator)),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(5)))
        .await
        .expect_err("nothing can place the transaction");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(started.elapsed(), Duration::from_secs(5));
}

/// A record promotion that lands during a stalled lookup is seen as soon
/// as the attempt cap ends the lookup.
#[tokio::test(start_paused = true)]
async fn stalled_lookup_cannot_starve_the_record_path() {
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::new(HangingLocator)),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(5)).await;

    set_record_context(
        &ctx,
        TransactionContext::InChainLockedBlock(BlockInfo::new(120, BlockHash::all_zeros(), 0)),
    )
    .await;
    ctx.notify.notify_waiters();

    // The guard outlasts the attempt cap by a second: both expire at the
    // same paused instant otherwise. The bound itself is asserted below.
    let proof = tokio::time::timeout(Duration::from_secs(16), wait)
        .await
        .expect("resolves once the stalled lookup is cut off")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 120);
    assert!(
        started.elapsed() <= Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

/// A timed-out lookup counts as `Unavailable`: the next one waits out the
/// throttle, then its answer resolves the wait.
#[tokio::test(start_paused = true)]
async fn timed_out_lookup_is_recorded_as_unavailable_and_throttled() {
    let locator = HangThenScript::new(mined(100));
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let proof = tokio::time::timeout(
        Duration::from_secs(3600),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("the second lookup resolves the wait")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);

    let times = locator.call_times();
    assert_eq!(times.len(), 2);
    assert!(
        times[1].duration_since(started) >= Duration::from_secs(20 + 30),
        "second lookup at {:?}",
        times[1].duration_since(started)
    );
}

/// A block that lacks the funding tx is no placement: the wait keeps going
/// until a later lookup verifies inclusion.
#[tokio::test(start_paused = true)]
async fn not_included_answer_keeps_waiting_until_a_verified_placement() {
    let locator = ScriptedLocator::new(vec![Located::NotIncluded { height: 100 }, mined(100)]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(3600),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("the verified placement resolves the wait")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 2);
}

/// A block whose inclusion could not be checked never backs a proof.
#[tokio::test(start_paused = true)]
async fn unverifiable_block_is_never_a_proof_height() {
    let locator = ScriptedLocator::new(vec![Located::BlockUnverifiable {
        height: 100,
        reason: "block not served".to_string(),
    }]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(locator as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(90)))
        .await
        .expect_err("an unverified block must not produce a proof");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
}

/// A placement cached before a reorg is refused once the SPV header at its
/// height is a different block, and each fresh lookup that repeats it is
/// refused the same way.
#[tokio::test(start_paused = true)]
async fn stale_placement_is_rejected_after_the_header_at_its_height_changes() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 90).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move {
        manager
            .upgrade_to_chain_lock_proof(&out_point, Some(Duration::from_secs(45)))
            .await
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(locator.calls(), 1);

    locator.set_header(100, hash(8));
    set_wallet_chain_lock(&ctx, 120).await;
    ctx.notify.notify_waiters();
    tokio::time::sleep(Duration::from_secs(30)).await;
    // Past the throttle: the next wake looks the placement up again.
    ctx.notify.notify_waiters();

    let err = tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .expect("the bounded wait ends")
        .expect("task")
        .expect_err("a placement in a block the headers no longer hold is refused");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert!(locator.calls() >= 2, "calls = {}", locator.calls());
}

/// After a header change, a lookup that re-verifies against the new block
/// resolves the wait.
#[tokio::test(start_paused = true)]
async fn reverified_placement_after_a_header_change_resolves() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 90).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move {
        manager
            .upgrade_to_chain_lock_proof(&out_point, Some(Duration::from_secs(45)))
            .await
    });
    tokio::time::sleep(Duration::from_secs(1)).await;

    locator.set_header(100, hash(8));
    set_wallet_chain_lock(&ctx, 120).await;
    ctx.notify.notify_waiters();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !wait.is_finished(),
        "the stale placement must not resolve the wait"
    );

    locator.set(vec![Located::Mined {
        height: 100,
        block_hash: hash(8),
    }]);
    tokio::time::sleep(Duration::from_secs(29)).await;
    ctx.notify.notify_waiters();

    let proof = tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .expect("resolves on the re-verified placement")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
}

/// A header missing at use time invalidates the placement, even on the
/// first use.
#[tokio::test(start_paused = true)]
async fn missing_header_at_use_time_invalidates_the_placement() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    locator.remove_header(100);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(20)))
        .await
        .expect_err("no header, no proof");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert!(locator.calls() >= 1);
}

/// An `Unavailable` answer is logged once per distinct reason.
#[tokio::test]
async fn unavailable_lookup_logs_once_per_reason() {
    let out_point = OutPoint::new(Txid::from([1; 32]), 0);
    let mut state = super::LocateState::default();

    state.record(&out_point, Located::Unavailable("a".to_string()));
    assert_eq!(state.logged_unavailable_reason.as_deref(), Some("a"));
    state.record(&out_point, Located::Unavailable("a".to_string()));
    assert_eq!(state.logged_unavailable_reason.as_deref(), Some("a"));
    state.record(&out_point, Located::Unavailable("b".to_string()));
    assert_eq!(state.logged_unavailable_reason.as_deref(), Some("b"));
}

/// A stalled header read cannot push a bounded wait past its deadline.
#[tokio::test(start_paused = true)]
async fn stalled_header_read_does_not_extend_a_bounded_wait() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    locator.stall_headers(true);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(5)))
        .await
        .expect_err("the header was never read");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(started.elapsed(), Duration::from_secs(5));
}

/// A stalled header read keeps the placement: once the store answers, the
/// same placement resolves the wait without a second lookup.
#[tokio::test(start_paused = true)]
async fn stalled_header_read_keeps_the_placement_and_resolves_when_headers_answer() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    locator.stall_headers(true);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(70)).await;
    assert!(
        !wait.is_finished(),
        "a header that never answers resolves nothing"
    );
    locator.stall_headers(false);

    let proof = tokio::time::timeout(Duration::from_secs(600), wait)
        .await
        .expect("the next header read resolves the wait")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1, "the cached placement was reused");
}

/// A record promotion that lands during a stalled header read is seen as
/// soon as the read gives up.
#[tokio::test(start_paused = true)]
async fn stalled_header_read_cannot_starve_the_record_path() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    locator.stall_headers(true);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let started = tokio::time::Instant::now();
    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(2)).await;

    set_record_context(
        &ctx,
        TransactionContext::InChainLockedBlock(BlockInfo::new(120, BlockHash::all_zeros(), 0)),
    )
    .await;
    ctx.notify.notify_waiters();

    let proof = tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("resolves once the stalled read is cut off")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 120);
    assert!(
        started.elapsed() <= Duration::from_secs(6),
        "{:?}",
        started.elapsed()
    );
}

/// A record whose block the SPV headers contradict is not used; the
/// lookup decides instead.
#[tokio::test(start_paused = true)]
async fn in_block_record_with_a_divergent_spv_header_is_not_used() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(2),
    }]);
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("the lookup resolves it")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(
        locator.calls(),
        1,
        "the record was refused, so the lookup ran"
    );
}

/// With no header stored at the record's height there is nothing to
/// contradict it, so the record still resolves the wait.
#[tokio::test(start_paused = true)]
async fn in_block_record_with_no_stored_header_still_resolves() {
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        None,
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
}

/// The tracked row as it stands.
async fn tracked_row(ctx: &Ctx) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("row")
        .clone()
}

/// A ChainLock proof at `height` for the fixture's outpoint.
fn chain_proof_at(ctx: &Ctx, height: u32) -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: height,
        out_point: ctx.out_point,
    })
}

/// Put the row on `proof` at `ChainLocked`, as a submit would have left it.
async fn persist_chain_proof(ctx: &Ctx, proof: AssetLockProof) {
    ctx.manager
        .advance_asset_lock_status(&ctx.out_point, AssetLockStatus::ChainLocked, Some(proof))
        .await
        .expect("advance");
}

/// Platform's "the tx is not at that height" rejection.
fn height_rejection() -> dash_sdk::Error {
    use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;
    use dpp::consensus::ConsensusError;

    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
    )))
}

/// A rejection that says nothing about the proof's height.
fn unrelated_rejection() -> dash_sdk::Error {
    use dpp::consensus::basic::identity::InvalidInstantAssetLockProofSignatureError;
    use dpp::consensus::ConsensusError;

    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()),
    )))
}

/// A Chain proof rejected on the first submit — one loaded from the row,
/// not built by this attempt — falls back to the record's InstantSend proof.
#[tokio::test]
async fn persisted_chain_proof_rejected_on_first_submit_falls_back_to_the_record_instant_proof() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    let submitted = chain_proof_at(&ctx, 100);
    persist_chain_proof(&ctx, submitted.clone()).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
    assert!(matches!(row.proof, Some(AssetLockProof::Instant(_))));
}

/// With no local finality to fall back on, the row drops to `Broadcast`
/// with no proof, which is the arm that rebuilds one.
#[tokio::test]
async fn persisted_chain_proof_rejected_without_a_local_proof_reverts_to_broadcast() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    let submitted = chain_proof_at(&ctx, 100);
    persist_chain_proof(&ctx, submitted.clone()).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::Broadcast);
    assert!(row.proof.is_none(), "the refused proof must not survive");
}

/// When the record supports a different Chain proof, that one replaces the
/// refused proof and the row stays `ChainLocked`.
#[tokio::test]
async fn rejected_chain_proof_is_replaced_by_the_records_chain_proof() {
    let ctx = ctx(
        TransactionContext::InChainLockedBlock(BlockInfo::new(140, BlockHash::all_zeros(), 0)),
        Network::Testnet,
        None,
    )
    .await;
    let submitted = chain_proof_at(&ctx, 100);
    persist_chain_proof(&ctx, submitted.clone()).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// Only a Chain submission rejected for its height is invalidated.
#[tokio::test]
async fn invalidation_ignores_instant_submissions_and_other_errors() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    let submitted = chain_proof_at(&ctx, 100);
    persist_chain_proof(&ctx, submitted.clone()).await;

    ctx.manager
        .invalidate_rejected_chain_proof(
            &ctx.out_point,
            &ctx.instant_proof.clone(),
            &height_rejection(),
        )
        .await;
    assert_eq!(tracked_row(&ctx).await.status, AssetLockStatus::ChainLocked);

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &unrelated_rejection())
        .await;
    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 100);
}

/// A row that has moved off `ChainLocked` is left alone.
#[tokio::test]
async fn invalidation_leaves_a_row_that_moved_off_chain_locked() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    let submitted = chain_proof_at(&ctx, 100);

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
    assert!(matches!(row.proof, Some(AssetLockProof::Instant(_))));
}

/// The predicate: a Chain submission plus a height rejection, nothing else.
#[test]
fn rejected_chain_proof_needs_invalidation_only_for_a_chain_height_rejection() {
    type Manager = AssetLockManager<AlwaysRejectedBroadcaster>;

    let chain = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point: OutPoint::new(Txid::from([0x5a; 32]), 0),
    });
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        },
        0,
    ));

    assert!(Manager::rejected_chain_proof_needs_invalidation(
        &chain,
        &height_rejection()
    ));
    assert!(!Manager::rejected_chain_proof_needs_invalidation(
        &instant,
        &height_rejection()
    ));
    assert!(!Manager::rejected_chain_proof_needs_invalidation(
        &chain,
        &unrelated_rejection()
    ));
}

/// The IS-timeout fallback persists the proof it rebuilt before deriving
/// the path, so the resume it runs takes the already-final arm instead of
/// re-entering the proof wait that just timed out.
#[tokio::test(start_paused = true)]
async fn is_timeout_fallback_persists_the_rebuilt_chain_proof_before_deriving_the_path() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::Broadcast,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;

    // A proof wait would burn minutes; this must not.
    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(30),
        ctx.manager
            .resolve_chain_proof_after_is_timeout(&ctx.out_point, None),
    )
    .await
    .expect("the persisted proof short-circuits the resume's proof wait")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// A resumed row whose record is still in memory but has no height (SPV
/// never saw its block) completes through the lookup.
#[tokio::test(start_paused = true)]
async fn should_complete_a_cleared_row_with_a_heightless_record_through_the_lookup() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row(&locator).await;

    let resolution = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point: ctx.out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            None,
            &ctx.signer,
            None,
        ),
    )
    .await
    .expect("the lookup settles the resume")
    .expect("resolution");

    let proof = match resolution {
        FundingResolution::Resolved(resolved) => resolved.proof,
        FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
    };
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// While the wallet's ChainLock is below the looked-up block, the resume's
/// bounded wait expires into the IS-timeout outcome, and the ChainLock
/// fallback builds and persists the proof once the ChainLock covers it.
#[tokio::test(start_paused = true)]
async fn should_hand_a_cleared_row_to_the_chain_lock_fallback_while_the_chain_lock_is_short() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row(&locator).await;
    set_ok_wallet_chain_lock(&ctx, 130).await;

    let resolution = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point: ctx.out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            None,
            &ctx.signer,
            None,
        ),
    )
    .await
    .expect("the bounded wait expires")
    .expect("resolution");
    let out_point = match resolution {
        FundingResolution::IsTimeout { out_point } => out_point,
        FundingResolution::Resolved(_) => panic!("the ChainLock does not cover the block"),
    };

    set_ok_wallet_chain_lock(&ctx, 150).await;
    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager
            .resolve_chain_proof_after_is_timeout(&out_point, None),
    )
    .await
    .expect("the ChainLock wait resolves once the ChainLock covers the block")
    .expect("the lookup rebuilds the proof");
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// Remove the funding record from memory; `OkCtx`'s persister keeps none.
async fn drop_funding_record(ctx: &OkCtx) {
    let mut wm = ctx.wallet_manager.write().await;
    let info = wm
        .get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet must remain registered");
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .remove(&ctx.out_point.txid)
        .expect("the fixture holds the funding record");
}

/// A `RecoveredFromChain` row whose Chain proof Platform refused for its
/// height takes the record's different Chain proof and keeps its status.
#[tokio::test]
async fn should_replace_a_recovered_rows_rejected_proof_with_the_records_and_keep_its_status() {
    let ctx = ok_ctx(
        TransactionContext::InChainLockedBlock(BlockInfo::new(140, BlockHash::all_zeros(), 0)),
        AssetLockStatus::RecoveredFromChain,
        None,
        None,
    )
    .await;
    let rejected = recovered_chain_proof(&ctx, 100).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
        .await;

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// Put a Chain proof at `height` on `ctx`'s `RecoveredFromChain` row.
async fn recovered_chain_proof(ctx: &OkCtx, height: u32) -> AssetLockProof {
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: height,
        out_point: ctx.out_point,
    });
    ctx.manager
        .advance_asset_lock_status(
            &ctx.out_point,
            AssetLockStatus::RecoveredFromChain,
            Some(proof.clone()),
        )
        .await
        .expect("advance");
    proof
}

/// With no other Chain proof in the record (an InstantSend record, or one
/// at the refused height), the refused proof is cleared off the
/// `RecoveredFromChain` row, which keeps its status.
#[tokio::test]
async fn should_clear_a_recovered_rows_rejected_proof_when_the_record_offers_no_other() {
    for (context, label) in [
        (instant_send_context(), "InstantSend record"),
        (
            TransactionContext::InChainLockedBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
            "record at the refused height",
        ),
    ] {
        let ctx = ok_ctx(context, AssetLockStatus::RecoveredFromChain, None, None).await;
        let rejected = recovered_chain_proof(&ctx, 100).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
            .await;

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain, "{label}");
        assert!(
            row.proof.is_none(),
            "{label}: the refused proof must not survive"
        );
    }
}

/// A cleared `RecoveredFromChain` row whose record cannot prove it is
/// rebuilt through the lookup on the next resume and keeps its status.
#[tokio::test(start_paused = true)]
async fn should_rebuild_a_recovered_rows_rejected_proof_through_the_lookup() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::RecoveredFromChain,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    let rejected = recovered_chain_proof(&ctx, 100).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
        .await;
    let cleared = ok_tracked_row(&ctx).await;
    assert_eq!(cleared.status, AssetLockStatus::RecoveredFromChain);
    assert!(
        cleared.proof.is_none(),
        "the refused proof must not survive"
    );

    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resume_asset_lock(&ctx.out_point, None),
    )
    .await
    .expect("the lookup settles the resume")
    .expect("the lookup places the transaction");
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// A cleared `RecoveredFromChain` row whose record is InstantSend resumes
/// with a ChainLock proof only, from the lookup.
#[tokio::test(start_paused = true)]
async fn should_resume_a_cleared_recovered_row_with_an_instant_send_record_on_a_chain_proof() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        instant_send_context(),
        AssetLockStatus::RecoveredFromChain,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    let rejected = recovered_chain_proof(&ctx, 100).await;
    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
        .await;
    assert!(ok_tracked_row(&ctx).await.proof.is_none());

    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resume_asset_lock(&ctx.out_point, None),
    )
    .await
    .expect("the lookup settles the resume")
    .expect("the lookup places the transaction");
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// A row whose rejected ChainLock proof the invalidator cleared, with no
/// funding record anywhere: evicted from memory, and a persister that
/// keeps none answers `Ok(None)`. The wallet's ChainLock is at 150.
async fn cleared_row_without_a_record(locator: &Arc<ScriptedLocator>) -> OkCtx {
    let ctx = cleared_row(locator).await;
    drop_funding_record(&ctx).await;
    ctx
}

/// A row whose rejected ChainLock proof the invalidator cleared, its
/// funding record still in memory at `Mempool`. The wallet's ChainLock is
/// at 150.
async fn cleared_row(locator: &Arc<ScriptedLocator>) -> OkCtx {
    let rejected = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point: OutPoint::new(Txid::from([0x5a; 32]), 0),
    });
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::ChainLocked,
        Some(rejected.clone()),
        Some(Arc::clone(locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
        .await;
    let cleared = ok_tracked_row(&ctx).await;
    assert_eq!(cleared.status, AssetLockStatus::Broadcast);
    assert!(cleared.proof.is_none());
    ctx
}

/// With no record to resolve from, the existing-lock resume's proof wait
/// looks the transaction up and builds the proof at the height the lookup
/// verifies.
#[tokio::test(start_paused = true)]
async fn should_rebuild_a_cleared_proof_through_the_lookup_when_no_record_is_kept() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;

    let resolution = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point: ctx.out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            None,
            &ctx.signer,
            None,
        ),
    )
    .await
    .expect("the lookup settles the resume")
    .expect("resolution");

    let proof = match resolution {
        FundingResolution::Resolved(resolved) => resolved.proof,
        FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
    };
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// The generic resume behind the host's resume and launch catch-up, with
/// and without a caller bound, completes the same row through the lookup
/// and attaches the proof to the row.
#[tokio::test(start_paused = true)]
async fn should_complete_a_cleared_row_through_the_lookup_on_the_generic_resume() {
    for timeout in [None, Some(Duration::from_secs(300))] {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row_without_a_record(&locator).await;

        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resume_asset_lock(&ctx.out_point, timeout),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("the lookup places the transaction");
        assert_eq!(chain_proof_height(proof), 140, "timeout {timeout:?}");

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }
}

/// A zero-bound resume is a local probe: its expired wait makes no lookup.
#[tokio::test(start_paused = true)]
async fn should_not_look_up_a_cleared_row_on_a_zero_bound_resume() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;

    let err = ctx
        .manager
        .resume_asset_lock(&ctx.out_point, Some(Duration::ZERO))
        .await
        .expect_err("no record and no lookup support a proof");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(locator.calls(), 0);
    assert_eq!(
        ok_tracked_row(&ctx).await.status,
        AssetLockStatus::Broadcast
    );
}

/// A fresh lock's proof wait reads the record only: before the record
/// exists it makes no lookup, though one would place the transaction.
#[tokio::test(start_paused = true)]
async fn should_not_look_up_a_lock_whose_proof_wait_is_not_a_resume() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;

    let err = ctx
        .manager
        .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(300)))
        .await
        .expect_err("no record supports a proof");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(locator.calls(), 0);
}

/// A proof-less `RecoveredFromChain` row whose record is gone too completes
/// through the lookup and keeps its status.
#[tokio::test(start_paused = true)]
async fn should_complete_a_proofless_recovered_row_without_a_record_through_the_lookup() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::RecoveredFromChain,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    drop_funding_record(&ctx).await;

    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resume_asset_lock(&ctx.out_point, None),
    )
    .await
    .expect("the lookup settles the resume")
    .expect("the lookup places the transaction");
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
}

/// With no record, a placement the SPV headers contradict never becomes a
/// proof: the wait runs out its bound.
#[tokio::test(start_paused = true)]
async fn should_not_build_a_proof_from_a_contradicted_placement_when_no_record_is_kept() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    locator.set_header(140, hash(2));
    let ctx = cleared_row_without_a_record(&locator).await;

    let err = ctx
        .manager
        .wait_for_resumed_proof(&ctx.out_point, Some(Duration::from_secs(90)))
        .await
        .expect_err("the headers hold a different block at the placed height");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert!(locator.calls() >= 1, "the placement was looked up");
}

/// With no record, a placement above the wallet's ChainLock keeps the wait
/// parked; it resolves on a later round once the ChainLock covers the
/// block, reusing the placement.
#[tokio::test(start_paused = true)]
async fn should_build_the_proof_once_the_chain_lock_reaches_a_placement_when_no_record_is_kept() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;
    set_ok_wallet_chain_lock(&ctx, 130).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move { manager.wait_for_resumed_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        !wait.is_finished(),
        "the wallet's ChainLock is below the block"
    );

    set_ok_wallet_chain_lock(&ctx, 150).await;
    let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
        .await
        .expect("resolves on the retry tick once the ChainLock covers the block")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 140);
    assert_eq!(locator.calls(), 1);
}

/// dash-spv applies a ChainLock it deferred during initial sync without a
/// lock event; a resumed wait still sees it cover the record's block.
#[tokio::test(start_paused = true)]
async fn should_resume_on_a_chain_lock_applied_without_a_lock_event() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::InBlock(BlockInfo::new(140, hash(7), 0)),
        AssetLockStatus::InstantSendLocked,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 130).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move {
        manager
            .wait_for_resumed_proof(&out_point, Some(Duration::from_secs(30)))
            .await
    });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        !wait.is_finished(),
        "the wallet's ChainLock is below the block"
    );

    set_ok_wallet_chain_lock(&ctx, 150).await;
    let proof = wait
        .await
        .expect("task")
        .expect("a recheck sees the ChainLock before the bound");
    assert_eq!(chain_proof_height(proof), 140);
    assert_eq!(locator.calls(), 0, "the record settles it, not a lookup");
}

/// Reconstruction attaches a ChainLock proof to the tracked row after the
/// ChainLock evicted the funding record, without a lock event; a resumed
/// wait the lookup cannot settle returns that proof.
#[tokio::test(start_paused = true)]
async fn should_resume_with_a_proof_attached_to_the_row_while_waiting() {
    let locator = ScriptedLocator::new(vec![Located::Unavailable("no DAPI".to_string())]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::InstantSendLocked,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    drop_funding_record(&ctx).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move {
        manager
            .wait_for_resumed_proof(&out_point, Some(Duration::from_secs(30)))
            .await
    });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!wait.is_finished(), "nothing places the transaction yet");

    let attached = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 150,
        out_point,
    });
    {
        let mut wm = ctx.wallet_manager.write().await;
        let row = wm
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .get_mut(&out_point)
            .expect("row");
        row.status = AssetLockStatus::RecoveredFromChain;
        row.proof = Some(attached.clone());
    }
    let proof = wait
        .await
        .expect("task")
        .expect("a recheck finds the attached proof before the bound");
    assert_eq!(proof, attached);
}

/// Runs reconstruction's enrichment for a ChainLock at 150 that promoted the
/// lock's transaction, as after the ChainLock evicted its record. Returns the
/// proof it attached.
async fn reclassify_as_recovered(ctx: &OkCtx) -> AssetLockProof {
    let promoted = BTreeMap::from([(
        AccountType::AssetLockShieldedAddressTopUp,
        vec![ctx.out_point.txid],
    )]);
    enrich_tracked_asset_locks_from_chain_lock(&ctx.wallet_manager, &ctx.wallet_id, 150, &promoted)
        .await;
    let wm = ctx.wallet_manager.read().await;
    let row = &wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .tracked_asset_locks[&ctx.out_point];
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    row.proof
        .clone()
        .expect("enrichment attaches a ChainLock proof")
}

async fn row_status(ctx: &OkCtx) -> AssetLockStatus {
    ctx.wallet_manager
        .read()
        .await
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet must remain registered")
        .tracked_asset_locks[&ctx.out_point]
        .status
        .clone()
}

/// A resumable lock whose record is gone and whose transaction the lookup
/// cannot place, under a ChainLock at 150.
async fn unplaceable_resumed_lock() -> OkCtx {
    let locator = ScriptedLocator::new(vec![Located::Unavailable("no DAPI".to_string())]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::InstantSendLocked,
        None,
        Some(locator as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    drop_funding_record(&ctx).await;
    ctx
}

/// Nothing spends an automatic catch-up's proof, so a lock reconstruction
/// marks `RecoveredFromChain` while the catch-up waits is not put back in
/// flight as `ChainLocked`.
#[tokio::test(start_paused = true)]
async fn should_keep_a_recovery_classification_made_during_an_automatic_catch_up() {
    let ctx = Arc::new(unplaceable_resumed_lock().await);
    let caught_up = {
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move {
            ctx.manager
                .catch_up_asset_lock(&ctx.out_point, Some(Duration::from_secs(30)))
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(10)).await;
    let attached = reclassify_as_recovered(&ctx).await;

    let (proof, _path) = caught_up
        .await
        .expect("task")
        .expect("the catch-up finds the attached proof")
        .expect("an InstantSend-locked lock needs no send to be caught up");
    assert_eq!(proof, attached);
    assert_eq!(row_status(&ctx).await, AssetLockStatus::RecoveredFromChain);
}

/// An explicit resume's caller spends the proof, so its write still wins
/// over a recovery classification made while it waited.
#[tokio::test(start_paused = true)]
async fn should_advance_a_row_reclassified_during_an_explicit_resume() {
    let ctx = Arc::new(unplaceable_resumed_lock().await);
    let resumed = {
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move {
            ctx.manager
                .resume_asset_lock(&ctx.out_point, Some(Duration::from_secs(30)))
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(10)).await;
    reclassify_as_recovered(&ctx).await;

    resumed
        .await
        .expect("task")
        .expect("the resume finds the attached proof");
    assert_eq!(row_status(&ctx).await, AssetLockStatus::ChainLocked);
}

/// A proof attached after a resumed wait's last recheck but before its
/// deadline is still returned.
#[tokio::test(start_paused = true)]
async fn should_resume_with_a_proof_attached_after_the_last_recheck() {
    let ctx = Arc::new(unplaceable_resumed_lock().await);
    let wait = {
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move {
            ctx.manager
                .wait_for_resumed_proof(&ctx.out_point, Some(Duration::from_secs(7)))
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(6)).await;
    let attached = reclassify_as_recovered(&ctx).await;

    let proof = wait
        .await
        .expect("task")
        .expect("the deadline re-read finds the attached proof");
    assert_eq!(proof, attached);
}

/// `wait_for_proof` refuses a record the SPV headers contradict, exactly
/// as the ChainLock wait does.
#[tokio::test(start_paused = true)]
async fn wait_for_proof_does_not_build_a_chain_proof_from_a_contradicted_record() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    locator.set_header(100, hash(2));
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(90)))
        .await
        .expect_err("the record's block is not the one the headers hold");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
}

/// A record matching the SPV header still produces a proof in
/// `wait_for_proof` — the check refuses contradiction, not the path.
#[tokio::test(start_paused = true)]
async fn in_block_record_matching_the_spv_header_still_yields_a_proof_in_wait_for_proof() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(1),
    }]);
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager.wait_for_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
}

/// The invalidator's zero-timeout probe goes through the same check, so a
/// contradicted record cannot supply the replacement proof.
#[tokio::test]
async fn invalidation_does_not_replace_a_rejected_proof_from_a_contradicted_record() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    locator.set_header(140, hash(2));
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(140, hash(1), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;
    let submitted = chain_proof_at(&ctx, 100);
    persist_chain_proof(&ctx, submitted.clone()).await;

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::Broadcast);
    assert!(
        row.proof.is_none(),
        "a contradicted record must not supply a replacement proof"
    );
}

/// An unreadable header store is not "no header": the record is not
/// accepted on the strength of a read that failed.
#[tokio::test(start_paused = true)]
async fn unreadable_header_does_not_accept_an_in_block_record() {
    let locator = ScriptedLocator::new(vec![mined(100)]);
    locator.set_header_unreadable(100);
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(90)))
        .await
        .expect_err("an unread header establishes nothing");
    assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    assert_eq!(locator.calls(), 0, "the record was pending, not refused");
}

/// An unreadable header keeps a cached placement; once the store answers,
/// the same placement resolves the wait.
#[tokio::test(start_paused = true)]
async fn unreadable_header_keeps_the_placement_and_resolves_when_readable() {
    let locator = ScriptedLocator::new(vec![Located::Mined {
        height: 100,
        block_hash: hash(7),
    }]);
    locator.set_header_unreadable(100);
    let ctx = ctx(
        instant_send_context(),
        Network::Testnet,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait =
        tokio::spawn(async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(70)).await;
    assert!(!wait.is_finished(), "an unread header resolves nothing");

    locator.set_header(100, hash(7));
    let proof = tokio::time::timeout(Duration::from_secs(600), wait)
        .await
        .expect("the readable header resolves the wait")
        .expect("task")
        .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1, "the cached placement was reused");
}

/// A host with no SPV header source at all still resolves a covered
/// `InBlock` record — the compatibility path.
#[tokio::test(start_paused = true)]
async fn no_header_source_still_accepts_a_covered_in_block_record() {
    let ctx = ctx(
        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
        Network::Testnet,
        None,
    )
    .await;
    set_wallet_chain_lock(&ctx, 150).await;

    let proof = tokio::time::timeout(
        Duration::from_secs(1),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .expect("resolves without waiting")
    .expect("proof");
    assert_eq!(chain_proof_height(proof), 100);
}

/// Without `keep-finalized-transactions` (the shipped default) a
/// chainlock promotion evicts the funding record from memory, and the
/// persisted copy stays `InBlock` (per-record promotions are not mirrored
/// to the store). The IS→CL fallback must still build the chain proof at
/// once from that copy: a stuck lock whose IS proof cannot be submitted
/// is only consumable this way. With the feature the record stays in
/// memory and the same proof comes from it, so the test runs in both
/// configurations.
mod evicted_record {
    use super::*;
    use crate::wallet::asset_lock::sync::proof::funding_tx_record;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    #[tokio::test]
    async fn should_build_the_chain_proof_after_a_chain_lock_evicts_the_record() {
        let in_block = TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0));
        let ctx = ctx_with_persister(in_block, Network::Testnet, None, |record| {
            Arc::new(FakeRecordStore::with_records([record.clone()]))
        })
        .await;
        {
            let mut wm = ctx.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&ctx.wallet_id)
                .expect("wallet must remain registered");
            info.apply_chain_lock(ChainLock {
                block_height: 100,
                block_hash: BlockHash::all_zeros(),
                signature: BLSSignature::from([0u8; 96]),
            });
            assert_eq!(
                funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none(),
                cfg!(not(feature = "keep-finalized-transactions")),
                "the chainlock promotion evicts the record unless finalized records are kept",
            );
        }

        let proof = tokio::time::timeout(
            Duration::from_secs(5),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting for another chain lock")
        .expect("upgrade");

        assert_eq!(chain_proof_height(proof), 100);
    }

    /// The same eviction with a backend that keeps no transaction records
    /// (`Ok(None)` from the lookup): the mined-height locator places the
    /// transaction, and the proof is built at that height. With
    /// `keep-finalized-transactions` the record is never evicted.
    #[cfg(not(feature = "keep-finalized-transactions"))]
    #[tokio::test]
    async fn should_build_the_chain_proof_from_the_locator_when_no_record_is_kept() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let in_block = TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0));
        let ctx = ctx_with_persister(
            in_block,
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
            |_| Arc::new(FakeRecordStore::with_records([])),
        )
        .await;
        {
            let mut wm = ctx.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&ctx.wallet_id)
                .expect("wallet must remain registered");
            info.apply_chain_lock(ChainLock {
                block_height: 150,
                block_hash: BlockHash::all_zeros(),
                signature: BLSSignature::from([0u8; 96]),
            });
            assert!(
                funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none(),
                "the chainlock promotion evicts the record"
            );
        }

        // Without a record the proof is passed through, not upgraded.
        assert_eq!(
            ctx.manager
                .validate_or_upgrade_proof(ctx.instant_proof.clone(), 0, &ctx.out_point)
                .await
                .expect("no record is not an error"),
            ctx.instant_proof
        );

        let proof = tokio::time::timeout(
            Duration::from_secs(5),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting for another chain lock")
        .expect("upgrade");

        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 1);
    }
}
