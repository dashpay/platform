use crate::test_support::prelude::*;
use dpp::consensus::{
    basic::identity::InvalidAssetLockProofTransactionHeightError, ConsensusError,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};

use async_trait::async_trait;

use dpp::prelude::Identifier;

use dashcore::{
    bls_sig_utils::BLSSignature, ephemerealdata::chain_lock::ChainLock, BlockHash, InstantLock,
    OutPoint, TxIn, Txid,
};
use dpp::{
    identity::state_transition::asset_lock_proof::{
        chain::ChainAssetLockProof, InstantAssetLockProof,
    },
    prelude::AssetLockProof,
};
use key_wallet::{
    managed_account::transaction_record::{TransactionDirection, TransactionRecord},
    transaction_checking::TransactionType,
    wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
};
use tokio::sync::{Notify, RwLock};

use super::LOCATE_RETRY_INTERVAL;
use crate::{
    changeset::{ClientWalletStartState, IdentityManagerStartState},
    test_support::{
        test_platform_wallet_manager, AlwaysOkBroadcaster, AlwaysRejectedBroadcaster,
        NoopTestEventHandler, NoopTestPersister, RecordingPersister, TEST_PLATFORM_WALLET_MNEMONIC,
    },
    wallet::asset_lock::{
        manager::AssetLockManager,
        orchestration::{AssetLockFunding, FundingResolution},
        sync::{
            locate::{HeaderLookup, Located, MinedHeightLocator},
            proof::tests::FakeRecordStore,
        },
        tracked::{AssetLockStatus, TrackedAssetLock},
    },
    PaymentDelivery,
};

fn hash(byte: u8) -> BlockHash {
    BlockHash::from_byte_array([byte; 32])
}

fn mined(height: u32) -> Located {
    Located::Mined {
        height,
        block_hash: hash(7),
    }
}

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
    fn new(script: Vec<Located>) -> Arc<Self> {
        assert!(!script.is_empty());
        Arc::new(Self {
            headers: Mutex::new(headers_for(&script)),
            script: Mutex::new(script),
            calls: AtomicUsize::new(0),
            stall_headers: AtomicBool::new(false),
        })
    }

    fn stall_headers(&self, stalled: bool) {
        self.stall_headers.store(stalled, Ordering::SeqCst);
    }

    fn set(&self, script: Vec<Located>) {
        self.headers.lock().unwrap().extend(headers_for(&script));
        *self.script.lock().unwrap() = script;
    }

    fn set_header(&self, height: u32, hash: BlockHash) {
        self.headers
            .lock()
            .unwrap()
            .insert(height, HeaderLookup::Found(hash));
    }

    fn remove_header(&self, height: u32) {
        self.headers.lock().unwrap().remove(&height);
    }

    fn set_header_unreadable(&self, height: u32) {
        self.headers.lock().unwrap().insert(
            height,
            HeaderLookup::Unreadable("scripted read failure".to_string()),
        );
    }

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
    fn new(answer: Located) -> Arc<Self> {
        Arc::new(Self {
            answer,
            call_times: Mutex::new(Vec::new()),
        })
    }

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
    instant_proof: AssetLockProof,
}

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

async fn ctx_with_persister(
    context: TransactionContext,
    sdk_network: Network,
    locator: Option<Arc<dyn MinedHeightLocator>>,
    persister: impl FnOnce(&TransactionRecord) -> Arc<dyn PlatformWalletPersistence>,
) -> Ctx {
    let (wallet_manager, wallet_id, _generation, _signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(sdk_network)
            .with_initial_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    );
    let notify = Arc::new(Notify::new());

    let transaction = fixtures::transaction(
        1,
        vec![TxIn {
            previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
            ..Default::default()
        }],
        Vec::new(),
    );
    let out_point = OutPoint::new(transaction.txid(), 0);
    let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        transaction.clone(),
        0,
    ));
    let record = TransactionRecord::new(
        transaction.clone(),
        fixtures::BIP44,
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
        crate::test_support::wallet_generation(&wallet_manager, &wallet_id),
    );
    if let Some(locator) = locator {
        manager = manager.with_mined_height_locator(locator);
    }
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

async fn ok_ctx(
    context: TransactionContext,
    status: AssetLockStatus,
    proof: Option<AssetLockProof>,
    locator: Option<Arc<dyn MinedHeightLocator>>,
) -> OkCtx {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let mut manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysOkBroadcaster),
        WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
        Arc::clone(&generation),
    );
    if let Some(locator) = locator {
        manager = manager.with_mined_height_locator(locator);
    }

    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    let record = TransactionRecord::new(
        transaction.clone(),
        fixtures::BIP44,
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

async fn ok_tracked_row(ctx: &OkCtx) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap()
        .clone()
}

async fn set_ok_wallet_chain_lock(ctx: &OkCtx, height: u32) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.info_mut(&ctx.wallet_id)
        .core_wallet
        .metadata
        .last_applied_chain_lock = Some(ChainLock {
        block_height: height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    });
}

async fn set_wallet_chain_lock(ctx: &Ctx, height: u32) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.info_mut(&ctx.wallet_id)
        .core_wallet
        .metadata
        .last_applied_chain_lock = Some(ChainLock {
        block_height: height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    });
}

