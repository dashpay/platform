//! Address top-up of any identity, the wallet's own or someone else's, and
//! of the deprecated routes running on it, against mock DAPI expectations.

use super::super::{batch::expect_inclusion, test_versions::split_version};
use crate::test_support::{
    outbox::{consensus_refusal, still_possible, ScriptedReads},
    prelude::*,
    scenario::WalletScenario,
    RecordingPersister,
};
use drive_proof_verifier::block_proof::fixtures::TestQuorum;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::write_evidence::test_waits::{full_wait, waited_at};
use crate::write_evidence::{WriteEvidence, WriteStep};

use dash_sdk::{
    dapi_client::{
        mock::MockResult,
        transport::{TransportError, TransportRequest},
        DapiClientError, DumpData, ExecutionError, ExecutionResponse, TenderdashErrorCode,
    },
    dapi_grpc::platform::v0::{
        wait_for_state_transition_result_request::Version as WaitRequestVersion,
        wait_for_state_transition_result_response::{
            wait_for_state_transition_result_response_v0::Result as WaitResult,
            wait_for_state_transition_result_response_v1::Result as WaitResultV1,
            Version as WaitVersion, WaitForStateTransitionResultResponseV0,
            WaitForStateTransitionResultResponseV1,
        },
        BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, Proof, ResponseMetadata,
        WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
    },
    dapi_grpc::tonic::Status,
    platform::transition::{
        asset_lock_submission::as_state_transition_max_size_exceeded,
        broadcast::default_wait_request,
        broadcast_request::BroadcastRequestForStateTransition,
        outcome::{CannotExecuteReason, TransitionOutcome},
        put_settings::PutSettings,
    },
    query_types::{AddressInfo, AddressInfos, IdentityBalance},
    RequestSettings, Sdk, SdkBuilder,
};
use dpp::{
    address_funds::{AddressFundsFeeStrategyStep, AddressWitness},
    consensus::{
        codes::ErrorWithCode,
        state::{address_funds::AddressesNotEnoughFundsError, state_error::StateError},
        ConsensusError,
    },
    dashcore::signer,
    identity::{signer::Signer, IdentityV0},
    state_transition::{
        identity_topup_from_addresses_transition::{
            methods::IdentityTopUpFromAddressesTransitionMethodsV0,
            v0::IdentityTopUpFromAddressesTransitionV0, IdentityTopUpFromAddressesTransition,
        },
        split_form::{sign::AddressInput, RawStateTransition},
        StateTransition,
    },
    version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
    ProtocolError,
};
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use tokio::sync::{Notify, Semaphore};

mod overlap_tests;

use crate::{
    changeset::PersistenceErrorKind,
    error::PaymentDelivery,
    outbox::{
        admission::Admission,
        crash_point::Stage,
        kind::{AddressFundsTransfer, AddressTopUp, Attribution, Evidence, OperationKind},
        now,
        policy::{ResumePolicy, ResumeSchedule},
        record::{
            Attempt, CannotLandReason, DispatchState, Gate, LandedBy, OperationId, OperationState,
            PendingOperation,
        },
        resolve::{ResolveError, ATTRIBUTION_WINDOW},
        row::{HostOutboxStore, MemoryRows, OperationRowStore},
        store::{InMemoryOutboxStore, OutboxStore},
    },
    wallet::{
        identity::network::{top_up_intent_key, ConfirmedTopUp, TopUpScope},
        pending_operations::signed_top_up_credits,
        platform_addresses::{AddressSpend, InputSelection, WithdrawalPlan},
    },
};

// The hash of the compressed public key for the test signer.
const SECRET: [u8; 32] = [1; 32];
const ADDRESS: PlatformAddress = PlatformAddress::P2pkh([
    0x79, 0xb0, 0x00, 0x88, 0x76, 0x26, 0xb2, 0x94, 0xa9, 0x14, 0x50, 0x1a, 0x4c, 0xd2, 0x26, 0xb5,
    0x8b, 0x23, 0x59, 0x83,
]);
const AMOUNT: u64 = 100_000_000;
const BALANCE: u64 = 123_000;
const OWN_IDENTITY: [u8; 32] = [3; 32];
/// The seed of the fixture's wallet.
const SEED: [u8; 64] = [42; 64];

#[derive(Debug, Default)]
struct AddressSigner {
    calls: AtomicUsize,
    refuse_second: bool,
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for AddressSigner {
    async fn sign(&self, _: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 1 && self.refuse_second {
            return Err(ProtocolError::Generic("legacy signature refused".into()));
        }
        Ok(signer::sign(data, &SECRET)?.to_vec().into())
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

fn save<R: TransportRequest>(directory: &tempfile::TempDir, request: &R, response: &MockResult<R>) {
    let dump = DumpData::new(request, response);
    dump.save(&directory.path().join(dump.filename().unwrap()))
        .unwrap();
}

fn response<R>(inner: R) -> ExecutionResponse<R> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1".parse().unwrap(),
    }
}

/// A wallet managing [`OWN_IDENTITY`], with Platform knowing `on_platform`
/// (or nothing) under `target`, and a funded [`ADDRESS`].
struct Fixture {
    manager: Arc<PlatformWalletManager<NoPlatformPersistence>>,
    wallet: Arc<PlatformWallet>,
    sdk: Sdk,
    target: Identifier,
    broadcast: BroadcastStateTransitionRequest,
    wait: WaitForStateTransitionResultRequest,
    signer: AddressSigner,
}

impl Fixture {
    async fn new(on_platform: bool) -> Self {
        Self::build(Some(on_platform), AMOUNT).await
    }

    async fn build(on_platform: Option<bool>, address_balance: u64) -> Self {
        Self::in_version(on_platform, address_balance, PlatformVersion::latest()).await
    }

    async fn in_version(
        on_platform: Option<bool>,
        address_balance: u64,
        version: &'static PlatformVersion,
    ) -> Self {
        Self::build_with(
            on_platform,
            address_balance,
            version,
            Arc::new(InMemoryOutboxStore::new()),
            Ok(response(BroadcastStateTransitionResponse {})),
        )
        .await
    }

    /// [`Self::build`], with the manager keeping its pending operations in
    /// `pending_operations`.
    async fn build_over(
        on_platform: Option<bool>,
        address_balance: u64,
        pending_operations: Arc<dyn OutboxStore>,
    ) -> Self {
        Self::build_with(
            on_platform,
            address_balance,
            PlatformVersion::latest(),
            pending_operations,
            Ok(response(BroadcastStateTransitionResponse {})),
        )
        .await
    }

