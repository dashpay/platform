use super::super::key_selection::SigningScope;
use super::super::test_versions::batch_version;
use crate::test_support::signing::wallet_with_identity_on;
use crate::test_support::scenario::WalletScenario;
use super::submit::BatchKeyRequirement;
use super::*;
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::test_support::prelude::FixtureWallets;
use crate::wallet::core::WalletGeneration;
use async_trait::async_trait;
use dash_sdk::dapi_client::mock::MockResult;
use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::LimitQuery;
use dash_sdk::query_types::ExtendedEpochInfos;
use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dash_sdk::dapi_client::transport::{TransportError, TransportRequest};
use dash_sdk::dapi_client::{DapiClientError, DumpData, ExecutionError, ExecutionResponse};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::{
        Error as WaitError, Result as WaitResult, TransactionReceipt,
    },
    WaitForStateTransitionResultResponseV1,
};
use dash_sdk::dapi_grpc::platform::v0::get_blocks_request::{self, GetBlocksRequestV0};
use dash_sdk::dapi_grpc::platform::v0::get_blocks_response::{self, GetBlocksResponseV0};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
    GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion,
};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{
    Committed, Status as TransitionStatus,
};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_response::{
    GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion,
};
use dash_sdk::dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, GetBlocksRequest,
    GetBlocksResponse, GetRecentStateTransitionStatusRequest,
    GetRecentStateTransitionStatusResponse, ResponseMetadata,
    WaitForStateTransitionResultResponse,
};
use dash_sdk::dapi_grpc::tonic::{Code, Status};
use dash_sdk::platform::transition::batch::{
    BatchAttempt, BatchBuilder, BatchBundleSigner, BatchError, BatchItem, BundleSignatures,
    DocumentAction, SplitBatchTransport, VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::broadcast::default_wait_request;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
use dash_sdk::{Error, Sdk, SdkBuilder};
use dpp::address_funds::AddressWitness;
use dpp::consensus::basic::document::BatchDocumentEraseError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::factory::DataContractFactory;
use dpp::data_contract::DataContract;
use dpp::group::GroupStateTransitionInfo;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{platform_value, BinaryData};
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::token_transfer_transition::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransitionV0;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dpp::tokens::calculate_token_id;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::{block_answer, owner_answer, TestQuorum};
use secp256k1::{PublicKey, SecretKey};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(feature = "shielded")]
mod configured_store;
mod refused_on_arrival;

const OWNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OTHER: Identifier = Identifier::new([4; 32]);
const SECRET: [u8; 32] = [43; 32];
const BALANCE: u64 = u64::MAX / 2;

/// Signs deterministically, so a batch built twice is the same bytes.
#[derive(Debug)]
struct TestSigner;

#[async_trait]
impl Signer<IdentityPublicKey> for TestSigner {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(dpp::dashcore::signer::sign(data, &SECRET)?.to_vec().into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "a batch has no address witness".into(),
        ))
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

fn key(id: u32, purpose: Purpose, security_level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose,
        security_level,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(SECRET).unwrap())
            .serialize()
            .to_vec()
            .into(),
        disabled_at: None,
    }
    .into()
}

fn owner(keys: Vec<IdentityPublicKey>) -> Identity {
    IdentityV0 {
        id: OWNER,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    }
    .into()
}

async fn batch_sdk(stored: u64) -> Sdk {
    batch_sdk_from(SdkBuilder::new_mock(), stored).await
}

async fn batch_sdk_from(builder: SdkBuilder, stored: u64) -> Sdk {
    let mut sdk = builder.with_version(batch_version()).build().unwrap();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    sdk.mock()
        .expect_fetch(
            (OWNER, CONTRACT),
            Some(IdentityContractNonceFetcher(stored)),
        )
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(OWNER, Some(BALANCE as IdentityBalance))
        .await
        .unwrap();
    sdk.mock().set_response_height(42);
    sdk
}

async fn set_stored_nonce(sdk: &Sdk, stored: u64, height: u64) {
    let mut sdk = sdk.clone();
    sdk.mock()
        .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
        .await;
    sdk.mock()
        .expect_fetch(
            (OWNER, CONTRACT),
            Some(IdentityContractNonceFetcher(stored)),
        )
        .await
        .unwrap();
    sdk.mock().set_response_height(height);
}

async fn next_singleton_nonce(sdk: &Sdk) -> u64 {
    sdk.get_identity_contract_nonce(OWNER, CONTRACT, true, None)
        .await
        .unwrap()
}

fn base() -> TokenBaseTransition {
    TokenBaseTransitionV0 {
        identity_contract_nonce: 0,
        token_contract_position: 0,
        data_contract_id: CONTRACT,
        token_id: calculate_token_id(CONTRACT.as_bytes(), 0).into(),
        using_group_info: None,
    }
    .into()
}

fn mint(recipient: Identifier) -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::Mint(
        TokenMintTransitionV0 {
            base: base(),
            issued_to_identity_id: Some(recipient),
            amount: 100,
            public_note: None,
        }
        .into(),
    ))
}

fn transfer(recipient: Identifier) -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::Transfer(
        TokenTransferTransitionV0 {
            base: base(),
            amount: 10,
            recipient_id: recipient,
            public_note: None,
            shared_encrypted_note: None,
            private_encrypted_note: None,
        }
        .into(),
    ))
}

const SPENT_NULLIFIER: [u8; 32] = [1; 32];

fn action() -> SerializedAction {
    SerializedAction {
        nullifier: SPENT_NULLIFIER,
        rk: [17; 32],
        cmx: [34; 32],
        encrypted_note: vec![51; 216],
        cv_net: [68; 32],
        spend_auth_sig: [0; 64],
    }
}

fn unshield() -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::Unshield(
        TokenUnshieldTransitionV0 {
            base: base(),
            amount: 1000,
            recipient_id: OTHER,
            actions: vec![action()],
            anchor: [9; 32],
            ..Default::default()
        }
        .into(),
    ))
}

fn two_mints() -> Vec<BatchItem<'static>> {
    vec![mint(OWNER), mint(OTHER)]
}

/// Proves and signs a bundle with fixed bytes, so its form shows in its signatures.
#[derive(Default)]
struct Bundles(Mutex<Vec<bool>>);

impl BatchBundleSigner for Bundles {
    fn prove(
        &self,
        _: &BatchTransitionV1,
        _: usize,
        _: StateTransitionForm,
    ) -> Result<Vec<u8>, Error> {
        Ok(vec![7; 4992])
    }
    fn sign(
        &self,
        _: &BatchTransitionV1,
        _: usize,
        digest: Option<[u8; 32]>,
    ) -> Result<BundleSignatures, Error> {
        self.0.lock().unwrap().push(digest.is_some());
        let signature = [if digest.is_some() { 3 } else { 7 }; 64];
        Ok(BundleSignatures {
            spends: vec![signature],
            binding: signature,
        })
    }
    fn verify_confirmation(
        &self,
        _: &BatchTransitionV1,
        _: usize,
        _: StateTransitionForm,
    ) -> Result<(), Error> {
        Ok(())
    }
}

/// A relay whose node holds the witness limit at zero: every pair is `WitnessesForbidden`.
struct Forbidden(AtomicUsize);

#[async_trait]
impl SplitBatchTransport for Forbidden {
    async fn broadcast_pair(&self, raw: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        assert_eq!(raw.form(), StateTransitionForm::Split);
        self.0.fetch_add(1, Ordering::SeqCst);
        let mut status = Status::new(Code::FailedPrecondition, "WitnessesForbidden");
        status
            .metadata_mut()
            .insert("code", "-32008".parse().unwrap());
        Err(DapiClientError::Transport(TransportError::Grpc(status)).into())
    }
}

fn split(relay: &Forbidden) -> BatchSubmitOptions<'_> {
    BatchSubmitOptions {
        split: Some(SplitBatchRelay {
            relay,
            verified_max_witness_bytes: 9999,
        }),
        ..Default::default()
    }
}

fn response<R>(inner: R) -> ExecutionResponse<R> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1:9000".parse().unwrap(),
    }
}

/// Raw DAPI answers the mock replays, keyed by their requests.
struct Answers(tempfile::TempDir);

impl Answers {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn save<R: TransportRequest>(&self, request: &R, answer: &MockResult<R>) {
        let dump = DumpData::new(request, answer);
        dump.save(&self.0.path().join(dump.filename().unwrap()))
            .unwrap();
    }

    fn accept(&self, attempt: &RawStateTransition) -> &Self {
        self.save(
            &BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: attempt.transaction.clone(),
            },
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        self
    }

    fn wait(
        &self,
        attempt: &RawStateTransition,
        answer: WaitForStateTransitionResultResponseV1,
    ) -> &Self {
        // The wait the SDK sends for the batch's version, so this fixture follows the SDK's
        // request and not a copy of it
        let request = default_wait_request(attempt.id(), batch_version());
        let answer: WaitForStateTransitionResultResponse = answer.into();
        self.save(&request, &Ok(response(answer)));
        self
    }

