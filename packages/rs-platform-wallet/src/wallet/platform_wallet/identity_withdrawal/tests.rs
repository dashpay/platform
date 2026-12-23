//! A withdrawal of identity credits as a pending operation, against a mock SDK and scripted
//! proved reads.

use std::sync::Mutex;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::outcome::TransitionOutcome;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::platform::DataContract;
use dash_sdk::query_types::IdentityNonceFetcher;
use dpp::address_funds::AddressWitness;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::document::DocumentV0;
use dpp::identity::KeyID;
use dpp::platform_value::{platform_value, Value};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::TestQuorum;

use super::*;
use crate::error::PaymentDelivery;
use crate::events::EventHandler;
use crate::outbox::kind::OperationKind;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{CannotLandReason, DispatchState, OperationSummary};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::prelude::*;
use crate::wallet::core::WalletGeneration;

const AMOUNT: u64 = 1_000_000;
/// The nonce Platform holds for the identity; the withdrawal signs the next one.
const NONCE_ON_PLATFORM: u64 = 3;
const BALANCE_AFTER: u64 = 41_000_000;

struct NoopEvents;
impl EventHandler for NoopEvents {}
impl PlatformEventHandler for NoopEvents {}

/// A host signer that signs with any key and counts the keys it was asked for.
#[derive(Debug, Default)]
struct CountingSigner(Mutex<Vec<KeyID>>);

impl CountingSigner {
    fn asked(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for CountingSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.lock().unwrap().push(key.id());
        Ok(BinaryData::new(vec![7; 65]))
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

/// Proved reads that answer what the test tells them to, for whatever transition they are
/// asked about.
struct ScriptedReads {
    receipt: Option<VerifiedTransactionReceipt>,
    outcome: Result<TransitionOutcome, &'static str>,
}

impl ScriptedReads {
    /// A node that holds no receipt of the transition, and a nonce that answers `outcome`.
    fn nonce(outcome: TransitionOutcome) -> Self {
        Self {
            receipt: None,
            outcome: Ok(outcome),
        }
    }

    /// A proved block at `height` holding the transition with result `code`.
    fn in_block(code: u32, height: u64) -> Self {
        Self {
            receipt: Some(VerifiedTransactionReceipt {
                block_height: height,
                code,
                gas_used: 0,
            }),
            outcome: Err("the nonce is not asked once a block decided"),
        }
    }
}

impl OutcomeSource for ScriptedReads {
    async fn receipt(
        &self,
        _: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        Ok(self.receipt)
    }

    async fn outcome(&self, _: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        self.outcome
            .map_err(|error| dash_sdk::Error::Generic(error.to_string()))
    }
}

fn still_possible() -> TransitionOutcome {
    TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    }
}

/// The nonce is used, as a read at `height` showed. The mock proves every read at height 0.
fn nonce_used_by(height: u64) -> TransitionOutcome {
    TransitionOutcome::ExecutedOrSuperseded {
        consumed_by_height: height,
    }
}

fn core_address() -> DashAddress {
    let generator = [
        0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87,
        0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16,
        0xF8, 0x17, 0x98,
    ];
    let public = dashcore::PublicKey::from_slice(&generator).unwrap();
    DashAddress::p2pkh(&public, Network::Testnet)
}

fn output_script() -> CoreScript {
    CoreScript::new(core_address().script_pubkey())
}

/// A wallet managing one identity with a transfer key, on a mock SDK that answers the
/// identity's nonce.
struct Fixture {
    wallet: Arc<PlatformWallet>,
    sdk: dash_sdk::Sdk,
    identity_id: Identifier,
    signer: CountingSigner,
}

impl Fixture {
    async fn new() -> Self {
        let identity_id = Identifier::from([5; 32]);
        let mut sdk = fixtures::latest_sdk();
        // A provider holding no contract: the withdrawals contract is fetched, as on a
        // wallet that has not read it yet.
        sdk.set_context_provider(TestQuorum::new()).unwrap();
        sdk.mock()
            .expect_fetch(identity_id, Some(IdentityNonceFetcher(NONCE_ON_PLATFORM)))
            .await
            .unwrap();
        let manager = PlatformWalletManager::new(
            Arc::new(sdk.clone()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEvents),
        );
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        let mut identity = Identity::V0(IdentityV0 {
            id: identity_id,
            public_keys: Default::default(),
            balance: 50_000_000,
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
        wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&wallet.wallet_id())
            .identity_manager
            .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
            .unwrap();
        Self {
            wallet,
            sdk,
            identity_id,
            signer: CountingSigner::default(),
        }
    }

    /// The withdrawal as a host asks for it. The mock answers neither the broadcast nor the
    /// result wait, so it is sent and left unconfirmed.
    async fn withdraw(&self) -> WalletResult<()> {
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
    ) -> WalletResult<()> {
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
                        waited,
                    })
                },
            )
            .await
    }

    /// The wallet's open pending operations.
    fn open(&self) -> Vec<PendingOperation> {
        self.wallet
            .outbox()
            .open_operations(self.wallet.wallet_id())
            .expect("listed")
    }

    /// The wallet's one open pending operation.
    fn pending(&self) -> PendingOperation {
        let mut open = self.open();
        assert_eq!(open.len(), 1, "one open operation: {open:?}");
        open.remove(0)
    }

    fn stored(&self, record: &PendingOperation) -> PendingOperation {
        self.wallet
            .outbox()
            .store()
            .get(record.id)
            .expect("read")
            .expect("still stored")
    }

    async fn resolve(&self, record: &PendingOperation, reads: &ScriptedReads) -> Resolution {
        self.wallet
            .outbox()
            .resolve(reads, &self.wallet, record.id, None)
            .await
            .expect("resolved")
    }

    /// Platform proves the withdrawal's document as `document`, or that there is none.
    async fn expect_withdrawal_document(&mut self, amount: Option<u64>) {
        let contract =
            load_system_data_contract(SystemDataContract::Withdrawals, PlatformVersion::latest())
                .unwrap();
        self.sdk
            .mock()
            .expect_fetch::<DataContract, Identifier>(
                withdrawals_contract::ID,
                Some(contract.clone()),
            )
            .await
            .unwrap();
        let id = withdrawal_document_id(&self.identity_id, NONCE_ON_PLATFORM + 1, &output_script());
        let document = amount.map(|amount| {
            Document::from(DocumentV0 {
                id,
                owner_id: self.identity_id,
                properties: platform_value!({
                    "amount": amount,
                    "coreFeePerByte": DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                    "pooling": 0u8,
                    "outputScript": Value::Bytes(output_script().to_bytes()),
                    "status": 0u8,
                })
                .into_btree_string_map()
                .expect("a map"),
                revision: Some(1),
                created_at: Some(1_700_000_000_000),
                updated_at: Some(1_700_000_000_000),
                ..Default::default()
            })
        });
        let query = DocumentQuery::new(contract, withdrawal::NAME)
            .unwrap()
            .with_document_id(&id);
        self.sdk
            .mock()
            .expect_fetch::<Document, DocumentQuery>(query, document)
            .await
            .unwrap();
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
        self.wallet
            .wallet_manager()
            .read()
            .await
            .get_wallet_info(&self.wallet.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity(&self.identity_id)
            .unwrap()
            .identity
            .balance()
    }
}