async fn set_record_context(ctx: &Ctx, context: TransactionContext) {
    let mut wm = ctx.wallet_manager.write().await;
    wm.info_mut(&ctx.wallet_id)
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .get_mut(&ctx.out_point.txid)
        .unwrap()
        .update_context(context);
}

fn instant_send_context() -> TransactionContext {
    TransactionContext::InstantSend(InstantLock::default())
}

fn chain_proof_height(proof: AssetLockProof) -> u32 {
    match proof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height,
            ..
        }) => core_chain_locked_height,
        other => panic!("expected a ChainLock proof, got {other:?}"),
    }
}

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
    .unwrap()
    .unwrap();

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(row.proof, Some(proof.clone()));
    assert_eq!(chain_proof_height(proof.clone()), 100);

    let stored = store.stored.lock().unwrap();
    let entry = stored
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .find_map(|locks| locks.asset_locks.get(&ctx.out_point))
        .unwrap();
    assert_eq!(entry.status, AssetLockStatus::ChainLocked);
    assert_eq!(entry.proof, Some(proof));
}

mod chain_lock_fallback_submit {
    use super::*;
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
    use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
    use std::collections::VecDeque;

    fn oversized() -> dash_sdk::Error {
        ConsensusError::from(StateTransitionMaxSizeExceededError::new(20_481, 20_480)).into()
    }

    type Call = (AssetLockProof, bool);

    type Outcome = Result<(Result<u32, dash_sdk::Error>, AssetLockProof), PlatformWalletError>;

    async fn run(script: Vec<Result<u32, dash_sdk::Error>>) -> (Ctx, Outcome, Vec<Call>) {
        run_within(script, Duration::from_secs(5), |ctx| {
            ctx.instant_proof.clone()
        })
        .await
    }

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
            let result = script.lock().unwrap().pop_front().unwrap();
            async move { result }
        };
        let result = tokio::time::timeout(
            bound,
            ctx.manager
                .submit_with_chain_lock_fallback(first, None, None, "test", submit),
        )
        .await
        .unwrap();
        let calls = calls.into_inner().unwrap();
        (ctx, result, calls)
    }

    #[tokio::test(start_paused = true)]
    async fn should_resubmit_an_archive_shortfall_with_the_persisted_chain_proof() {
        let refusal = ConsensusError::from(IdentityInsufficientBalanceError::new(
            Identifier::default(),
            500_000_000,
            500_000_001,
        ));
        let (ctx, result, calls) = run(vec![Err(refusal.into()), Ok(7)]).await;

        let (submitted, effective) = result.unwrap();
        assert_eq!(submitted.unwrap(), 7);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], (ctx.instant_proof, false));
        assert_matches!(&effective, AssetLockProof::Chain(chain) if chain.out_point == ctx.out_point);
        assert_eq!(calls[1], (effective, true));
    }

    #[tokio::test(start_paused = true)]
    async fn should_resubmit_a_size_refusal_with_the_persisted_chain_proof() {
        let (ctx, result, calls) = run(vec![Err(oversized()), Ok(7)]).await;

        let (submitted, effective) = result.unwrap();
        assert_eq!(submitted.unwrap(), 7);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], (ctx.instant_proof.clone(), false));
        assert_matches!(
            &calls[1].0,
            AssetLockProof::Chain(chain) if chain.out_point == ctx.out_point);
        assert!(calls[1].1);
        assert_eq!(effective, calls[1].0);
    }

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
        let (submitted, _) = result.unwrap();
        let error = submitted.unwrap_err();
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

    fn cl_height_too_low() -> dash_sdk::Error {
        use dpp::consensus::basic::identity::InvalidAssetLockProofCoreChainHeightError;
        use dpp::consensus::basic::BasicError;
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::BasicError(BasicError::InvalidAssetLockProofCoreChainHeightError(
                InvalidAssetLockProofCoreChainHeightError::new(100, 99),
            )),
        )))
    }

    fn held_lock(error: dash_sdk::Error, calls: &[Call]) -> Option<OutPoint> {
        let out_point = crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0);
        crate::wallet::asset_lock::orchestration::hold_resumable_lock(
            PlatformWalletError::Sdk(error),
            Some(out_point),
        )
        .held_asset_lock()
    }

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
        assert_eq!(calls[0].0, chain_proof);
        assert_eq!(calls[1].0, chain_proof);
        let error = result.unwrap().0.unwrap_err();
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(held_lock(error, &calls), None);
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_a_never_sent_first_attempt_resumable() {
        let (_ctx, result, calls) = run(vec![Err(key_unavailable())]).await;

        assert_eq!(calls.len(), 1);
        let error = result.unwrap().0.unwrap_err();
        assert!(!error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(
            held_lock(error, &calls),
            Some(crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_leave_the_lock_resumable_when_the_chain_proof_resubmit_fails() {
        let (ctx, result, calls) = run(vec![
            Err(oversized()),
            Err(dash_sdk::Error::Generic("transport failure".into())),
        ])
        .await;

        let (submitted, effective) = result.unwrap();
        assert!(submitted.is_err());
        assert_eq!(calls.len(), 2);
        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(row.proof, Some(effective));
    }
}

#[tokio::test(start_paused = true)]
async fn should_end_funded_proof_waits_when_the_registration_is_replaced() {
    let (manager, id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&id).await;
    let row = ok_tracked_row(
        &ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::Broadcast,
            None,
            None,
        )
        .await,
    )
    .await;
    let out_point = row.out_point;
    wallet
        .core()
        .write_info()
        .await
        .unwrap()
        .tracked_asset_locks
        .insert(out_point, row.clone());
    let locks = wallet
        .asset_locks()
        .shared_handle()
        .with_mined_height_locator(ScriptedLocator::new(vec![mined(140)]));
    let mut chain = Box::pin(locks.resolve_chain_proof_after_is_timeout(&out_point, None));
    let mut instant = Box::pin(locks.wait_for_funded_asset_lock_proof(&out_point, 0));
    assert!(futures::poll!(chain.as_mut()).is_pending());
    assert!(futures::poll!(instant.as_mut()).is_pending());

    manager.remove_wallet(&id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .unwrap()
        .to_seed("");
    let replacement = manager.seeded_wallet(Network::Testnet, &seed).await;
    assert_eq!(replacement.wallet_id(), id);
    replacement
        .core()
        .write_info()
        .await
        .unwrap()
        .tracked_asset_locks
        .insert(out_point, row);
    let (chain, instant) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(chain, instant)
    })
    .await
    .expect("removal wakes both proof waits without another SPV event");
    for error in [chain.unwrap_err(), instant.unwrap_err()] {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::WalletNotFound(_)
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
    let info = replacement.core().read_info().await.unwrap();
    assert_eq!(
        info.tracked_asset_locks[&out_point].status,
        AssetLockStatus::Broadcast
    );
    assert!(info.tracked_asset_locks[&out_point].proof.is_none());
}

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
        .unwrap();

    let proof = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
        .await
        .unwrap();
    assert_eq!(chain_proof_height(proof), 120);
}

#[tokio::test(start_paused = true)]
async fn instant_send_record_without_a_locator_cannot_resolve() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    set_wallet_chain_lock(&ctx, 150).await;

    let err = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(op) if op == ctx.out_point);
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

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

    let proof = tokio::time::timeout(
        Duration::from_secs(3600),
        ctx.manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, None),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 2);
}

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
    assert!(!wait.is_finished());

    set_wallet_chain_lock(&ctx, 120).await;
    ctx.notify.notify_waiters();
    let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
}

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
    assert!(!wait.is_finished());
    let calls = locator.calls();
    assert!(
        (15..=25).contains(&calls),
        "one lookup per retry tick over 20 minutes, got {calls}"
    );

    locator.set(vec![mined(140)]);
    let proof = tokio::time::timeout(Duration::from_secs(5 * 60), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 140);
}

