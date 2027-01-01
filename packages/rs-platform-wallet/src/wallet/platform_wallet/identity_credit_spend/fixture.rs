//! The wallet the tests of identity credit spends run against: one managed identity, a mock SDK
//! and scripted proved reads.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::query_types::{IdentityBalance, IdentityNonceFetcher};
use dpp::address_funds::AddressWitness;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES;
use dpp::identity::signer::Signer;
use dpp::identity::PartialIdentity;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::TestQuorum;

use crate::outbox::kind::{IdentityCreditTransfer, IdentityWithdrawal};
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::PendingOperation;
use crate::outbox::resolve::Resolution;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::test_support::fixtures::core_address;
use crate::test_support::outbox::ScriptedReads;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::{transfer_public_key, MismatchedStoredKeys};
use crate::wallet::identity::network::{CreditSpend, SentCreditSpend, SpendAnswer, WaitedResult};
use crate::wallet::platform_wallet::identity_withdrawal::tests::expect_withdrawal_document;
use crate::write_evidence::test_waits::waited_at;
use crate::write_evidence::Written;

pub(crate) const AMOUNT: u64 = 30_000_000;
/// The nonce Platform holds for the identity; its next transition signs the next one.
pub(crate) const NONCE_ON_PLATFORM: u64 = 3;
pub(crate) const BALANCE_AFTER: u64 = 41_000_000;
/// The identity a credit transfer pays, which the wallet does not manage.
pub(crate) const RECIPIENT: Identifier = Identifier::new([6; 32]);

/// A host signer whose user declined to sign.
#[derive(Debug)]
pub(crate) struct DecliningSigner;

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

pub(crate) fn withdrawal_of(identity_id: Identifier) -> CreditSpend {
    CreditSpend::Withdrawal(IdentityWithdrawal { identity_id })
}

pub(crate) fn transfer_of(identity_id: Identifier) -> CreditSpend {
    CreditSpend::Transfer(IdentityCreditTransfer {
        identity_id,
        recipient_id: RECIPIENT,
    })
}

/// What a proof shows of the identity `id`.
pub(crate) fn proved_identity(id: Identifier, balance: Option<u64>) -> PartialIdentity {
    PartialIdentity {
        id,
        loaded_public_keys: Default::default(),
        balance,
        revision: None,
        not_found_public_keys: Default::default(),
    }
}

pub(crate) fn output_script() -> CoreScript {
    CoreScript::new(core_address().script_pubkey())
}

/// A wallet managing one identity with a transfer key, on a mock SDK that answers the
/// identity's nonce.
pub(crate) struct Fixture {
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) sdk: dash_sdk::Sdk,
    pub(crate) identity_id: Identifier,
    pub(crate) signer: MismatchedStoredKeys,
}

impl Fixture {
    pub(crate) async fn new() -> Self {
        Self::on(fixtures::latest_sdk()).await
    }

    pub(crate) async fn on(sdk: dash_sdk::Sdk) -> Self {
        Self::stored_by(
            sdk,
            Arc::new(NoPlatformPersistence),
            Arc::new(InMemoryOutboxStore::new()),
        )
        .await
    }