    /// The node reports `attempt` committed at `height`, and the block at `height` proves it
    /// there with result `code`.
    fn included(&self, attempt: &RawStateTransition, height: u64, code: u32) -> &Self {
        self.save(
            &GetRecentStateTransitionStatusRequest {
                version: Some(StatusRequestVersion::V0(
                    GetRecentStateTransitionStatusRequestV0 {
                        state_transition_hash: attempt.id().to_vec(),
                    },
                )),
            },
            &Ok(response(GetRecentStateTransitionStatusResponse {
                version: Some(StatusResponseVersion::V0(
                    GetRecentStateTransitionStatusResponseV0 {
                        status: Some(TransitionStatus::Committed(Committed {
                            height,
                            error: None,
                        })),
                        metadata: Some(ResponseMetadata {
                            height: height + 1,
                            ..Default::default()
                        }),
                    },
                )),
            })),
        );
        self.save(
            &GetBlocksRequest {
                version: Some(get_blocks_request::Version::V0(GetBlocksRequestV0 {
                    start_height: height,
                    count: 1,
                    prove: true,
                })),
            },
            &Ok(response(GetBlocksResponse {
                version: Some(get_blocks_response::Version::V0(GetBlocksResponseV0 {
                    blocks: vec![block_answer(
                        height,
                        &[(attempt.transaction.clone(), code, vec![], 5)],
                    )],
                })),
            })),
        );
        self
    }

    fn load(&self, sdk: &Sdk) {
        sdk.clone()
            .mock()
            .load_expectations_sync(self.0.path())
            .unwrap();
    }
}

pub(in super::super) fn expect_inclusion(
    sdk: &Sdk,
    attempt: &RawStateTransition,
    height: u64,
    code: u32,
) {
    Answers::new().included(attempt, height, code).load(sdk);
}

fn receipt(attempt: &RawStateTransition, code: u32) -> TransactionReceipt {
    let mut block = owner_answer(
        42,
        &[(attempt.transaction.clone(), code, vec![], 123)],
        &[0],
    );
    let tx = block.transactions.pop().unwrap();
    TransactionReceipt {
        code,
        result_data: tx.result_data,
        gas_used: tx.gas_used,
        block_proof: block.proof,
        transaction_proof: tx.proof,
    }
}

/// A node's refusal of the second item, paid and proved by a receipt or not.
fn refusal(attempt: &RawStateTransition, paid: bool) -> WaitForStateTransitionResultResponseV1 {
    let hint: ConsensusError = BatchDocumentEraseError::new(1).into();
    let code = hint.code();
    WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code,
            item_index: Some(1),
            message: "node hint".into(),
            data: hint
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap(),
        })),
        transaction_receipt: paid.then(|| receipt(attempt, code)),
        ..Default::default()
    }
}

/// The attempts the wallet will sign, signed beforehand by a twin SDK in the same state.
async fn attempts_of(
    items: Vec<BatchItem<'static>>,
    form_limit: u64,
    bundles: Option<&dyn BatchBundleSigner>,
) -> Vec<RawStateTransition> {
    let twin = batch_sdk(0).await;
    let mut builder = BatchBuilder::new(OWNER, BALANCE).with_verified_max_witness_bytes(form_limit);
    for item in items {
        builder = builder.with_item(item);
    }
    let intent = builder
        .build(
            &twin,
            &key(17, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            &TestSigner,
            bundles,
        )
        .await
        .unwrap();
    intent
        .attempts()
        .iter()
        .map(|attempt: &BatchAttempt| attempt.raw().clone())
        .collect()
}

async fn wallet_on(sdk: &Sdk) -> Arc<PlatformWallet> {
    wallet_with_identity_on(
        sdk.clone(),
        owner(vec![key(
            17,
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
        )]),
    )
    .await
}

fn reserved(first: u64, last: u64) -> Vec<ReservedNonces> {
    vec![ReservedNonces {
        contract_id: CONTRACT,
        first,
        last,
    }]
}

#[tokio::test]
async fn should_release_no_nonce_on_an_unpaid_refusal_and_an_unused_nonce() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    Answers::new()
        .accept(&legacy)
        .wait(&legacy, refusal(&legacy, false))
        .load(&sdk);

    // The node refuses unpaid while the same bytes may still be pending at another node,
    // and the proved window still shows both nonces unused.
    let error = wallet
        .identity()
        .submit_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap_err();
    assert_eq!(error.payment_class(), (PaymentDelivery::MaybeSent, false));
    assert!(error.may_still_execute());
    assert!(!error.never_sent());
    let WalletBatchError::Batch {
        error: BatchError::Refused(refusal),
        intent: Some(intent),
    } = error
    else {
        panic!("{error:?}")
    };
    assert_eq!(refusal.item_index, Some(1));
    assert!(!refusal.proved_included_paid());
    assert_eq!(intent.state, PendingBatchState::Unresolved);
    assert_eq!(intent.intent_id, legacy.id());
    assert_eq!(intent.attempts.len(), 1);
    assert_eq!(intent.attempts[0].raw(), legacy);
    assert_eq!(intent.held_nonces(), reserved(1, 2).as_slice());
    assert!(intent.consumed_nonces().is_empty());
    assert_eq!(
        store
            .pending_batches(intent.wallet_id, OWNER)
            .await
            .unwrap(),
        vec![*intent.clone()]
    );
    // Nothing went back to the allocator: the next transition takes nonce 3.
    assert_eq!(next_singleton_nonce(&sdk).await, 3);

    // A batch proved included with a paid failure consumes only its first nonce.
    let mut paid = *intent.clone();
    paid.record_inclusion(
        legacy.id(),
        VerifiedTransactionReceipt {
            block_height: 42,
            code: refusal.error.code(),
            gas_used: 123,
        },
    );
    assert_eq!(paid.consumed_nonces(), vec![(CONTRACT, 1)]);
    assert!(paid.held_nonces().is_empty());
}

#[tokio::test]
async fn should_resolve_a_batch_only_when_its_first_nonce_is_proved_consumed() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    Answers::new()
        .accept(&legacy)
        .wait(&legacy, refusal(&legacy, false))
        .load(&sdk);
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap();
    batch.submit(&TestSigner, None, None).await.unwrap();
    assert!(matches!(batch.wait().await, Err(BatchError::Refused(_))));

    // A proved nonce still unused resolves nothing, however often it is read.
    assert_eq!(
        batch.reconcile().await.unwrap(),
        PendingBatchState::Unresolved
    );
    assert_eq!(batch.record().state, PendingBatchState::Unresolved);
    assert_eq!(
        store
            .pending_batches(batch.record().wallet_id, OWNER)
            .await
            .unwrap()
            .len(),
        1
    );

    // The first nonce proved consumed: no attempt can be included any more.
    set_stored_nonce(&sdk, 2, 43).await;
    assert_eq!(
        batch.reconcile().await.unwrap(),
        PendingBatchState::FirstNonceConsumed
    );
    assert!(batch.record().held_nonces().is_empty());
    assert!(store
        .pending_batches(batch.record().wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_consume_only_the_first_nonce_of_a_proved_paid_refusal() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    Answers::new()
        .accept(&legacy)
        .wait(&legacy, refusal(&legacy, true))
        .load(&sdk);
    let error = wallet
        .identity()
        .submit_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap_err();
    // It was sent for good, so its class stays; the proof is what ends the batch.
    assert_eq!(error.payment_class(), (PaymentDelivery::MaybeSent, false));
    assert!(!error.may_still_execute());
    assert!(!error.never_sent());
    let WalletBatchError::Batch {
        error: BatchError::Refused(refusal),
        intent: Some(intent),
    } = error
    else {
        panic!("{error:?}")
    };
    assert!(refusal.proved_included_paid());
    assert!(matches!(
        intent.state,
        PendingBatchState::Included { attempt_id, receipt } if attempt_id == legacy.id() && receipt.code != 0
    ));
    assert_eq!(intent.consumed_nonces(), vec![(CONTRACT, 1)]);
    assert!(store
        .pending_batches(intent.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
    // The proved usable hole after the first nonce went back to the allocator.
    assert_eq!(next_singleton_nonce(&sdk).await, 2);
}

#[tokio::test]
async fn should_submit_once_in_the_legacy_form_after_witnesses_forbidden() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let [split_attempt] = attempts_of(two_mints(), 9999, None)
        .await
        .try_into()
        .unwrap();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    assert_eq!(split_attempt.form(), StateTransitionForm::Split);
    Answers::new().accept(&legacy).load(&sdk);
    let relay = Forbidden(AtomicUsize::new(0));
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, split(&relay), &store)
        .await
        .unwrap();
    assert_eq!(batch.record().attempts.len(), 1);

    batch
        .submit(&TestSigner, None, split(&relay).split)
        .await
        .unwrap();
    // A retry sends the legacy bytes again: no second signature, no return to the split form.
    batch
        .submit(&TestSigner, None, split(&relay).split)
        .await
        .unwrap();
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    let record = batch.record().clone();
    assert_eq!(record.intent_id, split_attempt.id());
    assert_eq!(
        record.protocol_version,
        Some(batch_version().protocol_version)
    );
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.attempts[0].raw(), split_attempt);
    assert_eq!(record.attempts[1].raw(), legacy);
    assert_eq!(record.held_nonces(), reserved(1, 2).as_slice());
    assert_eq!(
        store
            .pending_batches(record.wallet_id, OWNER)
            .await
            .unwrap(),
        vec![record.clone()]
    );
    assert_eq!(next_singleton_nonce(&sdk).await, 3);
    drop(batch);
    let restarted = batch_sdk(0).await;
    Answers::new().accept(&legacy).load(&restarted);
    let wallet = wallet_on(&restarted).await;
    let recovered = wallet
        .identity()
        .retry_pending_batch(&OWNER, record.intent_id, &store)
        .await
        .unwrap();
    assert_eq!(recovered, record);
    assert_eq!(
        restarted
            .clone()
            .mock()
            .request_count(&BroadcastStateTransitionRequest {
                state_transition: legacy.transaction,
                witness: Vec::new(),
            })
            .await,
        1
    );
}