#[tokio::test(start_paused = true)]
async fn chain_lock_wait_accepts_in_block_record_covered_by_wallet_chain_lock() {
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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 0);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(locator.calls(), 0);
}

#[test]
fn transaction_height_rejection_is_recognised() {
    let height_error = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
    )));
    assert!(crate::error::is_asset_lock_proof_transaction_height_invalid(&height_error));
    assert!(!crate::error::is_instant_lock_proof_invalid(&height_error));
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert!(
        started.elapsed() <= Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(started.elapsed(), Duration::from_secs(5));
}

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

    let proof = tokio::time::timeout(Duration::from_secs(16), wait)
        .await
        .expect("resolves once the stalled lookup is cut off")
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 120);
    assert!(
        started.elapsed() <= Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);

    let times = locator.call_times();
    assert_eq!(times.len(), 2);
    assert!(
        times[1].duration_since(started) >= Duration::from_secs(20 + 30),
        "second lookup at {:?}",
        times[1].duration_since(started)
    );
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 2);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
}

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
    ctx.notify.notify_waiters();

    let err = tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert!(locator.calls() >= 2, "calls = {}", locator.calls());
}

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
    assert!(!wait.is_finished());

    locator.set(vec![Located::Mined {
        height: 100,
        block_hash: hash(8),
    }]);
    tokio::time::sleep(Duration::from_secs(29)).await;
    ctx.notify.notify_waiters();

    let proof = tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert!(locator.calls() >= 1);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(started.elapsed(), Duration::from_secs(5));
}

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
    assert!(!wait.is_finished());
    locator.stall_headers(false);

    let proof = tokio::time::timeout(Duration::from_secs(600), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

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
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 120);
    assert!(
        started.elapsed() <= Duration::from_secs(6),
        "{:?}",
        started.elapsed()
    );
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
}

async fn tracked_row(ctx: &Ctx) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap()
        .clone()
}

fn chain_proof_at(ctx: &Ctx, height: u32) -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: height,
        out_point: ctx.out_point,
    })
}

async fn persist_chain_proof(ctx: &Ctx, proof: AssetLockProof) {
    ctx.manager
        .advance_asset_lock_status(&ctx.out_point, AssetLockStatus::ChainLocked, Some(proof))
        .await
        .unwrap();
}

fn height_rejection() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
    )))
}

fn unrelated_rejection() -> dash_sdk::Error {
    use dpp::consensus::basic::identity::InvalidInstantAssetLockProofSignatureError;

    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()),
    )))
}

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
    assert_matches!(row.proof, Some(AssetLockProof::Instant(_)));
}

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
    assert!(row.proof.is_none());
}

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
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
    assert_eq!(chain_proof_height(row.proof.unwrap()), 100);
}