    /// The same with the wallet's changes stored by `host` and its pending operations in
    /// `operations`.
    pub(crate) async fn stored_by<P: PlatformWalletPersistence + 'static>(
        mut sdk: dash_sdk::Sdk,
        host: Arc<P>,
        operations: Arc<dyn OutboxStore>,
    ) -> Self {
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
                data: transfer_public_key(1).to_vec().into(),
                ..Default::default()
            }
            .into(),
        );
        let wallet = WalletScenario::on(sdk.clone())
            .persisting_to(host)
            .pending_operations(operations)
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
    pub(crate) async fn withdraw(&self) -> WalletResult<Written<()>> {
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
    pub(crate) async fn withdraw_with(
        &self,
        reads: &ScriptedReads,
        waited: Result<Option<(u64, ResponseMetadata)>, dash_sdk::Error>,
    ) -> WalletResult<Written<()>> {
        let waited = waited.map(|proved| self.waited_for_withdrawal(proved));
        self.withdraw_answered(reads, SpendAnswer::Waited(waited))
            .await
    }

    /// The withdrawal with its real steps, the first node it reaches refusing it for the
    /// identity's balance and the proved reads answering as `reads`.
    pub(crate) async fn withdraw_refused(
        &self,
        reads: &ScriptedReads,
    ) -> WalletResult<Written<()>> {
        let refusal = SpendAnswer::RefusedOnArrival(insufficient_balance());
        self.withdraw_answered(reads, refusal).await
    }

    pub(crate) async fn withdraw_answered(
        &self,
        reads: &ScriptedReads,
        answer: SpendAnswer,
    ) -> WalletResult<Written<()>> {
        let identity = self.wallet.identity();
        let address = core_address();
        self.wallet
            .spend_identity_credits_with(
                reads,
                withdrawal_of(self.identity_id),
                |admission| {
                    identity.sign_withdrawal(
                        admission,
                        &self.identity_id,
                        AMOUNT,
                        &address,
                        &self.signer,
                        None,
                    )
                },
                async |signed| {
                    let sent = identity
                        .send_signed_credit_spend(&self.wallet, signed)
                        .await?;
                    Ok(SentCreditSpend {
                        operation: sent.operation,
                        answer,
                    })
                },
            )
            .await
    }

    /// The result wait of a withdrawal answering with the identity's balance, or with none.
    fn waited_for_withdrawal(&self, proved: Option<(u64, ResponseMetadata)>) -> WaitedResult {
        let (balance, metadata) = proved.unzip();
        WaitedResult {
            result: StateTransitionProofResult::VerifiedPartialIdentity(proved_identity(
                self.identity_id,
                balance,
            )),
            wait: waited_at(metadata.unwrap_or_default()),
        }
    }

    /// The credit transfer as a host asks for it. The mock answers neither the broadcast nor
    /// the result wait, so it is sent and left unconfirmed.
    pub(crate) async fn transfer(&self) -> WalletResult<Written<()>> {
        self.wallet
            .transfer_identity_credits(&self.identity_id, &RECIPIENT, AMOUNT, &self.signer, None)
            .await
    }

    /// The credit transfer with its real steps, the result wait answering `waited` and the
    /// proved reads answering as `reads`.
    pub(crate) async fn transfer_with(
        &self,
        reads: &ScriptedReads,
        waited: Result<WaitedResult, dash_sdk::Error>,
    ) -> WalletResult<Written<()>> {
        self.transfer_answered(reads, SpendAnswer::Waited(waited))
            .await
    }

    /// The credit transfer with its real steps, the first node it reaches refusing it for the
    /// identity's balance and the proved reads answering as `reads`.
    pub(crate) async fn transfer_refused(
        &self,
        reads: &ScriptedReads,
    ) -> WalletResult<Written<()>> {
        let refusal = SpendAnswer::RefusedOnArrival(insufficient_balance());
        self.transfer_answered(reads, refusal).await
    }

    async fn transfer_answered(
        &self,
        reads: &ScriptedReads,
        answer: SpendAnswer,
    ) -> WalletResult<Written<()>> {
        self.transfer_paused(reads, answer, async || Ok(())).await
    }

    /// The credit transfer with its real steps, `before_record` running between its look at the
    /// earlier operations and its record.
    pub(crate) async fn transfer_paused(
        &self,
        reads: &ScriptedReads,
        answer: SpendAnswer,
        before_record: impl AsyncFnOnce() -> WalletResult<()>,
    ) -> WalletResult<Written<()>> {
        let identity = self.wallet.identity();
        self.wallet
            .spend_identity_credits_with(
                reads,
                transfer_of(self.identity_id),
                async |admission| {
                    before_record().await?;
                    identity
                        .sign_credit_transfer(
                            admission,
                            &self.identity_id,
                            &RECIPIENT,
                            AMOUNT,
                            &self.signer,
                            None,
                        )
                        .await
                },
                async |signed| {
                    let sent = identity
                        .send_signed_credit_spend(&self.wallet, signed)
                        .await?;
                    Ok(SentCreditSpend {
                        operation: sent.operation,
                        answer,
                    })
                },
            )
            .await
    }

    pub(crate) async fn resolve(
        &self,
        record: &PendingOperation,
        reads: &ScriptedReads,
    ) -> Resolution {
        self.wallet
            .outbox()
            .resolve(reads, &self.wallet, record.id, None)
            .await
            .expect("resolved")
    }

    /// Platform proves the withdrawal's document, with `amount`, or that there is none.
    pub(crate) async fn expect_withdrawal_document(&mut self, amount: Option<u64>) {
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
    pub(crate) async fn expect_balance_on_platform(&mut self) {
        self.sdk
            .mock()
            .expect_fetch::<IdentityBalance, Identifier>(self.identity_id, Some(BALANCE_AFTER))
            .await
            .unwrap();
    }

    pub(crate) async fn balance(&self) -> u64 {
        self.wallet.managed_balance(&self.identity_id).await
    }

    /// The identity nonce the identity's next transition signs over, whatever transition it
    /// is: a credit transfer or an identity update takes it from the same SDK.
    pub(crate) async fn next_transition_nonce(&self) -> u64 {
        self.sdk
            .get_identity_nonce(self.identity_id, true, None)
            .await
            .expect("an identity nonce")
    }

    /// Platform stores `stored` as the identity's nonce from here on.
    pub(crate) async fn store_nonce_on_platform(&mut self, stored: u64) {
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
    pub(crate) async fn look_at(&self, reads: &ScriptedReads, at: u64) {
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

/// Platform's nonce `tip`, with the lower `nonce` marked as one it has not seen.
pub(crate) fn tip_not_having_seen(tip: u64, nonce: u64) -> u64 {
    tip | 1 << (tip - nonce - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)
}

pub(crate) fn insufficient_balance() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
        insufficient_balance_refusal(),
    )))
}

/// Platform's rules refusing the spend: the identity holds less than it spends.
pub(crate) fn insufficient_balance_refusal() -> ConsensusError {
    ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
        IdentityInsufficientBalanceError::new(Identifier::from([5; 32]), 1, AMOUNT),
    ))
}