#[tokio::test]
async fn should_keep_a_confirming_group_signer_on_the_split_form() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let confirmation = || {
        let mut base = base();
        base.set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: OTHER,
            action_is_proposer: false,
        }));
        BatchItem::Token(TokenTransition::MintToPool(
            TokenMintToPoolTransitionV0 {
                base,
                amount: 1000,
                actions: vec![action()],
                anchor: [9; 32],
                proof: vec![7; 4992],
                ..Default::default()
            }
            .into(),
        ))
    };
    let relay = Forbidden(AtomicUsize::new(0));
    let bundles = Bundles::default();
    let options = BatchSubmitOptions {
        bundle_signer: Some(&bundles),
        ..split(&relay)
    };
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(
            &OWNER,
            vec![confirmation(), mint(OTHER)],
            &TestSigner,
            options,
            &store,
        )
        .await
        .unwrap();
    assert!(batch
        .submit(&TestSigner, Some(&bundles), options.split)
        .await
        .is_err());
    // The confirming signer waits for witnesses to be allowed again: nothing else was signed.
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(batch.record().attempts.len(), 1);
    assert_eq!(batch.record().state, PendingBatchState::Unresolved);
    assert!(bundles.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_keep_a_batch_unresolved_when_only_its_bundles_note_is_spent() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let bundles = Bundles::default();
    let items = || vec![unshield(), mint(OTHER)];
    let [split_attempt] = attempts_of(items(), 9999, Some(&Bundles::default()))
        .await
        .try_into()
        .unwrap();
    let [legacy] = attempts_of(items(), 0, Some(&Bundles::default()))
        .await
        .try_into()
        .unwrap();
    // The receipt still proves inclusion when the node omits the consensus detail.
    let mut paid = refusal(&split_attempt, true);
    let Some(WaitResult::Error(error)) = &mut paid.result else {
        panic!("expected a refusal")
    };
    error.data.clear();
    Answers::new()
        .accept(&legacy)
        .wait(&legacy, refusal(&legacy, false))
        .wait(&split_attempt, paid)
        .load(&sdk);
    let relay = Forbidden(AtomicUsize::new(0));
    let options = BatchSubmitOptions {
        bundle_signer: Some(&bundles),
        ..split(&relay)
    };
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(&OWNER, items(), &TestSigner, options, &store)
        .await
        .unwrap();
    batch
        .submit(&TestSigner, Some(&bundles), options.split)
        .await
        .unwrap();
    assert_eq!(batch.record().attempts.len(), 2);
    assert!(matches!(
        batch.wait_for_attempt(1).await,
        Err(BatchError::Refused(refusal)) if refusal.receipt.is_none()
    ));

    // A note of the bundle is proved spent by another transaction while the first nonce is
    // still usable: a fact about the note, which leaves the batch as it was.
    batch
        .record_note_spent_elsewhere(SPENT_NULLIFIER)
        .await
        .unwrap();
    assert_eq!(
        batch.reconcile().await.unwrap(),
        PendingBatchState::Unresolved
    );
    let record = batch.record().clone();
    assert_eq!(record.notes_spent_elsewhere, vec![SPENT_NULLIFIER]);
    assert_eq!(record.state, PendingBatchState::Unresolved);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.held_nonces(), reserved(1, 2).as_slice());
    assert_eq!(
        store
            .pending_batches(record.wallet_id, OWNER)
            .await
            .unwrap(),
        vec![record.clone()]
    );
    assert_eq!(next_singleton_nonce(&sdk).await, 3);

    // The split attempt is then included as a paid refusal: its first nonce is consumed and
    // only now is the rest released.
    assert!(matches!(
        batch.wait_for_attempt(0).await,
        Err(BatchError::MissingDetail { receipt: Some(receipt), .. })
            if receipt.proved_included_paid()
    ));
    let record = batch.into_record();
    assert!(matches!(
        record.state,
        PendingBatchState::Included { attempt_id, .. } if attempt_id == split_attempt.id()
    ));
    assert_eq!(record.consumed_nonces(), vec![(CONTRACT, 1)]);
    assert!(store
        .pending_batches(record.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_keep_the_stored_record_of_an_inclusion_whose_nonces_are_not_settled() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    Answers::new()
        .accept(&legacy)
        .wait(&legacy, refusal(&legacy, true))
        .load(&sdk);
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap();
    batch.submit(&TestSigner, None, None).await.unwrap();
    // The paid refusal is proved but the nonce window cannot be read: the batch is resolved,
    // its nonces are not settled, and the store keeps its record.
    let mut network = sdk.clone();
    network
        .mock()
        .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
        .await;
    assert!(matches!(batch.wait().await, Err(BatchError::Refused(_))));
    assert!(batch.record().is_resolved());
    let wallet_id = batch.record().wallet_id;
    assert_eq!(
        store.pending_batches(wallet_id, OWNER).await.unwrap().len(),
        1
    );

    // A note of the bundle proved spent then leaves that record where it is.
    batch
        .record_note_spent_elsewhere(SPENT_NULLIFIER)
        .await
        .unwrap();
    assert_eq!(
        store.pending_batches(wallet_id, OWNER).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn should_refuse_fewer_than_two_items_before_anything_is_signed() {
    let sdk = SdkBuilder::new_mock()
        .with_version(batch_version())
        .build()
        .unwrap();
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    for items in [vec![], vec![mint(OTHER)]] {
        let error = wallet
            .identity()
            .submit_batch(&OWNER, items, &TestSigner, Default::default(), &store)
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                WalletBatchError::Wallet(PlatformWalletError::InvalidParameter(_))
            ),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn should_say_nothing_was_sent_when_the_balance_cannot_be_read() {
    // No answer for the balance: the read before signing fails with an SDK error, which on
    // its own reads as possibly sent.
    let sdk = SdkBuilder::new_mock()
        .with_version(batch_version())
        .build()
        .unwrap();
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let error = wallet
        .identity()
        .submit_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap_err();
    let WalletBatchError::Wallet(source @ PlatformWalletError::Sdk(_)) = &error else {
        panic!("{error:?}")
    };
    assert_eq!(source.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(error.payment_class(), (PaymentDelivery::NotSent, false));
    assert!(error.signed_intent().is_none());
    assert!(!error.never_sent(), "there is no signed batch to speak of");
    assert!(!error.may_still_execute());
}

#[test]
fn should_say_a_batch_may_still_execute_after_any_failed_recovery() {
    for error in [
        PendingBatchRecoveryError::StoreUnavailable,
        PendingBatchRecoveryError::NotFound,
        PendingBatchRecoveryError::Lookup(PlatformWalletError::PendingBatchStoreUnavailable),
    ] {
        assert!(error.may_still_execute(), "{error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_batch_above_the_active_cap_before_any_nonce_read() {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let mut mock = sdk.clone();
    mock.mock()
        .expect_fetch(OWNER, Some(BALANCE as IdentityBalance))
        .await
        .unwrap();
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let cap = sdk
        .version()
        .system_limits
        .max_transitions_in_documents_batch;
    let items = (0..=cap).map(|_| mint(OTHER)).collect();
    let error = wallet
        .identity()
        .submit_batch(&OWNER, items, &TestSigner, Default::default(), &store)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            WalletBatchError::Batch {
                error: BatchError::Refused(_),
                intent: None
            }
        ),
        "{error:?}"
    );
    assert!(store
        .pending_batches(wallet.wallet_id(), OWNER)
        .await
        .unwrap()
        .is_empty());
}

fn contract_requiring(requirement: SecurityLevel) -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            OWNER,
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "signatureSecurityLevelRequirement": requirement as u8,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

fn document_item(document_type: DocumentTypeRef<'_>) -> BatchItem<'_> {
    BatchItem::Document {
        action: DocumentAction::Replace,
        document: Box::new(dpp::document::Document::V0(Default::default())),
        document_type,
        payment: None,
        options: StateTransitionCreationOptions::default(),
    }
}

#[test]
fn should_take_the_highest_level_any_item_demands() {
    let high = contract_requiring(SecurityLevel::HIGH);
    let medium = contract_requiring(SecurityLevel::MEDIUM);
    let high_type = high.document_type_for_name("note").unwrap();
    let medium_type = medium.document_type_for_name("note").unwrap();

    let documents = [document_item(high_type), document_item(medium_type)];
    let requirement = BatchKeyRequirement::of(&documents);
    assert_eq!(
        requirement.levels,
        vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH]
    );
    assert_eq!(requirement.scopes.len(), 2);

    let mixed = [document_item(medium_type), mint(OTHER)];
    let requirement = BatchKeyRequirement::of(&mixed);
    assert_eq!(requirement.levels, vec![SecurityLevel::CRITICAL]);
}

/// `document_item` paying its token cost in the token at position 1 of `token_contract_id`
fn paying_item(
    document_type: DocumentTypeRef<'_>,
    token_contract_id: Option<Identifier>,
) -> BatchItem<'_> {
    let mut item = document_item(document_type);
    if let BatchItem::Document { payment, .. } = &mut item {
        *payment = Some(
            TokenPaymentInfoV0 {
                payment_token_contract_id: token_contract_id,
                token_contract_position: 1,
                ..Default::default()
            }
            .into(),
        );
    }
    item
}

#[test]
fn should_ask_for_a_key_that_could_transfer_another_contracts_token_an_item_pays_in() {
    let medium = contract_requiring(SecurityLevel::MEDIUM);
    let note = medium.document_type_for_name("note").unwrap();

    let external = [document_item(note), paying_item(note, Some(OTHER))];
    let requirement = BatchKeyRequirement::of(&external);
    assert_eq!(requirement.levels, vec![SecurityLevel::CRITICAL]);
    assert_eq!(requirement.scopes.len(), 3);
    assert_eq!(
        requirement.scopes[2],
        SigningScope::Token {
            contract_id: OTHER,
            position: 1
        }
    );

    for own_contract in [None, Some(medium.id())] {
        let own = [document_item(note), paying_item(note, own_contract)];
        let requirement = BatchKeyRequirement::of(&own);
        assert_eq!(
            requirement.levels,
            SecurityLevel::MEDIUM.document_signing_levels()
        );
        assert_eq!(requirement.scopes.len(), 2);
    }
}

#[tokio::test]
async fn should_pass_over_a_key_bound_to_the_documents_contract_when_an_item_pays_in_another_token()
{
    let medium = contract_requiring(SecurityLevel::MEDIUM);
    let note = medium.document_type_for_name("note").unwrap();
    let mut bound = key(2, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL);
    let IdentityPublicKey::V0(ref mut bound_key) = bound else {
        panic!("expected a version 0 key")
    };
    bound_key.contract_bounds = Some(ContractBounds::SingleContract { id: medium.id() });
    let identity = owner(vec![
        key(1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        bound.clone(),
        key(3, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
    ]);
    let wallet = wallet_with_identity_on(Sdk::new_mock(), identity).await;
    let external = [document_item(note), paying_item(note, Some(OTHER))];
    assert_eq!(selected(&wallet, &external).await.unwrap(), 3);
    // A cost in a token of the documents' own contract leaves the choice to the documents.
    let own = [document_item(note), paying_item(note, None)];
    assert_eq!(
        selected(&wallet, &own).await.unwrap(),
        selected(&wallet, &[document_item(note), document_item(note)])
            .await
            .unwrap()
    );

    let only_bound = wallet_with_identity_on(Sdk::new_mock(), owner(vec![bound])).await;
    assert!(matches!(
        selected(&only_bound, &external).await,
        Err(PlatformWalletError::NoUsableSigningKey { .. })
    ));
}

async fn selected(
    wallet: &PlatformWallet,
    items: &[BatchItem<'_>],
) -> Result<u32, PlatformWalletError> {
    wallet
        .identity()
        .select_batch_signing_key(&OWNER, items, &TestSigner)
        .await
        .map(|key| key.id())
}

#[tokio::test]
async fn should_select_one_authentication_key_at_the_highest_level_of_the_items() {
    let identity = owner(vec![
        key(1, Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
        key(2, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        key(3, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        key(4, Purpose::TRANSFER, SecurityLevel::CRITICAL),
    ]);
    let wallet = wallet_with_identity_on(Sdk::new_mock(), identity).await;
    let high = contract_requiring(SecurityLevel::HIGH);
    let medium = contract_requiring(SecurityLevel::MEDIUM);
    let high_type = high.document_type_for_name("note").unwrap();
    let medium_type = medium.document_type_for_name("note").unwrap();
    // Two documents: the weakest key at the stronger of the two requirements.
    assert_eq!(
        selected(
            &wallet,
            &[document_item(high_type), document_item(medium_type)]
        )
        .await
        .unwrap(),
        2
    );
    // A token item lifts the whole batch to CRITICAL.
    assert_eq!(
        selected(&wallet, &[document_item(medium_type), mint(OTHER)])
            .await
            .unwrap(),
        3
    );
    // A token transfer among several items still signs with AUTHENTICATION, never TRANSFER.
    assert_eq!(
        selected(&wallet, &[transfer(OTHER), mint(OTHER)])
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
async fn should_never_select_a_transfer_key_for_a_batch_of_several_items() {
    let identity = owner(vec![
        key(1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        key(4, Purpose::TRANSFER, SecurityLevel::CRITICAL),
    ]);
    let wallet = wallet_with_identity_on(Sdk::new_mock(), identity).await;
    let error = wallet
        .identity()
        .select_batch_signing_key(&OWNER, &[transfer(OTHER), mint(OTHER)], &TestSigner)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            PlatformWalletError::NoUsableSigningKey { purposes, security_levels, .. }
                if purposes == &vec![Purpose::AUTHENTICATION]
                    && security_levels == &vec![SecurityLevel::CRITICAL]
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_link_at_most_one_fallback_to_an_intent() {
    // Three distinct signed attempts, of batches of the same signer.
    let signing_key = key(17, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL);
    let sdks = [batch_sdk(0).await, batch_sdk(0).await, batch_sdk(0).await];
    let mut intents = Vec::new();
    for (sdk, recipient) in sdks.iter().zip([OWNER, OTHER, CONTRACT]) {
        intents.push(
            BatchBuilder::new(OWNER, BALANCE)
                .with_item(mint(recipient))
                .with_item(mint(OWNER))
                .build(sdk, &signing_key, &TestSigner, None)
                .await
                .unwrap(),
        );
    }
    let mut record = PendingBatch::of_intent([0; 32], OWNER, &intents[0]).unwrap();
    assert_eq!(record.intent_id, intents[0].attempts()[0].id());
    // An attempt the intent already holds is not linked again.
    assert!(!record.link_attempts(intents[0].attempts()).unwrap());
    assert!(record.link_attempts(intents[1].attempts()).unwrap());
    assert_eq!(record.attempts.len(), MAX_BATCH_ATTEMPTS);
    // A third attempt is refused and changes nothing.
    assert!(matches!(
        record.link_attempts(intents[2].attempts()),
        Err(PlatformWalletError::InvalidParameter(_))
    ));
    assert_eq!(record.attempts.len(), MAX_BATCH_ATTEMPTS);
    assert_eq!(record.attempts[1].id, intents[1].attempts()[0].id());

    record.record_note_spent_elsewhere(SPENT_NULLIFIER);
    record.record_note_spent_elsewhere(SPENT_NULLIFIER);
    assert_eq!(record.notes_spent_elsewhere, vec![SPENT_NULLIFIER]);
    assert_eq!(record.state, PendingBatchState::Unresolved);
    let receipt = VerifiedTransactionReceipt {
        block_height: 1,
        code: 0,
        gas_used: 1,
    };
    // An inclusion of an attempt the intent does not hold proves nothing about it.
    record.record_inclusion(intents[2].attempts()[0].id(), receipt);
    assert_eq!(record.state, PendingBatchState::Unresolved);
    record.record_inclusion(record.attempts[1].id, receipt);
    assert_eq!(record.consumed_nonces(), vec![(CONTRACT, 1), (CONTRACT, 2)]);
    // A resolved batch keeps its resolution.
    record.record_first_nonce_consumed();
    assert!(matches!(record.state, PendingBatchState::Included { .. }));
}

/// A store that can refuse its writes, and that reads, as each signed batch is kept, how
/// many times the network was already asked to accept `watched`.
#[derive(Default)]
struct ProbeStore {
    inner: InMemoryPendingBatchStore,
    refuse_signed_after: Mutex<Option<usize>>,
    refuse_updates: std::sync::atomic::AtomicBool,
    signed_writes: AtomicUsize,
    watched: Mutex<Option<(Sdk, BroadcastStateTransitionRequest)>>,
    sent_when_kept: Mutex<Vec<(usize, usize)>>,
}

impl ProbeStore {
    fn refusing_signed_after(writes: usize) -> Self {
        let store = Self::default();
        *store.refuse_signed_after.lock().unwrap() = Some(writes);
        store
    }

    fn watching(self, sdk: &Sdk, attempt: &RawStateTransition) -> Self {
        *self.watched.lock().unwrap() = Some((
            sdk.clone(),
            BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: attempt.transaction.clone(),
            },
        ));
        self
    }
}

#[async_trait]
impl PendingBatchStore for ProbeStore {
    fn is_durable(&self) -> bool {
        true
    }

    fn supports_pool_deposits(&self) -> bool {
        false
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        self.inner.unresolved_batches().await
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        if self.refuse_updates.load(Ordering::SeqCst) {
            return Err(PlatformWalletError::ShieldedStoreError("refused".into()));
        }
        self.inner.store_pending_batch(batch).await
    }

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        if self.refuse_updates.load(Ordering::SeqCst) {
            return Err(PlatformWalletError::ShieldedStoreError("refused".into()));
        }
        self.inner
            .set_refused_on_arrival(intent_id, refused_on_arrival)
            .await
    }

    async fn pending_batches(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        self.inner.pending_batches(wallet_id, identity_id).await
    }

    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&dpp::state_transition::StateTransition],
    ) -> Result<(), PlatformWalletError> {
        let writes = self.signed_writes.fetch_add(1, Ordering::SeqCst);
        let watched = self.watched.lock().unwrap().clone();
        if let Some((sdk, request)) = watched {
            let sent = sdk.clone().mock().request_count(&request).await;
            self.sent_when_kept
                .lock()
                .unwrap()
                .push((batch.attempts.len(), sent));
        }
        if self
            .refuse_signed_after
            .lock()
            .unwrap()
            .is_some_and(|after| writes >= after)
        {
            return Err(PlatformWalletError::ShieldedStoreError("refused".into()));
        }
        self.inner.store_signed_batch(batch, transitions).await
    }
}

/// The record of the signed batch a failure carries, if any.
fn signed_record(error: &WalletBatchError) -> Option<&PendingBatch> {
    error.signed_intent()
}

#[tokio::test]
async fn should_return_the_signed_batch_whose_record_could_not_be_kept() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = ProbeStore::refusing_signed_after(0);
    let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
    let error = wallet
        .identity()
        .submit_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap_err();
    // Signed, not kept, never sent: the caller still gets the batch and its nonces.
    assert_eq!(error.payment_class(), (PaymentDelivery::NotSent, true));
    assert!(error.never_sent());
    assert!(!error.may_still_execute());
    let intent = signed_record(&error).expect("the signed batch is returned");
    assert_eq!(intent.intent_id, legacy.id());
    assert_eq!(intent.state, PendingBatchState::Unresolved);
    assert_eq!(intent.held_nonces(), reserved(1, 2).as_slice());
    assert_eq!(
        sdk.clone()
            .mock()
            .request_count(&BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: legacy.transaction.clone(),
            })
            .await,
        0
    );
    // The nonces it was signed with are not handed out again.
    assert_eq!(next_singleton_nonce(&sdk).await, 3);
}

#[tokio::test]
async fn should_keep_the_fallback_before_it_is_sent() {
    for refuse in [true, false] {
        let sdk = batch_sdk(0).await;
        let wallet = wallet_on(&sdk).await;
        let [legacy] = attempts_of(two_mints(), 0, None).await.try_into().unwrap();
        Answers::new().accept(&legacy).load(&sdk);
        // The first write keeps the split attempt; the second one the fallback.
        let store = if refuse {
            ProbeStore::refusing_signed_after(1)
        } else {
            ProbeStore::default()
        }
        .watching(&sdk, &legacy);
        let relay = Forbidden(AtomicUsize::new(0));
        let identity = wallet.identity();
        let mut batch = identity
            .prepare_batch(&OWNER, two_mints(), &TestSigner, split(&relay), &store)
            .await
            .unwrap();
        let submitted = batch.submit(&TestSigner, None, split(&relay).split).await;
        let sent = sdk
            .clone()
            .mock()
            .request_count(&BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: legacy.transaction.clone(),
            })
            .await;
        // The fallback was kept, with both attempts, before the network saw it.
        assert_eq!(
            store.sent_when_kept.lock().unwrap()[1],
            (2, 0),
            "refuse {refuse}"
        );
        if refuse {
            assert!(
                submitted.is_err(),
                "a fallback that cannot be kept is not sent"
            );
            assert_eq!(sent, 0);
            let error = submitted.unwrap_err();
            // The split attempt was sent before the fallback could not be kept.
            assert_eq!(error.payment_class(), (PaymentDelivery::MaybeSent, false));
            assert!(!error.never_sent());
            assert!(error.may_still_execute());
            let WalletBatchError::NotStored { intent, .. } = error else {
                panic!("expected the fallback back as not kept");
            };
            assert_eq!(intent.attempts.len(), 2);
            // The record holds what the store holds, so the next submit keeps the fallback
            // before it sends it.
            assert_eq!(batch.record().attempts.len(), 1);
            *store.refuse_signed_after.lock().unwrap() = None;
            batch
                .submit(&TestSigner, None, split(&relay).split)
                .await
                .unwrap();
            assert_eq!(store.sent_when_kept.lock().unwrap()[2], (2, 0));
            assert_eq!(
                store
                    .pending_batches(batch.record().wallet_id, OWNER)
                    .await
                    .unwrap()[0]
                    .attempts
                    .len(),
                2
            );
            assert_eq!(
                sdk.clone()
                    .mock()
                    .request_count(&BroadcastStateTransitionRequest {
                        witness: Vec::new(),
                        state_transition: legacy.transaction.clone(),
                    })
                    .await,
                1
            );
        } else {
            assert!(submitted.is_ok());
            assert_eq!(sent, 1);
            assert_eq!(
                store
                    .pending_batches(batch.record().wallet_id, OWNER)
                    .await
                    .unwrap()[0]
                    .attempts
                    .len(),
                2
            );
        }
    }
}

#[tokio::test]
async fn should_hold_a_stored_batch_nonces_after_a_restart() {
    // A batch signed before the restart still holds nonces 1 and 2 of the contract.
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let earlier = {
        let identity = wallet.identity();
        let batch = identity
            .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
            .await
            .unwrap();
        batch.into_record()
    };
    assert_eq!(earlier.held_nonces(), reserved(1, 2).as_slice());

    // A fresh SDK, as after a restart, signs the next batch above the stored one.
    let restarted = batch_sdk(0).await;
    let wallet = wallet_on(&restarted).await;
    let identity = wallet.identity();
    let next = identity
        .prepare_batch(
            &OWNER,
            vec![mint(OTHER), mint(OWNER)],
            &TestSigner,
            Default::default(),
            &store,
        )
        .await
        .unwrap();
    assert_eq!(next.record().held_nonces(), reserved(3, 4).as_slice());
    drop(next);
    assert!(next_singleton_nonce(&restarted).await > 4);
}

#[tokio::test]
async fn should_settle_a_stored_batch_after_a_restart_only_by_proof() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let earlier = {
        let identity = wallet.identity();
        identity
            .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
            .await
            .unwrap()
            .into_record()
    };
    assert_eq!(earlier.first_contract, CONTRACT);

    // After a restart nothing shows the batch's first nonce used. Its attempts cannot be
    // looked up by id here, so the batch stays held and the lookup failure is reported.
    let restarted = batch_sdk(0).await;
    let wallet = wallet_on(&restarted).await;
    let identity = wallet.identity();
    let stored = identity
        .restore_pending_batch_nonces(&OWNER, &store)
        .await
        .unwrap();
    assert_eq!(stored, vec![earlier.clone()]);
    let failure = identity
        .resolve_pending_batch(earlier.clone(), &store)
        .await
        .unwrap_err();
    assert_eq!(failure.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!failure.is_retryable());
    assert!(next_singleton_nonce(&restarted).await > 2);

    // The first nonce is proved consumed: no attempt can land any more, whatever a lookup
    // by id says, and the proved usable rest returns.
    set_stored_nonce(&restarted, 1, 43).await;
    let settled = identity
        .resolve_pending_batch(earlier, &store)
        .await
        .unwrap();
    assert_eq!(settled.state, PendingBatchState::FirstNonceConsumed);
    assert!(store
        .pending_batches(settled.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
    // The settled batch no longer holds anything: the next batch takes the first two
    // contiguous nonces above the single nonce handed out meanwhile.
    let next = identity
        .prepare_batch(
            &OWNER,
            vec![mint(OTHER), mint(OWNER)],
            &TestSigner,
            Default::default(),
            &store,
        )
        .await
        .unwrap();
    assert_eq!(next.record().held_nonces(), reserved(4, 5).as_slice());
}

#[tokio::test]
async fn should_report_a_reconciliation_that_did_not_complete() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = ProbeStore::default();
    let identity = wallet.identity();
    let mut batch = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap();
    // The record cannot be written.
    store.refuse_updates.store(true, Ordering::SeqCst);
    assert!(batch.reconcile().await.is_err());
    store.refuse_updates.store(false, Ordering::SeqCst);
    assert_eq!(
        batch.reconcile().await.unwrap(),
        PendingBatchState::Unresolved
    );
    // The proved nonce window cannot be read.
    let mut network = sdk.clone();
    network
        .mock()
        .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
        .await;
    assert!(batch.reconcile().await.is_err());
    assert_eq!(batch.record().state, PendingBatchState::Unresolved);
}

/// Memory standing in for a database that outlives the process: the same store is handed to
/// the wallet before and after a restart. An unreadable one fails every read of what it keeps.
#[derive(Default)]
struct DurableStore {
    held: InMemoryPendingBatchStore,
    unreadable: std::sync::atomic::AtomicBool,
    refuse_settlement: bool,
}

#[async_trait]
impl PendingBatchStore for DurableStore {
    fn is_durable(&self) -> bool {
        true
    }

    fn supports_pool_deposits(&self) -> bool {
        false
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(PlatformWalletError::InvalidParameter(
                "the store cannot be read".into(),
            ));
        }
        self.held.unresolved_batches().await
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        if self.refuse_settlement && batch.is_resolved() {
            return Err(PlatformWalletError::InvalidParameter(
                "settlement refused".into(),
            ));
        }
        self.held.store_pending_batch(batch).await
    }

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        self.held
            .set_refused_on_arrival(intent_id, refused_on_arrival)
            .await
    }

    async fn pending_batches(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(PlatformWalletError::InvalidParameter(
                "the store cannot be read".into(),
            ));
        }
        self.held.pending_batches(wallet_id, identity_id).await
    }

    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&dpp::state_transition::StateTransition],
    ) -> Result<(), PlatformWalletError> {
        self.held.store_signed_batch(batch, transitions).await
    }
}

#[tokio::test]
async fn should_not_report_an_earlier_batch_as_unsent_when_the_store_refuses_settlement() {
    let store = DurableStore {
        refuse_settlement: true,
        ..Default::default()
    };
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let kept = wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();
    let restarted = batch_sdk(1).await;
    let wallet = wallet_on(&restarted).await;
    let failure = wallet
        .identity()
        .resolve_pending_batch(kept, &store)
        .await
        .unwrap_err();
    assert_eq!(failure.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!failure.is_retryable());
}

fn assert_recovery_class(error: &PendingBatchRecoveryError) {
    assert_eq!(error.payment_class(), (PaymentDelivery::MaybeSent, false));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn should_keep_the_original_submission_class_through_all_recovery_failures() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let missing = wallet
        .resolve_pending_batch(OWNER, [0; 32])
        .await
        .unwrap_err();
    assert!(matches!(
        missing,
        PendingBatchRecoveryError::StoreUnavailable
    ));
    assert_recovery_class(&missing);

    let store = Arc::new(DurableStore::default());
    wallet.set_pending_batch_store(store.clone()).await.unwrap();
    let absent = wallet
        .resolve_pending_batch(OWNER, [0; 32])
        .await
        .unwrap_err();
    assert!(matches!(absent, PendingBatchRecoveryError::NotFound));
    assert_recovery_class(&absent);

    let kept = wallet
        .identity()
        .prepare_batch(
            &OWNER,
            two_mints(),
            &TestSigner,
            Default::default(),
            &*store,
        )
        .await
        .unwrap()
        .into_record();
    store.unreadable.store(true, Ordering::SeqCst);
    let lookup = wallet
        .resolve_pending_batch(OWNER, kept.intent_id)
        .await
        .unwrap_err();
    assert!(matches!(lookup, PendingBatchRecoveryError::Lookup(_)));
    assert_recovery_class(&lookup);

    store.unreadable.store(false, Ordering::SeqCst);
    let failure = wallet
        .resolve_pending_batch(OWNER, kept.intent_id)
        .await
        .unwrap_err();
    assert_recovery_class(&failure);
    let PendingBatchRecoveryError::Resolution { record, source } = failure else {
        panic!("expected a failed resolution");
    };
    assert!(matches!(
        source,
        PlatformWalletError::PendingBatchResolution(_)
    ));
    assert_eq!(*record, kept);
    assert_eq!(wallet.pending_batches(OWNER).await.unwrap(), vec![kept]);
}

#[tokio::test]
async fn should_hold_a_kept_batch_from_the_first_single_nonce_after_a_restart() {
    let durable = Arc::new(DurableStore::default());
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    wallet
        .set_pending_batch_store(durable.clone())
        .await
        .unwrap();
    let store = wallet.pending_batch_store().unwrap();
    let kept = wallet
        .identity()
        .prepare_batch(
            &OWNER,
            two_mints(),
            &TestSigner,
            Default::default(),
            &*store,
        )
        .await
        .unwrap()
        .into_record();
    assert_eq!(kept.held_nonces(), reserved(1, 2).as_slice());

    // A restart: a fresh SDK and wallet over the same durable store. The first thing signed
    // is a single transition, not a batch.
    let restarted = batch_sdk(0).await;
    let wallet = wallet_on(&restarted).await;
    wallet.set_pending_batch_store(durable).await.unwrap();
    assert_eq!(
        next_singleton_nonce(&restarted).await,
        3,
        "nonces 1 and 2 belong to the kept batch"
    );
}

#[tokio::test]
async fn should_sign_no_batch_without_a_durable_store() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    assert!(matches!(
        wallet.pending_batch_store(),
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    ));
    // Memory does not outlive the process, so it is no wallet's store.
    assert!(wallet
        .set_pending_batch_store(Arc::new(InMemoryPendingBatchStore::default()))
        .await
        .is_err());
    assert!(wallet.pending_batch_store().is_err());
    wallet
        .set_pending_batch_store(Arc::new(DurableStore::default()))
        .await
        .unwrap();
    assert!(wallet.pending_batch_store().unwrap().is_durable());
}

#[tokio::test]
async fn should_keep_no_new_batch_in_a_store_other_than_the_attached_one() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let attached = Arc::new(DurableStore::default());
    wallet
        .set_pending_batch_store(attached.clone())
        .await
        .unwrap();
    // A store the wallet never kept its batches in, so no replacement moved them away from it.
    let other = DurableStore::default();

    let error = wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &other)
        .await
        .err()
        .expect("only the attached store keeps the wallet's new batches");

    // Refused before anything is reserved or signed.
    assert!(matches!(
        error,
        WalletBatchError::Wallet(PlatformWalletError::InvalidParameter(_))
    ));
    assert!(other.unresolved_batches().await.unwrap().is_empty());
    assert_eq!(next_singleton_nonce(&sdk).await, 1, "nothing was reserved");
}