#[tokio::test]
async fn invalidation_leaves_a_row_that_moved_off_chain_locked() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    let submitted = chain_proof_at(&ctx, 100);

    ctx.manager
        .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
        .await;

    let row = tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
    assert_matches!(row.proof, Some(AssetLockProof::Instant(_)));
}

#[test]
fn rejected_chain_proof_needs_invalidation_only_for_a_chain_height_rejection() {
    type Manager = AssetLockManager<AlwaysRejectedBroadcaster>;

    let chain = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point: OutPoint::new(Txid::from([0x5a; 32]), 0),
    });
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        InstantLock::default(),
        fixtures::transaction(
            1,
            vec![TxIn {
                previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
                ..Default::default()
            }],
            Vec::new(),
        ),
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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
    .unwrap()
    .unwrap();

    let proof = match resolution {
        FundingResolution::Resolved(resolved) => resolved.proof,
        FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
    };
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
    .unwrap()
    .unwrap();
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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

/// The top-up ChainLock fallback runs after the lock was broadcast, so a
/// refusal it meets (here an unbound top-up row that records no
/// recipient) is never `NotSent`: the host must not fund a second lock.
#[tokio::test(start_paused = true)]
async fn should_never_report_a_top_up_chain_lock_fallback_failure_as_not_sent() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::Broadcast,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    {
        let mut wm = ctx.wallet_manager.write().await;
        let row = wm
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .get_mut(&ctx.out_point)
            .expect("row");
        row.funding_type = AssetLockFundingType::IdentityTopUpNotBound;
        row.identity_recipient = None;
    }

    let error = tokio::time::timeout(
        Duration::from_secs(30),
        ctx.manager.resolve_top_up_chain_proof_after_is_timeout(
            &ctx.out_point,
            None,
            Identifier::from([0x42; 32]),
        ),
    )
    .await
    .expect("the persisted proof short-circuits the resume's proof wait")
    .expect_err("a lock that records no recipient is not resumed");

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRecipientUnknown(out_point)
                if *out_point == ctx.out_point
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
}

/// A refused top-up fallback leaves a `RecoveredFromChain` row in that
/// status: the ChainLock proof it attaches says nothing about Platform's
/// use of the lock, so the row is not listed as an unassigned top-up.
#[tokio::test(start_paused = true)]
async fn should_keep_a_recovered_row_recovered_when_the_top_up_fallback_is_refused() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::RecoveredFromChain,
        None,
        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
    )
    .await;
    set_ok_wallet_chain_lock(&ctx, 150).await;
    {
        let mut wm = ctx.wallet_manager.write().await;
        let row = wm
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .get_mut(&ctx.out_point)
            .expect("row");
        row.funding_type = AssetLockFundingType::IdentityTopUpNotBound;
        row.identity_recipient = None;
    }

    let error = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resolve_top_up_chain_proof_after_is_timeout(
            &ctx.out_point,
            None,
            Identifier::from([0x43; 32]),
        ),
    )
    .await
    .expect("the ChainLock covers the block")
    .expect_err("a lock that records no recipient is not resumed");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRecipientUnknown(_)
        ),
        "{error:?}"
    );

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert!(!row.is_unassigned_identity_top_up());
}

async fn drop_funding_record(ctx: &OkCtx) {
    let mut wm = ctx.wallet_manager.write().await;
    let info = wm.info_mut(&ctx.wallet_id);
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .remove(&ctx.out_point.txid)
        .expect("the fixture holds the funding record");
}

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
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
        .unwrap();
    proof
}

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
    assert!(cleared.proof.is_none());

    let (proof, _path) = tokio::time::timeout(
        Duration::from_secs(900),
        ctx.manager.resume_asset_lock(&ctx.out_point, None),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

async fn cleared_row_without_a_record(locator: &Arc<ScriptedLocator>) -> OkCtx {
    let ctx = cleared_row(locator).await;
    drop_funding_record(&ctx).await;
    ctx
}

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
    .unwrap()
    .unwrap();

    let proof = match resolution {
        FundingResolution::Resolved(resolved) => resolved.proof,
        FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
    };
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::ChainLocked);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
        .unwrap()
        .unwrap();
        assert_eq!(chain_proof_height(proof), 140, "timeout {timeout:?}");

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
    }
}

#[tokio::test(start_paused = true)]
async fn should_not_look_up_a_cleared_row_on_a_zero_bound_resume() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;

    let err = ctx
        .manager
        .resume_asset_lock(&ctx.out_point, Some(Duration::ZERO))
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(locator.calls(), 0);
    assert_eq!(
        ok_tracked_row(&ctx).await.status,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test(start_paused = true)]
async fn should_not_look_up_a_lock_whose_proof_wait_is_not_a_resume() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;

    let err = ctx
        .manager
        .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(300)))
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(locator.calls(), 0);
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 140);

    let row = ok_tracked_row(&ctx).await;
    assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(chain_proof_height(row.proof.unwrap()), 140);
}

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
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert!(locator.calls() >= 1);
}

