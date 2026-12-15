//! Address top-up of any identity, the wallet's own or someone else's, and
//! of the deprecated routes running on it, against mock DAPI expectations.
//!
//! What is real and what is modelled:
//! - The identity fetch, the address-nonce lookup, the transition build,
//!   its signing and its broadcast are real, answered by mock expectations.
//!   The broadcast expectation is keyed by the exact bytes of the transition
//!   built from the identity Platform returned.
//! - The mock SDK cannot answer the result wait with a verifiable proof, so
//!   no scenario here reaches the success branch through the network (and
//!   so the balance write-back and the reconciliation of the spent
//!   addresses, which only run on success): those are driven through the
//!   composite's seam with a confirmed result. The submitted top-up ends
//!   `StateTransitionResultUnconfirmed`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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
use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::status_by_hash::TransitionStatusByHash;
use dash_sdk::query_types::{AddressInfo, AddressInfos, IdentityBalance};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityV0};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::types::blocks::BlockTransaction;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use tokio::sync::{Notify, Semaphore};

use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PaymentDelivery;
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{AddressTopUp, OperationKind};
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{
    CannotLandReason, Gate, LandedBy, OperationId, OperationState, PendingOperation,
};
use crate::outbox::resolve::OutcomeSource;
use crate::outbox::row::{MemoryRows, OperationRowStore};
use crate::wallet::identity::network::{top_up_intent_key, ConfirmedTopUp, TopUpScope};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::platform_addresses::InputSelection;
use crate::wallet::platform_wallet::WalletId;
use crate::PendingOperationStore;
use crate::{PlatformWallet, PlatformWalletManager};

const ADDRESS: PlatformAddress = PlatformAddress::P2pkh([7; 20]);
const AMOUNT: u64 = 100_000_000;
const BALANCE: u64 = 123_000;
/// An identity the wallet manages, unrelated to the one topped up.
const OWN_IDENTITY: [u8; 32] = [3; 32];

#[derive(Debug, Default)]
struct AddressSigner(AtomicUsize);

#[async_trait::async_trait]
impl Signer<PlatformAddress> for AddressSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![7; 65].into())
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

