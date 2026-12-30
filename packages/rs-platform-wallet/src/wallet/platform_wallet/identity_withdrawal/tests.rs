//! A withdrawal of identity credits as a pending operation, against a mock SDK and scripted
//! proved reads.

use std::convert::Infallible;
use std::future::{ready, Ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use dash_sdk::dapi_grpc::platform::v0::{
    wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::{Error as WaitError, Result as WaitResult},
        Version as WaitVersion, WaitForStateTransitionResultResponseV1,
    },
    ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dash_sdk::dapi_grpc::tonic::{
    body::Body,
    codec::{Codec, EncodeBody, SingleMessageCompressionOverride},
    codegen::{http, Service},
    transport::server::{Server, TcpIncoming},
    Status,
};
use dash_sdk::dapi_grpc::tonic_prost::ProstCodec;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::platform::DataContract;
use dash_sdk::query_types::IdentityNonceFetcher;
use dpp::address_funds::AddressWitness;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::document::DocumentV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES;
use dpp::platform_value::{platform_value, Value};
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::TestQuorum;

use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::error::PaymentDelivery;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{CannotLandReason, DispatchState, OperationSummary};
use crate::outbox::resolve::ATTRIBUTION_WINDOW;
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::fixtures::core_address;
use crate::test_support::outbox::{
    admit_broadcasts_of, consumed_by, still_possible, ScriptedReads,
};
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::MismatchedStoredKeys;
use crate::wallet::core::WalletGeneration;
use crate::write_evidence::test_waits::{full_wait, waited_at};

const AMOUNT: u64 = 30_000_000;
/// The nonce Platform holds for the identity; the withdrawal signs the next one.
const NONCE_ON_PLATFORM: u64 = 3;
const BALANCE_AFTER: u64 = 41_000_000;

/// A host signer whose user declined to sign.
#[derive(Debug)]
struct DecliningSigner;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for DecliningSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic("the user declined".to_string()))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A loopback node that refuses every withdrawal sent to it for the identity's balance, once
/// it took `lost` broadcasts whose answers never came back. A result wait it answers with that
/// refusal too when `refuses_waits`, and otherwise has no result for. It knows no other method.
#[derive(Clone, Default)]
struct RefusingNode {
    lost: usize,
    refuses_waits: bool,
    broadcasts: Arc<AtomicUsize>,
    waits: Arc<AtomicUsize>,
}

impl Service<http::Request<Body>> for RefusingNode {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = Ready<Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        let method = request.uri().path().rsplit('/').next();
        let answer = match method {
            Some("broadcastStateTransition") => {
                if self.broadcasts.fetch_add(1, Ordering::SeqCst) < self.lost {
                    Status::deadline_exceeded("the answer was lost")
                } else {
                    test_sdks::refusal_status(&balance_too_low())
                }
            }
            Some("waitForStateTransitionResult") => {
                self.waits.fetch_add(1, Ordering::SeqCst);
                if self.refuses_waits {
                    return ready(Ok(wait_refusal(&balance_too_low())));
                }
                Status::not_found("no result")
            }
            _ => Status::unimplemented("no such method"),
        };
        ready(Ok(answer.into_http()))
    }
}

/// The answer to a result wait that reports `refusal`, with no receipt to prove it.
fn wait_refusal(refusal: &ConsensusError) -> http::Response<Body> {
    let answer = WaitForStateTransitionResultResponse {
        version: Some(WaitVersion::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Error(WaitError {
                code: refusal.code(),
                message: refusal.to_string(),
                data: refusal
                    .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                    .unwrap(),
                item_index: None,
            })),
            ..Default::default()
        })),
    };
    let encoder = ProstCodec::<_, WaitForStateTransitionResultResponse>::default().encoder();
    let body = EncodeBody::new_server(
        encoder,
        futures::stream::iter([Ok(answer)]),
        None,
        SingleMessageCompressionOverride::default(),
        None,
    );
    http::Response::builder()
        .header(http::header::CONTENT_TYPE, "application/grpc")
        .body(Body::new(body))
        .unwrap()
}

impl RefusingNode {
    /// An SDK that reaches the node at two addresses, so that one is left to ask after an
    /// answer from the other is lost.
    async fn sdk(&self) -> dash_sdk::Sdk {
        let mut addresses = Vec::new();
        for _ in 0..2 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            addresses.push(address.parse::<dash_sdk::sdk::Address>().unwrap());
            tokio::spawn(
                Server::builder().serve_with_incoming(self.clone(), TcpIncoming::from(listener)),
            );
        }
        test_sdks::sdk(addresses.into_iter().collect())
    }

    /// How many broadcasts and how many result waits reached the node.
    fn asked(&self) -> (usize, usize) {
        (
            self.broadcasts.load(Ordering::SeqCst),
            self.waits.load(Ordering::SeqCst),
        )
    }
}