/// Without the `shielded` feature no manager configures a store, and with it none has yet: a
/// wallet whose manager is alive keeps no batch until a store is configured or attached.
#[tokio::test]
async fn should_keep_no_batch_for_a_wallet_whose_manager_configured_no_store() {
    let (_manager, wallet) = WalletScenario::on(batch_sdk(0).await)
        .managing(owner(vec![key(
            17,
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
        )]))
        .build()
        .await;
    assert!(matches!(
        wallet.pending_batch_store(),
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    ));
    assert!(matches!(
        wallet.pending_batches(OWNER).await,
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    ));
    assert!(matches!(
        wallet.resolve_pending_batch(OWNER, [0; 32]).await,
        Err(PendingBatchRecoveryError::StoreUnavailable)
    ));
}

#[tokio::test]
async fn should_hand_out_no_nonce_once_a_store_closed_unread() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    // The store cannot be read, and the caller's only handle on it goes with the refusal.
    let store = DurableStore::default();
    store.unreadable.store(true, Ordering::SeqCst);
    assert!(wallet
        .set_pending_batch_store(Arc::new(store))
        .await
        .is_err());
    // What it kept was never read: any nonce may belong to a batch it holds.
    assert!(sdk
        .get_identity_contract_nonce(OWNER, CONTRACT, true, None)
        .await
        .is_err());
}