struct NoopEvents;
impl EventHandler for NoopEvents {}
impl PlatformEventHandler for NoopEvents {}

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

    /// `on_platform` `None`: Platform cannot be reached to look the
    /// identity up, there is no expectation for the request.
    /// `address_balance` is what Platform holds on [`ADDRESS`].
    async fn build(on_platform: Option<bool>, address_balance: u64) -> Self {
        Self::build_over(
            on_platform,
            address_balance,
            PendingOperationStore::in_memory(),
        )
        .await
    }

    /// [`Self::build`], with the manager keeping its pending operations in
    /// `pending_operations`.
    async fn build_over(
        on_platform: Option<bool>,
        address_balance: u64,
        pending_operations: PendingOperationStore,
    ) -> Self {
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
        let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            &target,
            BTreeMap::from([(ADDRESS, (1, AMOUNT))]),
            &AddressSigner::default(),
            0,
            sdk.version(),
            None,
        )
        .await
        .unwrap();
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        let wait = transition
            .wait_for_state_transition_result_request()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        save(
            &directory,
            &broadcast,
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        // A proof the mock cannot verify: the submitted top-up stays unconfirmed.
        save(
            &directory,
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
        let manager = Arc::new(PlatformWalletManager::with_pending_operation_store(
            Arc::new(sdk.clone()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEvents),
            pending_operations,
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
            signer: AddressSigner::default(),
        }
    }

    async fn top_up(&self) -> Result<u64, PlatformWalletError> {
        self.top_up_with(vec![(ADDRESS, AMOUNT)]).await
    }

    /// The top-up of any identity, topping up `target`.
    async fn top_up_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.wallet
            .top_up_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
    }

    /// The deprecated external route, topping up `target`.
    #[allow(deprecated)]
    async fn top_up_external_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.wallet
            .top_up_external_identity_from_addresses(&self.target, inputs, &self.signer, settings())
            .await
    }

    /// The deprecated managed route, topping up `identity_id`.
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

    /// The deprecated managed route, topping up [`OWN_IDENTITY`].
    async fn top_up_own_with(
        &self,
        inputs: Vec<(PlatformAddress, u64)>,
    ) -> Result<u64, PlatformWalletError> {
        self.top_up_managed_with(OWN_IDENTITY, inputs).await
    }

    /// One top-up of [`AMOUNT`] from [`ADDRESS`] on each route, named: the
    /// top-up of any identity and the deprecated external route topping up
    /// `target`, the deprecated managed route [`OWN_IDENTITY`].
    async fn top_up_on_every_route(&self) -> [(&'static str, Result<u64, PlatformWalletError>); 3] {
        let rows = || vec![(ADDRESS, AMOUNT)];
        [
            ("any", self.top_up_with(rows()).await),
            ("external", self.top_up_external_with(rows()).await),
            ("managed", self.top_up_own_with(rows()).await),
        ]
    }

    /// Platform knows [`OWN_IDENTITY`] at [`BALANCE`].
    async fn expect_own_identity_on_platform(&mut self) {
        self.sdk
            .mock()
            .expect_fetch(Identifier::from(OWN_IDENTITY), Some(identity(OWN_IDENTITY)))
            .await
            .unwrap();
    }

    async fn managed_identity_ids(&self) -> Vec<Identifier> {
        self.wallet
            .wallet_manager()
            .read()
            .await
            .get_wallet_info(&self.wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_ids()
    }

    async fn submissions(&mut self) -> (usize, usize, usize) {
        let broadcasts = self.sdk.mock().request_count(&self.broadcast).await;
        let waits = self.sdk.mock().request_count(&self.wait).await;
        (broadcasts, waits, self.signer.0.load(Ordering::SeqCst))
    }

    /// The broadcasts and result waits of a top-up of `recipient` signed
    /// like [`AddressSigner`]: [`Self::submissions`] counts only the
    /// external recipient's requests, which a managed top-up never matches.
    async fn submissions_for(&mut self, recipient: [u8; 32]) -> (usize, usize) {
        let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            &identity(recipient),
            BTreeMap::from([(ADDRESS, (1, AMOUNT))]),
            &AddressSigner::default(),
            0,
            self.sdk.version(),
            None,
        )
        .await
        .unwrap();
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        let wait = transition
            .wait_for_state_transition_result_request()
            .unwrap();
        let broadcasts = self.sdk.mock().request_count(&broadcast).await;
        let waits = self.sdk.mock().request_count(&wait).await;
        (broadcasts, waits)
    }
}

/// The top-up of an identity the wallet does not manage is built from the
/// identity Platform returned, signed once and submitted, instead of being
/// refused for not being in the identity manager, by the top-up of any
/// identity and by the deprecated external route alike.
#[tokio::test(flavor = "multi_thread")]
async fn should_submit_a_top_up_for_an_identity_the_wallet_does_not_manage() {
    for external in [false, true] {
        let mut fixture = Fixture::new(true).await;

        let error = match external {
            false => fixture.top_up().await,
            true => fixture.top_up_external_with(vec![(ADDRESS, AMOUNT)]).await,
        }
        .expect_err("the mock cannot prove the result");

        assert!(
            matches!(
                error,
                PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
            ),
            "external route {external}: the top-up must be submitted, got {error:?}"
        );
        assert_eq!(fixture.submissions().await, (1, 1, 1));
        // The per-recipient count matches the requests a send really makes.
        assert_eq!(fixture.submissions_for([9; 32]).await, (1, 1));
    }
}

/// The top-up of any identity submits a top-up of one of the wallet's own
/// identities as well: the identity is fetched from Platform like any other,
/// not read from the identity manager.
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
        .expect_err("the mock cannot prove the result");

    assert!(
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ),
        "the top-up must be submitted, got {error:?}"
    );
    assert_eq!(fixture.submissions_for(OWN_IDENTITY).await, (1, 1));
    assert_eq!(
        fixture.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

/// Topping up someone else's identity never records it as the wallet's own,
/// on the top-up of any identity and on the deprecated external route.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_the_identity_manager_unchanged() {
    for external in [false, true] {
        let fixture = Fixture::new(true).await;
        let before = fixture.managed_identity_ids().await;

        let _ = match external {
            false => fixture.top_up().await,
            true => fixture.top_up_external_with(vec![(ADDRESS, AMOUNT)]).await,
        };

        assert_eq!(fixture.managed_identity_ids().await, before);
        assert_eq!(before, vec![Identifier::from(OWN_IDENTITY)]);
    }
}

