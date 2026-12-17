use super::*;
use crate::internal_cache::IdentityContractPair;
use crate::platform::transition::broadcast::BroadcastStateTransition;
use crate::platform::transition::broadcast_request::{
    BroadcastRequestForStateTransition, TransitionSubmission,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Fetch;
use crate::{Error, Sdk, SdkBuilder};
use async_trait::async_trait;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::Version;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::{
        Error as WaitError, Result as WaitResult, TransactionReceipt,
    },
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, ResponseMetadata,
    WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::{Code, Status};
use dpp::address_funds::AddressWitness;
use dpp::consensus::basic::document::BatchDocumentEraseError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::document::DocumentV0;
use dpp::group::GroupStateTransitionInfo;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{signer::Signer, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransitionV0;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::batch_transition::TokenUnshieldTransition;
use dpp::state_transition::batch_transition::{BatchTransition, TokenClaimToPoolTransition};
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dpp::state_transition::GetDataContractSecurityLevelRequirementFn;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::CHAIN_ID;
use drive_proof_verifier::block_proof::fixtures::{owner_answer, TestQuorum};
use drive_proof_verifier::types::{
    IdentityContractNonceFetcher, ShieldedNullifierStatus, ShieldedNullifierStatuses,
    TokenShieldedNullifiersQuery,
};
use platform_version::version::mocks::v11_test::TEST_PLATFORM_V11;
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{DapiClientError, ExecutionResponse, RequestSettings};
use secp256k1::{PublicKey, SecretKey};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Debug)]
struct BatchSigner([u8; 32]);

#[async_trait]
impl Signer<IdentityPublicKey> for BatchSigner {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(dpp::dashcore::signer::sign(data, &self.0)?.to_vec().into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("unexpected address witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

fn signer() -> (IdentityPublicKey, BatchSigner) {
    let secret = [43; 32];
    let key = IdentityPublicKeyV0 {
        id: 17,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
            .serialize()
            .to_vec()
            .into(),
        disabled_at: None,
    }
    .into();
    (key, BatchSigner(secret))
}

#[tokio::test]
async fn should_check_legacy_claim_version_before_signing() {
    let (key, signer) = signer();
    let item = TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(Default::default()));
    for (version, active) in [
        (PlatformVersion::get(15).unwrap(), false),
        (PlatformVersion::latest(), true),
    ] {
        let result = BatchTransition::new_from_transitions(
            vec![item.clone().into()],
            Identifier::default(),
            0,
            &signer,
            &key,
            None::<GetDataContractSecurityLevelRequirementFn>,
            version,
        )
        .await;
        if active {
            result.unwrap();
        } else {
            assert!(
                matches!(result, Err(ProtocolError::StateTransitionError(_))),
                "{result:?}"
            );
        }
    }
}

const OWNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OTHER: Identifier = Identifier::new([4; 32]);

async fn reserve_singleton(sdk: &Sdk) -> u64 {
    sdk.nonce_cache
        .reserve_identity_contract_nonce(sdk, OWNER, CONTRACT, &PutSettings::default())
        .await
        .unwrap()
        .nonce
}

fn pair(contract_id: Identifier) -> IdentityContractPair {
    IdentityContractPair {
        identity_id: OWNER,
        contract_id,
    }
}

fn version() -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    version.system_limits.max_transitions_in_documents_batch = 6;
    version
        .dpp
        .state_transition_serialization_versions
        .split_form = TEST_PLATFORM_V11
        .dpp
        .state_transition_serialization_versions
        .split_form;
    version.dpp.methods.archive_fee = TEST_PLATFORM_V11.dpp.methods.archive_fee;
    version.fee_version = TEST_PLATFORM_V11.fee_version;
    version
}

async fn sdk(stored: u64) -> Sdk {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    for contract in [CONTRACT, OTHER] {
        sdk.mock()
            .expect_fetch(
                (OWNER, contract),
                Some(IdentityContractNonceFetcher(stored)),
            )
            .await
            .unwrap();
    }
    sdk.mock().set_response_height(42);
    sdk
}

fn base(nonce: u64) -> TokenBaseTransition {
    TokenBaseTransitionV0 {
        identity_contract_nonce: nonce,
        token_contract_position: 0,
        data_contract_id: CONTRACT,
        token_id: calculate_token_id(CONTRACT.as_bytes(), 0).into(),
        using_group_info: None,
    }
    .into()
}

fn mint(nonce: u64, recipient: Option<Identifier>) -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::Mint(
        TokenMintTransitionV0 {
            base: base(nonce),
            issued_to_identity_id: recipient,
            amount: 100,
            public_note: None,
        }
        .into(),
    ))
}