fn output_script() -> CoreScript {
    CoreScript::new(core_address().script_pubkey())
}

/// When the block that executed the withdrawal of [`expect_withdrawal_document`] was made.
pub(crate) const WITHDRAWN_AT_MS: u64 = 1_700_000_000_000;

/// `sdk` proves the document of the withdrawal of `identity_id` with `nonce` that paid
/// `output_script`, with `amount`, or that there is none.
pub(crate) async fn expect_withdrawal_document(
    sdk: &mut dash_sdk::Sdk,
    identity_id: Identifier,
    nonce: u64,
    output_script: &CoreScript,
    amount: Option<u64>,
) {
    let contract =
        load_system_data_contract(SystemDataContract::Withdrawals, PlatformVersion::latest())
            .unwrap();
    sdk.mock()
        .expect_fetch::<DataContract, Identifier>(withdrawals_contract::ID, Some(contract.clone()))
        .await
        .unwrap();
    let id = withdrawal_document_id(&identity_id, nonce, output_script);
    let document = amount.map(|amount| {
        Document::from(DocumentV0 {
            id,
            owner_id: identity_id,
            properties: platform_value!({
                "amount": amount,
                "coreFeePerByte": DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                "pooling": 0u8,
                "outputScript": Value::Bytes(output_script.to_bytes()),
                "status": 0u8,
            })
            .into_btree_string_map()
            .expect("a map"),
            revision: Some(1),
            created_at: Some(WITHDRAWN_AT_MS),
            updated_at: Some(WITHDRAWN_AT_MS),
            ..Default::default()
        })
    });
    let query = DocumentQuery::new(contract, withdrawal::NAME)
        .unwrap()
        .with_document_id(&id);
    sdk.mock()
        .expect_fetch::<Document, DocumentQuery>(query, document)
        .await
        .unwrap();
}

/// A wallet managing one identity with a transfer key, on a mock SDK that answers the
/// identity's nonce.
struct Fixture {
    wallet: Arc<PlatformWallet>,
    sdk: dash_sdk::Sdk,
    identity_id: Identifier,
    signer: MismatchedStoredKeys,
}

impl Fixture {
    async fn new() -> Self {
        Self::on(fixtures::latest_sdk()).await
    }