/// The deprecated managed route keeps refusing an identity the identity
/// manager does not hold, even one Platform knows, with the typed not-found
/// error and nothing asked, signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_unmanaged_identity_on_the_deprecated_managed_route() {
    let mut fixture = Fixture::new(true).await;
    let target = fixture.target;

    let refused = fixture
        .top_up_managed_with(target.to_buffer(), vec![(ADDRESS, AMOUNT)])
        .await;

    assert!(
        matches!(&refused, Err(PlatformWalletError::IdentityNotFound(id)) if *id == target),
        "got {refused:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0));
    assert_eq!(
        fixture.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

/// An identity Platform does not know is refused with the typed not-found
/// error before anything is signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_identity_platform_does_not_know_without_submitting() {
    let mut fixture = Fixture::new(false).await;

    let error = fixture
        .top_up()
        .await
        .expect_err("an unknown identity cannot be topped up");

    assert!(
        matches!(error, PlatformWalletError::IdentityNotFound(id) if id == fixture.target),
        "got {error:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0));
    assert_eq!(
        fixture.managed_identity_ids().await,
        vec![Identifier::from(OWN_IDENTITY)]
    );
}

/// A recipient lookup that fails (here a transport error) is reported as its
/// own not-sent error, not as a generic SDK error a host must read as "may
/// have gone through", with nothing signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_failed_recipient_lookup_as_not_sent() {
    let mut fixture = Fixture::build(None, AMOUNT).await;

    let error = fixture
        .top_up()
        .await
        .expect_err("the identity cannot be looked up");

    assert!(
        matches!(&error, PlatformWalletError::IdentityLookupFailed { identity_id, .. }
            if *identity_id == fixture.target),
        "got {error:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// An empty funding map is the caller's mistake on every route, refused as
/// `InvalidParameter` before any network I/O, with nothing signed or
/// submitted: whether Platform knows the identity, does not know it, or
/// cannot be asked, the lookup never decides the error.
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
            assert!(
                matches!(&result, Err(PlatformWalletError::InvalidParameter(reason))
                    if reason == "no funding rows were provided"),
                "{on_platform:?}: got {result:?}"
            );
        }
        assert_eq!(fixture.submissions().await, (0, 0, 0));
    }
}