    async fn build_with(
        on_platform: Option<bool>,
        address_balance: u64,
        version: &'static PlatformVersion,
        pending_operations: Arc<dyn OutboxStore>,
        broadcast_result: MockResult<BroadcastStateTransitionRequest>,
    ) -> Self {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(version)
            .with_time_tolerance(None)
            .with_settings(RequestSettings {
                retries: Some(0),
                ..Default::default()
            })
            .build()
            .unwrap();
        sdk.set_context_provider(TestQuorum::new()).unwrap();
        let target = identity([9; 32]);
        let transition = Self::expected_top_up(&target, version).await;
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        // The wait the SDK sends at this version, answered in the same wire version
        let wait = default_wait_request(transition.id(), version);
        let metadata = Some(ResponseMetadata {
            protocol_version: version.protocol_version,
            ..Default::default()
        });
        let answer = match &wait.version {
            Some(WaitRequestVersion::V1(_)) => {
                WaitVersion::V1(WaitForStateTransitionResultResponseV1 {
                    result: Some(WaitResultV1::Proof(Proof::default())),
                    metadata,
                    ..Default::default()
                })
            }
            _ => WaitVersion::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(WaitResult::Proof(Proof::default())),
                metadata,
                state_before_block: None,
                transaction_receipt: None,
            }),
        };
        let directory = tempfile::tempdir().unwrap();
        save(&directory, &broadcast, &broadcast_result);
        save(
            &directory,
            &wait,
            &Ok(response(WaitForStateTransitionResultResponse {
                version: Some(answer),
            })),
        );
        sdk.mock().load_expectations_sync(directory.path()).unwrap();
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
        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .seed(SEED)
            .accounts(WalletAccountCreationOptions::None)
            .pending_operations(pending_operations)
            .managing(identity(OWN_IDENTITY))
            .build()
            .await;
        Self {
            manager,
            wallet,
            sdk,
            target: target.id(),
            broadcast,
            wait,
            signer: AddressSigner::default(),
        }
    }

    async fn top_up(&self) -> WalletResult<u64> {
        self.top_up_with(vec![(ADDRESS, AMOUNT)]).await
    }

    async fn top_up_with(&self, inputs: Vec<(PlatformAddress, u64)>) -> WalletResult<u64> {
        self.wallet
            .top_up_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
            .map(|topped_up| topped_up.value)
    }

    #[allow(deprecated)]
    async fn top_up_external_with(&self, inputs: Vec<(PlatformAddress, u64)>) -> WalletResult<u64> {
        self.wallet
            .top_up_external_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
            .map(|topped_up| topped_up.value)
    }

    #[allow(deprecated)]
    async fn top_up_managed_with(
        &self,
        identity_id: [u8; 32],
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> WalletResult<u64> {
        self.wallet
            .top_up_from_addresses(
                &Identifier::from(identity_id),
                inputs,
                &self.signer,
                settings(),
            )
            .await
            .map(|topped_up| topped_up.value)
    }

    async fn top_up_own_with(&self, inputs: Vec<(PlatformAddress, u64)>) -> WalletResult<u64> {
        self.top_up_managed_with(OWN_IDENTITY, inputs).await
    }

    async fn top_up_on_every_route(&self) -> [(&'static str, WalletResult<u64>); 3] {
        let rows = || vec![(ADDRESS, AMOUNT)];
        [
            ("any", self.top_up_with(rows()).await),
            ("external", self.top_up_external_with(rows()).await),
            ("managed", self.top_up_own_with(rows()).await),
        ]
    }

    /// The right to record a top-up of `identity_id`, as its look at the earlier ones gives it.
    async fn admission(&self, identity_id: &Identifier) -> Admission {
        self.wallet
            .outbox()
            .admit(self.wallet.wallet_id(), top_up_intent_key(identity_id))
            .await
            .expect("admitted")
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
        (broadcasts, waits, self.signer.calls.load(Ordering::SeqCst))
    }

    async fn expected_top_up(target: &Identity, version: &PlatformVersion) -> RawStateTransition {
        Self::expected_form(target, version.consensus.segregated_witness_active, version).await
    }

    async fn expected_form(
        target: &Identity,
        split: bool,
        version: &PlatformVersion,
    ) -> RawStateTransition {
        Self::form_with_input(target, split, version, 1, AMOUNT).await
    }

    async fn form_with_input(
        target: &Identity,
        split: bool,
        version: &PlatformVersion,
        nonce: u32,
        amount: u64,
    ) -> RawStateTransition {
        let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            target,
            BTreeMap::from([(ADDRESS, (nonce, amount))]),
            &AddressSigner::default(),
            0,
            version,
            None,
        )
        .await
        .unwrap();
        if split {
            transition
                .sign_address_inputs_split(
                    &BTreeMap::from([(ADDRESS, AddressInput::P2pkh(SECRET.as_slice()))]),
                    version,
                )
                .unwrap()
                .into_raw(version)
                .unwrap()
        } else {
            RawStateTransition {
                transaction: transition
                    .broadcast_request_for_state_transition()
                    .unwrap()
                    .state_transition,
                witness: None,
            }
        }
    }

    async fn submissions_for(&mut self, recipient: [u8; 32]) -> (usize, usize) {
        let transition = Self::expected_top_up(&identity(recipient), self.sdk.version()).await;
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        let wait = default_wait_request(transition.id(), self.sdk.version());
        let broadcasts = self.sdk.mock().request_count(&broadcast).await;
        let waits = self.sdk.mock().request_count(&wait).await;
        (broadcasts, waits)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_submit_a_top_up_for_an_identity_the_wallet_does_not_manage() {
    for external in [false, true] {
        let mut fixture = Fixture::new(true).await;

        let error = match external {
            false => fixture.top_up().await,
            true => fixture.top_up_external_with(vec![(ADDRESS, AMOUNT)]).await,
        }
        .unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_)),
            "external route {external}: the top-up must be submitted, got {error:?}"
        );
        assert_eq!(fixture.submissions().await, (1, 1, 1));
        assert_eq!(fixture.submissions_for([9; 32]).await, (1, 1));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_submit_a_top_up_for_a_managed_identity_on_the_top_up_of_any_identity() {
    let mut fixture = Fixture::new(true).await;
    fixture.expect_own_identity_on_platform().await;

    let error = fixture
        .wallet
        .top_up_identity_from_addresses(
            &Identifier::from(OWN_IDENTITY),
            vec![(ADDRESS, AMOUNT)],
            &fixture.signer,
            settings(),
        )
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(fixture.submissions_for(OWN_IDENTITY).await, (1, 1));
    assert_eq!(
        fixture.wallet.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_leave_the_identity_manager_unchanged() {
    for external in [false, true] {
        let fixture = Fixture::new(true).await;
        let before = fixture.wallet.managed_identity_ids().await;

        let _ = match external {
            false => fixture.top_up().await,
            true => fixture.top_up_external_with(vec![(ADDRESS, AMOUNT)]).await,
        };

        assert_eq!(fixture.wallet.managed_identity_ids().await, before);
        assert_eq!(before, vec![Identifier::from(OWN_IDENTITY)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_unmanaged_identity_on_the_deprecated_managed_route() {
    let mut fixture = Fixture::new(true).await;
    let target = fixture.target;

    let refused = fixture
        .top_up_managed_with(target.to_buffer(), vec![(ADDRESS, AMOUNT)])
        .await;

    assert_matches!(&refused, Err(PlatformWalletError::IdentityNotFound(id)) if *id == target);
    assert_eq!(fixture.submissions().await, (0, 0, 0));
    assert_eq!(
        fixture.wallet.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_identity_platform_does_not_know_without_submitting() {
    let mut fixture = Fixture::new(false).await;

    let error = fixture.top_up().await.unwrap_err();

    assert_matches!(error, PlatformWalletError::IdentityNotFound(id) if id == fixture.target);
    assert_eq!(fixture.submissions().await, (0, 0, 0));
    assert_eq!(
        fixture.wallet.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_failed_recipient_lookup_as_not_sent() {
    let mut fixture = Fixture::build(None, AMOUNT).await;

    let error = fixture.top_up().await.unwrap_err();

    assert_matches!(&error, PlatformWalletError::IdentityLookupFailed { identity_id, .. }
            if *identity_id == fixture.target);
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_report_empty_inputs_as_an_invalid_parameter_on_every_route() {
    for on_platform in [Some(false), None, Some(true)] {
        let mut fixture = Fixture::build(on_platform, AMOUNT).await;

        let any = fixture.top_up_with(Vec::new()).await;
        let external = fixture.top_up_external_with(Vec::new()).await;
        let managed = fixture.top_up_own_with(Vec::new()).await;
        let managed_unknown = fixture
            .top_up_managed_with(fixture.target.to_buffer(), Vec::new())
            .await;

        for result in [any, external, managed, managed_unknown] {
            assert_matches!(&result, Err(PlatformWalletError::InvalidParameter(reason))
                    if reason == "no funding rows were provided",
                "{on_platform:?}: got {result:?}");
        }
        assert_eq!(fixture.submissions().await, (0, 0, 0));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_read_the_managed_identitys_balance_from_platform_before_signing() {
    let own = Identifier::from(OWN_IDENTITY);
    let mut fixture = Fixture::new(true).await;

    let unreachable = fixture.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await;
    assert_matches!(&unreachable, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
            if *identity_id == own);

    fixture
        .sdk
        .mock()
        .expect_fetch::<Identity, Identifier>(own, None)
        .await
        .unwrap();
    let no_balance = fixture.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await;
    assert_matches!(&no_balance, Err(PlatformWalletError::IdentityBalanceUnavailable(id)) if *id == own);
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_from_a_wallet_no_longer_current_on_every_route() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture.manager.remove_wallet(&wallet_id).await.unwrap();

    for (route, removed) in fixture.top_up_on_every_route().await {
        assert_matches!(&removed, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id),
            "{route} route: {removed:?}");
    }

    let recreated = fixture
        .manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();
    assert_eq!(recreated.wallet_id(), wallet_id);
    for (route, superseded) in fixture.top_up_on_every_route().await {
        assert_matches!(
            superseded,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)),
            "{route} route: {superseded:?}"
        );
    }
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_the_managed_sign_step_of_a_re_created_wallet_as_not_sent() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture.manager.remove_wallet(&wallet_id).await.unwrap();
    fixture
        .manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();

    let own = Identifier::from(OWN_IDENTITY);

    let signed = fixture
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            fixture.admission(&own).await,
            &own,
            vec![(ADDRESS, AMOUNT)],
            &fixture.signer,
            settings(),
            TopUpScope::ManagedOnly,
        )
        .await
        .err();
    assert_matches!(&signed, Some(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_not_ask_the_host_to_sign_for_a_wallet_removed_during_the_reads() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture.manager.remove_wallet(&wallet_id).await.unwrap();

    let refused = fixture
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            fixture.admission(&fixture.target).await,
            &fixture.target,
            vec![(ADDRESS, AMOUNT)],
            &fixture.signer,
            settings(),
            TopUpScope::AnyIdentity,
        )
        .await
        .err();
    assert_matches!(&refused, Some(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// Signs like [`AddressSigner`], but only once released: holds a top-up in
/// its signing step.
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
        AddressSigner::default().sign(key, data).await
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

#[tokio::test(flavor = "multi_thread")]
async fn should_complete_a_removal_while_the_top_up_signer_is_pending() {
    for managed in [false, true] {
        let mut fixture = Fixture::new(true).await;
        let own = Identifier::from(OWN_IDENTITY);
        fixture.expect_own_identity_on_platform().await;
        let wallet_id = fixture.wallet.wallet_id();
        let signer = Arc::new(HeldSigner::default());
        let top_up = {
            let wallet = Arc::clone(&fixture.wallet);
            let signer = Arc::clone(&signer);
            let target = fixture.target;
            tokio::spawn(async move {
                let inputs = BTreeMap::from([(ADDRESS, AMOUNT)]);
                let identity_id = if managed { own } else { target };
                wallet
                    .top_up_identity_from_addresses(&identity_id, inputs, &*signer, settings())
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), signer.entered.notified())
            .await
            .unwrap_or_else(|_| panic!("managed {managed}: the top-up never reached the signer"));

        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.manager.remove_wallet(&wallet_id),
        )
        .await
        .unwrap_or_else(|_| panic!("managed {managed}: the removal waited for the host signer"))
        .unwrap();
        assert!(!fixture.wallet.core().is_current_generation().await);

        signer.release.add_permits(1);
        let topped_up = top_up.await.unwrap();
        assert_matches!(&topped_up, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id),
            "managed {managed}: {topped_up:?}");
        let recipient = if managed { OWN_IDENTITY } else { [9; 32] };
        assert_eq!(
            fixture.submissions_for(recipient).await,
            (0, 0),
            "managed {managed}"
        );
    }
}

/// The wait for a top-up's result holds no lifecycle gate (the send takes it for its dispatches
/// only), so a removal does not wait for it. The removal purges the top-up's record with the
/// wallet; a result that then confirms is still the caller's answer, never an error that would
/// invite a second payment.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_top_up_confirmed_after_its_wallet_was_removed() {
    let fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let target = fixture.target;
    let top_up = {
        let wallet = Arc::clone(&fixture.wallet);
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            wallet
                .top_up_identity_with(
                    &ScriptedReads::answering(still_possible()),
                    wallet
                        .arrive_for(top_up_intent_key(&target))
                        .expect("noted"),
                    &target,
                    &[],
                    async |_| Ok(dispatched_top_up(&wallet, target, ADDRESS)),
                    async move |operation| {
                        entered.notify_one();
                        release.acquire().await.expect("open").forget();
                        Ok(ConfirmedTopUp {
                            address_infos: AddressInfos::default(),
                            new_balance: BALANCE,
                            wait: waited_at(ResponseMetadata::default()),
                            operation,
                        })
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let operation = fixture.wallet.pending_operation().id;

    tokio::time::timeout(
        Duration::from_secs(5),
        fixture.manager.remove_wallet(&wallet_id),
    )
    .await
    .expect("the removal waited for the result of a top-up")
    .unwrap();
    assert!(!fixture.wallet.core().is_current_generation().await);
    assert_eq!(
        fixture.wallet.outbox().store().get(operation).unwrap(),
        None
    );

    release.add_permits(1);
    let topped_up = tokio::time::timeout(Duration::from_secs(5), top_up)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(topped_up.unwrap().value, BALANCE);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_abandon_a_top_up_signed_while_its_wallet_was_replaced() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    let signer = Arc::new(HeldSigner::default());
    let top_up = {
        let wallet = Arc::clone(&fixture.wallet);
        let signer = Arc::clone(&signer);
        let target = fixture.target;
        tokio::spawn(async move {
            wallet
                .top_up_identity_from_addresses(
                    &target,
                    BTreeMap::from([(ADDRESS, AMOUNT)]),
                    &*signer,
                    settings(),
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), signer.entered.notified())
        .await
        .unwrap();

    fixture.manager.remove_wallet(&wallet_id).await.unwrap();
    fixture
        .manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();

    signer.release.add_permits(1);
    let topped_up = top_up.await.unwrap();
    assert_matches!(
        topped_up,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    assert_eq!(fixture.submissions_for([9; 32]).await, (0, 0));
}

const NEW_BALANCE: u64 = 777_000;
const PROOF_HEIGHT: u64 = 4_242;

async fn confirmed_top_up_wallet(
    managed: bool,
) -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<PlatformWallet>,
    Arc<RecordingPersister>,
    PlatformAddress,
) {
    let persister = Arc::new(RecordingPersister::default());
    let mut scenario = WalletScenario::on(Sdk::new_mock())
        .seed([42; 64])
        .persisting_to(Arc::clone(&persister));
    if managed {
        scenario = scenario.managing(identity(OWN_IDENTITY));
    }
    let (manager, wallet) = scenario.build().await;
    let spent = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    persister.clear_stored();
    (manager, wallet, persister, spent)
}

async fn confirm_top_up(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    spent: PlatformAddress,
) -> u64 {
    let operation = dispatched_top_up(wallet, identity_id, spent);
    confirm_top_up_of(wallet, identity_id, spent, operation).await
}

/// [`confirm_top_up`] for the pending operation `operation`.
async fn confirm_top_up_of(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    spent: PlatformAddress,
    operation: OperationId,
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
        .record_confirmed_top_up(
            &identity_id,
            ConfirmedTopUp {
                address_infos: confirmed,
                new_balance: NEW_BALANCE,
                wait: waited_at(metadata),
                operation,
            },
        )
        .await
        .unwrap()
        .value
}

/// A top-up of `identity_id` from `address`, signed with nonce 1 at
/// [`BALANCE`], recorded and dispatched as a send leaves it.
fn dispatched_top_up(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    address: PlatformAddress,
) -> OperationId {
    wallet.outbox().dispatched_for_test(
        wallet.wallet_id(),
        OperationKind::IdentityTopUpFromAddresses(AddressTopUp {
            identity_id,
            balance_before: BALANCE,
            submitted: BTreeMap::from([(address, 1)]),
        }),
        top_up_intent_key(&identity_id),
        vec![Gate::PlatformAddress(address)],
        vec![1, 2, 3],
    )
}

async fn assert_spent_address_reconciled(
    wallet: &PlatformWallet,
    persister: &RecordingPersister,
    spent: PlatformAddress,
) {
    assert_spent_address_reconciled_at(wallet, persister, spent, PROOF_HEIGHT).await;
}

/// The spent address is in memory and stored as a proof at `height` shows it.
async fn assert_spent_address_reconciled_at(
    wallet: &PlatformWallet,
    persister: &RecordingPersister,
    spent: PlatformAddress,
    height: u64,
) {
    assert!(wallet
        .platform()
        .addresses_with_balances()
        .await
        .contains(&(spent, 5)));
    let stored = persister.stored_changesets();
    let entry = stored
        .iter()
        .filter_map(|changeset| changeset.platform_addresses.as_ref())
        .flat_map(|addresses| addresses.addresses.iter())
        .find(|entry| PlatformAddress::P2pkh(entry.address.to_bytes()) == spent)
        .unwrap();
    assert_eq!(
        (
            entry.funds.balance,
            entry.funds.nonce,
            entry.funds.as_of_height
        ),
        (5, 4, height)
    );
}

/// What the top-up's wait established reaches the caller whole, beside the balance.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_evidence_of_a_confirmed_top_ups_wait() {
    let (_manager, wallet, _persister, spent) = confirmed_top_up_wallet(true).await;
    let identity_id = Identifier::from(OWN_IDENTITY);
    let operation = dispatched_top_up(&wallet, identity_id, spent);

    let topped_up = wallet
        .record_confirmed_top_up(
            &identity_id,
            ConfirmedTopUp {
                address_infos: AddressInfos::from_iter([(
                    spent,
                    Some(AddressInfo {
                        address: spent,
                        nonce: 4,
                        balance: 5,
                    }),
                )]),
                new_balance: NEW_BALANCE,
                wait: full_wait(()),
                operation,
            },
        )
        .await
        .expect("the top-up is confirmed");

    assert_eq!(topped_up.value, NEW_BALANCE);
    assert_eq!(
        topped_up.evidence,
        WriteEvidence::waited(WriteStep::IdentityTopUpFromAddresses, full_wait(()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_reconcile_the_spent_addresses_of_a_confirmed_top_up() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(false).await;
    let identities_before = wallet.managed_identity_ids().await;

    let new_balance = confirm_top_up(&wallet, Identifier::from([9; 32]), spent).await;

    assert_eq!(new_balance, NEW_BALANCE);
    assert_spent_address_reconciled(&wallet, &persister, spent).await;
    assert!(persister
        .stored_changesets()
        .iter()
        .all(|changeset| changeset.identities.is_none()));
    assert_eq!(wallet.managed_identity_ids().await, identities_before);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_write_a_managed_identitys_balance_back_from_a_confirmed_top_up() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);

    let new_balance = confirm_top_up(&wallet, own, spent).await;

    assert_eq!(new_balance, NEW_BALANCE);
    let cached = wallet
        .wallet_manager()
        .read()
        .await
        .info(&wallet.wallet_id())
        .identity_manager
        .identity(&own)
        .unwrap()
        .identity
        .balance();
    assert_eq!(cached, NEW_BALANCE);
    assert!(persister
        .stored_changesets()
        .iter()
        .any(|changeset| changeset.identities.is_some()));
    assert_spent_address_reconciled(&wallet, &persister, spent).await;
    assert_eq!(wallet.managed_identity_ids().await, vec![own]);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_sum_repeated_funding_rows_into_one_input() {
    let mut fixture = Fixture::new(true).await;

    let error = fixture
        .top_up_with(vec![(ADDRESS, AMOUNT - 1), (ADDRESS, 1)])
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(fixture.submissions().await, (1, 1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_overflowing_funding_sum_on_every_route() {
    let mut fixture = Fixture::new(true).await;
    let rows = vec![(ADDRESS, u64::MAX), (ADDRESS, 1)];

    let any = fixture.top_up_with(rows.clone()).await;
    let external = fixture.top_up_external_with(rows.clone()).await;
    let managed = fixture.top_up_own_with(rows).await;

    for result in [any, external, managed] {
        assert_matches!(result, Err(PlatformWalletError::InvalidParameter(_)));
    }
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unpromoted_sdk_error_typed() {
    let mut fixture = Fixture::build(Some(true), AMOUNT - 1).await;

    let error = fixture.top_up().await.unwrap_err();

    // Refused while signing, before any dispatch: `NotSent`, the diagnostic
    // kept.
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(e) if matches!(
        e.consensus_error(),
        Some(ConsensusError::StateError(StateError::AddressNotEnoughFundsError(_)))
    ));
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// Signs with a witness as large as a whole state transition may be, so the
/// signed top-up is over `max_state_transition_size`.
#[derive(Debug, Default)]
struct OversizedSigner(AtomicUsize);

#[async_trait::async_trait]
impl Signer<PlatformAddress> for OversizedSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let max = PlatformVersion::latest()
            .system_limits
            .max_state_transition_size as usize;
        Ok(vec![7; max].into())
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

#[tokio::test(flavor = "multi_thread")]
#[allow(deprecated)]
async fn should_refuse_an_oversized_legacy_top_up_as_not_sent_on_every_route() {
    // Only the legacy form can embed an arbitrary-length signature in the transaction.
    let legacy = PlatformVersion::get(15).unwrap();
    for managed in [false, true] {
        let mut fixture = Fixture::in_version(Some(true), AMOUNT, legacy).await;
        let own = Identifier::from(OWN_IDENTITY);
        fixture.expect_own_identity_on_platform().await;
        let signer = OversizedSigner::default();
        let inputs = vec![(ADDRESS, AMOUNT)];
        let result = if managed {
            fixture
                .wallet
                .top_up_from_addresses(&own, inputs, &signer, settings())
                .await
        } else {
            fixture
                .wallet
                .top_up_identity_from_addresses(&fixture.target, inputs, &signer, settings())
                .await
        };

        let error = result.unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "managed {managed}"
        );
        assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(e)
                if as_state_transition_max_size_exceeded(e).is_some(),
            "managed {managed}: got {error:?}");
        assert_eq!(signer.0.load(Ordering::SeqCst), 1, "managed {managed}");
        let recipient = if managed {
            identity(OWN_IDENTITY)
        } else {
            identity([9; 32])
        };
        let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            &recipient,
            BTreeMap::from([(ADDRESS, (1, AMOUNT))]),
            &OversizedSigner::default(),
            0,
            fixture.sdk.version(),
            None,
        )
        .await
        .unwrap();
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        let wait =
            default_wait_request(transition.transaction_id().unwrap(), fixture.sdk.version());
        let broadcasts = fixture.sdk.mock().request_count(&broadcast).await;
        let waits = fixture.sdk.mock().request_count(&wait).await;
        assert_eq!((broadcasts, waits), (0, 0), "managed {managed}");
    }
}

impl Fixture {
    /// The dispatched operation `sent` recorded again as if `age` seconds ago, in place of the
    /// original ([`PlatformWallet::recorded_ago`]).
    fn recorded_ago(&self, sent: PendingOperation, age: u64) -> OperationId {
        self.wallet.recorded_ago(sent, age)
    }

    /// A top-up that was sent and whose result the mock cannot prove: its
    /// record, left dispatched.
    async fn unconfirmed_top_up(&self) -> PendingOperation {
        let error = self.top_up().await.expect_err("the mock cannot prove it");
        assert!(matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ));
        self.wallet.pending_operation()
    }

    /// What a second top-up of the same identity from the same address is
    /// told, with the proved reads answering as `reads`.
    async fn settle_before_a_second_top_up(
        &self,
        reads: &ScriptedReads,
    ) -> Result<(), PlatformWalletError> {
        self.wallet
            .settle_before_a_request(
                reads,
                top_up_intent_key(&self.target),
                &[Gate::PlatformAddress(ADDRESS)],
            )
            .await
    }

    /// Platform proves the identity topped up at `balance`.
    async fn expect_balance_on_platform(&mut self, balance: u64) {
        self.sdk
            .mock()
            .expect_fetch::<IdentityBalance, Identifier>(self.target, Some(balance))
            .await
            .unwrap();
    }

    fn address_is_held(&self) -> bool {
        matches!(
            self.wallet.platform().ensure_no_pending_spend([&ADDRESS]),
            Err(PlatformWalletError::PendingOperationInProgress { .. })
        )
    }
}

/// A top-up that was sent and not confirmed stays recorded: its exact
/// broadcast bytes, what it was signed over, and a hold on the address it
/// spends from, so no other spend signs the same nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_legacy_top_up_recorded_with_its_bytes() {
    let fixture = Fixture::in_version(Some(true), AMOUNT, PlatformVersion::get(15).unwrap()).await;

    let record = fixture.unconfirmed_top_up().await;

    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.kind,
        OperationKind::IdentityTopUpFromAddresses(AddressTopUp {
            identity_id: fixture.target,
            balance_before: BALANCE,
            submitted: BTreeMap::from([(ADDRESS, 1)]),
        })
    );
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(record.attempts[0].witness, None);
    assert_eq!(record.gates, vec![Gate::PlatformAddress(ADDRESS)]);
    assert!(fixture.address_is_held());
}

fn refusal(
    code: TenderdashErrorCode,
    possibly_accepted: bool,
) -> MockResult<BroadcastStateTransitionRequest> {
    let mut status = Status::new(code.grpc_code(), "node refusal");
    status
        .metadata_mut()
        .insert("code", (code as i32).to_string().parse().unwrap());
    Err(ExecutionError {
        inner: DapiClientError::Transport(TransportError::Grpc(status)),
        possibly_accepted,
        retries: 0,
        address: None,
    })
}

async fn refused_split(code: TenderdashErrorCode, uncertain: bool) -> Fixture {
    Fixture::build_with(
        Some(true),
        AMOUNT,
        split_version(),
        Arc::new(InMemoryOutboxStore::new()),
        refusal(code, uncertain),
    )
    .await
}

async fn refused_split_with_rows(rows: Arc<MemoryRows>) -> Fixture {
    Fixture::build_with(
        Some(true),
        AMOUNT,
        split_version(),
        Arc::new(HostOutboxStore::new(rows)),
        refusal(TenderdashErrorCode::WitnessesForbidden, false),
    )
    .await
}

#[tokio::test]
async fn should_retry_a_split_top_up_once_after_witnesses_forbidden() {
    for admitted in [true, false] {
        let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
        let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
        let request = legacy.broadcast_request_for_state_transition().unwrap();
        let wait = default_wait_request(legacy.id(), split_version());
        let directory = tempfile::tempdir().unwrap();
        let result = if admitted {
            Ok(response(BroadcastStateTransitionResponse {}))
        } else {
            refusal(TenderdashErrorCode::WitnessesForbidden, false)
        };
        save(&directory, &request, &result);
        fixture
            .sdk
            .mock()
            .load_expectations_sync(directory.path())
            .unwrap();

        let store = Arc::clone(fixture.wallet.outbox().store());
        let wallet_id = fixture.wallet.wallet_id();
        let original = Arc::new(Mutex::new(None));
        let first = Arc::clone(&original);
        fixture.wallet.outbox().on_stage(move |stage| {
            if stage == Stage::Dispatched {
                let record = &store.open_operations(wallet_id).unwrap()[0];
                first.lock().unwrap().get_or_insert(record.id);
            }
        });
        // The mock cannot prove the result in the initial wait.
        let record = fixture.unconfirmed_top_up().await;
        assert_eq!(fixture.submissions().await, (1, 0, 2));
        assert_eq!(fixture.sdk.mock().request_count(&request).await, 1);
        assert_eq!(fixture.sdk.mock().request_count(&wait).await, 1);
        assert_eq!(Some(record.id), *original.lock().unwrap());
        assert_eq!(record.attempts.len(), 2);
        assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
        assert_eq!(
            record.attempts[0].witness.as_ref(),
            Some(&fixture.broadcast.witness)
        );
        let attempt = &record.attempts[1];
        assert_eq!(attempt.bytes, legacy.transaction);
        assert_eq!(attempt.witness, None);
        assert_eq!(
            attempt.dispatch,
            if admitted {
                DispatchState::Admitted
            } else {
                DispatchState::MaybeSent
            }
        );
        assert!(fixture.address_is_held());
        if admitted {
            // Supply the proved state to the same confirmation path as a successful wait.
            let balance =
                confirm_top_up_of(&fixture.wallet, fixture.target, ADDRESS, record.id).await;
            assert_eq!(balance, NEW_BALANCE);
            let closed = fixture.wallet.stored_operation(record.id);
            assert!(matches!(closed.state, OperationState::Landed { .. }));
            assert_eq!(closed.attempts, record.attempts);
            assert!(fixture.wallet.open_operations().is_empty());
            assert!(!fixture.address_is_held());
        }
    }
}

#[tokio::test]
async fn should_keep_the_split_top_up_when_the_legacy_signer_refuses() {
    let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
    fixture.signer.refuse_second = true;

    let error = fixture.top_up().await.unwrap_err();
    assert_eq!(fixture.submissions().await, (1, 0, 2));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(
        record.attempts[0].witness.as_ref(),
        Some(&fixture.broadcast.witness)
    );
    assert!(fixture.address_is_held());
}

#[tokio::test]
async fn should_report_a_split_top_up_as_maybe_sent_when_legacy_cannot_dispatch() {
    let rows = Arc::new(MemoryRows::default());
    let mut fixture = refused_split_with_rows(Arc::clone(&rows)).await;
    // Capture what a restart between storing the latest bytes and sending them sees.
    let saved = Arc::new(Mutex::new(None));
    let snapshot = Arc::clone(&saved);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::BytesStored {
            *snapshot.lock().unwrap() = Some(rows.snapshot());
        }
    });
    let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
    let request = legacy.broadcast_request_for_state_transition().unwrap();
    let directory = tempfile::tempdir().unwrap();
    save(
        &directory,
        &request,
        &Err(ExecutionError {
            inner: DapiClientError::NoAvailableAddresses,
            possibly_accepted: false,
            retries: 0,
            address: None,
        }),
    );
    fixture
        .sdk
        .mock()
        .load_expectations_sync(directory.path())
        .unwrap();

    let error = fixture.top_up().await.unwrap_err();
    assert_eq!(fixture.submissions().await, (1, 0, 2));
    assert_eq!(fixture.sdk.mock().request_count(&request).await, 1);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        fixture
            .sdk
            .mock()
            .request_count(&default_wait_request(legacy.id(), split_version()))
            .await,
        0
    );
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(record.attempts[1].bytes, legacy.transaction);
    assert!(record.attempts[1].witness.is_none());
    assert!(fixture.address_is_held());

    let restarted = saved.lock().unwrap().take().unwrap();
    let mut resumed = refused_split_with_rows(Arc::new(restarted)).await;
    resumed
        .sdk
        .mock()
        .load_expectations_sync(directory.path())
        .unwrap();
    let pending = resumed.wallet.pending_operation();
    assert_eq!(pending.id, record.id);
    assert_eq!(pending.attempts.len(), 2);
    assert_eq!(pending.attempts[1].dispatch, DispatchState::NotYet);
    assert!(resumed.address_is_held());
    resumed
        .wallet
        .settle_due_operations_from(
            &ScriptedReads::answering(still_possible()),
            &ResumePolicy::DEFAULT,
            &ResumeSchedule::default(),
            now() + ResumePolicy::DEFAULT.rebroadcast_base,
        )
        .await;
    assert_eq!(resumed.sdk.mock().request_count(&request).await, 1);
    assert_eq!(resumed.submissions().await, (0, 0, 0));
}

#[tokio::test]
async fn should_resolve_a_split_top_up_by_either_attempt_hash() {
    for split_landed in [true, false] {
        let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
        let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
        let directory = tempfile::tempdir().unwrap();
        save(
            &directory,
            &legacy.broadcast_request_for_state_transition().unwrap(),
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        fixture
            .sdk
            .mock()
            .load_expectations_sync(directory.path())
            .unwrap();
        let record = fixture.unconfirmed_top_up().await;
        assert_eq!(record.attempts.len(), 2);
        let landed =
            Fixture::expected_form(&identity([9; 32]), split_landed, split_version()).await;
        // The mock proves the identity balance and address at height zero.
        fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;
        expect_inclusion(&fixture.sdk, &landed, 0, 0);
        fixture.wallet.settle_open_operations().await;
        let settled = fixture.wallet.stored_operation(record.id);
        assert_eq!(
            settled.state,
            OperationState::Landed {
                height: 0,
                by: LandedBy::Hash
            }
        );
        assert!(settled.applied);
        assert!(!fixture.address_is_held());
    }
}

/// Both forms spend the same address nonces, which a paid failure uses up:
/// the other form can no longer execute, so the operation is closed at once
/// and the addresses are free, though the other form has no receipt.
#[tokio::test]
async fn should_close_a_top_up_sent_in_both_forms_once_either_failed_in_a_block() {
    for split_failed in [true, false] {
        let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
        let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
        let directory = tempfile::tempdir().unwrap();
        save(
            &directory,
            &legacy.broadcast_request_for_state_transition().unwrap(),
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        fixture
            .sdk
            .mock()
            .load_expectations_sync(directory.path())
            .unwrap();
        let record = fixture.unconfirmed_top_up().await;
        assert_eq!(record.attempts.len(), 2);
        let failed =
            Fixture::expected_form(&identity([9; 32]), split_failed, split_version()).await;
        expect_inclusion(&fixture.sdk, &failed, PROOF_HEIGHT, 40_000);

        fixture.wallet.settle_open_operations().await;

        let settled = fixture.wallet.stored_operation(record.id);
        assert_eq!(
            settled.state,
            OperationState::FailedPaid {
                height: PROOF_HEIGHT,
                code: 40_000
            }
        );
        assert!(settled.applied && !settled.is_open());
        assert!(!fixture.address_is_held());
    }
}

#[tokio::test]
async fn should_keep_the_split_top_up_when_the_further_attempt_store_fails() {
    let rows = Arc::new(MemoryRows::default());
    let mut fixture = refused_split_with_rows(Arc::clone(&rows)).await;
    let failing = Arc::clone(&rows);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::Dispatched {
            failing.fail_with(Some("the host could not save"));
        }
    });
    let error = fixture.top_up().await.unwrap_err();
    rows.fail_with(None);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::PendingOperationStore(_)
    );
    assert_eq!(fixture.submissions().await, (1, 0, 2));
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert!(fixture.address_is_held());
}

#[tokio::test]
async fn should_record_only_one_legacy_attempt_for_the_same_split_top_up() {
    let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
    fixture.signer.refuse_second = true;
    let error = fixture.top_up().await.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let mut record = fixture.wallet.pending_operation();
    let attempt = |raw: RawStateTransition| Attempt {
        hash: raw.id(),
        bytes: raw.transaction,
        witness: raw.witness,
        protocol_version: split_version().protocol_version,
        dispatch: DispatchState::NotYet,
    };
    let target = identity([9; 32]);
    for invalid in [
        Fixture::expected_form(&identity([8; 32]), false, split_version()).await,
        Fixture::form_with_input(&target, false, split_version(), 2, AMOUNT).await,
        Fixture::form_with_input(&target, true, split_version(), 1, AMOUNT + 1).await,
    ] {
        assert!(record.record_attempt(attempt(invalid)).is_err());
    }
    let legacy = Fixture::expected_form(&target, false, split_version()).await;
    let mut admitted = record.clone();
    admitted.note_delivery(DispatchState::Admitted).unwrap();
    assert!(admitted.record_attempt(attempt(legacy.clone())).is_err());
    record.record_attempt(attempt(legacy)).unwrap();
    let third = Fixture::form_with_input(&target, false, split_version(), 1, AMOUNT + 1).await;
    assert!(record.record_attempt(attempt(third)).is_err());
    assert_eq!(record.attempts.len(), 2);
}

#[tokio::test]
async fn should_not_retry_a_split_top_up_after_a_concurrent_rebroadcast() {
    let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
    let store = Arc::clone(fixture.wallet.outbox().store());
    let wallet_id = fixture.wallet.wallet_id();
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::Dispatched {
            let record = &store.open_operations(wallet_id).unwrap()[0];
            store.note_rebroadcast(record.id, now()).unwrap();
        }
    });
    let error = fixture.top_up().await.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(fixture.submissions().await, (1, 0, 2));
    let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
    let request = legacy.broadcast_request_for_state_transition().unwrap();
    assert_eq!(fixture.sdk.mock().request_count(&request).await, 0);
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(record.rebroadcasts, 1);
    assert!(fixture.address_is_held());
}

#[tokio::test]
async fn should_not_retry_a_split_top_up_after_ambiguous_or_other_refusals() {
    for (code, uncertain) in [
        (TenderdashErrorCode::WitnessesForbidden, true),
        (TenderdashErrorCode::Timeout, true),
        (TenderdashErrorCode::TxMalformed, false),
    ] {
        let mut fixture = refused_split(code, uncertain).await;
        let record = fixture.unconfirmed_top_up().await;
        assert_eq!(fixture.submissions().await, (1, 1, 1));
        assert_eq!(
            record.attempts[0].witness.as_ref(),
            Some(&fixture.broadcast.witness)
        );
        assert!(fixture.address_is_held());
    }
}

/// Platform's rules refusing the top-up: the address holds less than it spends.
fn not_enough_funds() -> ConsensusError {
    ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(
        AddressesNotEnoughFundsError::new(BTreeMap::from([(ADDRESS, (0, AMOUNT))]), AMOUNT + 1),
    ))
}

/// A top-up the one node it is sent to answers with `broadcast_result`.
async fn answered(broadcast_result: MockResult<BroadcastStateTransitionRequest>) -> Fixture {
    Fixture::build_with(
        Some(true),
        AMOUNT,
        PlatformVersion::latest(),
        Arc::new(InMemoryOutboxStore::new()),
        broadcast_result,
    )
    .await
}

/// A node that refuses a top-up by Platform's rules as it arrives holds no result to wait
/// for: the refusal comes back at once with its consensus error, classed as possibly sent, so
/// a host shows it as Platform's refusal and offers no second payment.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_top_ups_consensus_refusal_without_waiting_for_its_result() {
    let mut fixture = answered(consensus_refusal(&not_enough_funds())).await;

    let error = fixture.top_up().await.unwrap_err();

    let (broadcasts, waits, _) = fixture.submissions().await;
    assert_eq!((broadcasts, waits), (1, 0), "{error:?}");
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(not_enough_funds().code()),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(error.is_platform_refusal());
    assert!(!error.is_retryable());
}

/// The refusal is one node's word and no proof: the record stays open with the bytes that
/// were sent, and holds the identity's top-up and the address until proved reads settle it
/// or the user gives up on it.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_record_and_the_address_hold_of_a_refused_top_up() {
    let fixture = answered(consensus_refusal(&not_enough_funds())).await;

    let error = fixture.top_up().await.unwrap_err();
    assert!(error.is_platform_refusal(), "{error:?}");

    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
    assert_eq!(record.gates, vec![Gate::PlatformAddress(ADDRESS)]);
    assert!(fixture.address_is_held());
    let second = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(still_possible()))
        .await
        .expect_err("refused");
    assert!(
        matches!(&second, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{second:?}"
    );
}

/// A node that did not answer in time refused nothing: it may hold the top-up, so the result
/// is waited for, and an unproved one is unconfirmed as before.
#[tokio::test(flavor = "multi_thread")]
async fn should_still_wait_after_a_delivery_error_that_is_no_refusal() {
    let mut fixture = answered(Err(ExecutionError {
        inner: DapiClientError::Transport(TransportError::Grpc(Status::deadline_exceeded(
            "no answer in time",
        ))),
        possibly_accepted: true,
        retries: 0,
        address: None,
    }))
    .await;

    let error = fixture.top_up().await.unwrap_err();

    let (broadcasts, waits, _) = fixture.submissions().await;
    assert_eq!((broadcasts, waits), (1, 1), "{error:?}");
    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_platform_refusal());
    assert!(fixture.address_is_held());
}

/// The split form's `WitnessesForbidden` is answered with the legacy form first. Platform's
/// refusal of that one is then the top-up's answer, with both forms recorded.
#[tokio::test]
async fn should_take_the_legacy_fallback_before_reporting_a_refusal_of_the_split_form() {
    let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
    let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
    let request = legacy.broadcast_request_for_state_transition().unwrap();
    let directory = tempfile::tempdir().unwrap();
    save(
        &directory,
        &request,
        &consensus_refusal(&not_enough_funds()),
    );
    fixture
        .sdk
        .mock()
        .load_expectations_sync(directory.path())
        .unwrap();

    let error = fixture.top_up().await.unwrap_err();

    assert!(error.is_platform_refusal(), "{error:?}");
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(not_enough_funds().code())
    );
    assert_eq!(fixture.submissions().await, (1, 0, 2));
    assert_eq!(fixture.sdk.mock().request_count(&request).await, 1);
    let wait = default_wait_request(legacy.id(), split_version());
    assert_eq!(fixture.sdk.mock().request_count(&wait).await, 0);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.attempts[0].bytes, fixture.broadcast.state_transition);
    assert_eq!(record.attempts[1].bytes, legacy.transaction);
    assert!(fixture.address_is_held());
}

/// The resume pass can send a record's bytes again while its first send is still under way,
/// and a node that one reached may hold them. The refusal that then ends the first send can
/// be the effect of that delivery, so it is not shown as the reason: the result is waited
/// for, as after any send that may have been delivered.
#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_the_result_when_the_bytes_were_sent_again_beside_a_refused_send() {
    for admitted in [false, true] {
        let mut fixture = answered(consensus_refusal(&not_enough_funds())).await;
        let store = Arc::clone(fixture.wallet.outbox().store());
        let wallet_id = fixture.wallet.wallet_id();
        fixture.wallet.outbox().on_stage(move |stage| {
            if stage == Stage::Dispatched {
                let record = &store.open_operations(wallet_id).unwrap()[0];
                store.note_rebroadcast(record.id, now()).unwrap();
                if admitted {
                    store
                        .note_delivery(record.id, DispatchState::Admitted)
                        .unwrap();
                }
            }
        });

        let error = fixture.top_up().await.unwrap_err();

        let (broadcasts, waits, _) = fixture.submissions().await;
        assert_eq!((broadcasts, waits), (1, 1), "{admitted}: {error:?}");
        assert_matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        );
        assert!(!error.is_platform_refusal(), "{admitted}: {error:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(fixture.address_is_held());
    }
}

/// The same of the legacy form sent after the split form's `WitnessesForbidden`: a
/// rebroadcast that ran beside its send takes its refusal as the reason away.
#[tokio::test]
async fn should_wait_for_the_result_when_the_legacy_form_was_sent_again_beside_its_refused_send() {
    let mut fixture = refused_split(TenderdashErrorCode::WitnessesForbidden, false).await;
    let legacy = Fixture::expected_form(&identity([9; 32]), false, split_version()).await;
    let request = legacy.broadcast_request_for_state_transition().unwrap();
    let directory = tempfile::tempdir().unwrap();
    save(
        &directory,
        &request,
        &consensus_refusal(&not_enough_funds()),
    );
    fixture
        .sdk
        .mock()
        .load_expectations_sync(directory.path())
        .unwrap();
    let store = Arc::clone(fixture.wallet.outbox().store());
    let wallet_id = fixture.wallet.wallet_id();
    let sends = AtomicUsize::new(0);
    fixture.wallet.outbox().on_stage(move |stage| {
        // The second send is the legacy form's.
        if stage == Stage::Dispatched && sends.fetch_add(1, Ordering::SeqCst) == 1 {
            let record = &store.open_operations(wallet_id).unwrap()[0];
            store.note_rebroadcast(record.id, now()).unwrap();
        }
    });

    let error = fixture.top_up().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert!(!error.is_platform_refusal(), "{error:?}");
    assert_eq!(fixture.sdk.mock().request_count(&request).await, 1);
    let wait = default_wait_request(legacy.id(), split_version());
    assert_eq!(fixture.sdk.mock().request_count(&wait).await, 1);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.rebroadcasts, 1);
    assert!(fixture.address_is_held());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_and_replay_the_exact_split_top_up() {
    let mut fixture = Fixture::in_version(Some(true), AMOUNT, split_version()).await;
    let record = fixture.unconfirmed_top_up().await;
    let attempt = &record.attempts[0];
    let raw = RawStateTransition {
        transaction: fixture.broadcast.state_transition.clone(),
        witness: Some(fixture.broadcast.witness.clone()),
    };
    assert!(!fixture.broadcast.witness.is_empty());
    assert_eq!(attempt.hash, raw.id());
    assert_eq!(attempt.bytes, raw.transaction);
    assert_eq!(attempt.witness, raw.witness);
    assert_eq!(attempt.protocol_version, split_version().protocol_version);
    assert_eq!(fixture.submissions().await, (1, 1, 1));

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(still_possible()))
        .await;
    assert!(matches!(
        refused,
        Err(PlatformWalletError::PendingOperationInProgress { .. })
    ));
    // The request does not send the bytes again before they are due; the
    // resume loop does, once they are.
    assert_eq!(fixture.submissions().await, (1, 1, 1));
    let due = now() + ResumePolicy::DEFAULT.rebroadcast_base;
    fixture
        .wallet
        .settle_due_operations_from(
            &ScriptedReads::answering(still_possible()),
            &ResumePolicy::DEFAULT,
            &ResumeSchedule::default(),
            due,
        )
        .await;
    assert_eq!(fixture.submissions().await, (2, 1, 1));

    expect_inclusion(&fixture.sdk, &raw, PROOF_HEIGHT, 40_000);
    fixture.wallet.settle_open_operations().await;
    let settled = fixture.wallet.stored_operation(record.id);
    assert_eq!(
        settled.state,
        OperationState::FailedPaid {
            height: PROOF_HEIGHT,
            code: 40_000
        }
    );
    assert!(settled.applied);
    assert!(!fixture.address_is_held());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_never_rebroadcast_a_split_top_up_with_a_missing_or_changed_witness() {
    let mut fixture = Fixture::in_version(Some(true), AMOUNT, split_version()).await;
    let mut record = fixture.unconfirmed_top_up().await;
    record.attempts[0].witness.as_mut().unwrap()[0] ^= 1;
    for witness in [record.attempts[0].witness.clone(), None] {
        record.attempts[0].witness = witness;
        let id = fixture.recorded_ago(record.clone(), 0);
        let result = fixture
            .wallet
            .outbox()
            .rebroadcast_once(&fixture.sdk, &fixture.wallet, id)
            .await;
        assert!(matches!(result, Err(ResolveError::NotReplayable(bad)) if bad == id));
        assert_eq!(fixture.wallet.stored_operation(id).rebroadcasts, 0);
        assert!(fixture.address_is_held());
    }
    assert_eq!(fixture.submissions().await, (1, 1, 1));
}

/// A top-up that was never sent leaves no record: the address is free and
/// the same request can be made again.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_of_a_top_up_that_was_not_sent() {
    // Platform does not know the identity: refused before signing.
    let fixture = Fixture::new(false).await;

    fixture.top_up().await.expect_err("refused");

    assert!(fixture
        .wallet
        .outbox()
        .open_operations(fixture.wallet.wallet_id())
        .expect("listed")
        .is_empty());
    assert!(!fixture.address_is_held());
}

/// While the first top-up may still execute, a second one of the same
/// identity is refused before anything is signed. The first one's bytes are
/// sent again only on the pace of the resume policy, so not by a request
/// that comes right after them.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_top_up_while_the_first_may_still_execute() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let (broadcasts, _, signatures) = fixture.submissions().await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(still_possible()))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(after.state, OperationState::Dispatched);
    assert_eq!(after.rebroadcasts, 0);
    assert!(fixture.address_is_held());
    // Nothing new was signed, and the first one's bytes are not sent again
    // before the resume policy says they are due.
    assert_eq!(fixture.submissions().await, (broadcasts, 1, signatures));
}

/// With no node reachable, a second top-up is still told that the first is
/// in progress, with its id: the stored record decides, and the failed read
/// of its outcome is not what the caller gets.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_top_up_as_in_progress_when_no_outcome_can_be_read() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let before = fixture.submissions().await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::unreachable())
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(after.state, OperationState::Dispatched);
    assert_eq!(after.rebroadcasts, 0);
    assert!(fixture.address_is_held());
    assert_eq!(fixture.submissions().await, before);
}

/// A second top-up through the public route, while nothing proves what
/// became of the first, signs nothing and waits for no new result: it is
/// refused as in progress.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_nothing_for_a_second_top_up_on_the_public_route() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let before = fixture.submissions().await;

    // The mock proves nothing of the first top-up either way.
    let refused = fixture.top_up().await.expect_err("refused");

    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::NotSent,
        "{refused:?}"
    );
    let after = fixture.submissions().await;
    // No new signature and no new result wait: at most the first one's own
    // bytes went out again.
    assert_eq!((after.1, after.2), (before.1, before.2), "{refused:?}");
    assert!(after.0 <= before.0 + 1);
    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::Dispatched
    );
    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
}