#[tokio::test(start_paused = true)]
async fn should_build_the_proof_once_the_chain_lock_reaches_a_placement_when_no_record_is_kept() {
    let locator = ScriptedLocator::new(vec![mined(140)]);
    let ctx = cleared_row_without_a_record(&locator).await;
    set_ok_wallet_chain_lock(&ctx, 130).await;

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move { manager.wait_for_resumed_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!wait.is_finished());

    set_ok_wallet_chain_lock(&ctx, 150).await;
    let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 140);
    assert_eq!(locator.calls(), 1);
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
}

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
    assert!(row.proof.is_none());
}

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
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::FinalityTimeout(_));
    assert_eq!(locator.calls(), 0);
}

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
    assert!(!wait.is_finished());

    locator.set_header(100, hash(7));
    let proof = tokio::time::timeout(Duration::from_secs(600), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
    assert_eq!(locator.calls(), 1);
}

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
    .unwrap()
    .unwrap();
    assert_eq!(chain_proof_height(proof), 100);
}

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
            let info = wm.info_mut(&ctx.wallet_id);
            info.apply_chain_lock(ChainLock {
                block_height: 100,
                block_hash: BlockHash::all_zeros(),
                signature: BLSSignature::from([0u8; 96]),
            });
            assert_eq!(
                funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none(),
                cfg!(not(feature = "keep-finalized-transactions"))
            );
        }

        let proof = tokio::time::timeout(
            Duration::from_secs(5),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting for another chain lock")
        .unwrap();

        assert_eq!(chain_proof_height(proof), 100);
    }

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
            let info = wm.info_mut(&ctx.wallet_id);
            info.apply_chain_lock(ChainLock {
                block_height: 150,
                block_hash: BlockHash::all_zeros(),
                signature: BLSSignature::from([0u8; 96]),
            });
            assert!(
                funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none()
            );
        }

        assert_eq!(
            ctx.manager
                .validate_or_upgrade_proof(ctx.instant_proof.clone(), 0, &ctx.out_point)
                .await
                .unwrap(),
            ctx.instant_proof
        );

        let proof = tokio::time::timeout(
            Duration::from_secs(5),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting for another chain lock")
        .unwrap();

        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 1);
    }
}

/// How the manager ends its wallets' finality waits.
enum WaitsEnd {
    Cancel,
    Shutdown,
    Drop,
}