fn two(balance: u64) -> BatchBuilder<'static> {
    BatchBuilder::new(OWNER, balance)
        .with_item(mint(0, Some(OWNER)))
        .with_item(mint(0, Some(OTHER)))
}

fn pool(n: u8) -> BatchItem<'static> {
    BatchItem::Token(TokenTransition::Unshield(
        TokenUnshieldTransitionV0 {
            base: base(0),
            amount: 1000,
            recipient_id: OTHER,
            actions: vec![SerializedAction {
                nullifier: [n; 32],
                rk: [17; 32],
                cmx: [34; 32],
                encrypted_note: vec![51; 216],
                cv_net: [68; 32],
                spend_auth_sig: [0; 64],
            }],
            anchor: [9; 32],
            ..Default::default()
        }
        .into(),
    ))
}

#[tokio::test]
async fn should_reserve_ranges_under_contention_and_keep_singletons_clear() {
    let sdk = sdk(5).await;
    let cache = &sdk.nonce_cache;
    let (a, b, c) = tokio::join!(
        cache.reserve_range(&sdk, pair(CONTRACT), 3),
        cache.reserve_range(&sdk, pair(OTHER), 2),
        cache.reserve_range(&sdk, pair(CONTRACT), 3),
    );
    let (a, b, c) = (a.unwrap(), b.unwrap(), c.unwrap());
    let mut ranges = [a.nonces.clone(), c.nonces.clone()];
    ranges.sort_by_key(|r| *r.start());
    assert_eq!(ranges, [6..=8, 9..=11]);
    assert_eq!(b.nonces, 6..=7);
    sdk.refresh_identity_nonce(&OWNER).await;
    assert_eq!(reserve_singleton(&sdk).await, 12);
    assert!(cache.reserve_range(&sdk, pair(CONTRACT), 0).await.is_err());
    assert!(cache.reserve_range(&sdk, pair(CONTRACT), 20).await.is_err());
}

#[tokio::test]
async fn should_release_only_proved_usable_holes_after_the_first_nonce() {
    let mut sdk = sdk(0).await;
    let mut a = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 4)
        .await
        .unwrap();
    a.expose();
    let mut b = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 2)
        .await
        .unwrap();
    b.expose();
    // Tip 26. The bitmap marks 2, 3 and 5 missing. 2 expired, 4 was spent,
    // and a concurrent intent still owns 5.
    let stored = 26 | (1 << 63) | (1 << 62) | (1 << 60);
    assert!(
        sdk.mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
            .await
    );
    sdk.mock()
        .expect_fetch(
            (OWNER, CONTRACT),
            Some(IdentityContractNonceFetcher(stored)),
        )
        .await
        .unwrap();
    assert!(a.reconcile_paid_refusal(&sdk, 43, true).await.is_err());
    a.reconcile_paid_refusal(&sdk, 42, true).await.unwrap();
    let next = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(next.nonces, 3..=3);
    a.reconcile_paid_refusal(&sdk, 42, true).await.unwrap();
    let fresh = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(fresh.nonces, 27..=27);
}