/// Once the first top-up is proved never to execute, its record is closed
/// and the identity and the address are free for a new one.
#[tokio::test(flavor = "multi_thread")]
async fn should_free_the_identity_once_the_first_top_up_cannot_execute() {
    let fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;

    fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(TransitionOutcome::CannotExecute(
            CannotExecuteReason::InputUsed,
        )))
        .await
        .expect("free");

    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(
        after.state,
        OperationState::CannotLand {
            reason: CannotLandReason::InputUsed
        }
    );
    assert!(after.applied);
    assert!(!fixture.address_is_held());
}

/// A first top-up found in a proved block with an error code was charged
/// and credited nothing: its record is closed and a new one may be made.
#[tokio::test(flavor = "multi_thread")]
async fn should_free_the_identity_once_the_first_top_up_failed_in_a_block() {
    let fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;

    fixture
        .settle_before_a_second_top_up(&ScriptedReads::in_block(40_000, PROOF_HEIGHT).of(&record))
        .await
        .expect("free");

    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::FailedPaid {
            height: PROOF_HEIGHT,
            code: 40_000
        }
    );
    assert!(!fixture.address_is_held());
}

/// A first top-up found executed in a proved block refuses the second one,
/// which would pay twice, with nothing signed. Its record is closed once
/// the identity's balance and the spent address were read again, proved.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_top_up_once_the_first_is_found_executed() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let signatures = fixture.submissions().await.2;
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        // The mock proves the balance and the address at height 0.
        .settle_before_a_second_top_up(&ScriptedReads::in_block(0, 0).of(&record))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::EarlierOperationExecuted { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(
        after.state,
        OperationState::Landed {
            height: 0,
            by: LandedBy::Hash
        }
    );
    assert!(after.applied);
    assert!(!fixture.address_is_held());
    assert_eq!(fixture.submissions().await.2, signatures);
    // Asked again, the request is a new one: nothing holds it back.
    fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(still_possible()))
        .await
        .expect("a new request");
}