#[tokio::test]
async fn should_keep_a_store_with_an_unresolved_batch_attached() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let first = Arc::new(DurableStore::default());
    wallet.set_pending_batch_store(first.clone()).await.unwrap();
    let kept = wallet
        .identity()
        .prepare_batch(
            &OWNER,
            two_mints(),
            &TestSigner,
            Default::default(),
            &*first,
        )
        .await
        .unwrap()
        .into_record();

    // A replacement would leave the batch in a store nothing reads after a restart.
    let second: Arc<dyn PendingBatchStore> = Arc::new(DurableStore::default());
    assert!(wallet
        .set_pending_batch_store(Arc::clone(&second))
        .await
        .is_err());
    let attached: Arc<dyn PendingBatchStore> = first.clone();
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &attached
    ));

    // Once the batch is resolved and leaves the store, the replacement is taken. The store it
    // replaced was read, so closing it stops no nonce.
    let mut resolved = kept;
    resolved.record_first_nonce_consumed();
    first.store_pending_batch(&resolved).await.unwrap();
    wallet
        .set_pending_batch_store(Arc::clone(&second))
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &second));
    let closed = Arc::downgrade(&first);
    drop((first, attached));
    assert!(
        closed.upgrade().is_none(),
        "nothing holds the replaced store open"
    );
    assert_eq!(
        next_singleton_nonce(&sdk).await,
        3,
        "the batch's nonces stay pinned"
    );
}

