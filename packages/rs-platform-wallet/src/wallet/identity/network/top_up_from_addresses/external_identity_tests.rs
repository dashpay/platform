//! Address top-up of any identity (own or external) and deprecated routes against mock DAPI.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_client::mock::MockResult;
use dash_sdk::dapi_client::transport::TransportRequest;
use dash_sdk::dapi_client::{DumpData, ExecutionResponse};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as WaitResult, Version as WaitVersion,
    WaitForStateTransitionResultResponseV0,
};
use dash_sdk::dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, Proof, ResponseMetadata,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dash_sdk::platform::transition::asset_lock_submission::as_state_transition_max_size_exceeded;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityV0};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use tokio::sync::{Notify, Semaphore};

use crate::error::PlatformWalletError;
use crate::test_support::doubles::NoopEventHandler;
use crate::test_support::persisters::RecordingPersister;
use crate::wallet::identity::network::TopUpScope;
use crate::wallet::persister::NoPlatformPersistence;
use crate::{PaymentDelivery, PlatformWallet, PlatformWalletManager};

const ADDRESS: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
const AMOUNT: u64 = 100_000_000;
const BALANCE: u64 = 123_000;
const OWN_IDENTITY: [u8; 32] = [3; 32];
const NEW_BALANCE: u64 = 777_000;
const PROOF_HEIGHT: u64 = 4_242;

#[derive(Debug)]
struct TestAddressSigner {
    calls: AtomicUsize,
    sig_len: usize,
}

impl TestAddressSigner {
    fn normal() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            sig_len: 65,
        }
    }

    fn oversized() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            sig_len: PlatformVersion::latest()
                .system_limits
                .max_state_transition_size as usize,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for TestAddressSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![7; self.sig_len].into())
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: self.sign(key, data).await?,
        })
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

#[derive(Debug)]
struct HeldSigner {
    entered: Notify,
    release: Semaphore,
}

impl Default for HeldSigner {
    fn default() -> Self {
        Self {
            entered: Notify::new(),
            release: Semaphore::new(0),
        }
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for HeldSigner {
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.entered.notify_one();
        self.release
            .acquire()
            .await
            .map_err(|e| ProtocolError::Generic(e.to_string()))?
            .forget();
        TestAddressSigner::normal().sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: self.sign(key, data).await?,
        })
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

fn identity(id: [u8; 32]) -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from(id),
        public_keys: Default::default(),
        balance: BALANCE,
        revision: 0,
    })
}

fn settings() -> Option<PutSettings> {
    Some(PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        ..Default::default()
    })
}

fn save<R: TransportRequest>(dir: &tempfile::TempDir, req: &R, resp: &MockResult<R>) {
    let dump = DumpData::new(req, resp);
    dump.save(&dir.path().join(dump.filename().unwrap()))
        .unwrap();
}

fn response<R>(inner: R) -> ExecutionResponse<R> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1".parse().unwrap(),
    }
}

async fn signed_requests(
    sdk: &Sdk,
    recipient: &Identity,
    signer: &TestAddressSigner,
) -> (
    BroadcastStateTransitionRequest,
    WaitForStateTransitionResultRequest,
) {
    let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
        recipient,
        BTreeMap::from([(ADDRESS, (1, AMOUNT))]),
        signer,
        0,
        sdk.version(),
        None,
    )
    .await
    .unwrap();
    (
        transition.broadcast_request_for_state_transition().unwrap(),
        transition
            .wait_for_state_transition_result_request()
            .unwrap(),
    )
}

async fn identity_manager_ids(wallet: &PlatformWallet) -> Vec<Identifier> {
    wallet
        .wallet_manager()
        .read()
        .await
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .identity_ids()
}

struct Fixture {
    manager: Arc<PlatformWalletManager<NoPlatformPersistence>>,
    wallet: Arc<PlatformWallet>,
    sdk: Sdk,
    target: Identifier,
    broadcast: BroadcastStateTransitionRequest,
    wait: WaitForStateTransitionResultRequest,
    signer: TestAddressSigner,
}

impl Fixture {
    async fn new(on_platform: bool) -> Self {
        Self::build(Some(on_platform), AMOUNT).await
    }