/// The first top-up is found executed in a proved block, and the node asked for the identity's
/// balance is behind that block: what it proves is the state from before the top-up. Nothing is
/// written from it. The outcome stays recorded and the record open, so a later settle writes
/// the state once a node at or past the block answers.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_write_a_landed_top_up_from_a_proof_older_than_its_block() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    // The mock proves at height 0.
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::in_block(0, PROOF_HEIGHT).of(&record))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(
        after.state,
        OperationState::Landed {
            height: PROOF_HEIGHT,
            by: LandedBy::Hash
        }
    );
    assert!(!after.applied);
    assert!(fixture.address_is_held());
}

/// A durable write of the spent address that fails leaves memory current and the disk stale.
/// The same proof reconciled again finds nothing changed in memory, and must still write the
/// row before it answers that it is stored: that answer closes the top-up's record.
#[tokio::test(flavor = "multi_thread")]
async fn should_write_the_spent_address_again_after_a_durable_write_that_failed() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(false).await;
    let proved = AddressInfos::from_iter([(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 5,
        }),
    )]);
    persister.refuse_stores(Some(PersistenceErrorKind::Transient));
    assert!(
        !wallet
            .platform()
            .reconcile_address_infos_durably(&proved, PROOF_HEIGHT, "test")
            .await
    );
    persister.refuse_stores(None);
    persister.clear_stored();

    assert!(
        wallet
            .platform()
            .reconcile_address_infos_durably(&proved, PROOF_HEIGHT, "test")
            .await
    );

    assert_spent_address_reconciled(&wallet, &persister, spent).await;
}