/// Signs as [`TestSigner`], and before its first signature attaches `replacement` to `wallet`:
/// a replacement made while a batch prepared with the store it replaces is signed.
struct ReplacingSigner<'w> {
    wallet: &'w PlatformWallet,
    replacement: Mutex<Option<Arc<dyn PendingBatchStore>>>,
}

impl std::fmt::Debug for ReplacingSigner<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplacingSigner").finish_non_exhaustive()
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for ReplacingSigner<'_> {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let replacement = self.replacement.lock().unwrap().take();
        if let Some(store) = replacement {
            self.wallet.set_pending_batch_store(store).await.unwrap();
        }
        TestSigner.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        TestSigner.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        TestSigner.can_sign_with(key)
    }
}

#[tokio::test]
async fn should_keep_no_new_batch_in_a_store_replaced_while_it_was_signed() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let first = Arc::new(DurableStore::default());
    wallet.set_pending_batch_store(first.clone()).await.unwrap();
    let store = wallet.pending_batch_store().unwrap();
    let second: Arc<dyn PendingBatchStore> = Arc::new(DurableStore::default());
    let signer = ReplacingSigner {
        wallet: &wallet,
        replacement: Mutex::new(Some(Arc::clone(&second))),
    };
    let error = wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &signer, Default::default(), &*store)
        .await
        .err()
        .expect("the replaced store keeps no new batch");
    assert!(matches!(error, WalletBatchError::NotStored { .. }));
    assert!(first.unresolved_batches().await.unwrap().is_empty());
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &second));

    // Prepared with that store again, a batch is refused before anything is signed.
    let error = wallet
        .identity()
        .prepare_batch(
            &OWNER,
            two_mints(),
            &TestSigner,
            Default::default(),
            &*store,
        )
        .await
        .err()
        .expect("the replaced store keeps no new batch");
    assert!(error.signed_intent().is_none());
    assert!(first.unresolved_batches().await.unwrap().is_empty());
}