    async fn build(on_platform: Option<bool>, address_balance: u64) -> Self {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_time_tolerance(None)
            .with_settings(RequestSettings {
                retries: Some(0),
                ..Default::default()
            })
            .build()
            .unwrap();
        let target = identity([9; 32]);
        let (broadcast, wait) = signed_requests(&sdk, &target, &TestAddressSigner::normal()).await;
        let dir = tempfile::tempdir().unwrap();
        save(
            &dir,
            &broadcast,
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        save(
            &dir,
            &wait,
            &Ok(response(WaitForStateTransitionResultResponse {
                version: Some(WaitVersion::V0(WaitForStateTransitionResultResponseV0 {
                    result: Some(WaitResult::Proof(Proof::default())),
                    metadata: Some(ResponseMetadata {
                        protocol_version: PlatformVersion::latest().protocol_version,
                        ..Default::default()
                    }),
                    state_before_block: None,
                })),
            })),
        );
        sdk.mock().load_expectations_sync(dir.path()).unwrap();
        if let Some(on_platform) = on_platform {
            sdk.mock()
                .expect_fetch(target.id(), on_platform.then(|| target.clone()))
                .await
                .unwrap();
        }
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                BTreeSet::from([ADDRESS]),
                Some(AddressInfos::from_iter([(
                    ADDRESS,
                    Some(AddressInfo {
                        address: ADDRESS,
                        nonce: 0,
                        balance: address_balance,
                    }),
                )])),
            )
            .await
            .unwrap();
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(sdk.clone()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEventHandler),
        ));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap();
        wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(
                identity(OWN_IDENTITY),
                0,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
        Self {
            manager,
            wallet,
            sdk,
            target: target.id(),
            broadcast,
            wait,
            signer: TestAddressSigner::normal(),
        }
    }

    async fn top_up(&self) -> Result<u64, PlatformWalletError> {
        self.top_up_with(vec![(ADDRESS, AMOUNT)]).await
    }

    async fn top_up_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.wallet
            .top_up_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
    }

    #[allow(deprecated)]
    async fn top_up_external_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.wallet
            .top_up_external_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
    }

    #[allow(deprecated)]
    async fn top_up_managed_with(
        &self,
        identity_id: [u8; 32],
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.wallet
            .top_up_from_addresses(
                &Identifier::from(identity_id),
                inputs,
                &self.signer,
                settings(),
            )
            .await
    }

    async fn top_up_own_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.top_up_managed_with(OWN_IDENTITY, inputs).await
    }

    async fn top_up_on_every_route(&self) -> [(&'static str, Result<u64, PlatformWalletError>); 3] {
        let rows = || vec![(ADDRESS, AMOUNT)];
        [
            ("any", self.top_up_with(rows()).await),
            ("external", self.top_up_external_with(rows()).await),
            ("managed", self.top_up_own_with(rows()).await),
        ]
    }

    async fn expect_own_identity_on_platform(&mut self) {
        self.sdk
            .mock()
            .expect_fetch(Identifier::from(OWN_IDENTITY), Some(identity(OWN_IDENTITY)))
            .await
            .unwrap();
    }

    async fn submissions(&mut self) -> (usize, usize, usize) {
        let broadcasts = self.sdk.mock().request_count(&self.broadcast).await;
        let waits = self.sdk.mock().request_count(&self.wait).await;
        (broadcasts, waits, self.signer.calls())
    }

    async fn submissions_for(&mut self, recipient: [u8; 32]) -> (usize, usize) {
        let (broadcast, wait) = signed_requests(
            &self.sdk,
            &identity(recipient),
            &TestAddressSigner::normal(),
        )
        .await;
        let broadcasts = self.sdk.mock().request_count(&broadcast).await;
        let waits = self.sdk.mock().request_count(&wait).await;
        (broadcasts, waits)
    }

    async fn recreate_wallet(&self) -> Arc<PlatformWallet> {
        self.manager
            .create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .expect("re-created")
    }
}