/// The signed nonces are used up and the node tells nothing by the hash:
/// the identity's proved balance rose by exactly the signed top-up amount,
/// so the first top-up is taken to have executed and a second one is refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_take_an_exact_balance_rise_as_the_first_top_up_once_its_nonces_are_used() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect_err("refused");

    assert!(matches!(
        refused,
        PlatformWalletError::EarlierOperationExecuted { .. }
    ));
    let after = fixture.wallet.stored_operation(record.id);
    assert!(
        matches!(
            after.state,
            OperationState::Landed {
                by: LandedBy::Handler,
                ..
            }
        ),
        "{:?}",
        after.state
    );
    assert!(after.applied);
}

impl Fixture {
    /// What a second top-up is told once the first one's nonces are used up, no block result
    /// is found by its hash, and Platform proves the identity at `balance`: refused as in
    /// progress, with the first one's record left open and holding the address.
    async fn assert_not_known_whether_executed_at(mut self, balance: u64) {
        let record = self.unconfirmed_top_up().await;
        self.expect_balance_on_platform(balance).await;

        let refused = self
            .settle_before_a_second_top_up(&ScriptedReads::answering(
                TransitionOutcome::ExecutedOrSuperseded {
                    consumed_by_height: 0,
                },
            ))
            .await
            .expect_err("refused");

        assert!(
            matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == record.id.to_string()),
            "{refused:?}"
        );
        let after = self.wallet.stored_operation(record.id);
        assert_eq!(after.state, OperationState::Dispatched);
        assert!(!after.applied);
        assert!(self.address_is_held());
    }
}