/// A manager wallet tracking a broadcast lock that no proof reaches, and the
/// two finality waits a funding call parks on for it: the InstantSend wait and
/// the ChainLock fallback with no deadline. The waits run on a wallet handle
/// that outlives the manager when it is dropped.
async fn assert_pending_finality_waits_end_and_keep_the_lock(end: WaitsEnd) {
    let (manager, id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&id).await;
    let row = ok_tracked_row(
        &ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::Broadcast,
            None,
            None,
        )
        .await,
    )
    .await;
    let out_point = row.out_point;
    wallet
        .core()
        .write_info()
        .await
        .unwrap()
        .tracked_asset_locks
        .insert(out_point, row);
    let locks = wallet
        .asset_locks()
        .shared_handle()
        .with_mined_height_locator(ScriptedLocator::new(vec![Located::NotMined]));
    let mut chain = Box::pin(locks.resolve_chain_proof_after_is_timeout(&out_point, None));
    let mut instant = Box::pin(locks.wait_for_funded_asset_lock_proof(&out_point, 0));
    assert!(futures::poll!(chain.as_mut()).is_pending());
    assert!(futures::poll!(instant.as_mut()).is_pending());

    match end {
        WaitsEnd::Cancel => {
            manager.cancel_pending_asset_lock_waits();
            manager.cancel_pending_asset_lock_waits();
        }
        WaitsEnd::Shutdown => {
            let _ = manager.shutdown().await;
        }
        WaitsEnd::Drop => {
            assert_eq!(Arc::strong_count(&manager), 1);
            drop(manager);
        }
    }
    let (chain, instant) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(chain, instant)
    })
    .await
    .expect("the cancellation ends both waits without another SPV event");
    for error in [chain.unwrap_err(), instant.unwrap_err()] {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::FinalityCancelled { out_point: cancelled, .. } if *cancelled == out_point
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(out_point)
        );
        assert!(!error.is_retryable());
    }
    let info = wallet.core().read_info().await.unwrap();
    assert_eq!(
        info.tracked_asset_locks[&out_point].status,
        AssetLockStatus::Broadcast
    );
    assert!(info.tracked_asset_locks[&out_point].proof.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_pending_finality_waits_when_they_are_cancelled() {
    assert_pending_finality_waits_end_and_keep_the_lock(WaitsEnd::Cancel).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_pending_finality_waits_on_shutdown() {
    assert_pending_finality_waits_end_and_keep_the_lock(WaitsEnd::Shutdown).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_pending_finality_waits_when_the_manager_is_dropped() {
    assert_pending_finality_waits_end_and_keep_the_lock(WaitsEnd::Drop).await;
}

/// Two managers in turn over one store holding a wallet with a broadcast lock,
/// as across a restart: the first stops waiting for the lock's proof, and the
/// second, loaded from the same store while the first is still alive, resumes
/// the lock once its InstantSend lock arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_let_a_second_manager_over_the_same_store_resume_a_lock_the_first_stopped_waiting_for(
) {
    let ctx = ok_ctx(
        TransactionContext::Mempool,
        AssetLockStatus::Broadcast,
        None,
        None,
    )
    .await;
    let out_point = ctx.out_point;
    let row = ok_tracked_row(&ctx).await;
    let (wallet, wallet_info) = {
        let wm = ctx.wallet_manager.read().await;
        (
            wm.get_wallet(&ctx.wallet_id).unwrap().clone(),
            wm.info(&ctx.wallet_id).core_wallet.clone(),
        )
    };
    let persister = Arc::new(RecordingPersister::new().loading(move || {
        let mut wallets = BTreeMap::new();
        wallets.insert(
            wallet.compute_wallet_id(),
            ClientWalletStartState {
                wallet: wallet.clone(),
                wallet_info: wallet_info.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::from([(
                    0,
                    BTreeMap::from([(out_point, row.clone())]),
                )]),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        ClientStartState {
            wallets,
            ..Default::default()
        }
    }));
    let start_manager = || async {
        let sdk = mock_testnet();
        sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), Arc::clone(&persister), event_handler);
        manager.load_from_persistor().await.unwrap();
        manager
    };

    let first = start_manager().await;
    let waits = first
        .registered_wallet(&ctx.wallet_id)
        .await
        .asset_locks()
        .shared_handle()
        .with_mined_height_locator(ScriptedLocator::new(vec![Located::NotMined]));
    let mut wait = Box::pin(waits.wait_for_funded_asset_lock_proof(&out_point, 0));
    assert!(futures::poll!(wait.as_mut()).is_pending());
    let before = (persister.stored().len(), persister.flush_count());
    first.cancel_pending_asset_lock_waits();
    let error = tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::FinalityCancelled { out_point: cancelled, .. } if *cancelled == out_point
    );
    // The store keeps the row it loaded: the cancelled wait writes and flushes
    // nothing.
    assert_eq!((persister.stored().len(), persister.flush_count()), before);

    // The second manager's own wait parks on the lock, and a cancellation of
    // the first manager's waits does not reach it.
    let second = start_manager().await;
    let wallet = second.registered_wallet(&ctx.wallet_id).await;
    let waits = wallet
        .asset_locks()
        .shared_handle()
        .with_mined_height_locator(ScriptedLocator::new(vec![Located::NotMined]));
    let mut wait = Box::pin(waits.wait_for_funded_asset_lock_proof(&out_point, 0));
    assert!(futures::poll!(wait.as_mut()).is_pending());
    first.cancel_pending_asset_lock_waits();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(futures::poll!(wait.as_mut()).is_pending());

    wallet
        .core()
        .write_info()
        .await
        .unwrap()
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("funded fixture has BIP44 account 0")
        .transactions_mut()
        .get_mut(&out_point.txid)
        .unwrap()
        .update_context(instant_send_context());
    waits.lock_notify.notify_waiters();
    let proof = tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("the second manager's waits are not cancelled")
        .unwrap();
    assert_matches!(proof, AssetLockProof::Instant(_));
    assert_eq!(
        wallet.core().read_info().await.unwrap().tracked_asset_locks[&out_point].status,
        AssetLockStatus::InstantSendLocked
    );
}

/// Takes the proof off the fixture's row, which goes back to `Broadcast`: the
/// row a funding call or a resume waits for a proof on.
async fn make_row_proofless(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    out_point: &OutPoint,
) {
    let mut wm = wallet_manager.write().await;
    let row = wm
        .info_mut(wallet_id)
        .tracked_asset_locks
        .get_mut(out_point)
        .unwrap();
    row.status = AssetLockStatus::Broadcast;
    row.proof = None;
}

#[tokio::test(start_paused = true)]
async fn should_end_a_pending_proof_wait_when_the_waits_are_cancelled() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move { manager.wait_for_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!wait.is_finished());

    ctx.manager.core.finality_cancel.cancel();
    let error = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap()
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityCancelled { out_point: op, .. } if op == out_point);
}

/// A wait parked on a lock no record or lookup can prove yet, woken at once
/// by an unrelated lock event, its due lookup retry and the cancellation: it
/// ends cancelled without asking the locator again.
async fn assert_cancellation_starts_no_lookup(resumed: bool) {
    let locator = ScriptedLocator::new(vec![Located::NotMined]);
    let ctx = ctx(
        TransactionContext::Mempool,
        Network::Testnet,
        Some(locator.clone()),
    )
    .await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let out_point = ctx.out_point;
    let manager = Arc::clone(&ctx.manager);
    let mut wait = Box::pin(async move {
        if resumed {
            manager.wait_for_resumed_proof(&out_point, None).await
        } else {
            manager.upgrade_to_chain_lock_proof(&out_point, None).await
        }
    });
    assert!(futures::poll!(wait.as_mut()).is_pending());
    assert_eq!(locator.calls(), 1);

    tokio::time::advance(LOCATE_RETRY_INTERVAL).await;
    ctx.notify.notify_waiters();
    ctx.manager.core.finality_cancel.cancel();

    let error = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityCancelled { out_point: op, .. } if op == out_point);
    assert_eq!(locator.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn should_start_no_lookup_in_a_chain_lock_wait_once_it_is_cancelled() {
    assert_cancellation_starts_no_lookup(false).await;
}

#[tokio::test(start_paused = true)]
async fn should_start_no_lookup_in_a_resumed_proof_wait_once_it_is_cancelled() {
    assert_cancellation_starts_no_lookup(true).await;
}

/// Another resume proves the lock and attaches the proof to its row while
/// this wait is parked, with no lock event and no change to the record: the
/// cancellation hands that proof back instead of ending the wait without it.
#[tokio::test(start_paused = true)]
async fn should_answer_a_cancelled_wait_from_a_proof_attached_to_the_row_meanwhile() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    let out_point = ctx.out_point;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &out_point).await;
    let manager = Arc::clone(&ctx.manager);
    let wait = tokio::spawn(async move { manager.wait_for_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!wait.is_finished());

    let attached = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point,
    });
    let _ = ctx
        .manager
        .advance_asset_lock_status(
            &out_point,
            AssetLockStatus::ChainLocked,
            Some(attached.clone()),
        )
        .await
        .unwrap();
    ctx.manager.core.finality_cancel.cancel();

    let proof = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap()
        .unwrap();
    assert_eq!(proof, attached);
}