/// The deprecated managed route reads the identity, and so the balance its
/// growth is measured against, from Platform before signing, as the top-up
/// of any identity does: a read that fails (here no answer to the request)
/// is the not-sent lookup failure, and Platform returning no identity for
/// the wallet's own is balance-unavailable (retryable), not not-found, both
/// with nothing signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_read_the_managed_identitys_balance_from_platform_before_signing() {
    let own = Identifier::from(OWN_IDENTITY);
    let mut fixture = Fixture::new(true).await;

    let unreachable = fixture.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await;
    assert!(
        matches!(&unreachable, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
            if *identity_id == own),
        "got {unreachable:?}"
    );

    fixture
        .sdk
        .mock()
        .expect_fetch::<Identity, Identifier>(own, None)
        .await
        .unwrap();
    let no_balance = fixture.top_up_own_with(vec![(ADDRESS, AMOUNT)]).await;
    assert!(
        matches!(&no_balance, Err(PlatformWalletError::IdentityBalanceUnavailable(id)) if *id == own),
        "got {no_balance:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// A handle to a wallet removed, or re-created under the same id, since it
/// was taken tops up nothing, on the top-up of any identity and on both
/// deprecated routes: refused before the identity is fetched, anything is
/// signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_from_a_wallet_no_longer_current_on_every_route() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture
        .manager
        .remove_wallet(&wallet_id)
        .await
        .expect("removed");

    for (route, removed) in fixture.top_up_on_every_route().await {
        assert!(
            matches!(&removed, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id)),
            "{route} route: {removed:?}"
        );
    }

    let recreated = fixture
        .manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .expect("re-created");
    assert_eq!(recreated.wallet_id(), wallet_id);
    for (route, superseded) in fixture.top_up_on_every_route().await {
        assert!(
            matches!(
                superseded,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{route} route: {superseded:?}"
        );
    }
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// The managed sign step reads the wallet manager outside the lifecycle
/// gate, so a wallet re-created after the gate's liveness check must still
/// be refused there as not sent: never read as the replacement's state
/// (which lacks the identity and would say `IdentityNotFound`), never signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_the_managed_sign_step_of_a_re_created_wallet_as_not_sent() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture
        .manager
        .remove_wallet(&wallet_id)
        .await
        .expect("removed");
    fixture
        .manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .expect("re-created");

    let signed = fixture
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            &Identifier::from(OWN_IDENTITY),
            vec![(ADDRESS, AMOUNT)],
            &fixture.signer,
            settings(),
            TopUpScope::ManagedOnly,
        )
        .await
        .err();
    assert!(
        matches!(&signed, Some(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id)),
        "{signed:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// A wallet removed after the entry check, while the identity and the
/// address nonces are read, asks the host for no signature: the sign step
/// is refused before signing, with nothing submitted. The sign step past
/// the composite's entry check is driven directly, on the wallet already
/// removed.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_ask_the_host_to_sign_for_a_wallet_removed_during_the_reads() {
    let mut fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    fixture
        .manager
        .remove_wallet(&wallet_id)
        .await
        .expect("removed");

    let refused = fixture
        .wallet
        .identity()
        .sign_top_up_from_addresses(
            &fixture.target,
            vec![(ADDRESS, AMOUNT)],
            &fixture.signer,
            settings(),
            TopUpScope::AnyIdentity,
        )
        .await
        .err();
    assert!(
        matches!(&refused, Some(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id)),
        "{refused:?}"
    );
    assert_eq!(fixture.submissions().await, (0, 0, 0), "nothing is signed");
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

/// A removal never waits for a top-up whose host signer is still pending
/// (an open signing prompt, or a signer that itself awaits the removal): the
/// signing runs outside the lifecycle gate. A signature returned after the
/// removal sends nothing: the top-up is refused as removed, for a managed
/// identity and for any other.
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
        // Bounded: a route that fails before signing never notifies.
        tokio::time::timeout(Duration::from_secs(5), signer.entered.notified())
            .await
            .unwrap_or_else(|_| panic!("managed {managed}: the top-up never reached the signer"));

        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.manager.remove_wallet(&wallet_id),
        )
        .await
        .unwrap_or_else(|_| panic!("managed {managed}: the removal waited for the host signer"))
        .expect("removed");
        assert!(!fixture.wallet.core().is_current_generation().await);

        signer.release.add_permits(1);
        let topped_up = top_up.await.expect("top-up task");
        assert!(
            matches!(&topped_up, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id)),
            "managed {managed}: {topped_up:?}"
        );
        let recipient = if managed { OWN_IDENTITY } else { [9; 32] };
        assert_eq!(
            fixture.submissions_for(recipient).await,
            (0, 0),
            "managed {managed}"
        );
    }
}