    async fn on(mut sdk: dash_sdk::Sdk) -> Self {
        let identity_id = Identifier::from([5; 32]);
        // A provider holding no contract: the withdrawals contract is fetched, as on a
        // wallet that has not read it yet.
        sdk.set_context_provider(TestQuorum::new()).unwrap();
        sdk.mock()
            .expect_fetch(identity_id, Some(IdentityNonceFetcher(NONCE_ON_PLATFORM)))
            .await
            .unwrap();
        let mut identity = Identity::V0(IdentityV0 {
            id: identity_id,
            public_keys: Default::default(),
            balance: 80_000_000,
            revision: 0,
        });
        identity.add_public_key(
            IdentityPublicKeyV0 {
                id: 1,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![1; KeyType::ECDSA_SECP256K1.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
        let wallet = WalletScenario::on(sdk.clone())
            .managing(identity)
            .wallet()
            .await;
        Self {
            wallet,
            sdk,
            identity_id,
            signer: MismatchedStoredKeys::holding_every_key(),
        }
    }

    /// The withdrawal as a host asks for it. The mock answers neither the broadcast nor the
    /// result wait, so it is sent and left unconfirmed.
    async fn withdraw(&self) -> WalletResult<Written<()>> {
        self.wallet
            .withdraw_identity_credits(
                &self.identity_id,
                AMOUNT,
                &core_address(),
                &self.signer,
                None,
            )
            .await
    }

    /// The withdrawal with its real steps, the result wait answering `waited` and the proved
    /// reads answering as `reads`.
    async fn withdraw_with(
        &self,
        reads: &ScriptedReads,
        waited: Result<Option<(u64, ResponseMetadata)>, dash_sdk::Error>,
    ) -> WalletResult<Written<()>> {
        // The wait's proof is of the block whose metadata comes with the balance.
        let waited = waited.map(|proved| {
            let (proved_balance, metadata) = proved.unzip();
            WaitedWithdrawal {
                proved_balance,
                wait: waited_at(metadata.unwrap_or_default()),
            }
        });
        self.withdraw_answered(reads, WithdrawalAnswer::Waited(waited))
            .await
    }

    /// The withdrawal with its real steps, the first node it reaches refusing it for the
    /// identity's balance and the proved reads answering as `reads`.
    async fn withdraw_refused(&self, reads: &ScriptedReads) -> WalletResult<Written<()>> {
        let refusal = WithdrawalAnswer::RefusedOnArrival(insufficient_balance());
        self.withdraw_answered(reads, refusal).await
    }

    async fn withdraw_answered(
        &self,
        reads: &ScriptedReads,
        answer: WithdrawalAnswer,
    ) -> WalletResult<Written<()>> {
        let identity = self.wallet.identity();
        self.wallet
            .withdraw_identity_credits_with(
                reads,
                &self.identity_id,
                identity.sign_withdrawal(
                    &self.identity_id,
                    AMOUNT,
                    &core_address(),
                    &self.signer,
                    None,
                ),
                async |signed| {
                    let sent = identity
                        .send_signed_withdrawal(&self.wallet, signed)
                        .await?;
                    Ok(SentWithdrawal {
                        operation: sent.operation,
                        answer,
                    })
                },
            )
            .await
    }

    /// The withdrawal with its real steps, sent to `node` and waited for there, the proved
    /// reads answering as `reads`.
    ///
    /// The mock cannot answer one request in two ways, so the same wallet over an SDK of the
    /// node's sends it, on the same pending operations. The mock still answers the rest: the
    /// identity's nonces above all.
    async fn withdraw_through(
        &self,
        node: &RefusingNode,
        reads: &ScriptedReads,
    ) -> WalletResult<Written<()>> {
        let sender = WalletScenario::on(node.sdk().await)
            .pending_operations(Arc::clone(self.wallet.outbox().store()))
            .wallet()
            .await;
        self.wallet
            .withdraw_identity_credits_with(
                reads,
                &self.identity_id,
                self.wallet.identity().sign_withdrawal(
                    &self.identity_id,
                    AMOUNT,
                    &core_address(),
                    &self.signer,
                    None,
                ),
                async |signed| {
                    sender
                        .identity()
                        .send_signed_withdrawal(&sender, signed)
                        .await
                },
            )
            .await
    }

    async fn resolve(&self, record: &PendingOperation, reads: &ScriptedReads) -> Resolution {
        self.wallet
            .outbox()
            .resolve(reads, &self.wallet, record.id, None)
            .await
            .expect("resolved")
    }

    /// Platform proves the withdrawal's document, with `amount`, or that there is none.
    async fn expect_withdrawal_document(&mut self, amount: Option<u64>) {
        expect_withdrawal_document(
            &mut self.sdk,
            self.identity_id,
            NONCE_ON_PLATFORM + 1,
            &output_script(),
            amount,
        )
        .await;
    }

    /// Platform proves the identity's balance after the withdrawal.
    async fn expect_balance_on_platform(&mut self) {
        self.sdk
            .mock()
            .expect_fetch::<IdentityBalance, Identifier>(self.identity_id, Some(BALANCE_AFTER))
            .await
            .unwrap();
    }

    async fn balance(&self) -> u64 {
        self.wallet.managed_balance(&self.identity_id).await
    }

    /// The identity nonce the identity's next transition signs over, whatever transition it
    /// is: a credit transfer or an identity update takes it from the same SDK.
    async fn next_transition_nonce(&self) -> u64 {
        self.sdk
            .get_identity_nonce(self.identity_id, true, None)
            .await
            .expect("an identity nonce")
    }

    /// Platform stores `stored` as the identity's nonce from here on.
    async fn store_nonce_on_platform(&mut self, stored: u64) {
        self.sdk
            .mock()
            .remove_fetch_expectation::<IdentityNonceFetcher, _>(self.identity_id)
            .await;
        self.sdk
            .mock()
            .expect_fetch(self.identity_id, Some(IdentityNonceFetcher(stored)))
            .await
            .unwrap();
    }

    /// One look at the wallet's open operations, as the resume loop takes it at `at`.
    async fn look_at(&self, reads: &ScriptedReads, at: u64) {
        self.wallet
            .settle_due_operations_from(
                reads,
                &ResumePolicy::DEFAULT,
                &ResumeSchedule::looking_at_once(),
                at,
            )
            .await
            .expect("listed");
    }
}

/// The nonce the withdrawal of [`Fixture`] signs.
const WITHDRAWAL_NONCE: u64 = NONCE_ON_PLATFORM + 1;

/// Platform's nonce `tip`, with the lower `nonce` marked as one it has not seen.
fn tip_not_having_seen(tip: u64, nonce: u64) -> u64 {
    tip | 1 << (tip - nonce - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)
}

/// Platform's rules refusing the withdrawal: the identity holds less than it withdraws.
fn balance_too_low() -> ConsensusError {
    ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
        IdentityInsufficientBalanceError::new(Identifier::from([5; 32]), 1, AMOUNT),
    ))
}

fn insufficient_balance() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(balance_too_low())))
}