#[tokio::test]
async fn should_refuse_wire_errors_before_proving_or_signing() {
    let version = version();
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let mut contract =
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest()).unwrap();
    contract.set_id(CONTRACT);
    let ty = contract.document_type_for_name("profile").unwrap();
    let doc = |action| BatchItem::Document {
        action,
        document: Box::new(
            DocumentV0 {
                owner_id: OWNER,
                id: OTHER,
                revision: Some(2),
                ..Default::default()
            }
            .into(),
        ),
        document_type: ty,
        payment: None,
        options: Default::default(),
    };
    let builder = || BatchBuilder::new(OWNER, u64::MAX);
    for (builder, code) in [
        (builder().with_item(pool(1)).with_item(pool(2)), 10430),
        (
            builder()
                .with_item(mint(0, None))
                .with_item(mint(0, Some(OTHER))),
            10432,
        ),
        (
            builder()
                .with_item(mint(2, Some(OWNER)))
                .with_item(mint(1, Some(OTHER))),
            10429,
        ),
        (
            builder()
                .with_item(doc(DocumentAction::Erase))
                .with_item(mint(0, Some(OTHER))),
            10431,
        ),
    ] {
        let error = builder
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .err()
            .unwrap();
        assert!(
            matches!(&error, BatchError::Refused(e) if e.error.code() == code),
            "{error:?}"
        );
    }
    let intent = builder()
        .with_item(doc(DocumentAction::Delete))
        .with_item(mint(0, Some(OTHER)))
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let StateTransition::Batch(BatchTransition::V1(batch)) = attempt.transition() else {
        panic!()
    };
    assert_eq!(
        batch.transitions[0]
            .borrow_as_ref()
            .identity_contract_nonce(),
        1
    );
    assert_eq!(
        batch.transitions[1]
            .borrow_as_ref()
            .identity_contract_nonce(),
        2
    );
    assert_eq!(
        BatchItemKind::from(batch.transitions[0].borrow_as_ref()),
        BatchItemKind::DocumentDelete
    );
    assert_eq!(
        BatchItemKind::from(batch.transitions[1].borrow_as_ref()),
        BatchItemKind::TokenMint
    );
}

#[tokio::test]
async fn should_price_the_chosen_form_and_reject_strict_wait_before_dispatch() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut minimum = vec![];
    for limit in [0, u64::MAX] {
        let error = two(1)
            .with_verified_max_witness_bytes(limit)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .err()
            .unwrap();
        let BatchError::InsufficientBalance { required, found: 1 } = error else {
            panic!("{error:?}")
        };
        minimum.push(required);
    }
    assert_eq!(
        minimum[1] - minimum[0],
        66 * version.fee_version.archive.witness_credit_per_byte
    );
    let intent = two(minimum[0])
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let st = intent.attempts()[0].transition();
    let request = st.broadcast_request_for_state_transition().unwrap();
    assert!(matches!(
        st.broadcast_and_wait::<StateTransitionProofResult>(&sdk, None)
            .await,
        Err(Error::ExecutionNotProved(_))
    ));
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&request), 0);
}

fn response<T>(inner: T) -> ExecutionResponse<T> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1:9000".parse().unwrap(),
    }
}

struct Forbidden(AtomicUsize);

#[async_trait]
impl SplitBatchTransport for Forbidden {
    async fn broadcast_pair(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
    ) -> Result<(), Error> {
        assert_eq!(raw.form(), StateTransitionForm::Split);
        assert!(raw.witness.is_some());
        assert_eq!(settings.request_settings.retries, Some(0));
        self.0.fetch_add(1, Ordering::SeqCst);
        let mut status = Status::new(Code::InvalidArgument, "WitnessesForbidden");
        status
            .metadata_mut()
            .insert("code", "-32008".parse().unwrap());
        Err(DapiClientError::Transport(TransportError::Grpc(status)).into())
    }
}

#[tokio::test]
async fn should_submit_once_in_the_legacy_form_after_witnesses_forbidden() {
    let original = sdk(0).await;
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let legacy = two(u64::MAX)
        .build_at(&original, &key, &signer, None, &version)
        .await
        .unwrap();
    let expected = legacy.attempts()[0]
        .transition()
        .broadcast_request_for_state_transition()
        .unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            &expected,
            &Ok(response(BroadcastStateTransitionResponse {})),
        )
        .unwrap();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let split = intent.attempts()[0].raw().clone();
    let relay = Forbidden(AtomicUsize::new(0));
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert!(intent.submit(&signer, None, Some(&relay)).await.is_err());
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&expected), 1);
    assert_eq!(intent.attempts().len(), 2);
    assert_eq!(intent.attempts()[0].raw(), &split);
    assert_ne!(intent.attempts()[0].id(), intent.attempts()[1].id());
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
    assert!(intent.resolution().is_none());
    assert_eq!(reserve_singleton(&sdk).await, 3);
    let attempt = &intent.attempts()[0];
    answer(&sdk, attempt, refusal(attempt, true)).await;
    intent.wait_for_attempt(0).await.unwrap();
    assert_eq!(intent.resolution().unwrap().0, split.id());
    intent.reconcile_nonces().await.unwrap();
    let hole = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(hole.nonces, 2..=2);
}