/// The stored attempt of `raw`, signed at `version`.
fn attempt_of(raw: RawStateTransition, version: &PlatformVersion) -> Attempt {
    Attempt {
        hash: raw.id(),
        bytes: raw.transaction,
        witness: raw.witness,
        protocol_version: version.protocol_version,
        dispatch: DispatchState::MaybeSent,
    }
}

/// The balance rose, by less than the top-up adds: another transition raised it (another
/// device with the same seed topped the identity up with less, from the same address and
/// nonce), and nothing shows that this top-up executed. It is not taken as executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_a_rise_by_another_amount_as_the_top_up() {
    Fixture::new(true)
        .await
        .assert_not_known_whether_executed_at(BALANCE + AMOUNT / 2)
        .await;
}

/// The balance rose by more than the top-up adds: a larger top-up from another device is not
/// taken for this one either.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_a_larger_rise_as_the_top_up() {
    Fixture::new(true)
        .await
        .assert_not_known_whether_executed_at(BALANCE + 2 * AMOUNT)
        .await;
}

/// The amount is read from the stored bytes. Bytes that do not decode show none, so the
/// handler cannot tell, though the balance is the one the record's own top-up leaves.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_a_top_up_whose_stored_bytes_do_not_decode_unattributed() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let OperationKind::IdentityTopUpFromAddresses(top_up) = &record.kind else {
        panic!("a top-up was recorded: {:?}", record.kind);
    };
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;
    let nonces_used = Evidence::GatesConsumed {
        consumed_by_height: 0,
    };
    let mut undecodable = record.clone();
    undecodable.attempts[0].bytes.truncate(8);

    let intact = fixture
        .wallet
        .attribute_address_top_up(top_up, &record, nonces_used)
        .await
        .expect("attributed");
    let broken = fixture
        .wallet
        .attribute_address_top_up(top_up, &undecodable, nonces_used)
        .await
        .expect("attributed");

    assert_eq!(intact, Attribution::Landed { height: 0 });
    assert_eq!(broken, Attribution::Unknown);
}