#[tokio::test(start_paused = true)]
async fn should_let_a_proof_that_arrives_with_the_cancellation_win() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let wait = tokio::spawn(async move { manager.wait_for_proof(&out_point, None).await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!wait.is_finished());

    set_record_context(&ctx, instant_send_context()).await;
    ctx.notify.notify_waiters();
    ctx.manager.core.finality_cancel.cancel();
    let proof = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(proof, ctx.instant_proof);
}

#[tokio::test(start_paused = true)]
async fn should_answer_from_a_proof_already_held_after_the_waits_are_cancelled() {
    let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    ctx.manager.core.finality_cancel.cancel();
    let proof = ctx
        .manager
        .wait_for_proof(&ctx.out_point, None)
        .await
        .unwrap();
    assert_eq!(proof, ctx.instant_proof);

    ctx.manager
        .advance_asset_lock_status(
            &ctx.out_point,
            AssetLockStatus::RecoveredFromChain,
            Some(chain_proof_at(&ctx, 120)),
        )
        .await
        .unwrap();
    let proof = ctx
        .manager
        .upgrade_to_chain_lock_proof(&ctx.out_point, None)
        .await
        .unwrap();
    assert_eq!(chain_proof_height(proof), 120);
}

#[tokio::test(start_paused = true)]
async fn should_still_probe_with_a_zero_timeout_after_the_waits_are_cancelled() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    ctx.manager.core.finality_cancel.cancel();
    let error = ctx
        .manager
        .wait_for_proof(&ctx.out_point, Some(Duration::ZERO))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityTimeout(op) if op == ctx.out_point);

    set_record_context(&ctx, instant_send_context()).await;
    let proof = ctx
        .manager
        .wait_for_proof(&ctx.out_point, Some(Duration::ZERO))
        .await
        .unwrap();
    assert_matches!(proof, AssetLockProof::Instant(_));
}

/// The message names the cancelled wait and its lock, says the wait is not
/// retried and touched no reservation, and sends the host to the delivery
/// class and the tracked list: the row can be gone by then.
#[test]
fn should_describe_a_cancelled_wait_without_promising_the_lock_is_tracked() {
    let out_point = OutPoint::new(Txid::from([0x11; 32]), 1);
    assert_eq!(
        PlatformWalletError::FinalityCancelled { out_point }.to_string(),
        format!(
            "Stopped waiting for the confirmation of asset lock {out_point}: the wallet's \
             confirmation waits were cancelled, and this wait is not retried. The cancellation \
             itself touched no reservations. Before resuming the lock, check this failure's \
             delivery class and that the wallet still lists the lock as tracked."
        )
    );
}

/// A wait parked after its first lookup, woken by its due lookup retry while a
/// writer holds the wallet, and cancelled while its next pass waits for that
/// writer: it ends cancelled without asking the locator again.
async fn assert_cancellation_during_the_wallet_read_starts_no_lookup(resumed: bool) {
    let locator = ScriptedLocator::new(vec![Located::NotMined]);
    let ctx = ctx(
        TransactionContext::Mempool,
        Network::Testnet,
        Some(locator.clone()),
    )
    .await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let out_point = ctx.out_point;
    let manager = Arc::clone(&ctx.manager);
    let mut wait = Box::pin(async move {
        if resumed {
            manager.wait_for_resumed_proof(&out_point, None).await
        } else {
            manager.upgrade_to_chain_lock_proof(&out_point, None).await
        }
    });
    assert!(futures::poll!(wait.as_mut()).is_pending());
    assert_eq!(locator.calls(), 1);

    let writer = ctx.wallet_manager.write().await;
    tokio::time::advance(LOCATE_RETRY_INTERVAL).await;
    assert!(futures::poll!(wait.as_mut()).is_pending());
    ctx.manager.core.finality_cancel.cancel();
    drop(writer);

    let error = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityCancelled { out_point: op, .. } if op == out_point);
    assert_eq!(locator.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn should_start_no_lookup_in_a_chain_lock_wait_cancelled_while_it_reads_the_wallet() {
    assert_cancellation_during_the_wallet_read_starts_no_lookup(false).await;
}

#[tokio::test(start_paused = true)]
async fn should_start_no_lookup_in_a_resumed_proof_wait_cancelled_while_it_reads_the_wallet() {
    assert_cancellation_during_the_wallet_read_starts_no_lookup(true).await;
}

/// A bounded wait woken by the cancellation before its deadline, whose last
/// pass waits for a wallet writer until the deadline has passed: it still ends
/// cancelled, not timed out.
async fn assert_cancellation_outlasts_a_deadline_passed_in_the_last_pass(resumed: bool) {
    let locator = ScriptedLocator::new(vec![Located::NotMined]);
    let ctx = ctx(
        TransactionContext::Mempool,
        Network::Testnet,
        Some(locator.clone()),
    )
    .await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let out_point = ctx.out_point;
    let manager = Arc::clone(&ctx.manager);
    let bound = Some(Duration::from_secs(60));
    let mut wait = Box::pin(async move {
        if resumed {
            manager.wait_for_resumed_proof(&out_point, bound).await
        } else {
            manager.upgrade_to_chain_lock_proof(&out_point, bound).await
        }
    });
    assert!(futures::poll!(wait.as_mut()).is_pending());

    let writer = ctx.wallet_manager.write().await;
    ctx.manager.core.finality_cancel.cancel();
    assert!(futures::poll!(wait.as_mut()).is_pending());
    tokio::time::advance(Duration::from_secs(61)).await;
    drop(writer);

    let error = tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .expect("the cancellation ends the wait")
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityCancelled { out_point: op, .. } if op == out_point);
}