/// A removal waits for a top-up that entered its gated section, here held
/// in its send step (the broadcast and result wait), and completes once the
/// top-up returns.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_a_wallets_removal_until_its_top_up_is_sent() {
    let fixture = Fixture::new(true).await;
    let wallet_id = fixture.wallet.wallet_id();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let operation = dispatched_top_up(&fixture.wallet, Identifier::from([9; 32]), ADDRESS);
    let top_up = {
        let wallet = Arc::clone(&fixture.wallet);
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            wallet
                .top_up_identity_with(
                    &Identifier::from([9; 32]),
                    async { Ok(()) },
                    |()| async move {
                        entered.notify_one();
                        release.acquire().await.expect("open").forget();
                        Ok(ConfirmedTopUp {
                            address_infos: AddressInfos::default(),
                            new_balance: BALANCE,
                            metadata: ResponseMetadata::default(),
                            operation,
                        })
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the top-up reaches its send step");

    let mut removal = {
        let manager = Arc::clone(&fixture.manager);
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut removal)
            .await
            .is_err(),
        "the removal waits for the top-up being sent"
    );
    assert!(fixture.wallet.core().is_current_generation().await);

    release.add_permits(1);
    let topped_up = tokio::time::timeout(Duration::from_secs(5), top_up)
        .await
        .expect("the top-up finishes once released")
        .expect("top-up task");
    assert_eq!(topped_up.expect("sent while current"), BALANCE);
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("the removal finishes once the send is done")
        .expect("removal task")
        .expect("the removal completes");
    assert!(!fixture.wallet.core().is_current_generation().await);
}

/// A wallet re-created under its id while the host signed: the late
/// signature meets a generation that is not the handle's at the gated
/// liveness check, so the top-up is refused as removed and nothing is
/// broadcast on the replacement.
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
        .expect("the top-up reaches the signer");

    fixture
        .manager
        .remove_wallet(&wallet_id)
        .await
        .expect("removed");
    fixture
        .manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .expect("re-created");

    signer.release.add_permits(1);
    let topped_up = top_up.await.expect("top-up task");
    assert!(
        matches!(
            topped_up,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{topped_up:?}"
    );
    assert_eq!(fixture.submissions_for([9; 32]).await, (0, 0));
}

/// Records every store round.
#[derive(Default)]
struct RecordingPersister(Mutex<Vec<PlatformWalletChangeSet>>);

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        _: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.lock().unwrap().push(changeset);
        Ok(())
    }

    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

const NEW_BALANCE: u64 = 777_000;
const PROOF_HEIGHT: u64 = 4_242;

/// A wallet whose persister records every store round, one of its own
/// platform addresses, and (with `managed`) [`OWN_IDENTITY`] in its identity
/// manager at [`BALANCE`]; the recorded rounds start empty.
async fn confirmed_top_up_wallet(
    managed: bool,
) -> (
    PlatformWalletManager<RecordingPersister>,
    Arc<PlatformWallet>,
    Arc<RecordingPersister>,
    PlatformAddress,
) {
    let persister = Arc::new(RecordingPersister::default());
    let manager = PlatformWalletManager::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        Arc::clone(&persister),
        Arc::new(NoopEvents),
    );
    let wallet = manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("a wallet");
    let spent = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .expect("a wallet address");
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
    persister.0.lock().unwrap().clear();
    (manager, wallet, persister, spent)
}

/// Runs the composite's seam with a proof-attested result in place of the
/// network: `spent` at nonce 4 and balance 5, the identity `identity_id` at
/// [`NEW_BALANCE`], proved at [`PROOF_HEIGHT`]. Returns the balance the
/// top-up reports.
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
        .top_up_identity_with(&identity_id, async { Ok(()) }, |()| async {
            Ok(ConfirmedTopUp {
                address_infos: confirmed,
                new_balance: NEW_BALANCE,
                metadata,
                operation,
            })
        })
        .await
        .expect("a confirmed top-up")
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

/// The spent address is reconciled and persisted pinned at the proof's
/// height.
async fn assert_spent_address_reconciled(
    wallet: &PlatformWallet,
    persister: &RecordingPersister,
    spent: PlatformAddress,
) {
    assert!(wallet
        .platform()
        .addresses_with_balances()
        .await
        .contains(&(spent, 5)));
    let stored = persister.0.lock().unwrap();
    let entry = stored
        .iter()
        .filter_map(|changeset| changeset.platform_addresses.as_ref())
        .flat_map(|addresses| addresses.addresses.iter())
        .find(|entry| PlatformAddress::P2pkh(entry.address.to_bytes()) == spent)
        .expect("the spent address persisted");
    assert_eq!(
        (
            entry.funds.balance,
            entry.funds.nonce,
            entry.funds.as_of_height
        ),
        (5, 4, PROOF_HEIGHT)
    );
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

/// A confirmed top-up of an identity the wallet does not manage, through the
/// composite's seam with a proof-attested result in place of the network:
/// the identity's new balance is returned, the spent wallet address is
/// reconciled and persisted pinned at the proof's height, and the identity
/// manager is still unchanged, nothing about the identity stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_reconcile_the_spent_addresses_of_a_confirmed_top_up() {
    let (_manager, wallet, persister, spent) = confirmed_top_up_wallet(false).await;
    let identities_before = identity_manager_ids(&wallet).await;

    let new_balance = confirm_top_up(&wallet, Identifier::from([9; 32]), spent).await;

    assert_eq!(new_balance, NEW_BALANCE);
    assert_spent_address_reconciled(&wallet, &persister, spent).await;
    assert!(persister
        .0
        .lock()
        .unwrap()
        .iter()
        .all(|changeset| changeset.identities.is_none()));
    assert_eq!(identity_manager_ids(&wallet).await, identities_before);
}