/// What Drive adds to the identity is the sum of the inputs less the output, whichever part
/// of them pays the fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_read_the_credits_of_a_signed_top_up_as_its_inputs_less_its_output() {
    let fixture = Fixture::new(true).await;
    let version = fixture.sdk.version();
    let mut record = fixture.unconfirmed_top_up().await;
    let second_input = PlatformAddress::P2pkh([7; 20]);
    let signature = AddressWitness::P2pkh {
        signature: vec![0; 65].into(),
    };
    let with_output = StateTransition::from(IdentityTopUpFromAddressesTransition::from(
        IdentityTopUpFromAddressesTransitionV0 {
            inputs: BTreeMap::from([(ADDRESS, (1, AMOUNT)), (second_input, (1, AMOUNT))]),
            output: Some((PlatformAddress::P2pkh([8; 20]), AMOUNT / 4)),
            identity_id: fixture.target,
            fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
            user_fee_increase: 0,
            input_witnesses: vec![signature.clone(), signature],
        },
    ));
    record.attempts = vec![attempt_of(
        RawStateTransition {
            transaction: with_output
                .broadcast_request_for_state_transition()
                .unwrap()
                .state_transition,
            witness: None,
        },
        version,
    )];

    assert_eq!(
        signed_top_up_credits(&fixture.target, &record),
        Some(2 * AMOUNT - AMOUNT / 4)
    );
    assert_eq!(
        signed_top_up_credits(&Identifier::from(OWN_IDENTITY), &record),
        None,
        "a top-up of another identity"
    );
}

/// A record may hold the top-up in both forms, and either may be the one that executed. When
/// the two would add different amounts, the record shows no single amount.
#[tokio::test(flavor = "multi_thread")]
async fn should_read_no_credits_from_attempts_that_disagree_on_the_amount() {
    let fixture = Fixture::new(true).await;
    let version = fixture.sdk.version();
    let target = identity([9; 32]);
    let mut record = fixture.unconfirmed_top_up().await;
    assert_eq!(
        signed_top_up_credits(&fixture.target, &record),
        Some(AMOUNT)
    );
    let same_amount = Fixture::form_with_input(&target, false, version, 1, AMOUNT).await;
    let other_amount = Fixture::form_with_input(&target, false, version, 1, AMOUNT / 2).await;

    record.attempts.push(attempt_of(same_amount, version));
    assert_eq!(
        signed_top_up_credits(&fixture.target, &record),
        Some(AMOUNT)
    );
    record.attempts.push(attempt_of(other_amount, version));
    assert_eq!(signed_top_up_credits(&fixture.target, &record), None);

    record.attempts.clear();
    assert_eq!(signed_top_up_credits(&fixture.target, &record), None);
}

/// The signed nonces are used up and the identity's balance did not rise: nothing shows yet
/// whether the first top-up executed (the identity may have spent since), so it is not known
/// yet. A second top-up is refused as in progress, never told the first failed: the record
/// keeps its hold on the identity and the address, and its bytes, which can no longer execute,
/// are not sent again.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_top_up_while_it_is_not_known_whether_the_first_executed() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let before = fixture.submissions().await;
    fixture.expect_balance_on_platform(BALANCE).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(after.state, OperationState::Dispatched);
    assert!(!after.applied);
    assert_eq!(after.rebroadcasts, 0);
    assert!(fixture.address_is_held());
    assert_eq!(fixture.submissions().await, before);
}

/// The signed nonces are used up and the identity's balance cannot be read (the mock expects no
/// such read): a second top-up is refused as in progress, not with the read's own error.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_top_up_while_the_balance_cannot_be_read() {
    let fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::Dispatched
    );
    assert!(fixture.address_is_held());
}

/// The same reads a day after the top-up was recorded, on a look made once the recheck gap has
/// passed: the wallet stops asking. The stored bytes can never execute now, so the record is
/// closed, as unattributed. The top-up may have executed all the same, so the same top-up asked
/// again is refused once, with nothing signed or recorded for it, and its caller told to check
/// the balance. Asked once more it is a new request: it is signed and sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_stop_the_same_request_once_when_the_earlier_one_closes_unattributed() {
    let mut fixture = Fixture::new(true).await;
    let sent = fixture.unconfirmed_top_up().await;
    let record = fixture.recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs());
    fixture.wallet.pass_the_recheck_gap(record);
    let before = fixture.submissions().await;
    fixture.expect_balance_on_platform(BALANCE).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect_err("refused once");

    assert!(
        matches!(&refused, PlatformWalletError::EarlierOperationUnattributed { operation }
            if *operation == record.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());
    assert_eq!(
        fixture.wallet.stored_operation(record).state,
        OperationState::Unattributed {
            consumed_by_height: 0
        }
    );
    assert!(!fixture.address_is_held());
    // Nothing was signed or sent for the refused request, and no record was made for it.
    assert_eq!(fixture.submissions().await, before);
    assert!(fixture.wallet.open_operations().is_empty());

    // Asked again, the request is a new one: nothing holds it back.
    let again = fixture.unconfirmed_top_up().await;

    assert_ne!(again.id, record);
    assert_eq!(fixture.submissions().await.2, before.2 + 1);
}

/// The user is told to check the balance before topping up again, so by the time the record is
/// closed as unattributed the wallet has read it again, and the address the top-up spent from,
/// and stored both: the top-up may have executed. Until that is done the record stays open.
#[tokio::test(flavor = "multi_thread")]
async fn should_store_the_balance_and_the_address_when_a_top_up_closes_unattributed() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);
    let version = wallet.sdk().version();
    let mut sent = wallet.stored_operation(dispatched_top_up(&wallet, own, spent));
    // Bytes that decode, of a top-up that does not leave the balance proved below.
    let signed = Fixture::expected_top_up(&identity(OWN_IDENTITY), version).await;
    sent.attempts = vec![attempt_of(signed, version)];
    let record = wallet.recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs());
    wallet.pass_the_recheck_gap(record);
    let mut sdk = wallet.sdk().clone();
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(own, Some(NEW_BALANCE))
        .await
        .unwrap();
    let reads = ScriptedReads::answering(TransitionOutcome::ExecutedOrSuperseded {
        consumed_by_height: 0,
    });
    let ask_again = async || {
        wallet
            .settle_before_a_request(&reads, top_up_intent_key(&own), &[])
            .await
            .expect_err("refused")
    };

    // The address cannot be read yet.
    let refused = ask_again().await;

    assert!(
        matches!(
            refused,
            PlatformWalletError::PendingOperationInProgress { .. }
        ),
        "{refused:?}"
    );
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 0,
    };
    let open = wallet.stored_operation(record);
    assert_eq!((open.state, open.applied), (unattributed, false));

    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
            BTreeSet::from([spent]),
            Some(AddressInfos::from_iter([(
                spent,
                Some(AddressInfo {
                    address: spent,
                    nonce: 4,
                    balance: 5,
                }),
            )])),
        )
        .await
        .unwrap();

    let refused = ask_again().await;

    assert!(
        matches!(
            refused,
            PlatformWalletError::EarlierOperationUnattributed { .. }
        ),
        "{refused:?}"
    );
    let closed = wallet.stored_operation(record);
    assert_eq!((closed.state, closed.applied), (unattributed, true));
    let cached = wallet
        .wallet_manager()
        .read()
        .await
        .info(&wallet.wallet_id())
        .identity_manager
        .identity(&own)
        .unwrap()
        .identity
        .balance();
    assert_eq!(cached, NEW_BALANCE);
    // The mock proves at height 0.
    assert_spent_address_reconciled_at(&wallet, &persister, spent, 0).await;
}

/// A record closed as unattributed stops only the request it is. Another top-up or spend from
/// the address the record held is another operation: it goes through, with the address free.
#[tokio::test(flavor = "multi_thread")]
async fn should_let_another_request_through_when_a_record_sharing_its_gate_closes_unattributed() {
    let another_top_up = top_up_intent_key(&Identifier::from(OWN_IDENTITY));
    let transfer = AddressSpend::Transfer(AddressFundsTransfer { account_index: 0 }).intent_key();
    for intent in [another_top_up, transfer] {
        let mut fixture = Fixture::new(true).await;
        let sent = fixture.unconfirmed_top_up().await;
        let record = fixture.recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs());
        fixture.wallet.pass_the_recheck_gap(record);
        fixture.expect_balance_on_platform(BALANCE).await;

        fixture
            .wallet
            .settle_before_a_request(
                &ScriptedReads::answering(TransitionOutcome::ExecutedOrSuperseded {
                    consumed_by_height: 0,
                }),
                intent,
                &[Gate::PlatformAddress(ADDRESS)],
            )
            .await
            .expect("another operation");

        assert_eq!(
            fixture.wallet.stored_operation(record).state,
            OperationState::Unattributed {
                consumed_by_height: 0
            }
        );
        assert!(!fixture.address_is_held());
    }
}

/// A balance read from a node behind the block that used the nonces up decides nothing, risen
/// or not: the second top-up is refused as in progress, and the record stays dispatched and is
/// asked about again.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_decide_from_a_balance_older_than_the_block_that_used_the_nonces() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    // The mock proves at height 0.
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 60,
            },
        ))
        .await
        .expect_err("undecided");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::Dispatched
    );
    assert!(fixture.address_is_held());
}

/// The same a day after the top-up was recorded, as when the app was closed after sending and
/// opened the next day: the wait for an attribution is over at the first look. A balance read
/// from a node one block behind the block that used the nonces still decides nothing, so that
/// look does not end the wait. The record keeps its hold, and the next look, answered by a
/// node at the block, shows that the top-up executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_old_top_up_open_when_its_balance_is_read_one_block_behind() {
    let mut fixture = Fixture::new(true).await;
    let sent = fixture.unconfirmed_top_up().await;
    let record = fixture.recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    // The mock proves at height 0.
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 1,
            },
        ))
        .await
        .expect_err("undecided");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.to_string()),
        "{refused:?}"
    );
    assert_eq!(
        fixture.wallet.stored_operation(record).state,
        OperationState::Dispatched
    );
    assert!(fixture.address_is_held());

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::answering(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect_err("executed");

    assert!(
        matches!(
            refused,
            PlatformWalletError::EarlierOperationExecuted { .. }
        ),
        "{refused:?}"
    );
    let after = fixture.wallet.stored_operation(record);
    assert_eq!(
        after.state,
        OperationState::Landed {
            height: 0,
            by: LandedBy::Handler
        }
    );
    assert!(after.applied);
}