#[tokio::test]
async fn should_keep_a_stored_batch_until_its_nonces_are_settled() {
    let store = InMemoryPendingBatchStore::default();
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let earlier = wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();

    // After a restart the batch is proved in block 50, refused and paid. The node's nonce
    // proof is still at block 49, before the inclusion, so nothing can be settled yet.
    let restarted = batch_sdk(0).await;
    Answers::new()
        .included(&earlier.attempts[0].raw(), 50, 10431)
        .load(&restarted);
    set_stored_nonce(&restarted, 1, 49).await;
    let wallet = wallet_on(&restarted).await;
    let identity = wallet.identity();
    let failure = identity
        .resolve_pending_batch(earlier.clone(), &store)
        .await
        .unwrap_err();
    assert_eq!(failure.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!failure.is_retryable());
    assert_eq!(
        store
            .pending_batches(earlier.wallet_id, OWNER)
            .await
            .unwrap(),
        vec![earlier.clone()],
        "the record is kept until its nonces are settled"
    );

    // A proof that reaches the inclusion settles the batch, which only then leaves the store.
    set_stored_nonce(&restarted, 1, 50).await;
    let settled = identity
        .resolve_pending_batch(earlier.clone(), &store)
        .await
        .unwrap();
    assert!(matches!(
        settled.state,
        PendingBatchState::Included { receipt, .. } if receipt.code == 10431
    ));
    assert!(store
        .pending_batches(earlier.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
}

/// A mint into the token's pool by the signer alone: a pool deposit.
fn deposit() -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::MintToPool(
        TokenMintToPoolTransitionV0 {
            base: base(),
            amount: 1000,
            actions: vec![action()],
            anchor: [9; 32],
            proof: vec![7; 4992],
            ..Default::default()
        }
        .into(),
    ))
}

#[tokio::test]
async fn should_refuse_a_pool_deposit_its_store_cannot_record() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let store = InMemoryPendingBatchStore::default();
    let bundles = Bundles::default();
    let error = wallet
        .identity()
        .prepare_batch(
            &OWNER,
            vec![deposit(), mint(OTHER)],
            &TestSigner,
            BatchSubmitOptions {
                bundle_signer: Some(&bundles),
                ..Default::default()
            },
            &store,
        )
        .await
        .err()
        .expect("a deposit the store cannot record is refused");
    assert!(matches!(
        error,
        WalletBatchError::Wallet(PlatformWalletError::InvalidParameter(_))
    ));
    assert!(error.signed_intent().is_none());
    assert!(bundles.0.lock().unwrap().is_empty(), "nothing was signed");
    assert_eq!(next_singleton_nonce(&sdk).await, 1, "no nonce was reserved");

    // The store refuses such a batch too, rather than keeping it without its deposit.
    let twin = batch_sdk(0).await;
    let intent = BatchBuilder::new(OWNER, BALANCE)
        .with_item(deposit())
        .with_item(mint(OTHER))
        .build(
            &twin,
            &key(17, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            &TestSigner,
            Some(&Bundles::default()),
        )
        .await
        .unwrap();
    let record = PendingBatch::of_intent(wallet.wallet_id(), OWNER, &intent).unwrap();
    assert!(store
        .store_signed_batch(&record, &[intent.attempts()[0].transition()])
        .await
        .is_err());
    assert!(store.unresolved_batches().await.unwrap().is_empty());
}

async fn expect_network_version(sdk: &mut Sdk, network_at: u32) {
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: network_at,
    });
    sdk.mock().set_response_protocol_version(network_at);
    sdk.mock()
        .expect_fetch::<ExtendedEpochInfo, _>(
            LimitQuery {
                query: EpochQuery::genesis(),
                limit: Some(1),
                start_info: None,
            },
            Some(epoch.clone()),
        )
        .await
        .expect("expects the epoch probe");
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            LimitQuery {
                query: EpochQuery::ascending_from(0),
                limit: Some(2),
                start_info: None,
            },
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .expect("expects the epoch refresh");
}

async fn stored_split_batch(store: &InMemoryPendingBatchStore) -> PendingBatch {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let relay = Forbidden(AtomicUsize::new(0));
    wallet
        .identity()
        .prepare_batch(&OWNER, two_mints(), &TestSigner, split(&relay), store)
        .await
        .unwrap()
        .into_record()
}

#[tokio::test]
async fn should_resend_the_stored_split_pair_after_restart_without_a_signer() {
    let store = InMemoryPendingBatchStore::default();
    let mut saved = stored_split_batch(&store).await;
    // Simulate a store that predates construction version tracking.
    saved.protocol_version = None;
    store.store_pending_batch(&saved).await.unwrap();
    let intent_id = saved.intent_id;
    let raw = saved.attempts[0].raw();
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    let network_at = batch_version().protocol_version;
    expect_network_version(&mut sdk, network_at).await;
    sdk.mock()
        .expect_fetch((OWNER, CONTRACT), Some(IdentityContractNonceFetcher(0)))
        .await
        .unwrap();
    sdk.mock().set_response_height(42);
    let wallet = wallet_on(&sdk).await;
    let request = BroadcastStateTransitionRequest {
        state_transition: raw.transaction,
        witness: raw.witness.unwrap(),
    };
    let answers = Answers::new();
    answers.save(&request, &Ok(response(BroadcastStateTransitionResponse {})));
    answers.load(&sdk);
    let mut record = wallet
        .identity()
        .retry_pending_batch(&OWNER, intent_id, &store)
        .await
        .unwrap();
    assert_eq!(sdk.protocol_version_number(), network_at);
    assert_eq!(sdk.clone().mock().request_count(&request).await, 1);
    assert_eq!(next_singleton_nonce(&sdk).await, 3);

    record.attempts[0].witness.as_mut().unwrap()[0] ^= 1;
    store.store_pending_batch(&record).await.unwrap();
    assert!(wallet
        .identity()
        .retry_pending_batch(&OWNER, intent_id, &store)
        .await
        .is_err());
    record.attempts[0].witness.as_mut().unwrap()[0] ^= 1;
    record.attempts[0].id[0] ^= 1;
    store.store_pending_batch(&record).await.unwrap();
    assert!(wallet
        .identity()
        .retry_pending_batch(&OWNER, intent_id, &store)
        .await
        .is_err());
    assert_eq!(sdk.clone().mock().request_count(&request).await, 1);
}