/// A confirmed top-up of one of the wallet's own identities writes the
/// proved balance back to the identity manager, and stores it, so the
/// cached balance is current without waiting for a sync; the spent address
/// is reconciled as for any identity and the manager holds the same
/// identities.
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
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .identity(&own)
        .expect("still managed")
        .identity
        .balance();
    assert_eq!(cached, NEW_BALANCE);
    assert!(persister
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|changeset| changeset.identities.is_some()));
    assert_spent_address_reconciled(&wallet, &persister, spent).await;
    assert_eq!(identity_manager_ids(&wallet).await, vec![own]);
}

/// Funding rows naming the same address are one input of their sum: the
/// submitted transition is the one built from the single summed input.
#[tokio::test(flavor = "multi_thread")]
async fn should_sum_repeated_funding_rows_into_one_input() {
    let mut fixture = Fixture::new(true).await;

    let error = fixture
        .top_up_with(vec![(ADDRESS, AMOUNT - 1), (ADDRESS, 1)])
        .await
        .expect_err("the mock cannot prove the result");

    assert!(
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ),
        "the summed top-up must be submitted, got {error:?}"
    );
    assert_eq!(fixture.submissions().await, (1, 1, 1));
}

/// Rows whose sum for one address overflows are refused as the caller's
/// mistake on every route, never saturated, with nothing signed or
/// submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_overflowing_funding_sum_on_every_route() {
    let mut fixture = Fixture::new(true).await;
    let rows = vec![(ADDRESS, u64::MAX), (ADDRESS, 1)];

    let any = fixture.top_up_with(rows.clone()).await;
    let external = fixture.top_up_external_with(rows.clone()).await;
    let managed = fixture.top_up_own_with(rows).await;

    for result in [any, external, managed] {
        assert!(
            matches!(result, Err(PlatformWalletError::InvalidParameter(_))),
            "got {result:?}"
        );
    }
    assert_eq!(fixture.submissions().await, (0, 0, 0));
}

/// An SDK error the top-up does not promote keeps its typed variant, here
/// the SDK's own refusal of an address short of the amount, with nothing
/// signed or submitted.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unpromoted_sdk_error_typed() {
    let mut fixture = Fixture::build(Some(true), AMOUNT - 1).await;

    let error = fixture.top_up().await.expect_err("the address is short");

    // Refused while signing, before any dispatch: `NotSent`, the diagnostic
    // kept.
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::Sdk(e) if matches!(
            e.consensus_error(),
            Some(ConsensusError::StateError(StateError::AddressNotEnoughFundsError(_)))
        )),
        "got {error:?}"
    );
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

/// A signed top-up over the SDK's size limit never leaves the wallet: the
/// SDK refuses it before dispatch, so it is reported as the typed size
/// refusal (not sent), not as the unconfirmed outcome, on the top-up of any
/// identity and on the deprecated managed route, with no broadcast and no
/// result wait.
#[tokio::test(flavor = "multi_thread")]
#[allow(deprecated)]
async fn should_refuse_an_oversized_top_up_as_not_sent_on_every_route() {
    for managed in [false, true] {
        let mut fixture = Fixture::new(true).await;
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

        let error = result.expect_err("the signed top-up is oversized");
        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "managed {managed}"
        );
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::Sdk(e)
                if as_state_transition_max_size_exceeded(e).is_some()),
            "managed {managed}: got {error:?}"
        );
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
        let wait = transition
            .wait_for_state_transition_result_request()
            .unwrap();
        let broadcasts = fixture.sdk.mock().request_count(&broadcast).await;
        let waits = fixture.sdk.mock().request_count(&wait).await;
        assert_eq!((broadcasts, waits), (0, 0), "managed {managed}");
    }
}