/// A confirmed top-up closes its record once its result is in the wallet's
/// state, freeing the address it spent from.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_the_record_of_a_confirmed_top_up() {
    let (_manager, wallet, _persister, spent) = confirmed_top_up_wallet(true).await;

    confirm_top_up(&wallet, Identifier::from(OWN_IDENTITY), spent).await;

    assert!(wallet
        .outbox()
        .open_operations(wallet.wallet_id())
        .expect("listed")
        .is_empty());
    wallet
        .platform()
        .ensure_no_pending_spend([&spent])
        .expect("the address is free");
}

/// A spend from an address a pending top-up holds is refused before it is
/// signed, on the transfer and the withdrawal alike; another address of the
/// wallet is not held.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_spend_from_an_address_a_pending_top_up_holds() {
    let (_manager, wallet, _persister, held) = confirmed_top_up_wallet(false).await;
    let operation = dispatched_top_up(&wallet, Identifier::from([9; 32]), held);
    let signer = AddressSigner::default();
    let other = PlatformAddress::P2pkh([8; 20]);
    // The destination must still be creditable for the transfer to reach the pending input check.
    wallet
        .sdk()
        .mock_verified_protocol_version(
            POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1,
        )
        .expect("a mock SDK accepts the network version");

    let transfer = wallet
        .platform()
        .transfer(
            0,
            InputSelection::Explicit(BTreeMap::from([(held, AMOUNT)])),
            BTreeMap::from([(other, AMOUNT)]),
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            None,
            &signer,
        )
        .await
        .expect_err("refused");

    assert!(
        matches!(&transfer, PlatformWalletError::PendingOperationInProgress { operation: by }
            if *by == operation.to_string()),
        "{transfer:?}"
    );
    assert_eq!(transfer.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(signer.calls.load(Ordering::SeqCst), 0);
    wallet
        .platform()
        .ensure_no_pending_spend([&other])
        .expect("another address is free");
}

/// A withdrawal preflight does not offer a plan the withdrawal would refuse: a plan spending
/// from a held address is refused as the withdrawal is, and a plan from a free address stands.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_offer_a_withdrawal_plan_spending_from_a_held_address() {
    let (_manager, wallet, _persister, held) = confirmed_top_up_wallet(false).await;
    let operation = dispatched_top_up(&wallet, Identifier::from([9; 32]), held);
    let plan_from = |address: PlatformAddress| WithdrawalPlan {
        inputs: BTreeMap::from([(address, AMOUNT)]),
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        net_withdrawable: AMOUNT,
        estimated_fee: 0,
        min_withdrawable: 0,
        max_withdrawable: AMOUNT,
    };

    let refused = wallet
        .platform()
        .not_held_by_a_pending_operation(plan_from(held))
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation: by }
            if *by == operation.to_string()),
        "{refused:?}"
    );
    wallet
        .platform()
        .not_held_by_a_pending_operation(plan_from(PlatformAddress::P2pkh([8; 20])))
        .expect("another address is free");
}

/// A resolution running beside the sender can record the outcome first,
/// from its own proved read. The sender's confirmed result still closes the
/// record, and the outcome recorded first stands.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_record_whose_outcome_another_resolution_recorded_first() {
    let (_manager, wallet, _persister, spent) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);
    let operation = dispatched_top_up(&wallet, own, spent);
    let by_hash = OperationState::Landed {
        height: 7,
        by: LandedBy::Hash,
    };
    wallet
        .outbox()
        .store()
        .set_outcome(operation, by_hash)
        .expect("recorded");

    confirm_top_up_of(&wallet, own, spent, operation).await;

    let record = wallet
        .outbox()
        .store()
        .get(operation)
        .expect("read")
        .expect("kept");
    assert_eq!(record.state, by_hash);
    assert!(record.applied);
    wallet
        .platform()
        .ensure_no_pending_spend([&spent])
        .expect("the address is free");
}

/// The wallet looks for a pending top-up's outcome between requests too, in
/// its resume loop: while it may still execute, its bytes are sent once
/// more, once they are due, and it stays recorded.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_a_pending_top_up_again_between_requests() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    let (broadcasts, waits, signatures) = fixture.submissions().await;

    // The mock proves nothing of the top-up either way.
    let due = now() + ResumePolicy::DEFAULT.rebroadcast_base;
    let open = fixture
        .wallet
        .settle_due_operations(&ResumePolicy::DEFAULT, &ResumeSchedule::default(), due)
        .await;

    assert_eq!(open, Some(vec![record.id]));
    let after = fixture.wallet.stored_operation(record.id);
    assert_eq!(after.state, OperationState::Dispatched);
    assert_eq!(after.rebroadcasts, 1);
    assert_eq!(
        fixture.submissions().await,
        (broadcasts + 1, waits, signatures)
    );
}

/// A manager whose host fails to store a pending operation refuses a top-up
/// before the host is asked to sign, as not sent, and keeps nothing in
/// memory in the host's place.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_before_asking_the_signer_when_the_host_store_fails() {
    let rows = Arc::new(MemoryRows::default());
    rows.fail_with(Some("the host could not save"));
    let mut fixture = Fixture::build_over(
        Some(true),
        AMOUNT,
        Arc::new(HostOutboxStore::new(
            Arc::clone(&rows) as Arc<dyn OperationRowStore>
        )),
    )
    .await;

    for (route, refused) in fixture.top_up_on_every_route().await {
        let refused = refused.expect_err(route);
        assert!(
            matches!(&refused, PlatformWalletError::PendingOperationStore(reason)
                if reason.contains("the host could not save")),
            "{route}: {refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{route}"
        );
        assert!(!refused.is_retryable(), "{route}");
    }
    // Nothing was signed, sent or waited for.
    assert_eq!(fixture.submissions().await, (0, 0, 0));
    // Nor is any other spend from a Platform address signed.
    assert!(matches!(
        fixture
            .wallet
            .platform()
            .ensure_no_pending_spend([&ADDRESS]),
        Err(PlatformWalletError::PendingOperationStore(_))
    ));
}

/// A top-up reaches the stages a development build can be stopped at in
/// this order: recorded before the signer is asked, its bytes stored and its
/// dispatch claimed before the first dispatch, then sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_reach_the_stages_of_a_send_in_order() {
    let fixture = Fixture::new(true).await;
    let reached: Arc<Mutex<Vec<(Stage, usize)>>> = Arc::default();
    {
        let reached = Arc::clone(&reached);
        let wallet = Arc::clone(&fixture.wallet);
        fixture.wallet.outbox().on_stage(move |stage| {
            let open = wallet
                .outbox()
                .open_operations(wallet.wallet_id())
                .expect("listed");
            reached
                .lock()
                .unwrap()
                .push((stage, open[0].attempts.len()));
        });
    }

    fixture.unconfirmed_top_up().await;

    // With the bytes it had stored at each: none while it was being signed.
    assert_eq!(
        *reached.lock().unwrap(),
        [
            (Stage::Reserved, 0),
            (Stage::BytesStored, 1),
            (Stage::DispatchClaimed, 1),
            (Stage::Dispatched, 1),
        ]
    );
    assert_eq!(fixture.signer.calls.load(Ordering::SeqCst), 1);
}

/// A confirmed top-up reaches the two stages after its send in order: its
/// outcome known and not yet written, then written and its record open.
#[tokio::test(flavor = "multi_thread")]
async fn should_reach_the_stages_of_a_confirmed_result_in_order() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);
    let operation = dispatched_top_up(&wallet, own, spent);
    let reached: Arc<Mutex<Vec<(Stage, usize, bool)>>> = Arc::default();
    {
        let (reached, persister) = (Arc::clone(&reached), Arc::clone(&persister));
        let store = Arc::clone(wallet.outbox().store());
        wallet.outbox().on_stage(move |stage| {
            let open = store.get(operation).expect("read").expect("kept").is_open();
            reached
                .lock()
                .unwrap()
                .push((stage, persister.stored().len(), open));
        });
    }

    confirm_top_up_of(&wallet, own, spent, operation).await;

    let reached = reached.lock().unwrap().clone();
    assert_eq!(
        reached.iter().map(|(stage, ..)| *stage).collect::<Vec<_>>(),
        [Stage::OutcomeKnown, Stage::Applied]
    );
    // Nothing written at the first, the result written at the second, and
    // the record still open at both.
    assert_eq!(reached[0].1, 0);
    assert!(reached[1].1 > 0);
    assert!(reached[0].2 && reached[1].2);
}

/// A top-up the user gave up on may execute after all. The wallet's ordinary
/// address sync then writes what the proof shows of the spent address, as it
/// does for any spend made elsewhere, and the record stays closed: it is not
/// looked at, sent again or reopened, and it holds nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_abandoned_top_up_closed_when_its_bytes_land_after_all() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(true).await;
    let own = Identifier::from(OWN_IDENTITY);
    let operation = dispatched_top_up(&wallet, own, spent);
    wallet
        .outbox()
        .abandon(wallet.wallet_id(), operation)
        .expect("abandoned");

    // The bytes executed: the next address sync reads the address spent.
    let proved = AddressInfos::from_iter([(
        spent,
        Some(AddressInfo {
            address: spent,
            nonce: 4,
            balance: 5,
        }),
    )]);
    assert!(
        wallet
            .platform()
            .reconcile_address_infos_durably(&proved, PROOF_HEIGHT, "address sync")
            .await
    );
    let still_open = wallet
        .settle_due_operations(
            &ResumePolicy::DEFAULT,
            &ResumeSchedule::looking_at_once(),
            now() + 86_400,
        )
        .await;

    assert_spent_address_reconciled(&wallet, &persister, spent).await;
    assert_eq!(still_open, Some(Vec::new()));
    let record = wallet
        .outbox()
        .store()
        .get(operation)
        .expect("read")
        .expect("kept");
    assert!(matches!(record.state, OperationState::Abandoned));
    assert!(!record.is_open());
    assert_eq!(record.rebroadcasts, 0);
    assert!(wallet
        .outbox()
        .open_operations(wallet.wallet_id())
        .expect("listed")
        .is_empty());
    wallet
        .platform()
        .ensure_no_pending_spend([&spent])
        .expect("the address is free");
    // The same request made again is a new operation.
    dispatched_top_up(&wallet, own, spent);
}