#[tokio::test(start_paused = true)]
async fn should_keep_a_chain_lock_waits_cancellation_when_its_deadline_passes_in_the_last_pass() {
    assert_cancellation_outlasts_a_deadline_passed_in_the_last_pass(false).await;
}

#[tokio::test(start_paused = true)]
async fn should_keep_a_proof_waits_cancellation_when_its_deadline_passes_in_the_last_pass() {
    assert_cancellation_outlasts_a_deadline_passed_in_the_last_pass(true).await;
}

/// Another resume attached a proof to the row after the funding call recorded
/// the broadcast and before its proof wait began: the cancelled wait hands
/// that proof back.
#[tokio::test(start_paused = true)]
async fn should_answer_a_cancelled_wait_from_a_proof_attached_before_it_began() {
    let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let attached = chain_proof_at(&ctx, 100);
    let _ = ctx
        .manager
        .advance_asset_lock_status(
            &ctx.out_point,
            AssetLockStatus::ChainLocked,
            Some(attached.clone()),
        )
        .await
        .unwrap();
    ctx.manager.core.finality_cancel.cancel();

    let proof = ctx
        .manager
        .wait_for_proof(&ctx.out_point, None)
        .await
        .unwrap();
    assert_eq!(proof, attached);
}

/// The manager cancels the ChainLock upgrade of a lock that already holds an
/// InstantSend proof: the row keeps its status and that proof, and the store
/// gets no write and no flush.
#[tokio::test(start_paused = true)]
async fn should_keep_the_instant_send_proof_when_a_chain_lock_upgrade_is_cancelled() {
    let persister = Arc::new(RecordingPersister::new());
    let ctx = ctx_with_persister(TransactionContext::Mempool, Network::Testnet, None, {
        let persister = Arc::clone(&persister);
        move |_| persister as Arc<dyn PlatformWalletPersistence>
    })
    .await;
    let before = tracked_row(&ctx).await;
    assert_eq!(before.status, AssetLockStatus::InstantSendLocked);
    assert_matches!(before.proof, Some(AssetLockProof::Instant(_)));
    let written = (persister.stored().len(), persister.flush_count());

    let manager = Arc::clone(&ctx.manager);
    let out_point = ctx.out_point;
    let upgrade = tokio::spawn(async move {
        manager
            .upgrade_to_persisted_chain_lock_proof(&out_point, None)
            .await
    });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!upgrade.is_finished(), "the upgrade waits for a ChainLock");
    ctx.manager.core.finality_cancel.cancel();

    let error = tokio::time::timeout(Duration::from_secs(1), upgrade)
        .await
        .expect("the cancellation ends the upgrade")
        .unwrap()
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::FinalityCancelled { out_point: op } if op == out_point);
    let after = tracked_row(&ctx).await;
    assert_eq!(after.status, before.status);
    assert_eq!(after.proof, before.proof);
    assert_eq!((persister.stored().len(), persister.flush_count()), written);
}

/// The cancellation writes and flushes nothing: the lock's row stays as its
/// writers left it in the wallet and in the store, tracked and proofless.
#[tokio::test(start_paused = true)]
async fn should_write_and_flush_nothing_when_a_wait_is_cancelled() {
    let persister = Arc::new(RecordingPersister::new());
    let ctx = ctx_with_persister(TransactionContext::Mempool, Network::Testnet, None, {
        let persister = Arc::clone(&persister);
        move |_| persister as Arc<dyn PlatformWalletPersistence>
    })
    .await;
    make_row_proofless(&ctx.wallet_manager, &ctx.wallet_id, &ctx.out_point).await;
    let before = (persister.stored().len(), persister.flush_count());
    ctx.manager.core.finality_cancel.cancel();

    let error = ctx
        .manager
        .wait_for_proof(&ctx.out_point, None)
        .await
        .unwrap_err();
    assert_matches!(
        error,
        PlatformWalletError::FinalityCancelled { out_point } if out_point == ctx.out_point
    );
    assert_eq!((persister.stored().len(), persister.flush_count()), before);
    let info = ctx.manager.core.read_info().await.unwrap();
    let row = &info.tracked_asset_locks[&ctx.out_point];
    assert_eq!(row.status, AssetLockStatus::Broadcast);
    assert!(row.proof.is_none());
}