fn is_unconfirmed(e: &PlatformWalletError) -> bool {
    matches!(
        e,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn should_submit_top_ups_for_unmanaged_and_managed_identities() {
    // 1. Unmanaged identity via both routes leaves identity_manager untouched
    for external in [false, true] {
        let mut f = Fixture::new(true).await;
        let before = identity_manager_ids(&f.wallet).await;
        let err = if external {
            f.top_up_external_with(vec![(ADDRESS, AMOUNT)]).await
        } else {
            f.top_up().await
        }
        .unwrap_err();
        assert!(is_unconfirmed(&err), "external {external}: {err:?}");
        assert_eq!(f.submissions().await, (1, 1, 1));
        assert_eq!(f.submissions_for([9; 32]).await, (1, 1));
        assert_eq!(identity_manager_ids(&f.wallet).await, before);
        assert_eq!(before, vec![Identifier::from(OWN_IDENTITY)]);
    }

    // 2. Managed identity on any-identity route
    let mut f = Fixture::new(true).await;
    f.expect_own_identity_on_platform().await;
    let err = f
        .wallet
        .top_up_identity_from_addresses(
            &Identifier::from(OWN_IDENTITY),
            vec![(ADDRESS, AMOUNT)],
            &f.signer,
            settings(),
        )
        .await
        .unwrap_err();
    assert!(is_unconfirmed(&err));
    assert_eq!(f.submissions_for(OWN_IDENTITY).await, (1, 1));
    assert_eq!(
        identity_manager_ids(&f.wallet).await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_invalid_unknown_and_unreadable_top_up_requests() {
    // 3. Unmanaged refused on deprecated managed route; unknown / failed lookup refused without submitting
    let mut f = Fixture::new(true).await;
    let t = f.target;
    assert!(
        matches!(f.top_up_managed_with(t.to_buffer(), vec![(ADDRESS, AMOUNT)]).await, Err(PlatformWalletError::IdentityNotFound(id)) if id == t)
    );
    assert_eq!(f.submissions().await, (0, 0, 0));

    let mut f = Fixture::new(false).await;
    assert!(
        matches!(f.top_up().await, Err(PlatformWalletError::IdentityNotFound(id)) if id == f.target)
    );
    assert_eq!(f.submissions().await, (0, 0, 0));

    let mut f = Fixture::build(None, AMOUNT).await;
    assert!(
        matches!(f.top_up().await, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. }) if identity_id == f.target)
    );
    assert_eq!(f.submissions().await, (0, 0, 0));

    // 4. Empty inputs invalid on every route
    for on_platform in [Some(false), None, Some(true)] {
        let mut f = Fixture::build(on_platform, AMOUNT).await;
        for res in [
            f.top_up_with(vec![]).await,
            f.top_up_external_with(vec![]).await,
            f.top_up_own_with(vec![]).await,
            f.top_up_managed_with(f.target.to_buffer(), vec![]).await,
        ] {
            assert!(
                matches!(&res, Err(PlatformWalletError::InvalidParameter(r)) if r == "no funding rows were provided")
            );
        }
        assert_eq!(f.submissions().await, (0, 0, 0));
    }

    // 5. Managed route reads balance from Platform before signing
    let own = Identifier::from(OWN_IDENTITY);
    let mut f = Fixture::new(true).await;
    assert!(
        matches!(f.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. }) if identity_id == own)
    );
    f.sdk
        .mock()
        .expect_fetch::<Identity, Identifier>(own, None)
        .await
        .unwrap();
    assert!(
        matches!(f.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await, Err(PlatformWalletError::IdentityBalanceUnavailable(id)) if id == own)
    );
    assert_eq!(f.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_sum_rows_refuse_overflow_insufficient_funds_and_oversized_top_ups() {
    let own = Identifier::from(OWN_IDENTITY);

    // 6. Sum repeated rows; refuse overflowing sum; keep unpromoted SDK error typed; refuse oversized top-up
    let mut f = Fixture::new(true).await;
    assert!(is_unconfirmed(
        &f.top_up_with(vec![(ADDRESS, AMOUNT - 1), (ADDRESS, 1)])
            .await
            .unwrap_err()
    ));
    assert_eq!(f.submissions().await, (1, 1, 1));

    let mut f = Fixture::new(true).await;
    let overflow = vec![(ADDRESS, u64::MAX), (ADDRESS, 1)];
    for res in [
        f.top_up_with(overflow.clone()).await,
        f.top_up_external_with(overflow.clone()).await,
        f.top_up_own_with(overflow).await,
    ] {
        assert!(matches!(res, Err(PlatformWalletError::InvalidParameter(_))));
    }
    assert_eq!(f.submissions().await, (0, 0, 0));

    let mut f = Fixture::build(Some(true), AMOUNT - 1).await;
    let err = f.top_up().await.unwrap_err();
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(err.dispatched_source(), PlatformWalletError::Sdk(e) if matches!(e.consensus_error(), Some(ConsensusError::StateError(StateError::AddressNotEnoughFundsError(_)))))
    );
    assert_eq!(f.submissions().await, (0, 0, 0));

    #[allow(deprecated)]
    for managed in [false, true] {
        let mut f = Fixture::new(true).await;
        f.expect_own_identity_on_platform().await;
        let signer = TestAddressSigner::oversized();
        let inputs = vec![(ADDRESS, AMOUNT)];
        let err = if managed {
            f.wallet
                .top_up_from_addresses(&own, inputs, &signer, settings())
                .await
        } else {
            f.wallet
                .top_up_identity_from_addresses(&f.target, inputs, &signer, settings())
                .await
        }
        .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::Sdk(e) if as_state_transition_max_size_exceeded(e).is_some())
        );
        assert_eq!(signer.calls(), 1);
        let recipient = if managed {
            identity(OWN_IDENTITY)
        } else {
            identity([9; 32])
        };
        let (b, w) = signed_requests(&f.sdk, &recipient, &TestAddressSigner::oversized()).await;
        let broadcasts = f.sdk.mock().request_count(&b).await;
        let waits = f.sdk.mock().request_count(&w).await;
        assert_eq!((broadcasts, waits), (0, 0));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_fence_removed_and_replaced_wallets_across_sign_and_send() {
    // 1. Removed & recreated wallet refused on every route and direct sign step
    let mut f = Fixture::new(true).await;
    let wid = f.wallet.wallet_id();
    f.manager.remove_wallet(&wid).await.unwrap();
    for (_, res) in f.top_up_on_every_route().await {
        assert!(
            matches!(&res, Err(PlatformWalletError::WalletRemovedBeforeSend(id)) if *id == hex::encode(wid))
        );
    }
    let sign_removed = f
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            &f.target,
            vec![(ADDRESS, AMOUNT)],
            &f.signer,
            settings(),
            TopUpScope::AnyIdentity,
        )
        .await
        .err();
    assert!(
        matches!(&sign_removed, Some(PlatformWalletError::WalletRemovedBeforeSend(id)) if *id == hex::encode(wid))
    );

    let recreated = f.recreate_wallet().await;
    assert_eq!(recreated.wallet_id(), wid);
    for (_, res) in f.top_up_on_every_route().await {
        assert!(matches!(
            res,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ));
    }
    let sign_recreated = f
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            &Identifier::from(OWN_IDENTITY),
            vec![(ADDRESS, AMOUNT)],
            &f.signer,
            settings(),
            TopUpScope::ManagedOnly,
        )
        .await
        .err();
    assert!(
        matches!(&sign_recreated, Some(PlatformWalletError::WalletRemovedBeforeSend(id)) if *id == hex::encode(wid))
    );
    assert_eq!(f.submissions().await, (0, 0, 0));

    // 2. Removal completes while signer is pending (both managed & external, and with replacement)
    for (managed, recreate) in [(false, false), (true, false), (false, true)] {
        let mut f = Fixture::new(true).await;
        f.expect_own_identity_on_platform().await;
        let wid = f.wallet.wallet_id();
        let signer = Arc::new(HeldSigner::default());
        let (w, s, target) = (
            Arc::clone(&f.wallet),
            Arc::clone(&signer),
            if managed {
                Identifier::from(OWN_IDENTITY)
            } else {
                f.target
            },
        );
        let top_up = tokio::spawn(async move {
            w.top_up_identity_from_addresses(
                &target,
                BTreeMap::from([(ADDRESS, AMOUNT)]),
                &*s,
                settings(),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(5), signer.entered.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), f.manager.remove_wallet(&wid))
            .await
            .unwrap()
            .unwrap();
        if recreate {
            f.recreate_wallet().await;
        } else {
            assert!(!f.wallet.core().is_current_generation().await);
        }
        signer.release.add_permits(1);
        let res = top_up.await.unwrap();
        assert!(
            matches!(&res, Err(PlatformWalletError::WalletRemovedBeforeSend(id)) if *id == hex::encode(wid))
        );
        assert_eq!(
            f.submissions_for(if managed { OWN_IDENTITY } else { [9; 32] })
                .await,
            (0, 0)
        );
    }

    // 3. Removal waits while send step holds generation guard
    let f = Fixture::new(true).await;
    let wid = f.wallet.wallet_id();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let (w, e, r) = (
        Arc::clone(&f.wallet),
        Arc::clone(&entered),
        Arc::clone(&release),
    );
    let top_up = tokio::spawn(async move {
        w.top_up_identity_with(
            &Identifier::from([9; 32]),
            async { Ok(()) },
            |()| async move {
                e.notify_one();
                r.acquire().await.unwrap().forget();
                Ok((
                    AddressInfos::default(),
                    BALANCE,
                    ResponseMetadata::default(),
                ))
            },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let mgr = Arc::clone(&f.manager);
    let mut removal = tokio::spawn(async move { mgr.remove_wallet(&wid).await.map(drop) });
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut removal)
            .await
            .is_err()
    );
    assert!(f.wallet.core().is_current_generation().await);
    release.add_permits(1);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), top_up)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        BALANCE
    );
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!f.wallet.core().is_current_generation().await);
}