fn receipt(raw: &RawStateTransition, code: u32) -> TransactionReceipt {
    let mut block = owner_answer(42, &[(raw.transaction.clone(), code, vec![], 123)], &[0]);
    let tx = block.transactions.pop().unwrap();
    TransactionReceipt {
        code,
        result_data: tx.result_data,
        gas_used: tx.gas_used,
        block_proof: block.proof,
        transaction_proof: tx.proof,
    }
}

async fn answer(sdk: &Sdk, attempt: &BatchAttempt, wait: WaitForStateTransitionResultResponseV1) {
    let submission = TransitionSubmission::from_request(
        attempt.transition(),
        BroadcastStateTransitionRequest {
            state_transition: attempt.raw().transaction.clone(),
        },
    );
    let wire: WaitForStateTransitionResultResponse = wait.into();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&submission.wait_request_v1(), &Ok(response(wire)))
        .unwrap();
}

fn refusal(attempt: &BatchAttempt, paid: bool) -> WaitForStateTransitionResultResponseV1 {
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
        transaction_receipt: paid.then(|| receipt(attempt.raw(), code)),
        ..Default::default()
    }
}

#[tokio::test]
async fn should_resolve_only_proved_paid_refusals_and_keep_the_first_nonce() {
    for paid in [false, true] {
        let sdk = sdk(0).await;
        let version = version();
        let (key, signer) = signer();
        let mut intent = two(u64::MAX)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        let attempt = &intent.attempts()[0];
        answer(&sdk, attempt, refusal(attempt, paid)).await;
        let error = intent.wait().await.unwrap_err();
        let BatchError::Refused(refusal) = error else {
            panic!("{error:?}")
        };
        assert_eq!(refusal.item_index, Some(1));
        assert_eq!(refusal.proved_included_paid(), paid);
        assert_eq!(
            refusal.receipt,
            paid.then_some(VerifiedTransactionReceipt {
                block_height: 42,
                code: 10431,
                gas_used: 123
            })
        );
        assert_eq!(intent.resolution().is_some(), paid);
        intent.reconcile_nonces().await.unwrap();
        let next = sdk
            .nonce_cache
            .reserve_range(&sdk, pair(CONTRACT), 1)
            .await
            .unwrap();
        assert_eq!(*next.nonces.start(), if paid { 2 } else { 3 });
    }
}

#[tokio::test]
async fn should_reject_an_unbound_receipt_without_resolving() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_settings(PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        })
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let mut wait = refusal(attempt, true);
    wait.transaction_receipt.as_mut().unwrap().gas_used += 1;
    answer(&sdk, attempt, wait).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Sdk(_))));
    assert!(intent.resolution().is_none());
    intent.reconcile_nonces().await.unwrap();
    assert_eq!(reserve_singleton(&sdk).await, 3);
}

#[tokio::test]
async fn should_keep_a_split_confirmation_on_its_original_form() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let BatchItem::Token(mut token) = mint(0, Some(OTHER)) else {
        unreachable!()
    };
    token
        .base_mut()
        .set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: OTHER,
            action_is_proposer: false,
        }));
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Token(token))
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Forbidden(AtomicUsize::new(0));
    assert!(intent.submit(&signer, None, Some(&relay)).await.is_err());
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(intent.attempts().len(), 1);
    assert!(intent.resolution().is_none());
}

#[derive(Default)]
struct Wallet(Mutex<Vec<bool>>);
impl BatchBundleSigner for Wallet {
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
        panic!("unexpected group confirmation")
    }
}