fn insufficient_balance() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
            IdentityInsufficientBalanceError::new(Identifier::from([5; 32]), 1, AMOUNT),
        )),
    )))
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
    assert_eq!(fixture.signer.asked(), 1);
    let record = fixture.pending();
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
        .withdraw_with(&ScriptedReads::nonce(still_possible()), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(
        refused,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.open().len(), 1);
}

/// The nonce is used and the withdrawal's document is on Platform with the signed amount: the
/// withdrawal executed, and the identity's proved balance is stored before the record closes.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_landed_when_its_document_is_proved() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.pending();
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::nonce(nonce_used_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.open().is_empty());
}

/// The nonce is used and Platform holds no such document, or one of another amount (another
/// withdrawal signed on the same nonce to the same address): this withdrawal did not execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_not_executed_when_its_document_is_not_its_own() {
    for on_platform in [None, Some(AMOUNT + 1)] {
        let mut fixture = Fixture::new().await;
        fixture.withdraw().await.unwrap_err();
        let record = fixture.pending();
        let before = fixture.balance().await;
        fixture.expect_withdrawal_document(on_platform).await;

        let resolution = fixture
            .resolve(&record, &ScriptedReads::nonce(nonce_used_by(0)))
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
        assert!(fixture.open().is_empty());
    }
}

/// A node behind the block that used the nonce proves the documents from before it. That
/// tells nothing, so the record stays open and keeps the identity held.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_withdrawal_open_when_its_document_is_read_before_the_nonce_was_used() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.pending();
    fixture.expect_withdrawal_document(None).await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::nonce(nonce_used_by(7)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 7
        }
    );
    assert_eq!(fixture.stored(&record).state, OperationState::Dispatched);
}

/// A proved block holding the transition with an error closes the record as paid and failed,
/// once the identity's balance, less the fee, is read again and stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_included_with_an_error_as_failed_and_paid() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.pending();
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
    assert!(fixture.open().is_empty());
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
        .withdraw_with(&ScriptedReads::nonce(nonce_used_by(0)), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::EarlierOperationExecuted { .. });
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.open().is_empty());
}

/// The proved reads show the withdrawal executed in the same call: it succeeds and the record
/// is closed over the proved balance.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_proved_reads_show_the_withdrawal_executed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    fixture
        .withdraw_with(&ScriptedReads::nonce(nonce_used_by(0)), Ok(None))
        .await
        .expect("the withdrawal executed");

    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.open().is_empty());
}

/// The node answered the result wait and no proved read shows the withdrawal yet. The wait
/// proves the balance, which is stored, and not the execution: the call is unconfirmed and
/// the record stays open to be resolved later.
#[tokio::test(flavor = "multi_thread")]
async fn should_stay_unconfirmed_when_only_the_result_wait_answers() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::nonce(still_possible()),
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
    assert_eq!(fixture.pending().state, OperationState::Dispatched);
}

/// Proved executed while the balance cannot be read yet: the withdrawal executed, so the call
/// succeeds, and the record stays open until the balance is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_the_withdrawal_is_proved_and_its_balance_is_not_stored_yet() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;

    fixture
        .withdraw_with(
            &ScriptedReads::nonce(nonce_used_by(0)),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .expect("the withdrawal is proved executed");

    assert_matches!(fixture.pending().state, OperationState::Landed { .. });
}

/// A node's own refusal is returned as the failure it names. It is not proved, so the record
/// stays open and a second withdrawal is refused until proved reads settle the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_nodes_refusal_and_keep_the_withdrawal_recorded() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::nonce(still_possible()),
            Err(insufficient_balance()),
        )
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    assert_eq!(fixture.pending().state, OperationState::Dispatched);
    let second = fixture
        .withdraw_with(&ScriptedReads::nonce(still_possible()), Ok(None))
        .await
        .unwrap_err();
    assert_matches!(
        second,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(fixture.signer.asked(), 1);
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
    assert!(fixture.open().is_empty());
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
        fixture.pending().state,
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
    assert!(fixture.open().is_empty());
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
    assert_eq!(fixture.signer.asked(), 0);
}