/// Proved reads that answer what the test tells them to, for whatever
/// transition they are asked about.
struct ScriptedReads {
    status: Result<TransitionStatusByHash, &'static str>,
    outcome: Result<TransitionOutcome, &'static str>,
}

impl ScriptedReads {
    /// A node that knows nothing of the transition, and inputs that answer
    /// `outcome`.
    fn inputs(outcome: TransitionOutcome) -> Self {
        Self {
            status: Ok(TransitionStatusByHash::Unknown { node_height: None }),
            outcome: Ok(outcome),
        }
    }

    /// No node answers any read.
    fn unreachable() -> Self {
        Self {
            status: Err("no available addresses to use"),
            outcome: Err("no available addresses to use"),
        }
    }

    /// A proved block holding the transition with result `code`.
    fn in_block(record: &PendingOperation, code: u32) -> Self {
        let attempt = record.attempts.last().expect("an attempt");
        Self {
            status: Ok(TransitionStatusByHash::InBlock {
                block_height: PROOF_HEIGHT,
                block_hash: [3; 32],
                block_time_ms: 0,
                transaction: Box::new(BlockTransaction {
                    state_transition: StateTransition::deserialize_from_bytes_trusted(
                        &attempt.bytes,
                    )
                    .expect("the stored bytes decode"),
                    hash: attempt.hash,
                    code,
                    result_data: Vec::new(),
                    gas_used: 0,
                }),
            }),
            outcome: Err("the inputs are not asked once a block decided"),
        }
    }
}

impl OutcomeSource for ScriptedReads {
    async fn status_by_hash(&self, _: [u8; 32]) -> Result<TransitionStatusByHash, dash_sdk::Error> {
        self.status
            .clone()
            .map_err(|error| dash_sdk::Error::Generic(error.to_string()))
    }

    async fn outcome(&self, _: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        self.outcome
            .map_err(|error| dash_sdk::Error::Generic(error.to_string()))
    }
}

impl Fixture {
    /// The wallet's one open pending operation.
    fn pending(&self) -> PendingOperation {
        let mut open = self
            .wallet
            .outbox()
            .open_operations(self.wallet.wallet_id())
            .expect("listed");
        assert_eq!(open.len(), 1, "one open operation: {open:?}");
        open.remove(0)
    }

    /// The operation `id` as the store holds it now.
    fn stored(&self, id: OperationId) -> PendingOperation {
        self.wallet
            .outbox()
            .store()
            .get(id)
            .expect("read")
            .expect("still stored")
    }