#[tokio::test]
async fn should_resign_the_shielded_bundle_on_fallback() {
    let original = sdk(0).await;
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let wallet = Wallet::default();
    let builder = || {
        let BatchItem::Token(TokenTransition::Unshield(TokenUnshieldTransition::V0(unshield))) =
            pool(1)
        else {
            unreachable!()
        };
        let mut group_base = base(0);
        group_base.set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: Identifier::default(),
            action_is_proposer: true,
        }));
        let mint_to_pool = TokenMintToPoolTransitionV0 {
            base: group_base,
            amount: 1000,
            actions: unshield.actions,
            anchor: unshield.anchor,
            ..Default::default()
        };
        BatchBuilder::new(OWNER, u64::MAX)
            .with_item(BatchItem::Token(TokenTransition::MintToPool(
                mint_to_pool.into(),
            )))
            .with_item(mint(0, Some(OTHER)))
    };
    let legacy = builder()
        .build_at(&original, &key, &signer, Some(&Wallet::default()), &version)
        .await
        .unwrap();
    let expected = legacy.attempts()[0]
        .transition()
        .broadcast_request_for_state_transition()
        .unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            &expected,
            &Ok(response(BroadcastStateTransitionResponse {})),
        )
        .unwrap();
    let mut intent = builder()
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, Some(&wallet), &version)
        .await
        .unwrap();
    intent
        .submit(
            &signer,
            Some(&wallet),
            Some(&Forbidden(AtomicUsize::new(0))),
        )
        .await
        .unwrap();
    let action_id = |attempt: &BatchAttempt| {
        let StateTransition::Batch(BatchTransition::V1(batch)) = attempt.transition() else {
            panic!()
        };
        let BatchedTransition::Token(token) = &batch.transitions[0] else {
            panic!()
        };
        token.base().using_group_info().unwrap().action_id
    };
    assert_ne!(
        action_id(&intent.attempts()[0]),
        action_id(&intent.attempts()[1])
    );
    assert_eq!(*wallet.0.lock().unwrap(), [true, false]);
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
}

fn snapshot() -> VerifiedBatchFinalState {
    let token_id = calculate_token_id(CONTRACT.as_bytes(), 0).into();
    let items = [OWNER, OTHER]
        .into_iter()
        .enumerate()
        .map(|(index, identity_id)| BatchItemResult {
            item_index: index as u16,
            kind: BatchItemKind::TokenMint,
            cells: vec![StateCell {
                key: StateKey::TokenBalance {
                    token_id,
                    identity_id,
                },
                state: CellState::Value(StateValue::TokenAmount(100)),
            }],
        })
        .collect();
    VerifiedBatchFinalState {
        items,
        batch_cells: vec![],
    }
}

#[tokio::test]
async fn should_keep_the_verified_snapshot_separate_from_inclusion() {
    for included in [true, false] {
        let sdk = sdk(0).await;
        let version = version();
        let (key, signer) = signer();
        let mut intent = two(u64::MAX)
            .with_verified_max_witness_bytes(1024)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        let attempt = &intent.attempts()[0];
        let metadata = ResponseMetadata {
            height: 42,
            chain_id: CHAIN_ID.into(),
            protocol_version: version.protocol_version,
            ..Default::default()
        };
        let wire = WaitForStateTransitionResultResponseV1 {
            metadata: Some(metadata.clone()),
            result: Some(WaitResult::Proof(Default::default())),
            transaction_receipt: included.then(|| receipt(attempt.raw(), 0)),
            ..Default::default()
        };
        answer(&sdk, attempt, wire).await;
        let submission = TransitionSubmission::from_request(
            attempt.transition(),
            BroadcastStateTransitionRequest {
                state_transition: attempt.raw().transaction.clone(),
            },
        );
        assert_eq!(submission.id(), attempt.id());
        // Stub only the merged snapshot verifier. The mock DAPI, split TxID,
        // signed receipt and resolution all go through the normal wait path.
        let wait = submission
            .wait_with_verifier(&sdk, None, true, |request, response| async move {
                assert_eq!(
                    request,
                    attempt
                        .transition()
                        .broadcast_request_for_state_transition()
                        .unwrap()
                );
                let Some(Version::V1(result)) = response.version else {
                    panic!()
                };
                assert!(matches!(result.result, Some(WaitResult::Proof(_))));
                assert!(result.transaction_receipt.is_none());
                Ok((
                    StateTransitionProofOutcome::affected_state(
                        StateTransitionProofResult::VerifiedBatchFinalState(snapshot()),
                    )
                    .with_owner_balance(Some(456)),
                    result.metadata.unwrap(),
                ))
            })
            .await
            .unwrap();
        assert_eq!(
            sdk.mock_dapi()
                .lock()
                .await
                .request_count(&submission.wait_request_v1()),
            1
        );
        intent.record_wait(0, &wait);
        let result = wait.into_batch_result().unwrap();
        assert_eq!(result.items, snapshot().items);
        assert_eq!(result.metadata, metadata);
        assert_eq!(result.owner_balance, Some(456));
        assert_eq!(result.guarantee, ProofGuarantee::AffectedState);
        assert_eq!(
            result.receipt,
            included.then_some(VerifiedTransactionReceipt {
                block_height: 42,
                code: 0,
                gas_used: 123
            })
        );
        assert_eq!(intent.resolution().is_some(), included);
        intent.reconcile_nonces().await.unwrap();
        assert_eq!(reserve_singleton(&sdk).await, 3);
    }
}