#[test]
fn should_store_a_withdrawal_as_its_identity_under_its_own_tag() {
    let kind = OperationKind::IdentityCreditWithdrawal(IdentityWithdrawal {
        identity_id: Identifier::from([5; 32]),
    });

    assert_eq!(kind.tag(), 2);
    assert_eq!(kind.payload(), [vec![1], vec![5; 32]].concat());
    assert_eq!(OperationKind::decode(2, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    assert_eq!(
        OperationKind::decode(2, &[vec![2], vec![5; 32]].concat()),
        None
    );
    assert_eq!(
        OperationKind::decode(2, &[vec![1], vec![5; 31]].concat()),
        None
    );
}

#[test]
fn should_derive_the_withdrawal_document_id_from_the_nonce_and_the_output_script() {
    let identity_id = Identifier::from([5; 32]);
    let id = withdrawal_document_id(&identity_id, 4, &output_script());

    // What Drive stores a withdrawal under: the entropy is the nonce in big-endian bytes
    // followed by the script.
    let mut entropy = 4u64.to_be_bytes().to_vec();
    entropy.extend_from_slice(output_script().as_bytes());
    assert_eq!(
        id,
        Document::generate_document_id_v0(
            &withdrawals_contract::ID,
            &identity_id,
            "withdrawal",
            &entropy
        )
    );
    assert_ne!(
        id,
        withdrawal_document_id(&identity_id, 5, &output_script())
    );
    assert_ne!(
        id,
        withdrawal_document_id(&Identifier::from([6; 32]), 4, &output_script())
    );
}

#[tokio::test]
async fn should_leave_no_outbox_record_for_a_refused_withdrawal() {
    let fixture = Fixture::new().await;
    fixture
        .wallet
        .outbox()
        .on_stage(|stage| panic!("unexpected outbox stage {stage:?}"));
    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            1,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        error.to_string().contains("withdrawal amount 1"),
        "{error:?}"
    );
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The nonce read can teach the SDK a newer protocol version than the withdrawal was checked
/// at. Its rules answer before anything is signed or recorded as signed.
#[tokio::test]
async fn should_refuse_a_withdrawal_the_version_learned_with_the_nonce_refuses() {
    // The bare minimum passes at protocol version 13; from 14 it must also cover the Core fee.
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(13).unwrap())
        .build()
        .unwrap();
    sdk.mock()
        .set_response_protocol_version(PlatformVersion::latest().protocol_version);
    let fixture = Fixture::on(sdk).await;
    let minimum = PlatformVersion::latest()
        .system_limits
        .min_withdrawal_amount;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            minimum,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.signer.asked().is_empty(), "{error:?}");
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The SDK can still be at an older protocol version than the network runs, before its first
/// answer or when it is pinned. An amount the older version refuses and the network's takes
/// (the maximum grew at protocol version 16) is not refused on the older one's word.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_refuse_a_withdrawal_only_an_older_version_than_the_networks_refuses() {
    let older = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    let amount = older.system_limits.max_withdrawal_amount + 1;
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(older)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest.protocol_version)
        .unwrap();
    let fixture = Fixture::on(sdk).await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            amount,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    // Signed and sent: the mock answers no broadcast, so it is unconfirmed, not refused.
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1, "{error:?}");
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// A refusal stands once the network's own version agrees with it.
#[tokio::test]
async fn should_refuse_a_withdrawal_the_networks_version_refuses_too() {
    let sdk = fixtures::latest_sdk();
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let fixture = Fixture::on(sdk).await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            1,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A withdrawal that was sent and not confirmed stays recorded with the exact bytes it
/// signed, under the identity's intent key.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_withdrawal_recorded_with_its_signed_bytes() {
    let fixture = Fixture::new().await;

    let error = fixture.withdraw().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    let record = fixture.wallet.pending_operation();
    assert_eq!(
        record.kind,
        OperationKind::IdentityCreditWithdrawal(IdentityWithdrawal {
            identity_id: fixture.identity_id
        })
    );
    assert_eq!(
        record.intent_key,
        withdrawal_intent_key(&fixture.identity_id)
    );
    assert!(record.gates.is_empty());
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_ne!(record.attempts[0].dispatch, DispatchState::NotYet);
    let signed = signed_withdrawal(&record).expect("the stored bytes are the withdrawal");
    assert_eq!(signed.identity_id(), fixture.identity_id);
    assert_eq!(signed.nonce(), NONCE_ON_PLATFORM + 1);
    assert_eq!(signed.amount(), AMOUNT);
    assert_eq!(signed.output_script(), Some(output_script()));
    // What a host is shown.
    let shown =
        PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
    assert_eq!(
        shown,
        PendingOperationKind::IdentityCreditWithdrawal {
            identity_id: fixture.identity_id
        }
    );
}