async fn confirmed_top_up_wallet(
    managed: bool,
) -> (
    PlatformWalletManager<RecordingPersister>,
    Arc<PlatformWallet>,
    Arc<RecordingPersister>,
    PlatformAddress,
    usize,
) {
    let persister = Arc::new(RecordingPersister::new());
    let manager = PlatformWalletManager::new(
        Arc::new(Sdk::new_mock()),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler),
    );
    let wallet = manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let spent = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    if managed {
        wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(
                identity(OWN_IDENTITY),
                0,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
    }
    let baseline = persister.stored().len();
    (manager, wallet, persister, spent, baseline)
}

async fn confirm_top_up(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    spent: PlatformAddress,
) -> u64 {
    let confirmed = AddressInfos::from_iter([(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 5,
        }),
    )]);
    let metadata = ResponseMetadata {
        height: PROOF_HEIGHT,
        time_ms: 1,
        ..Default::default()
    };
    wallet
        .top_up_identity_with(&identity_id, async { Ok(()) }, |()| async {
            Ok((confirmed, NEW_BALANCE, metadata))
        })
        .await
        .unwrap()
}

async fn assert_spent_address_reconciled(
    wallet: &PlatformWallet,
    persister: &RecordingPersister,
    baseline: usize,
    spent: PlatformAddress,
) {
    assert!(wallet
        .platform()
        .addresses_with_balances()
        .await
        .contains(&(spent, 5)));
    let stored = persister.stored();
    let entry = stored[baseline..]
        .iter()
        .filter_map(|(_, cs)| cs.platform_addresses.as_ref())
        .flat_map(|a| a.addresses.iter())
        .find(|e| PlatformAddress::P2pkh(e.address.to_bytes()) == spent)
        .expect("spent address persisted");
    assert_eq!(
        (
            entry.funds.balance,
            entry.funds.nonce,
            entry.funds.as_of_height
        ),
        (5, 4, PROOF_HEIGHT)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_reconcile_spent_addresses_and_update_only_managed_identity_balance() {
    let (_m, w, p, spent, base) = confirmed_top_up_wallet(false).await;
    let before = identity_manager_ids(&w).await;
    assert_eq!(
        confirm_top_up(&w, Identifier::from([9; 32]), spent).await,
        NEW_BALANCE
    );
    assert_spent_address_reconciled(&w, &p, base, spent).await;
    assert!(p.stored()[base..]
        .iter()
        .all(|(_, cs)| cs.identities.is_none()));
    assert_eq!(identity_manager_ids(&w).await, before);

    let (_m, w, p, spent, base) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);
    assert_eq!(confirm_top_up(&w, own, spent).await, NEW_BALANCE);
    let cached = w
        .wallet_manager()
        .read()
        .await
        .get_wallet_info(&w.wallet_id())
        .unwrap()
        .identity_manager
        .identity(&own)
        .unwrap()
        .identity
        .balance();
    assert_eq!(cached, NEW_BALANCE);
    assert!(p.stored()[base..]
        .iter()
        .any(|(_, cs)| cs.identities.is_some()));
    assert_spent_address_reconciled(&w, &p, base, spent).await;
    assert_eq!(identity_manager_ids(&w).await, vec![own]);
}