#[tokio::test]
async fn should_preserve_inclusion_even_when_the_node_hint_cannot_be_decoded() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let mut wire = refusal(attempt, true);
    let Some(WaitResult::Error(error)) = &mut wire.result else {
        panic!()
    };
    error.data = vec![0xff];
    error.item_index = None;
    answer(&sdk, attempt, wire).await;
    assert!(matches!(
        intent.wait().await,
        Err(BatchError::MissingDetail {
            code: 10431,
            item_index: None,
            receipt: Some(_)
        })
    ));
    assert_eq!(intent.resolution().unwrap().1.code, 10431);
}

#[tokio::test]
async fn should_keep_all_nonces_when_the_note_is_spent_but_inclusion_is_unknown() {
    let mut sdk = sdk(0).await;
    let query = TokenShieldedNullifiersQuery {
        token_id: calculate_token_id(CONTRACT.as_bytes(), 0).into(),
        nullifiers: vec![[1; 32]],
    };
    let spent = ShieldedNullifierStatuses(vec![ShieldedNullifierStatus {
        nullifier: [1; 32],
        is_spent: true,
    }]);
    sdk.mock()
        .expect_fetch(query.clone(), Some(spent))
        .await
        .unwrap();
    let version = version();
    let (key, signer) = signer();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(pool(1))
        .with_item(mint(0, Some(OTHER)))
        .build_at(&sdk, &key, &signer, Some(&Wallet::default()), &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    answer(&sdk, attempt, refusal(attempt, false)).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(_))));
    let status = ShieldedNullifierStatuses::fetch(&sdk, query)
        .await
        .unwrap()
        .unwrap();
    assert!(status.0[0].is_spent);
    intent.reconcile_nonces().await.unwrap();
    assert!(intent.resolution().is_none());
    let next = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(next.nonces, 3..=3);
}

#[tokio::test]
async fn should_check_empty_input_and_the_active_count_limit_before_nonce_reads() {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let (key, signer) = signer();
    assert!(matches!(
        BatchBuilder::new(OWNER, 0)
            .build(&sdk, &key, &signer, None)
            .await,
        Err(BatchError::Sdk(e)) if matches!(*e, Error::InvalidRequest(_))
    ));
    let mut version = version();
    version.system_limits.max_transitions_in_documents_batch = 1;
    assert!(matches!(
        two(u64::MAX)
            .build_at(&sdk, &key, &signer, None, &version)
            .await,
        Err(BatchError::Refused(_))
    ));
}

#[tokio::test]
async fn should_require_a_valid_snapshot_even_with_a_signed_success_receipt() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_settings(PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        })
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let wire = WaitForStateTransitionResultResponseV1 {
        metadata: Some(ResponseMetadata {
            height: 42,
            chain_id: CHAIN_ID.into(),
            protocol_version: version.protocol_version,
            ..Default::default()
        }),
        result: Some(WaitResult::Proof(Default::default())),
        transaction_receipt: Some(receipt(attempt.raw(), 0)),
        ..Default::default()
    };
    answer(&sdk, attempt, wire).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Sdk(_))));
    assert!(intent.resolution().is_none());
    assert_eq!(reserve_singleton(&sdk).await, 3);
}

#[tokio::test]
async fn should_price_a_bundle_before_proving_and_return_the_unsigned_range() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut minimum = Vec::new();
    for limit in [0, u64::MAX] {
        let result = BatchBuilder::new(OWNER, 0)
            .with_item(pool(1))
            .with_item(mint(0, Some(OTHER)))
            .with_verified_max_witness_bytes(limit)
            .build_at(&sdk, &key, &signer, None, &version)
            .await;
        let Err(BatchError::InsufficientBalance { required, found: 0 }) = result else {
            panic!("the fee check must run before requesting a bundle signer");
        };
        minimum.push(required);
    }
    assert_eq!(
        minimum[1] - minimum[0],
        5191 * version.fee_version.archive.witness_credit_per_byte
    );
    assert_eq!(reserve_singleton(&sdk).await, 1);
}