/// While the first withdrawal may still execute, a second one of the same identity is
/// refused before anything is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_withdrawal_while_the_first_may_still_execute() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();

    let refused = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(
        refused,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// The nonce is used and the withdrawal's document is on Platform with the signed amount: the
/// withdrawal executed, and the identity's proved balance is stored before the record closes.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_landed_when_its_document_is_proved() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The nonce is used and Platform holds no such document, or one of another amount (another
/// withdrawal signed on the same nonce to the same address): this withdrawal did not execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_not_executed_when_its_document_is_not_its_own() {
    for on_platform in [None, Some(AMOUNT + 1)] {
        let mut fixture = Fixture::new().await;
        fixture.withdraw().await.unwrap_err();
        let record = fixture.wallet.pending_operation();
        let before = fixture.balance().await;
        fixture.expect_withdrawal_document(on_platform).await;

        let resolution = fixture
            .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
            .await;

        assert_matches!(
            resolution,
            Resolution::Closed(OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent,
                ..
            }),
            "document amount {on_platform:?}"
        );
        assert_eq!(fixture.balance().await, before);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// A node behind the block that used the nonce proves the documents from before it. That
/// tells nothing, so the record stays open and keeps the identity held.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_withdrawal_open_when_its_document_is_read_before_the_nonce_was_used() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_withdrawal_document(None).await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(7)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 7
        }
    );
    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::Dispatched
    );
}

/// The same a day after the withdrawal was recorded, as when the app was closed after sending
/// and opened the next day: the wait for an attribution is over at the first look. A node one
/// block behind the block that used the nonce still tells nothing, so that look does not end
/// the wait. The record stays open, and the next look, answered by a node at the block, finds
/// the withdrawal's document and closes it as executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_old_withdrawal_open_when_its_document_is_read_one_block_behind() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let sent = fixture.wallet.pending_operation();
    let id = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let record = fixture.wallet.stored_operation(id);
    // The mock proves at height 0.
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(1)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 1
        }
    );
    assert_eq!(
        fixture.wallet.stored_operation(id).state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.wallet.open_operations().len(), 1);

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A proved block holding the transition with an error closes the record as paid and failed,
/// once the identity's balance, less the fee, is read again and stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_included_with_an_error_as_failed_and_paid() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::in_block(40_000, 0))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::FailedPaid {
            height: 0,
            code: 40_000
        })
    );
    // The fee it paid is in the stored balance.
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A caller asking again after an earlier withdrawal that turns out to have executed is told
/// so, and nothing is signed: asking once more is a new withdrawal.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_withdrawal_that_executed_instead_of_withdrawing_again() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::EarlierOperationExecuted { .. });
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The proved reads show the withdrawal executed in the same call: it succeeds and the record
/// is closed over the proved balance.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_proved_reads_show_the_withdrawal_executed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .expect("the withdrawal executed");

    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The proved reads decide that the withdrawal executed; what its result wait established
/// comes back beside that, whole.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_evidence_of_an_executed_withdrawals_wait() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let withdrawn = fixture
        .withdraw_answered(
            &ScriptedReads::answering(consumed_by(0)),
            WithdrawalAnswer::Waited(Ok(WaitedWithdrawal {
                proved_balance: Some(BALANCE_AFTER),
                wait: full_wait(()),
            })),
        )
        .await
        .expect("the withdrawal executed");

    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreditWithdrawal, full_wait(()))
    );
}

/// A node that refuses the withdrawal as it arrives is not waited on. When proved reads show
/// that it executed all the same, the call succeeds and says that it holds no wait.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_an_executed_withdrawal_has_no_wait_when_its_node_refused_it() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let withdrawn = fixture
        .withdraw_refused(&ScriptedReads::answering(consumed_by(0)))
        .await
        .expect("the withdrawal executed");

    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditWithdrawal,
            AbsentWait::ProvedByLaterRead
        )
    );
}