#[tokio::test]
async fn should_resolve_a_committed_hint_on_batch_retry_only_from_a_proved_block() {
    let store = InMemoryPendingBatchStore::default();
    let record = {
        let sdk = batch_sdk(0).await;
        let wallet = wallet_on(&sdk).await;
        let relay = Forbidden(AtomicUsize::new(0));
        wallet
            .identity()
            .prepare_batch(&OWNER, two_mints(), &TestSigner, split(&relay), &store)
            .await
            .unwrap()
            .into_record()
    };
    let attempt = &record.attempts[0];
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let request = BroadcastStateTransitionRequest {
        state_transition: attempt.transaction.clone(),
        witness: attempt.witness.clone().unwrap(),
    };
    let mut status = Status::already_exists("committed");
    status
        .metadata_mut()
        .insert("code", "-32006".parse().unwrap());
    status
        .metadata_mut()
        .insert("dash-committed-height", "9999".parse().unwrap());
    let answers = Answers::new();
    answers.save(
        &request,
        &Err(ExecutionError {
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            address: None,
            retries: 0,
            possibly_accepted: true,
        }),
    );
    answers.included(&attempt.raw(), 41, 0).load(&sdk);
    let resolved = wallet
        .identity()
        .retry_pending_batch(&OWNER, record.intent_id, &store)
        .await
        .unwrap();
    assert!(
        matches!(resolved.state, PendingBatchState::Included { attempt_id, receipt }
        if attempt_id == attempt.id && receipt.block_height == 41 && receipt.code == 0),
        "{:?}",
        resolved.state
    );
    assert_eq!(sdk.clone().mock().request_count(&request).await, 1);
    assert!(store
        .pending_batches(record.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_reconcile_mismatched_attempt_by_nonce_without_ever_resending() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let store = InMemoryPendingBatchStore::default();
    let mut record = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();
    let request = BroadcastStateTransitionRequest {
        state_transition: record.attempts[0].transaction.clone(),
        witness: vec![],
    };
    record.attempts[0].id[0] ^= 1;
    store.store_pending_batch(&record).await.unwrap();
    identity
        .retry_pending_batch(&OWNER, record.intent_id, &store)
        .await
        .unwrap_err();
    assert_eq!(sdk.clone().mock().request_count(&request).await, 0);
    let error = identity
        .resolve_pending_batch(record.clone(), &store)
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    set_stored_nonce(&sdk, 1, 43).await;
    let settled = identity
        .resolve_pending_batch(record, &store)
        .await
        .unwrap();
    assert_eq!(settled.state, PendingBatchState::FirstNonceConsumed);
    assert!(store
        .pending_batches(settled.wallet_id, OWNER)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn should_classify_missing_and_corrupt_retry_records_as_maybe_sent() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let store = InMemoryPendingBatchStore::default();
    let mut record = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();
    record.attempts[0].transaction.clear();
    store.store_pending_batch(&record).await.unwrap();
    for id in [[7; 32], record.intent_id] {
        let error = identity
            .retry_pending_batch(&OWNER, id, &store)
            .await
            .unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{error}"
        );
        assert!(!error.is_retryable());
        assert!(matches!(
            error,
            PlatformWalletError::PendingBatchResolution(_)
        ));
    }
}

#[tokio::test]
async fn should_block_batch_retry_during_teardown_and_refuse_the_old_generation() {
    let sdk = batch_sdk(0).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let store = InMemoryPendingBatchStore::default();
    let record = identity
        .prepare_batch(&OWNER, two_mints(), &TestSigner, Default::default(), &store)
        .await
        .unwrap()
        .into_record();
    let attempt = record.attempts[0].raw();
    Answers::new().accept(&attempt).load(&sdk);
    let guard = identity.core.generation().teardown_guard().await;
    let mut retry = Box::pin(identity.retry_pending_batch(&OWNER, record.intent_id, &store));
    assert!(futures::poll!(&mut retry).is_pending());
    identity
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&identity.core.wallet_id)
        .generation = Arc::new(WalletGeneration::new());
    drop(guard);
    let error = retry.await.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(
        matches!(error, PlatformWalletError::PendingBatchResolution(inner) if matches!(*inner, PlatformWalletError::WalletRemovedBeforeSend(_)))
    );
    assert_eq!(
        sdk.clone()
            .mock()
            .request_count(&BroadcastStateTransitionRequest {
                state_transition: attempt.transaction,
                witness: vec![]
            })
            .await,
        0
    );
}

#[tokio::test]
async fn should_replay_with_the_validated_codec_when_sdk_advances_during_admission() {
    let store = InMemoryPendingBatchStore::default();
    let mut record = stored_split_batch(&store).await;
    record.protocol_version = None;
    store.store_pending_batch(&record).await.unwrap();
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(batch_version())
        .build()
        .unwrap();
    let upgraded = batch_version().protocol_version + 1;
    expect_network_version(&mut sdk, upgraded).await;
    let wallet = wallet_on(&sdk).await;
    let identity = wallet.identity();
    let raw = record.attempts[0].raw();
    let request = BroadcastStateTransitionRequest {
        state_transition: raw.transaction.clone(),
        witness: raw.witness.clone().unwrap(),
    };
    let answers = Answers::new();
    answers.save(&request, &Ok(response(BroadcastStateTransitionResponse {})));
    answers.load(&sdk);

    // The generation guard stops dispatch just after the retained bytes are validated.
    let guard = identity.core.generation().teardown_guard().await;
    let mut retry = Box::pin(identity.retry_pending_batch(&OWNER, record.intent_id, &store));
    assert!(futures::poll!(&mut retry).is_pending());
    assert_eq!(sdk.refresh_protocol_version().await.unwrap(), upgraded);
    assert!(raw.decode(None, sdk.version()).is_err());
    drop(guard);
    retry.await.unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 1);
}

#[tokio::test]
async fn should_replay_a_persisted_batch_under_its_signing_version() {
    let store = InMemoryPendingBatchStore::default();
    let mut record = stored_split_batch(&store).await;
    let upgraded = PlatformVersion::get(batch_version().protocol_version + 1).unwrap();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(upgraded)
        .build()
        .unwrap();
    let wallet = wallet_on(&sdk).await;
    let raw = record.attempts[0].raw();
    assert!(raw.decode(None, upgraded).is_err());
    let request = BroadcastStateTransitionRequest {
        state_transition: raw.transaction,
        witness: raw.witness.unwrap(),
    };
    let answers = Answers::new();
    answers.save(&request, &Ok(response(BroadcastStateTransitionResponse {})));
    answers.load(&sdk);
    let restored = wallet
        .identity()
        .retry_pending_batch(&OWNER, record.intent_id, &store)
        .await
        .unwrap();
    assert_eq!(
        restored.protocol_version,
        Some(batch_version().protocol_version)
    );
    assert_eq!(restored, record);

    record.protocol_version = Some(u32::MAX);
    store.store_pending_batch(&record).await.unwrap();
    let error = wallet
        .identity()
        .retry_pending_batch(&OWNER, record.intent_id, &store)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::PendingBatchResolution(inner)
        if matches!(*inner, PlatformWalletError::InvalidParameter(_)))
    );
    assert_eq!(sdk.mock().request_count(&request).await, 1);
}

/// A batch carrying a fee share item takes a CRITICAL key whose bounds cover the contract's
/// fee shares, whatever stands beside the item.
#[test]
fn should_require_a_critical_key_covering_the_fee_shares_of_a_share_item() {
    let medium = contract_requiring(SecurityLevel::MEDIUM);
    let note = medium.document_type_for_name("note").unwrap();
    let share = || {
        BatchItem::Share(
            dash_sdk::platform::transition::fee_shares::ShareTransition::new_transfer(
                OTHER,
                0,
                Identifier::from([0x33; 32]),
                5,
            ),
        )
    };

    let alone = [share(), share()];
    let requirement = BatchKeyRequirement::of(&alone);
    assert_eq!(requirement.levels, vec![SecurityLevel::CRITICAL]);
    assert_eq!(
        requirement.scopes,
        vec![SigningScope::FeeShares { contract_id: OTHER }; 2]
    );

    let beside_a_document = [document_item(note), share()];
    let requirement = BatchKeyRequirement::of(&beside_a_document);
    assert_eq!(requirement.levels, vec![SecurityLevel::CRITICAL]);
    assert_eq!(
        requirement.scopes[1],
        SigningScope::FeeShares { contract_id: OTHER }
    );
}