    /// A top-up that was sent and whose result the mock cannot prove: its
    /// record, left dispatched.
    async fn unconfirmed_top_up(&self) -> PendingOperation {
        let error = self.top_up().await.expect_err("the mock cannot prove it");
        assert!(matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ));
        self.pending()
    }

    /// What a second top-up of the same identity from the same address is
    /// told, with the proved reads answering as `reads`.
    async fn settle_before_a_second_top_up(
        &self,
        reads: &ScriptedReads,
    ) -> Result<(), PlatformWalletError> {
        self.wallet
            .settle_earlier_operations_from(
                reads,
                Some(&top_up_intent_key(&self.target)),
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

fn still_possible() -> TransitionOutcome {
    TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    }
}

/// A top-up that was sent and not confirmed stays recorded: its exact
/// broadcast bytes, what it was signed over, and a hold on the address it
/// spends from, so no other spend signs the same nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_top_up_recorded_with_its_bytes() {
    let fixture = Fixture::new(true).await;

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
    assert_eq!(record.gates, vec![Gate::PlatformAddress(ADDRESS)]);
    assert!(fixture.address_is_held());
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
        .settle_before_a_second_top_up(&ScriptedReads::inputs(still_possible()))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.stored(record.id);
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
    let after = fixture.stored(record.id);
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
    assert_eq!(fixture.stored(record.id).state, OperationState::Dispatched);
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
        .settle_before_a_second_top_up(&ScriptedReads::inputs(TransitionOutcome::CannotExecute(
            CannotExecuteReason::InputUsed,
        )))
        .await
        .expect("free");

    let after = fixture.stored(record.id);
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
        .settle_before_a_second_top_up(&ScriptedReads::in_block(&record, 40_000))
        .await
        .expect("free");

    assert_eq!(
        fixture.stored(record.id).state,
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
        .settle_before_a_second_top_up(&ScriptedReads::in_block(&record, 0))
        .await
        .expect_err("refused");

    assert!(
        matches!(&refused, PlatformWalletError::EarlierOperationExecuted { operation }
            if *operation == record.id.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    let after = fixture.stored(record.id);
    assert_eq!(
        after.state,
        OperationState::Landed {
            height: PROOF_HEIGHT,
            by: LandedBy::Hash
        }
    );
    assert!(after.applied);
    assert!(!fixture.address_is_held());
    assert_eq!(fixture.submissions().await.2, signatures);
    // Asked again, the request is a new one: nothing holds it back.
    fixture
        .settle_before_a_second_top_up(&ScriptedReads::inputs(still_possible()))
        .await
        .expect("a new request");
}

/// The signed nonces are used up and the node tells nothing by the hash:
/// the identity's proved balance decides. Above what it was before signing,
/// the top-up is taken to have executed, and a second one is refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_take_a_risen_balance_as_the_first_top_up_once_its_nonces_are_used() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    fixture.expect_balance_on_platform(BALANCE + AMOUNT).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::inputs(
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
    let after = fixture.stored(record.id);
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

/// The signed nonces are used up and the identity's balance did not rise:
/// the stored bytes can never execute now, so the record is closed, as
/// unattributed, and a new top-up may be made.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_as_unattributed_when_the_nonces_are_used_and_the_balance_did_not_rise() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    fixture.expect_balance_on_platform(BALANCE).await;

    fixture
        .settle_before_a_second_top_up(&ScriptedReads::inputs(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 0,
            },
        ))
        .await
        .expect("free");

    assert_eq!(
        fixture.stored(record.id).state,
        OperationState::Unattributed {
            consumed_by_height: 0
        }
    );
    assert!(!fixture.address_is_held());
}

/// A balance read from a node behind the block that used the nonces up
/// decides nothing: the record stays dispatched and is asked about again.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_decide_from_a_balance_older_than_the_block_that_used_the_nonces() {
    let mut fixture = Fixture::new(true).await;
    let record = fixture.unconfirmed_top_up().await;
    // The mock proves at height 0.
    fixture.expect_balance_on_platform(BALANCE).await;

    let refused = fixture
        .settle_before_a_second_top_up(&ScriptedReads::inputs(
            TransitionOutcome::ExecutedOrSuperseded {
                consumed_by_height: 60,
            },
        ))
        .await
        .expect_err("undecided");

    assert!(
        matches!(
            refused,
            PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(_))
        ),
        "{refused:?}"
    );
    assert_eq!(fixture.stored(record.id).state, OperationState::Dispatched);
    assert!(fixture.address_is_held());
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
    assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    wallet
        .platform()
        .ensure_no_pending_spend([&other])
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

    assert_eq!(open, vec![record.id]);
    let after = fixture.stored(record.id);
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
        PendingOperationStore::host(Arc::clone(&rows) as Arc<dyn OperationRowStore>),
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
    assert_eq!(fixture.signer.0.load(Ordering::SeqCst), 1);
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
                .push((stage, persister.0.lock().unwrap().len(), open));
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
    assert!(still_open.is_empty());
    let record = wallet
        .outbox()
        .store()
        .get(operation)
        .expect("read")
        .expect("kept");
    assert!(matches!(record.state, OperationState::Abandoned { .. }));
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