/// The node answered the result wait and no proved read shows the withdrawal yet. The wait
/// proves the balance, which is stored, and not the execution: the call is unconfirmed and
/// the record stays open to be resolved later.
#[tokio::test(flavor = "multi_thread")]
async fn should_stay_unconfirmed_when_only_the_result_wait_answers() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::answering(still_possible()),
            Ok(Some((BALANCE_AFTER, ResponseMetadata::default()))),
        )
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
}

/// Proved executed while the balance cannot be read yet: the withdrawal executed, so the call
/// succeeds, and the record stays open until the balance is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_the_withdrawal_is_proved_and_its_balance_is_not_stored_yet() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;

    let withdrawn = fixture
        .withdraw_with(
            &ScriptedReads::answering(consumed_by(0)),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .expect("the withdrawal is proved executed");

    // The wait returned nothing verified, so there is no evidence of it, and none is made up.
    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditWithdrawal,
            AbsentWait::ProvedByLaterRead
        )
    );
    assert_matches!(
        fixture.wallet.pending_operation().state,
        OperationState::Landed { .. }
    );
}

/// A node's own refusal is returned as the failure it names. It is not proved, so the record
/// stays open and a second withdrawal is refused until proved reads settle the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_nodes_refusal_and_keep_the_withdrawal_recorded() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_refused(&ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    // Not a refusal before anything was sent: the bytes reached a node.
    assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
    let second = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();
    assert_matches!(
        second,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(fixture.signer.asked().len(), 1);
}

/// The first node a withdrawal reaches refuses it as it arrives. No other node was given it,
/// so there is no result to wait for: the refusal comes back at once, and the identity's next
/// transition is given the nonce at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_refusal_of_a_withdrawals_first_dispatch_without_waiting() {
    let fixture = Fixture::new().await;
    let node = RefusingNode::default();

    let error = fixture
        .withdraw_through(&node, &ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();

    assert_eq!(node.asked(), (1, 0), "{error:?}");
    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
}

/// The answer to a withdrawal's first dispatch is lost, so a node may hold it, and the next
/// node asked refuses the same bytes. The refusal can be the effect of the first delivery, so
/// it is not what the caller is told: the result is waited for, and stays unconfirmed when
/// nothing proves it.
#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_a_withdrawals_result_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered(
) {
    let fixture = Fixture::new().await;
    let node = RefusingNode {
        lost: 1,
        ..Default::default()
    };

    let error = fixture
        .withdraw_through(&node, &ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();

    let (broadcasts, waits) = node.asked();
    assert_eq!(broadcasts, 2, "{error:?}");
    assert!(waits > 0, "{error:?}");
    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert!(!error.is_platform_refusal(), "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
}

/// The first dispatch is lost, the next one refused, and the node then answers the result wait
/// with the same refusal, unproved. That is still one node's word on a withdrawal another node
/// may hold: it is not the refusal of a withdrawal no node was given before, so the caller is
/// not told it was refused, and its nonce is not given out at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_a_refusal_the_result_wait_reports_for_one_met_on_arrival() {
    let fixture = Fixture::new().await;
    let node = RefusingNode {
        lost: 1,
        refuses_waits: true,
        ..Default::default()
    };

    let error = fixture
        .withdraw_through(&node, &ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();

    assert_eq!(node.asked(), (2, 1), "{error:?}");
    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(reported))
            if reported.is_definite_consensus_refusal()
    );
    assert!(!error.is_platform_refusal(), "{error:?}");
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// The nonce of such a withdrawal is left alone for as long as that of any other withdrawal
/// no node is known to have admitted: the node that took the first dispatch may still execute
/// it. The look that finds it unused long enough after gives it away.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_free_the_nonce_at_once_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered(
) {
    let fixture = Fixture::new().await;
    let node = RefusingNode {
        lost: 1,
        ..Default::default()
    };
    let reads = ScriptedReads::answering(still_possible());

    fixture.withdraw_through(&node, &reads).await.unwrap_err();

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);

    let sent = fixture.wallet.pending_operation();
    let settled_at =
        sent.last_attempt_at.expect("sent") + UNADMITTED_WITHDRAWAL_SETTLE_TIME.as_secs();
    fixture.look_at(&reads, settled_at).await;
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
}

/// A proved block holding the withdrawal with an error fails the call with the refusal the
/// wait reported, and closes the record: the next withdrawal is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_and_close_when_a_proved_block_holds_the_withdrawal_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::in_block(40_000, 0),
            Err(insufficient_balance()),
        )
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    assert!(fixture.wallet.open_operations().is_empty());
}

/// Proved included with an error while the balance cannot be read yet: the call reports the
/// paid failure, not an unconfirmed result, and the record stays open until the balance is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_proved_paid_failure_whose_balance_is_not_stored_yet() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::in_block(40_000, 0),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .unwrap_err();

    // What the proof shows, with the wait's own error only as a detail.
    assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
        if message.contains("with error code 40000")
            && message.contains("its fee was paid")
            && message.contains("the wait timed out"));
    assert_matches!(
        fixture.wallet.pending_operation().state,
        OperationState::FailedPaid { code: 40_000, .. }
    );
}

/// A signer that does not sign leaves nothing sent, and its record is withdrawn: the next
/// withdrawal is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_when_the_signer_does_not_sign() {
    let fixture = Fixture::new().await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            AMOUNT,
            &core_address(),
            &DecliningSigner,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A wallet removed and imported again is another generation: the old handle signs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_nothing_once_the_wallet_was_removed() {
    let fixture = Fixture::new().await;
    fixture
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&fixture.wallet.wallet_id())
        .generation = Arc::new(WalletGeneration::new());

    let error = fixture.withdraw().await.unwrap_err();

    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert_eq!(fixture.signer.asked().len(), 0);
}

/// #7700: a node refuses a withdrawal when it arrives. The refusal is no proof, so the record
/// keeps its hold. What ends the hold is the nonce being used, so the identity's next
/// transition is given the withdrawal's nonce, not the one after it. Once that transition
/// executed, proved reads show the withdrawal can no longer execute, and the identity
/// withdraws again.
#[tokio::test(flavor = "multi_thread")]
async fn should_withdraw_again_once_the_next_transition_took_a_refused_withdrawals_nonce() {
    let mut fixture = Fixture::new().await;
    fixture
        .withdraw_refused(&ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();
    let refused = fixture.wallet.pending_operation();
    assert_eq!(
        signed_withdrawal(&refused).unwrap().nonce(),
        WITHDRAWAL_NONCE
    );

    // A credit transfer, say, signs over the refused withdrawal's nonce.
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
    // Until proved reads show the nonce used, the hold stays and nothing is signed.
    let held = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();
    assert_matches!(held, PlatformWalletError::PendingOperationInProgress { .. });
    assert_eq!(fixture.signer.asked().len(), 1);
    // The transition after that one does not sign over the nonce a second time.
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);

    // The transfer executed: the nonce is used, and Platform holds no withdrawal document.
    fixture.expect_withdrawal_document(None).await;
    let again = fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .unwrap_err();

    // Signed and sent: the mock answers no broadcast, so it is unconfirmed, not refused.
    assert_eq!(again.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 2);
    assert_eq!(
        fixture.wallet.stored_operation(refused.id).state,
        OperationState::CannotLand {
            reason: CannotLandReason::EffectAbsent
        }
    );
    let second = fixture.wallet.pending_operation();
    assert_ne!(second.id, refused.id);
    assert_eq!(
        signed_withdrawal(&second).unwrap().nonce(),
        WITHDRAWAL_NONCE + 2
    );
}

/// A refusal comes back with no proved read showing the nonce unused (no node answered the
/// reads): the nonce is not given out again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_refused_withdrawals_nonce_when_no_read_shows_it_unused() {
    let fixture = Fixture::new().await;

    fixture
        .withdraw_refused(&ScriptedReads::unreachable())
        .await
        .unwrap_err();

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// A withdrawal a node admitted is expected to execute, whatever another node answers of it
/// later: no other transition is signed over its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_a_node_admitted() {
    let fixture = Fixture::new().await;
    let identity = fixture.wallet.identity();
    let reads = ScriptedReads::answering(still_possible());

    let error = fixture
        .wallet
        .withdraw_identity_credits_with(
            &reads,
            &fixture.identity_id,
            identity.sign_withdrawal(
                &fixture.identity_id,
                AMOUNT,
                &core_address(),
                &fixture.signer,
                None,
            ),
            async |signed| {
                let sent = identity
                    .send_signed_withdrawal(&fixture.wallet, signed)
                    .await?;
                fixture
                    .wallet
                    .outbox()
                    .store()
                    .note_delivery(sent.operation, DispatchState::Admitted)
                    .expect("noted");
                Ok(SentWithdrawal {
                    operation: sent.operation,
                    answer: WithdrawalAnswer::Waited(Err(insufficient_balance())),
                })
            },
        )
        .await
        .unwrap_err();
    assert!(!error.is_platform_refusal(), "{error:?}");
    fixture.look_at(&reads, now() + 3_600).await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// The first send of a withdrawal ends with no node known to have taken it, and a node admits
/// the same bytes when the resume loop sends them again. From then on it is a withdrawal a
/// node admitted: however long ago that was, and whatever a later read shows, no other
/// transition is signed over its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_a_node_admitted_on_a_rebroadcast() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent = fixture.wallet.pending_operation();
    assert_eq!(sent.attempts[0].dispatch, DispatchState::MaybeSent);
    let sent_at = sent.last_attempt_at.expect("sent");
    admit_broadcasts_of(&mut fixture.sdk, &sent);

    // Due to be sent again, and sent too recently for its nonce to be given away.
    fixture
        .look_at(&reads, sent_at + ResumePolicy::DEFAULT.rebroadcast_base)
        .await;
    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 1);
    assert_eq!(resent.state, OperationState::Dispatched);

    fixture.look_at(&reads, now() + 3_600).await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// The first send of a withdrawal ends with no node known to have taken it, and the wallet
/// next looks at it long after (the app was closed). That pass finds the nonce free by when
/// the bytes were last sent, sends them again, and a node admits them: the withdrawal is
/// expected to execute, so the pass gives its nonce to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_whose_resend_in_the_same_pass_was_admitted() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent = fixture.wallet.pending_operation();
    assert_eq!(sent.attempts[0].dispatch, DispatchState::MaybeSent);
    let sent_at = sent.last_attempt_at.expect("sent");
    admit_broadcasts_of(&mut fixture.sdk, &sent);

    fixture
        .look_at(
            &reads,
            sent_at + UNADMITTED_WITHDRAWAL_SETTLE_TIME.as_secs(),
        )
        .await;

    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 1);
    assert_eq!(resent.attempts[0].dispatch, DispatchState::Admitted);
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// A pass that sends the bytes again and hears of no node taking them gives the nonce away
/// all the same. It is judged by when the bytes were last sent before the pass: the pass's
/// own resend, a moment ago, does not hold the nonce back.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_nonce_of_a_withdrawal_whose_resend_in_the_same_pass_no_node_admitted() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let id = fixture.wallet.pending_operation().id;
    // Sent again long enough ago, with no node known to have taken it.
    let settle_time = UNADMITTED_WITHDRAWAL_SETTLE_TIME.as_secs();
    fixture
        .wallet
        .outbox()
        .store()
        .note_rebroadcast(id, now() - 2 * settle_time)
        .expect("an earlier resend");

    fixture.look_at(&reads, now()).await;

    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 2);
    assert_eq!(resent.attempts[0].dispatch, DispatchState::MaybeSent);
    // The pass's resend is the last send now, and it was a moment ago.
    assert!(now() - resent.last_attempt_at.expect("sent") < settle_time);
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
}

/// #7700, a record from before the fix: the withdrawal was refused, the identity went on to
/// other transitions, and the record is all that is left of it after a restart (an iOS wallet
/// stores it). Platform's nonce is past the withdrawal's and lists it as not seen. A look
/// that finds the withdrawal still possible gives its nonce to the identity's next
/// transition, but not while its bytes may still be on their way from the last send. The
/// look sends the bytes again afterwards, as before: a node that takes them after all
/// executes the withdrawal, and then refuses the transition on its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_nonce_of_a_stored_withdrawal_no_node_admitted_to_the_next_transition() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent_at = fixture
        .wallet
        .pending_operation()
        .last_attempt_at
        .expect("sent");
    // Two transitions of the identity executed since.
    let tip = WITHDRAWAL_NONCE + 2;
    fixture
        .store_nonce_on_platform(tip_not_having_seen(tip, WITHDRAWAL_NONCE))
        .await;

    // Sent a moment ago: its nonce is left alone, and the SDK counts on from Platform's.
    fixture.look_at(&reads, sent_at + 20).await;
    assert_eq!(fixture.wallet.pending_operation().rebroadcasts, 0);
    assert_eq!(fixture.next_transition_nonce().await, tip + 1);

    fixture
        .look_at(
            &reads,
            sent_at + UNADMITTED_WITHDRAWAL_SETTLE_TIME.as_secs(),
        )
        .await;
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
    // The hold is unchanged: only proved reads end it.
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.next_transition_nonce().await, tip + 2);
}

/// A look that does not find the withdrawal still possible (no node answers) gives its nonce
/// to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_stored_withdrawal_no_read_shows_unused() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();

    fixture
        .look_at(&ScriptedReads::unreachable(), now() + 3_600)
        .await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}
