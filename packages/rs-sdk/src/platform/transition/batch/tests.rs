use super::*;
use super::resolve::token_transition;
use crate::internal_cache::IdentityContractPair;
use crate::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchStatus, EmergencySwitchStatuses, EmergencySwitchStatusesQuery,
};
use crate::error::test_statuses::failed_check_tx;
use crate::platform::transition::broadcast::retry_tests::{retrying_broadcast, Attempt};
use crate::platform::transition::broadcast::{batch_broadcast_error, broadcast_and_wait_at, default_wait_request, BroadcastStateTransition, StateBeforeBlockVerification, StateTransitionResultAroundBlock, StateTransitionWaitResult, WaitPolicy};
use crate::platform::transition::broadcast_request::{
    decode_submission, sign_identity_transition, wait_request, BroadcastRequestForStateTransition,
    TransitionSubmission,
};
use crate::platform::transition::identity_intent::IdentityTransitionIntent;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::transfer::TransferToIdentity;
use crate::platform::types::epoch::current_epoch_probe_query;
use crate::platform::{DocumentQuery, Fetch};
use crate::sdk::test::expect_epoch_refresh;
use crate::{Error, Sdk, SdkBuilder};
use async_trait::async_trait;
use dapi_grpc::platform::v0::get_blocks_request::{self, GetBlocksRequestV0};
use dapi_grpc::platform::v0::get_blocks_response::{self, GetBlocksResponseV0};
use dapi_grpc::platform::v0::get_recent_state_transition_status_request::{GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{Committed, Status as NodeStatus};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::{GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::Version;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::{
        Error as WaitError, Result as WaitResult, TransactionReceipt,
    },
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, ResponseMetadata,
    GetBlocksRequest, GetBlocksResponse, GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse,
    WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::metadata::MetadataValue;
use dapi_grpc::tonic::{Code, Status};
use dpp::address_funds::AddressWitness;
use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dpp::consensus::basic::document::BatchDocumentEraseError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::document::{Document, DocumentV0};
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::group::GroupStateTransitionInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{signer::Signer, Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::batched_transition::ShareTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
use dpp::state_transition::batch_transition::TokenMintToPoolTransition;
use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransitionV0;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::batch_transition::TokenMintTransition;
use dpp::state_transition::batch_transition::TokenUnshieldTransition;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::calculate_token_id;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::{v0::TokenPaymentInfoV0, TokenPaymentInfo};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateAfterBlock, StateBeforeBlock as StateBeforeBlockInResponse,
};
use drive_proof_verifier::block_proof::fixtures::CHAIN_ID;
use drive_proof_verifier::{RefusalStateAroundBlock, RefusalStateVerification, StateBeforeBlock};
use drive_proof_verifier::block_proof::fixtures::{
    block_answer, owner_answer, state_proofs_around, TestQuorum,
};
use drive_proof_verifier::types::{
    IdentityContractNonceFetcher, IdentityNonceFetcher, ShieldedNullifierStatus, ShieldedNullifierStatuses,
    TokenShieldedNullifiersQuery,
};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use rs_dapi_client::transport::{TransportRequest, TransportError};
use rs_dapi_client::{DapiClientError, ExecutionError, ExecutionResponse, RequestSettings, TenderdashErrorCode};
use secp256k1::{PublicKey, SecretKey};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
    // Keep both codecs available with the pre-activation policy for fallback and receipt tests.
    version.consensus = PlatformVersion::get(15).unwrap().consensus.clone();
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
    a.expose([61; 32]);
    let mut b = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 2)
        .await
        .unwrap();
    b.expose([62; 32]);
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
    assert!(a.reconcile_after(&sdk, 43, true).await.is_err());
    a.reconcile_after(&sdk, 42, true).await.unwrap();
    let next = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(next.nonces, 3..=3);
    a.reconcile_after(&sdk, 42, true).await.unwrap();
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
    for (builder, code, index) in [
        (
            builder().with_item(pool(1)).with_item(pool(2)),
            10430,
            Some(1),
        ),
        (
            builder()
                .with_item(mint(0, Some(OTHER)))
                .with_item(mint(0, None)),
            10432,
            Some(1),
        ),
        (
            builder()
                .with_item(mint(2, Some(OWNER)))
                .with_item(mint(1, Some(OTHER))),
            10429,
            Some(1),
        ),
        (
            builder()
                .with_item(doc(DocumentAction::Erase))
                .with_item(mint(0, Some(OTHER))),
            10431,
            Some(0),
        ),
        (
            builder()
                .with_item(doc(DocumentAction::Delete))
                .with_item(doc(DocumentAction::Delete)),
            10401,
            None,
        ),
    ] {
        let error = builder
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .err()
            .unwrap();
        assert!(
            matches!(&error, BatchError::Refused(e) if e.error.code() == code && e.item_index == index),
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
    let StateTransition::Batch(BatchTransition::V1(batch)) = attempt.transition().transition()
    else {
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
async fn should_bind_the_document_id_to_the_reserved_nonce() {
    let sdk = sdk(5).await;
    let version = version();
    let (key, signer) = signer();
    let mut contract = load_system_data_contract(SystemDataContract::Dashpay, &version).unwrap();
    contract.set_id(CONTRACT);
    let entropy = [17; 32];
    let intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Document {
            action: DocumentAction::Create { entropy },
            document: Box::new(
                DocumentV0 {
                    owner_id: OWNER,
                    ..Default::default()
                }
                .into(),
            ),
            document_type: contract.document_type_for_name("profile").unwrap(),
            payment: None,
            options: Default::default(),
        })
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let StateTransition::Batch(BatchTransition::V1(batch)) =
        intent.attempts()[0].transition().transition()
    else {
        panic!()
    };
    let BatchedTransition::Document(doc) = &batch.transitions[0] else {
        panic!()
    };
    assert_eq!(doc.identity_contract_nonce(), 6);
    assert_eq!(
        doc.get_id(),
        Document::generate_document_id(&CONTRACT, &OWNER, "profile", &entropy, 6, &version)
            .unwrap()
    );
}

#[tokio::test]
async fn should_price_the_chosen_form() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut minimum = vec![];
    for limit in [0, u64::MAX] {
        let error = two(1)
            .with_settings(PutSettings {
                user_fee_increase: Some(100),
                ..Default::default()
            })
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
    for (index, limit) in [0, u64::MAX].into_iter().enumerate() {
        let sdk = self::sdk(0).await;
        let intent = two(u64::MAX)
            .with_settings(PutSettings {
                user_fee_increase: Some(100),
                ..Default::default()
            })
            .with_verified_max_witness_bytes(limit)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        let raw = intent.attempts()[0].raw();
        let bytes = ArchiveBytes {
            tx_bytes: raw.transaction.len() as u64,
            declared_witness_bytes: raw.witness.as_ref().map_or(0, |w| w.len() as u64),
        };
        assert_eq!(
            minimum[index],
            4 * version
                .fee_version
                .state_transition_min_fees
                .document_batch_sub_transition
                + archive_fee(bytes, &version).unwrap()
        );
    }
}

#[tokio::test]
async fn should_exempt_a_sponsored_split_singleton_from_the_signer_fee_floor() {
    let sdk = sdk(5).await;
    let version = version();
    let (key, signer) = signer();
    let mut contract = load_system_data_contract(SystemDataContract::Dashpay, &version).unwrap();
    contract.set_id(CONTRACT);
    let intent = BatchBuilder::new(OWNER, 0)
        .with_verified_max_witness_bytes(u64::MAX)
        .with_item(BatchItem::Document {
            action: DocumentAction::Create { entropy: [17; 32] },
            document: Box::new(
                DocumentV0 {
                    owner_id: OWNER,
                    ..Default::default()
                }
                .into(),
            ),
            document_type: contract.document_type_for_name("profile").unwrap(),
            payment: Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
                ..Default::default()
            })),
            options: Default::default(),
        })
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    assert!(intent.attempts()[0].raw().witness.is_some());
}

#[tokio::test]
async fn should_reject_a_group_confirmation_without_an_action_id_before_contract_reads() {
    let request = BatchItemRequest::TokenBurn {
        contract_id: CONTRACT,
        token_position: 0,
        amount: 1,
        public_note: None,
        group: Some(TokenGroupRequest {
            position: 0,
            proposer: false,
            action_id: None,
        }),
    };
    assert!(matches!(
        token_transition(request.clone()),
        Err(Error::InvalidRequest(message)) if message.contains("action")
    ));
    let result = ResolvedBatch::resolve(&sdk(0).await, OWNER, vec![request]).await;
    assert!(
        matches!(result, Err(BatchError::Sdk(error)) if matches!(*error, Error::InvalidRequest(ref message) if message.contains("batch item 0") && message.contains("action")))
    );
}

/// Each document item resolves with the action fee agreement its request carries, and with none
/// when it carries none: nothing is agreed to on the signer's behalf.
#[tokio::test]
async fn should_resolve_each_document_item_with_the_action_fee_agreement_it_carries() {
    let version = PlatformVersion::latest();
    let contract = load_system_data_contract(SystemDataContract::DPNS, version).unwrap();
    let document_id = Identifier::new([9; 32]);
    let stored: Document = DocumentV0 {
        id: document_id,
        owner_id: OWNER,
        revision: Some(1),
        ..Default::default()
    }
    .into();
    let mut sdk = sdk(0).await;
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    let query = DocumentQuery::new(Arc::new(contract.clone()), "domain")
        .unwrap()
        .with_document_id(&document_id);
    sdk.mock().expect_fetch(query, Some(stored)).await.unwrap();

    let agreed = |owner| {
        Some(DocumentActionFeeAgreement::from(
            DocumentActionFeeAgreementV0 {
                owner,
                moderators: 7,
                fee_multiplier: None,
            },
        ))
    };
    let contract_id = contract.id();
    let document_type = || "domain".to_string();
    let requests = |agreements: [Option<DocumentActionFeeAgreement>; 6]| {
        let [create, replace, delete, transfer, update_price, purchase] = agreements;
        vec![
            BatchItemRequest::DocumentCreate {
                contract_id,
                document_type: document_type(),
                properties: BTreeMap::new(),
                entropy: Some([1; 32]),
                payment: None,
                action_fee_agreement: create,
                contest_fund: Some(5),
            },
            BatchItemRequest::DocumentReplace {
                contract_id,
                document_type: document_type(),
                document_id,
                properties: BTreeMap::new(),
                payment: None,
                action_fee_agreement: replace,
            },
            BatchItemRequest::DocumentDelete {
                contract_id,
                document_type: document_type(),
                document_id,
                payment: None,
                action_fee_agreement: delete,
            },
            BatchItemRequest::DocumentTransfer {
                contract_id,
                document_type: document_type(),
                document_id,
                recipient_id: OTHER,
                payment: None,
                action_fee_agreement: transfer,
            },
            BatchItemRequest::DocumentUpdatePrice {
                contract_id,
                document_type: document_type(),
                document_id,
                price: 10,
                payment: None,
                action_fee_agreement: update_price,
            },
            BatchItemRequest::DocumentPurchase {
                contract_id,
                document_type: document_type(),
                document_id,
                price: 10,
                payment: None,
                action_fee_agreement: purchase,
            },
        ]
    };
    for agreements in [[1, 2, 3, 4, 5, 6].map(agreed), [None; 6]] {
        let batch = ResolvedBatch::resolve(&sdk, OWNER, requests(agreements))
            .await
            .unwrap();
        let carried: Vec<_> = batch
            .batch_items()
            .unwrap()
            .into_iter()
            .map(|item| match item {
                BatchItem::Document { options, .. } => options,
                other => panic!("not a document item: {other:?}"),
            })
            .collect();
        assert_eq!(carried[0].contest_fund, Some(5));
        assert_eq!(
            carried
                .iter()
                .map(|options| options.action_fee_agreement)
                .collect::<Vec<_>>(),
            agreements
        );
    }
}

fn assert_execution_not_proved(error: &Error, combined: bool) -> &str {
    assert_eq!(
        error.is_state_transition_result_unconfirmed(),
        combined,
        "{error:?}"
    );
    let cause = match error {
        Error::StateTransitionResultUnconfirmed(inner) => inner.as_ref(),
        error => error,
    };
    let Error::ExecutionNotProved(message) = cause else {
        panic!("expected missing execution evidence, got {cause:?}");
    };
    message
}

/// A strict wait after a send whose refusal came without a receipt still settles it from a
/// proved block holding these bytes with the reported code, as a reported refusal is settled
/// ([`TransitionSubmission::wait_failure`]): receipts are best effort, and the block proves the
/// paid refusal as well. A block that holds them with another code settles nothing.
#[test_case::test_case(10431, true; "the block proves the reported refusal")]
#[test_case::test_case(10432, false; "the block holds another code")]
#[tokio::test]
async fn should_settle_a_strict_refusal_without_a_receipt_from_its_block(code: u32, settled: bool) {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let intent = two(u64::MAX)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let st = signed_inside(attempt);
    let request = st.broadcast_request_for_state_transition().unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
        .unwrap();
    // The node reports the refusal without the receipt that would prove it
    answer(&sdk, attempt, refusal(attempt, false)).await;
    expect_inclusion_with_code(&sdk, attempt, code).await;

    let error = st
        .broadcast_and_wait::<StateTransitionProofResult>(&sdk, None)
        .await
        .unwrap_err();

    if settled {
        assert!(
            matches!(&error, Error::StateTransitionBroadcastError(refusal) if refusal.code == 10431),
            "{error:?}"
        );
        assert_eq!(
            error.consensus_error(),
            Some(&BatchDocumentEraseError::new(1).into())
        );
    } else {
        let message = assert_execution_not_proved(&error, true);
        assert!(message.contains("unverified node hint: node hint"));
    }
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.request_count(&request), 1);
    assert_eq!(dapi.request_count(&status_request(attempt)), 1);
}

#[test_case::test_case(true; "verified paid refusal")]
#[test_case::test_case(false; "unverified node hint")]
#[tokio::test]
async fn should_require_a_paid_receipt_for_refusal_from_both_strict_batch_waits(paid: bool) {
    for combined in [false, true] {
        let sdk = sdk(0).await;
        let version = version();
        let (key, signer) = signer();
        let intent = two(u64::MAX)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        let attempt = &intent.attempts()[0];
        let st = signed_inside(attempt);
        let request = st.broadcast_request_for_state_transition().unwrap();
        sdk.mock_dapi()
            .lock()
            .await
            .expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
            .unwrap();
        answer(&sdk, attempt, refusal(attempt, paid)).await;
        let result = if combined {
            st.broadcast_and_wait::<StateTransitionProofResult>(&sdk, None)
                .await
        } else {
            st.wait_for_response::<StateTransitionProofResult>(&sdk, None)
                .await
        };
        let error = result.unwrap_err();
        if paid {
            assert!(matches!(error, Error::StateTransitionBroadcastError(_)));
            assert_eq!(
                error.consensus_error(),
                Some(&BatchDocumentEraseError::new(1).into())
            );
        } else {
            let message = assert_execution_not_proved(&error, combined);
            assert!(message.contains("10431"));
            assert!(message.contains("unverified node hint: node hint"));
            assert!(error.consensus_error().is_none());
        }
        assert_eq!(
            sdk.mock_dapi().lock().await.request_count(&request),
            usize::from(combined)
        );
    }
}

fn response<T>(inner: T) -> ExecutionResponse<T> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1:9000".parse().unwrap(),
    }
}

struct Admission {
    item_index: Option<u32>,
    expected: RawStateTransition,
    balance: AtomicUsize,
    calls: AtomicUsize,
}

#[async_trait]
impl SplitBatchTransport for Admission {
    async fn broadcast_pair(&self, raw: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(raw, &self.expected);
        let balance = self.balance.load(Ordering::SeqCst) as u64;
        if balance >= 100 {
            return Ok(());
        }
        let cause: ConsensusError = if balance == 0 {
            BatchDocumentEraseError::new(1).into()
        } else {
            IdentityInsufficientBalanceError::new(OWNER, balance, 100).into()
        };
        let mut status = Status::invalid_argument("admission refused");
        if let Some(index) = self.item_index {
            status
                .metadata_mut()
                .insert("dash-batch-item-index", index.to_string().parse().unwrap());
        }
        status.metadata_mut().insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(
                &cause
                    .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                    .unwrap(),
            ),
        );
        let error = batch_broadcast_error(DapiClientError::Transport(TransportError::Grpc(status)));
        Err(Error::NoAvailableAddressesToRetry(Box::new(error)))
    }
}

/// A batch carrying a fee share item is given to no relay, in the split form or the legacy
/// one, before a verified answer shows the network runs protocol version 16: the split form
/// goes to the relay without the legacy send's own check, so the check comes before either.
/// A refusal there sent nothing: the relay is not called, and the same attempt is sent once
/// the network serves it.
#[tokio::test]
async fn should_give_no_relay_a_split_batch_with_a_fee_share_item_before_the_network_serves_it() {
    let mut sdk = sdk(0).await.with_protocol_gate_enforced();
    sdk.mock_verified_protocol_version(15).unwrap();
    let version = version();
    // The contract of the item is resolved before a nonce is reserved: the network holds it.
    let mut contract = load_system_data_contract(SystemDataContract::Dashpay, &version).unwrap();
    contract.set_id(CONTRACT);
    sdk.mock()
        .expect_fetch(CONTRACT, Some(contract))
        .await
        .unwrap();
    let (key, signer) = signer();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Share(ShareTransition::new_transfer(
            CONTRACT, 0, OTHER, 10,
        )))
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    assert_eq!(
        intent.attempts()[0].raw().form(),
        StateTransitionForm::Split
    );
    let relay = Admission {
        item_index: None,
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(100),
    };

    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            BatchError::Sdk(error) if matches!(
                **error,
                Error::ProtocolVersionNotActive { required: 16, network: 15, .. }
            )
        ),
        "{error:?}"
    );
    assert_eq!(relay.calls.load(Ordering::SeqCst), 0, "nothing was sent");
    assert_eq!(intent.attempts().len(), 1);

    // The network reaches protocol version 16: the same signed attempt goes out.
    sdk.mock_verified_protocol_version(16).unwrap();
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert_eq!(relay.calls.load(Ordering::SeqCst), 1);
}

/// A batch without a fee share item names no protocol version, and is sent as before.
#[tokio::test]
async fn should_send_a_split_batch_without_a_fee_share_item_whatever_the_network_runs() {
    let sdk = sdk(0).await.with_protocol_gate_enforced();
    sdk.mock_verified_protocol_version(15).unwrap();
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Admission {
        item_index: None,
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(100),
    };
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert_eq!(relay.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_report_the_check_tx_item_index() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Admission {
        item_index: Some(0),
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(0),
    };
    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    assert!(
        matches!(error, BatchError::Refused(e) if e.item_index == Some(0) && e.receipt.is_none())
    );
}

#[tokio::test]
async fn should_forward_indexed_admission_shortfall() {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .build(&sdk, &key, &signer, None)
        .await
        .unwrap();
    let relay = Admission {
        item_index: Some(1),
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(60),
    };
    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    assert_eq!(
        error.insufficient_balance_amounts(),
        Some(InsufficientBalanceAmounts {
            required: 100,
            found: 60
        })
    );
    let cause: ConsensusError = IdentityInsufficientBalanceError::new(OWNER, 60, 100).into();
    assert!(
        matches!(&error, BatchError::Refused(e)
        if e.item_index == Some(1) && e.receipt.is_none() && e.error == cause),
        "{error:?}"
    );
}

#[test]
fn should_keep_paid_balance_shortfall_with_receipt() {
    let cause: ConsensusError = IdentityInsufficientBalanceError::new(OWNER, 60, 100).into();
    let receipt = VerifiedTransactionReceipt {
        block_height: 42,
        code: cause.code(),
        gas_used: 9,
    };
    let error = BatchError::refusal(
        cause.clone(),
        None,
        Some(receipt),
        Some(Box::new(batch_refusal_pair())),
    );
    assert_eq!(
        error.insufficient_balance_amounts(),
        Some(InsufficientBalanceAmounts {
            required: 100,
            found: 60
        })
    );
    assert!(matches!(error, BatchError::Refused(e)
        if e.receipt == Some(receipt) && e.error == cause
            && e.state_around_block.as_deref() == Some(&batch_refusal_pair())));
}

#[tokio::test]
async fn should_resend_the_same_attempt_after_topping_up() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Admission {
        item_index: None,
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(1),
    };
    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    assert_eq!(
        error.insufficient_balance_amounts(),
        Some(InsufficientBalanceAmounts {
            required: 100,
            found: 1,
        })
    );
    assert!(matches!(error, BatchError::InsufficientBalance { .. }));
    intent.reconcile_nonces().await.unwrap();
    relay.balance.store(100, Ordering::SeqCst);
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert_eq!(intent.attempts().len(), 1);
    assert_eq!(relay.calls.load(Ordering::SeqCst), 2);
    assert_eq!(intent.attempts()[0].id(), relay.expected.id());
    let (wait, _) = wait_for_snapshot(&sdk, &mut intent, true).await;
    assert_eq!(wait.receipt.unwrap().code, 0);
    assert_eq!(intent.resolution().unwrap().0, relay.expected.id());
    assert!(intent.submit(&signer, None, Some(&relay)).await.is_err());
    assert_eq!(reserve_singleton(&sdk).await, 3);
}

#[tokio::test]
async fn should_release_reserved_nonces_only_on_proved_state() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    answer(&sdk, attempt, refusal(attempt, false)).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(_))));
    intent.reconcile_nonces().await.unwrap();
    assert!(!intent.is_resolved());
    assert_eq!(reserve_singleton(&sdk).await, 3);

    // Another write consumed nonce 1. The batch can no longer execute, even
    // though there is no evidence of which transaction consumed that nonce.
    let mut network = sdk.clone();
    assert!(
        network
            .mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
            .await
    );
    network
        .mock()
        .expect_fetch((OWNER, CONTRACT), Some(IdentityContractNonceFetcher(1)))
        .await
        .unwrap();
    network.mock().set_response_height(43);
    intent.reconcile_nonces().await.unwrap();
    let hole = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(hole.nonces, 2..=2);
    assert!(intent.is_resolved());
    assert!(intent.resolution().is_none());
    assert!(
        matches!(intent.submit(&signer, None, None).await, Err(BatchError::Sdk(e)) if matches!(*e, Error::InvalidRequest(_)))
    );
}

#[tokio::test]
async fn should_wait_for_other_contract_proofs_at_or_above_the_nonce_barrier() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    // The first item in wire order is last in the contract map.
    let BatchItem::Token(mut token) = mint(0, Some(OWNER)) else {
        unreachable!()
    };
    token.base_mut().set_data_contract_id(OTHER);
    token
        .base_mut()
        .set_token_id(calculate_token_id(OTHER.as_bytes(), 0).into());
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Token(token))
        .with_item(mint(0, Some(OTHER)))
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();

    let mut network = sdk.clone();
    assert!(
        network
            .mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, OTHER))
            .await
    );
    network
        .mock()
        .expect_fetch((OWNER, OTHER), Some(IdentityContractNonceFetcher(1)))
        .await
        .unwrap();
    network
        .mock()
        .set_response_height_for::<IdentityContractNonceFetcher, _>((OWNER, OTHER), 43);
    assert!(intent.reconcile_nonces().await.is_err());
    assert!(intent.is_resolved());
    assert_eq!(reserve_singleton(&sdk).await, 2);

    network.mock().set_response_height(43);
    intent.reconcile_nonces().await.unwrap();
    let hole = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    assert_eq!(hole.nonces, 1..=1);
    intent.reconcile_nonces().await.unwrap();
    assert_eq!(reserve_singleton(&sdk).await, 3);
}

#[tokio::test]
async fn should_keep_the_newer_contract_window_when_proofs_arrive_out_of_order() {
    let mut sdk = sdk(20).await;
    let mut first = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 1)
        .await
        .unwrap();
    first.expose([63; 32]);
    sdk.mock().set_response_height(41);
    assert!(
        sdk.mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
            .await
    );
    sdk.mock()
        .expect_fetch((OWNER, CONTRACT), Some(IdentityContractNonceFetcher(0)))
        .await
        .unwrap();
    let next = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(CONTRACT), 5)
        .await
        .unwrap();
    assert_eq!(next.nonces, 22..=26);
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
        let mut status = Status::new(Code::FailedPrecondition, "WitnessesForbidden");
        status
            .metadata_mut()
            .insert("code", "-32008".parse().unwrap());
        Err(DapiClientError::Transport(TransportError::Grpc(status)).into())
    }
}

#[tokio::test]
async fn should_sign_only_one_legacy_fallback_and_resend_it_after_witnesses_forbidden() {
    let original = sdk(0).await;
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let legacy = two(u64::MAX)
        .build_at(&original, &key, &signer, None, &version)
        .await
        .unwrap();
    let expected = signed_inside(&legacy.attempts()[0])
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
    assert!(intent
        .submit(&BatchSigner([0; 32]), None, Some(&relay))
        .await
        .is_err());
    assert_eq!(intent.attempts().len(), 1);
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&expected), 0);
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    intent.submit(&signer, None, None).await.unwrap();
    assert_eq!(relay.0.load(Ordering::SeqCst), 2);
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&expected), 2);
    assert_eq!(intent.attempts().len(), 2);
    assert_eq!(intent.attempts()[0].raw(), &split);
    assert_ne!(intent.attempts()[0].id(), intent.attempts()[1].id());
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
    // Only the batch signed again carries its signature, so only it gives its id by itself
    assert!(intent.attempts()[0].transition().signed_inside().is_none());
    let resent = &intent.attempts()[1];
    assert_eq!(signed_inside(resent).transaction_id().unwrap(), resent.id());
    assert!(intent.resolution().is_none());
    assert_eq!(reserve_singleton(&sdk).await, 3);
    let attempt = &intent.attempts()[0];
    answer(&sdk, attempt, refusal(attempt, true)).await;
    assert!(matches!(
        intent.wait_for_attempt(0).await,
        Err(BatchError::Refused(_))
    ));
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

/// The batch of an attempt in the legacy form, to send or wait for on its own.
fn signed_inside(attempt: &BatchAttempt) -> &StateTransition {
    attempt
        .transition()
        .signed_inside()
        .expect("expected an attempt in the legacy form")
}

async fn answer(sdk: &Sdk, attempt: &BatchAttempt, wait: WaitForStateTransitionResultResponseV1) {
    let submission = TransitionSubmission::from_request(
        attempt.transition().transition(),
        attempt
            .raw()
            .broadcast_request_for_state_transition()
            .unwrap(),
    );
    let wire: WaitForStateTransitionResultResponse = wait.into();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&submission.wait_request_v1(true), &Ok(response(wire)))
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
async fn should_fall_back_for_a_plain_group_confirmation() {
    let original = sdk(0).await;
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
    let legacy = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Token(token.clone()))
        .build_at(&original, &key, &signer, None, &version)
        .await
        .unwrap();
    let request = signed_inside(&legacy.attempts()[0])
        .broadcast_request_for_state_transition()
        .unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
        .unwrap();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Token(token))
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Forbidden(AtomicUsize::new(0));
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(intent.attempts().len(), 2);
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
    assert!(intent.resolution().is_none());

    // A malformed status for the split attempt must not hide a proved legacy inclusion.
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            &status_request(&intent.attempts()[0]),
            &Ok(response(GetRecentStateTransitionStatusResponse::default())),
        )
        .unwrap();
    expect_inclusion(&sdk, &intent.attempts()[1]).await;
    assert_eq!(intent.resolve_by_hash().await.unwrap().unwrap().code, 0);
    assert_eq!(intent.resolution().unwrap().0, legacy.attempts()[0].id());
}

/// A fallback proves its bundle again: another proof of the same length.
fn proof_byte(form: StateTransitionForm) -> u8 {
    match form {
        StateTransitionForm::Split => 5,
        StateTransitionForm::Legacy => 7,
    }
}

#[derive(Default)]
struct Wallet(Mutex<Vec<bool>>);
impl BatchBundleSigner for Wallet {
    fn prove(
        &self,
        _: &BatchTransitionV1,
        _: usize,
        form: StateTransitionForm,
    ) -> Result<Vec<u8>, Error> {
        Ok(vec![proof_byte(form); 4992])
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

#[tokio::test]
async fn should_keep_a_split_pool_confirmation_on_its_original_form() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let BatchItem::Token(TokenTransition::Unshield(TokenUnshieldTransition::V0(unshield))) =
        pool(1)
    else {
        unreachable!()
    };
    let mut base = base(0);
    base.set_using_group_info(Some(GroupStateTransitionInfo {
        group_contract_position: 0,
        action_id: OTHER,
        action_is_proposer: false,
    }));
    let item = TokenMintToPoolTransitionV0 {
        base,
        amount: 1000,
        actions: unshield.actions,
        anchor: unshield.anchor,
        proof: vec![7; 4992],
        ..Default::default()
    };
    let wallet = Wallet::default();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Token(TokenTransition::MintToPool(item.into())))
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, Some(&wallet), &version)
        .await
        .unwrap();
    let relay = Forbidden(AtomicUsize::new(0));
    assert!(intent
        .submit(&signer, Some(&wallet), Some(&relay))
        .await
        .is_err());
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(intent.attempts().len(), 1);
    assert!(wallet.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_resign_the_shielded_bundle_on_fallback() {
    let original = sdk(0).await;
    let later = sdk(0).await;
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
    let expected = signed_inside(&legacy.attempts()[0])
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
        let StateTransition::Batch(BatchTransition::V1(batch)) = attempt.transition().transition()
        else {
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

    // Its proof, signatures and action id differ from the split form's, and it is the same
    // batch: an intent of the same items takes it over.
    let proof = |attempt: &BatchAttempt| {
        let StateTransition::Batch(BatchTransition::V1(batch)) = attempt.transition().transition()
        else {
            panic!()
        };
        let BatchedTransition::Token(TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
            mint,
        ))) = &batch.transitions[0]
        else {
            panic!()
        };
        mint.proof.clone()
    };
    assert_ne!(proof(&intent.attempts()[0]), proof(&intent.attempts()[1]));
    let mut again = builder()
        .with_verified_max_witness_bytes(9999)
        .build_at(&later, &key, &signer, Some(&wallet), &version)
        .await
        .unwrap();
    again
        .adopt_attempts(&[legacy.attempts()[0].raw().clone()])
        .unwrap();
    assert_eq!(again.attempts()[1].id(), legacy.attempts()[0].id());
}

fn snapshot() -> VerifiedBatchFinalState {
    let token_id = calculate_token_id(CONTRACT.as_bytes(), 0).into();
    let items = [OWNER, OTHER]
        .into_iter()
        .enumerate()
        .map(|(index, identity_id)| BatchItemResult {
            item_index: index as u16,
            kind: BatchItemKind::TokenMint,
            entries: vec![StateEntry {
                key: StateKey::TokenBalance {
                    token_id,
                    identity_id,
                },
                state: EntryState::Value(StateValue::TokenAmount(100)),
            }],
        })
        .collect();
    VerifiedBatchFinalState {
        items,
        batch_entries: vec![],
    }
}

async fn wait_for_snapshot(
    sdk: &Sdk,
    intent: &mut BatchIntent<'_>,
    included: bool,
) -> (StateTransitionWaitResult, ResponseMetadata) {
    let attempt = &intent.attempts()[0];
    let metadata = ResponseMetadata {
        height: 42,
        chain_id: CHAIN_ID.into(),
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    };
    let receipt = included.then(|| receipt(attempt.raw(), 0));
    // A proof of the receipt's own block is signed under its block id
    let proof = receipt
        .as_ref()
        .and_then(|receipt| receipt.block_proof.as_ref())
        .map(|block| state_proofs_around(block).1)
        .unwrap_or_default();
    let wire = WaitForStateTransitionResultResponseV1 {
        metadata: Some(metadata.clone()),
        result: Some(WaitResult::Proof(proof)),
        transaction_receipt: receipt,
        ..Default::default()
    };
    answer(sdk, attempt, wire).await;
    let submission = TransitionSubmission::from_request(
        attempt.transition().transition(),
        attempt
            .raw()
            .broadcast_request_for_state_transition()
            .unwrap(),
    );
    assert_eq!(submission.id(), attempt.id());
    // Stub only the merged snapshot verifier. The mock DAPI, split TxID,
    // and signed receipt all go through the normal wait path.
    let wait = submission
        .wait_with_verifier::<_, _, Error>(
            sdk,
            None,
            WaitPolicy::for_intent(sdk.version()),
            |request, response, inclusion, _arrival| async move {
                assert_eq!(
                    request,
                    attempt
                        .transition()
                        .transition()
                        .broadcast_request_for_state_transition()
                        .unwrap()
                );
                let Some(Version::V1(result)) = response.version else {
                    panic!()
                };
                assert!(matches!(result.result, Some(WaitResult::Proof(_))));
                // The answer as it arrived, beside the receipt verified once over the exact
                // submitted bytes
                assert_eq!(result.transaction_receipt.is_some(), inclusion.is_some());
                Ok(StateTransitionResultAroundBlock {
                    outcome: StateTransitionProofOutcome::affected_state(
                        StateTransitionProofResult::VerifiedBatchFinalState(snapshot()),
                    )
                    .with_owner_balance(Some(456)),
                    metadata: result.metadata.unwrap(),
                    state_before_block: StateBeforeBlockVerification::NotInResponse,
                    receipt: inclusion,
                })
            },
        )
        .await
        .unwrap();
    assert_eq!(
        sdk.mock_dapi()
            .lock()
            .await
            .request_count(&submission.wait_request_v1(true)),
        1
    );

    intent.record_receipt(0, wait.receipt);
    (wait, metadata)
}

#[tokio::test]
async fn should_allow_missing_batch_metadata_only_for_errors_without_a_snapshot() {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let version = version();
    let mut intent = two(u64::MAX)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let st = signed_inside(attempt);
    let error = refusal(attempt, true);
    assert!(error.metadata.is_none());
    let proof = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(Default::default())),
        ..Default::default()
    };
    let outcome = StateTransitionProofOutcome::affected_state(
        StateTransitionProofResult::VerifiedBatchFinalState(snapshot()),
    );
    let mut mock_sdk = sdk.clone();
    let mut mock = mock_sdk.mock();
    assert!(matches!(
        mock.expect_batch_wait(st, proof.into(), None).await,
        Err(Error::Config(_))
    ));
    assert!(matches!(
        mock.expect_batch_wait(st, error.clone().into(), Some(outcome))
            .await,
        Err(Error::Config(_))
    ));
    mock.expect_batch_wait(st, error.into(), None)
        .await
        .unwrap();
    drop(mock);
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(r)) if r.proved_included_paid()));
}

#[tokio::test]
async fn should_return_a_single_item_outcome_from_the_latest_attempt() {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(mint(0, Some(OWNER)))
        .with_verified_max_witness_bytes(0) // expect_batch_wait uses the legacy transaction ID
        .build(&sdk, &key, &signer, None)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    let response = WaitForStateTransitionResultResponseV1 {
        metadata: Some(ResponseMetadata {
            height: 43,
            chain_id: CHAIN_ID.into(),
            ..Default::default()
        }),
        result: Some(WaitResult::Proof(Default::default())),
        transaction_receipt: Some(receipt(attempt.raw(), 0)),
        ..Default::default()
    };
    let outcome = StateTransitionProofOutcome::affected_state(
        StateTransitionProofResult::VerifiedTokenBalance(OWNER, 100),
    )
    .with_owner_balance(Some(456));
    sdk.clone()
        .mock()
        .expect_batch_wait(signed_inside(attempt), response.into(), Some(outcome))
        .await
        .unwrap();
    let wait = intent.wait().await.unwrap();
    assert!(
        matches!(wait.outcome.result(), StateTransitionProofResult::VerifiedTokenBalance(id, 100) if *id == OWNER)
    );
    assert_eq!(wait.outcome.owner_balance(), Some(456));
    assert_eq!(wait.metadata.height, 43);
    assert!(wait.is_execution_proved());
    assert_eq!(wait.receipt.unwrap().block_height, 42);
    assert_eq!(intent.resolution().unwrap().1.code, 0);
}

#[tokio::test]
async fn should_require_a_verified_success_receipt_for_a_strict_batch_snapshot() {
    for included in [true, false] {
        for combined in [true, false] {
            let sdk = sdk(0).await;
            let version = version();
            let (key, signer) = signer();
            let intent = two(u64::MAX)
                .build_at(&sdk, &key, &signer, None, &version)
                .await
                .unwrap();
            let attempt = &intent.attempts()[0];
            let st = signed_inside(attempt);
            let response = WaitForStateTransitionResultResponseV1 {
                metadata: Some(ResponseMetadata {
                    height: 43,
                    chain_id: CHAIN_ID.into(),
                    ..Default::default()
                }),
                result: Some(WaitResult::Proof(Default::default())),
                transaction_receipt: included.then(|| receipt(attempt.raw(), 0)),
                ..Default::default()
            };
            let outcome = StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedBatchFinalState(snapshot()),
            )
            .with_owner_balance(Some(456));
            sdk.clone()
                .mock()
                .expect_batch_wait(st, response.into(), Some(outcome))
                .await
                .unwrap();
            let result = if combined {
                st.broadcast_and_wait_for_outcome(&sdk, ProofGuarantee::ExecutionProved, None)
                    .await
            } else {
                st.wait_for_outcome(&sdk, ProofGuarantee::ExecutionProved, None)
                    .await
            };
            if included {
                let wait = result.unwrap();
                assert_eq!(wait.metadata.height, 43);
                assert_eq!(wait.outcome.guarantee(), ProofGuarantee::AffectedState);
                assert_eq!(wait.outcome.owner_balance(), Some(456));
                assert!(wait.is_execution_proved());
                assert_eq!(wait.receipt.unwrap().block_height, 42);
                assert_eq!(wait.receipt.unwrap().code, 0);
                assert_eq!(
                    wait.into_result::<StateTransitionProofResult>().unwrap(),
                    StateTransitionProofResult::VerifiedBatchFinalState(snapshot())
                );
            } else {
                assert_execution_not_proved(&result.unwrap_err(), combined);
            }
        }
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
        let (result, metadata) = wait_for_snapshot(&sdk, &mut intent, included).await;
        assert_eq!(
            result.outcome.result(),
            &StateTransitionProofResult::VerifiedBatchFinalState(snapshot())
        );
        assert_eq!(result.metadata, metadata);
        assert_eq!(result.outcome.owner_balance(), Some(456));
        assert_eq!(result.outcome.guarantee(), ProofGuarantee::AffectedState);
        assert_eq!(
            result.receipt,
            included.then_some(VerifiedTransactionReceipt {
                block_height: 42,
                code: 0,
                gas_used: 123
            })
        );
        assert_eq!(result.is_execution_proved(), included);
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
    let error = intent.wait().await.unwrap_err();
    assert!(error
        .to_string()
        .contains("unverified node hint: node hint"));
    assert!(matches!(
        error,
        BatchError::MissingDetail {
            code: 10431,
            item_index: None,
            receipt: Some(_),
            state_around_block: None,
            message,
        } if message == "node hint"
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
    assert!(!intent.is_resolved());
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
        Err(BatchError::Refused(e)) if e.error.code() == 10412 && e.item_index.is_none()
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
    assert_eq!(reserve_singleton(&sdk).await, 1);
    let mut processing = Vec::new();
    for (index, limit) in [0, u64::MAX].into_iter().enumerate() {
        let sdk = self::sdk(0).await;
        let intent = BatchBuilder::new(OWNER, u64::MAX)
            .with_item(pool(1))
            .with_item(mint(0, Some(OTHER)))
            .with_verified_max_witness_bytes(limit)
            .build_at(&sdk, &key, &signer, Some(&Wallet::default()), &version)
            .await
            .unwrap();
        let raw = intent.attempts()[0].raw();
        let bytes = ArchiveBytes {
            tx_bytes: raw.transaction.len() as u64,
            declared_witness_bytes: raw.witness.as_ref().map_or(0, |w| w.len() as u64),
        };
        processing.push(minimum[index] - archive_fee(bytes, &version).unwrap());
    }
    assert_eq!(processing[0], processing[1]);
}

fn status_request(attempt: &BatchAttempt) -> GetRecentStateTransitionStatusRequest {
    GetRecentStateTransitionStatusRequest {
        version: Some(StatusRequestVersion::V0(
            GetRecentStateTransitionStatusRequestV0 {
                state_transition_hash: attempt.id().to_vec(),
            },
        )),
    }
}

async fn expect_inclusion(sdk: &Sdk, attempt: &BatchAttempt) {
    expect_inclusion_with_code(sdk, attempt, 0).await
}

/// A node reports `attempt` committed at height 42, and the proved block holds it with `code`.
async fn expect_inclusion_with_code(sdk: &Sdk, attempt: &BatchAttempt, code: u32) {
    let committed = GetRecentStateTransitionStatusResponse {
        version: Some(StatusResponseVersion::V0(
            GetRecentStateTransitionStatusResponseV0 {
                status: Some(NodeStatus::Committed(Committed {
                    height: 42,
                    error: None,
                })),
                metadata: None,
            },
        )),
    };
    let block = block_answer(42, &[(attempt.raw().transaction.clone(), code, vec![], 5)]);
    let mut dapi = sdk.mock_dapi().lock().await;
    dapi.expect(&status_request(attempt), &Ok(response(committed)))
        .unwrap();
    dapi.expect(
        &GetBlocksRequest {
            version: Some(get_blocks_request::Version::V0(GetBlocksRequestV0 {
                start_height: 42,
                count: 1,
                prove: true,
            })),
        },
        &Ok(response(GetBlocksResponse {
            version: Some(get_blocks_response::Version::V0(GetBlocksResponseV0 {
                blocks: vec![block],
            })),
        })),
    )
    .unwrap();
}

#[tokio::test]
async fn should_resolve_an_included_split_attempt_by_hash() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let attempt = &intent.attempts()[0];
    assert_eq!(attempt.raw().form(), StateTransitionForm::Split);
    let id = attempt.id();
    expect_inclusion(&sdk, attempt).await;
    assert_eq!(intent.resolve_by_hash().await.unwrap().unwrap().code, 0);
    assert_eq!(intent.resolution().unwrap().0, id);
}

#[tokio::test]
async fn should_send_no_fallback_the_caller_could_not_keep() {
    let original = sdk(0).await;
    let network = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let legacy = two(u64::MAX)
        .build_at(&original, &key, &signer, None, &version)
        .await
        .unwrap();
    let expected = signed_inside(&legacy.attempts()[0])
        .broadcast_request_for_state_transition()
        .unwrap();
    network
        .mock_dapi()
        .lock()
        .await
        .expect(
            &expected,
            &Ok(response(BroadcastStateTransitionResponse {})),
        )
        .unwrap();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .build_at(&network, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Forbidden(AtomicUsize::new(0));

    let count = AtomicUsize::new(0);
    let signer = CountingSigner(&signer, &count);
    let mut writes = 0;
    for _ in 0..2 {
        let error = intent
            .submit_with_before_fallback_send(&signer, None, Some(&relay), |attempt| {
                writes += 1;
                assert_eq!(attempt.raw(), legacy.attempts()[0].raw());
                async { Err(BatchError::from(Error::Generic("not kept".into()))) }
            })
            .await
            .unwrap_err();
        assert!(matches!(error, BatchError::Sdk(e) if matches!(*e, Error::Generic(_))));
        assert_eq!(network.mock_dapi().lock().await.request_count(&expected), 0);
    }

    // Switching to plain submit cannot acknowledge a failed persistence hook.
    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    assert!(matches!(error, BatchError::Sdk(e) if matches!(*e, Error::InvalidRequest(_))));
    assert_eq!(network.mock_dapi().lock().await.request_count(&expected), 0);

    // Only the first successful write releases the retained bytes for dispatch.
    intent
        .submit_with_before_fallback_send(&signer, None, Some(&relay), |attempt| {
            writes += 1;
            assert_eq!(attempt.raw(), legacy.attempts()[0].raw());
            async {
                assert_eq!(network.mock_dapi().lock().await.request_count(&expected), 0);
                Ok(())
            }
        })
        .await
        .unwrap();
    assert_eq!(writes, 3);
    assert_eq!(network.mock_dapi().lock().await.request_count(&expected), 1);
    intent
        .submit_with_before_fallback_send(&signer, None, Some(&relay), |_| async {
            panic!("already persisted")
        })
        .await
        .unwrap();
    assert_eq!(network.mock_dapi().lock().await.request_count(&expected), 2);
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(intent.attempts().len(), 2);
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
}

#[test]
fn should_leave_the_public_note_off_a_group_co_sign() {
    let mint = |group| BatchItemRequest::TokenMint {
        contract_id: CONTRACT,
        token_position: 0,
        amount: 5,
        recipient_id: Some(OWNER),
        public_note: Some("for the team".into()),
        group,
    };
    let transition = |group| token_transition(mint(group)).unwrap().unwrap();
    let note = |group| match transition(group) {
        TokenTransition::Mint(TokenMintTransition::V0(mint)) => mint.public_note,
        other => panic!("{other:?}"),
    };
    let co_sign = TokenGroupRequest {
        position: 0,
        proposer: false,
        action_id: Some(OTHER),
    };
    assert_eq!(note(Some(co_sign)), None);
    assert_eq!(
        note(Some(TokenGroupRequest {
            proposer: true,
            action_id: None,
            ..co_sign
        })),
        Some("for the team".to_string())
    );
    assert_eq!(note(None), Some("for the team".to_string()));
    // The co-sign still names the action it confirms.
    let co_signed = transition(Some(co_sign));
    let group = co_signed.base().using_group_info().unwrap();
    assert_eq!((group.action_id, group.action_is_proposer), (OTHER, false));
}

#[tokio::test]
async fn should_refuse_a_batch_above_the_active_limit_before_reading_anything() {
    // No answer is mocked: a read would fail with another error.
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let token = |amount| BatchItemRequest::TokenBurn {
        contract_id: CONTRACT,
        token_position: 0,
        amount,
        public_note: None,
        group: None,
    };
    let cap = sdk
        .version()
        .system_limits
        .max_transitions_in_documents_batch;
    let items = (1..=u64::from(cap) + 1).map(token).collect();
    let error = ResolvedBatch::resolve(&sdk, OWNER, items)
        .await
        .unwrap_err();
    // The refusal the builder's count check gives, before any read.
    let BatchError::Refused(refusal) = error else {
        panic!("{error:?}")
    };
    assert!(matches!(
        refusal.error,
        ConsensusError::BasicError(
            dpp::consensus::basic::BasicError::MaxDocumentsTransitionsExceededError(_)
        )
    ));
    assert_eq!(
        sdk.clone()
            .mock()
            .request_count(&dapi_grpc::platform::v0::GetDataContractRequest {
                version: Some(
                    dapi_grpc::platform::v0::get_data_contract_request::Version::V0(
                        dapi_grpc::platform::v0::get_data_contract_request::GetDataContractRequestV0 {
                            id: CONTRACT.to_vec(),
                            prove: true,
                        }
                    )
                ),
            })
            .await,
        0
    );
}

#[tokio::test]
async fn should_send_split_by_default_only_after_activation_and_keep_the_pair() {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let mut version = version();
    version.consensus = PlatformVersion::latest().consensus.clone();
    let mut intent = two(u64::MAX)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let raw = intent.attempts()[0].raw().clone();
    assert_eq!(raw.form(), StateTransitionForm::Split);
    let request = BroadcastStateTransitionRequest {
        state_transition: raw.transaction.clone(),
        witness: raw.witness.clone().unwrap(),
    };
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
        .unwrap();
    for _ in 0..2 {
        intent
            .submit(&BatchSigner([0; 32]), None, None)
            .await
            .unwrap();
    }
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&request), 2);
    assert_eq!(intent.attempts().len(), 1);
    assert_eq!(
        intent.attempts()[0].id(),
        dpp::util::hash::hash_single(&request.state_transition)
    );
    answer(
        &sdk,
        &intent.attempts()[0],
        refusal(&intent.attempts()[0], true),
    )
    .await;
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(_))));
    assert_eq!(intent.resolution().unwrap().0, raw.id());
}

#[tokio::test]
async fn should_sign_a_transfer_for_the_selected_form_and_bind_wait_to_transaction_only() {
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let unsigned: StateTransition = IdentityCreditTransferTransitionV0 {
        identity_id: OWNER,
        recipient_id: OTHER,
        amount: 1_000_000,
        nonce: 1,
        ..Default::default()
    }
    .into();
    let mut version = version();
    let legacy = sign_identity_transition(unsigned.clone(), &key, &signer, None, &version)
        .await
        .unwrap();
    assert_eq!(legacy.form(), StateTransitionForm::Legacy);
    assert!(legacy.witness.is_none());
    version.consensus = PlatformVersion::latest().consensus.clone();
    let split = sign_identity_transition(unsigned.clone(), &key, &signer, None, &version)
        .await
        .unwrap();
    assert_eq!(split.form(), StateTransitionForm::Split);
    assert_ne!(split.id(), legacy.id());
    // Its own bytes are not the ones that are sent, and it says so
    let joined = decode_submission(&split, &version).unwrap();
    assert_eq!(joined.form(), StateTransitionForm::Split);
    assert_ne!(joined.transition().transaction_id().unwrap(), split.id());
    assert!(joined.signed_inside().is_none());
    let inside = decode_submission(&legacy, &version).unwrap();
    let inside = inside.signed_inside().unwrap();
    assert_eq!(inside.transaction_id().unwrap(), legacy.id());
    let request = split.broadcast_request_for_state_transition().unwrap();
    assert_eq!(request.witness, split.witness.clone().unwrap());
    let wait = split.wait_for_state_transition_result_request().unwrap();
    assert_eq!(
        wait,
        wait_request(TransitionSubmission::from_request(joined.transition(), request).id())
    );
    assert_eq!(
        sign_identity_transition(unsigned.clone(), &key, &signer, Some(0), &version)
            .await
            .unwrap(),
        legacy
    );
    version.consensus.max_witness_bytes = 0;
    assert_eq!(
        sign_identity_transition(unsigned, &key, &signer, None, &version)
            .await
            .unwrap(),
        legacy
    );
    let pruned = RawStateTransition {
        witness: None,
        ..split
    };
    assert!(pruned.broadcast_request_for_state_transition().is_err());
    assert_eq!(
        pruned.wait_for_state_transition_result_request().unwrap(),
        wait
    );
}

struct RefusingNode(TenderdashErrorCode);

#[async_trait]
impl SplitBatchTransport for RefusingNode {
    async fn broadcast_pair(&self, raw: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        let mut status = Status::new(self.0.grpc_code(), "node hint");
        status
            .metadata_mut()
            .insert("code", (self.0 as i32).to_string().parse().unwrap());
        status
            .metadata_mut()
            .insert("dash-committed-height", "9999".parse().unwrap());
        let error = TransportError::Grpc(status);
        let classification = raw
            .broadcast_request_for_state_transition()?
            .classify_error(&error);
        assert_eq!(
            classification.retry,
            self.0 == TenderdashErrorCode::TxAlreadyExists
        );
        let error = batch_broadcast_error(DapiClientError::Transport(error));
        assert_eq!(error.tenderdash_code(), Some(self.0));
        Err(if classification.possibly_accepted {
            error.into_unconfirmed()
        } else {
            error
        })
    }
}

#[tokio::test]
async fn should_check_committed_hint_by_original_id_and_never_replace_cache_hits_or_malformed_pairs(
) {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let version = version();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    for code in [
        TenderdashErrorCode::TxAlreadyExists,
        TenderdashErrorCode::TxMalformed,
    ] {
        let error = intent
            .submit(&signer, None, Some(&RefusingNode(code)))
            .await
            .unwrap_err();
        assert!(matches!(error,BatchError::Sdk(error) if error.tenderdash_code()==Some(code)));
        assert_eq!(intent.attempts().len(), 1);
    }
    intent
        .submit(
            &signer,
            None,
            Some(&RefusingNode(TenderdashErrorCode::TxAlreadyCommitted)),
        )
        .await
        .unwrap();
    assert!(!intent.is_resolved());
    let attempt = &intent.attempts()[0];
    let id = attempt.id();
    answer(&sdk, attempt, refusal(attempt, true)).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(_))));
    let (proved, receipt) = intent.resolution().unwrap();
    assert_eq!(proved, id);
    assert_ne!(receipt.block_height, 9999);
}

#[test]
fn should_require_a_definite_matching_witness_refusal() {
    for code in [Code::InvalidArgument, Code::FailedPrecondition] {
        let mut status = Status::new(code, "WitnessesForbidden");
        status
            .metadata_mut()
            .insert("code", "-32008".parse().unwrap());
        let error = batch_broadcast_error(DapiClientError::Transport(TransportError::Grpc(status)));
        assert_eq!(
            error.is_witnesses_forbidden(),
            code == Code::FailedPrecondition
        );
        assert!(!error.into_unconfirmed().is_witnesses_forbidden());
    }
}

#[tokio::test]
async fn should_broadcast_the_signed_transfer_and_wait_for_its_exact_id() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(OWNER, Some(IdentityNonceFetcher(0)))
            .await
            .unwrap();
        let (mut key, signer) = signer();
        key.set_purpose(Purpose::TRANSFER);
        let owner = transfer_owner(&key);
        let raw = sign_identity_transition(unsigned_transfer(), &key, &signer, None, version)
            .await
            .unwrap();
        let request = raw.broadcast_request_for_state_transition().unwrap();
        let wait = default_wait_request(raw.id(), sdk.version());
        {
            let mut dapi = sdk.mock_dapi().lock().await;
            dapi.expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
                .unwrap();
            dapi.expect(
                &wait,
                &Ok(response(WaitForStateTransitionResultResponse::default())),
            )
            .unwrap();
        }
        // An empty result cannot prove the transfer even after admission.
        let result = owner
            .transfer_credits(&sdk, OTHER, 1_000_000, Some(&key), signer, None)
            .await;
        assert!(
            result
                .as_ref()
                .unwrap_err()
                .is_state_transition_result_unconfirmed(),
            "{result:?}"
        );
        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(dapi.request_count(&request), 1);
        assert_eq!(dapi.request_count(&wait), 1);
    }
}

/// A resend that only gets a failed CheckTx has nothing of its own to wait for, but an earlier
/// send of the same bytes may have delivered them.
#[tokio::test]
async fn should_wait_after_a_failed_check_tx_only_when_an_earlier_send_may_have_delivered() {
    for sent_before in [false, true] {
        let sdk = sdk(0).await;
        let version = version();
        let (mut key, signer) = signer();
        key.set_purpose(Purpose::TRANSFER);
        let raw = sign_identity_transition(unsigned_transfer(), &key, &signer, None, &version)
            .await
            .unwrap();
        let request = raw.broadcast_request_for_state_transition().unwrap();
        let wait = default_wait_request(raw.id(), &version);
        {
            let mut dapi = sdk.mock_dapi().lock().await;
            dapi.expect(
                &request,
                &Err(refused(failed_check_tx("drive failed"), false)),
            )
            .unwrap();
            dapi.expect(
                &wait,
                &Ok(response(WaitForStateTransitionResultResponse::default())),
            )
            .unwrap();
        }
        let mut possibly_admitted = sent_before;
        let error = broadcast_and_wait_at(
            &raw,
            &sdk,
            StateTransitionProofGuarantee::AffectedState,
            None,
            Some(&mut possibly_admitted),
            &version,
        )
        .await
        .expect_err("neither path proves a result");
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert!(possibly_admitted);
        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(
            dapi.request_count(&wait),
            usize::from(sent_before),
            "{error:?}"
        );
    }
}

fn refused(status: Status, possibly_accepted: bool) -> ExecutionError<DapiClientError> {
    ExecutionError {
        inner: DapiClientError::Transport(TransportError::Grpc(status)),
        possibly_accepted,
        address: None,
        retries: 0,
    }
}

fn witness_refusal(possibly_accepted: bool) -> ExecutionError<DapiClientError> {
    let mut status = Status::failed_precondition("not active");
    status
        .metadata_mut()
        .insert("code", "-32008".parse().unwrap());
    refused(status, possibly_accepted)
}

/// A relay of the caller's own, whose node refuses every pair with this status.
struct StatusRelay(Status);

#[async_trait]
impl SplitBatchTransport for StatusRelay {
    async fn broadcast_pair(&self, _: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        Err(Error::DapiClientError(DapiClientError::Transport(
            TransportError::Grpc(self.0.clone()),
        )))
    }
}

#[tokio::test]
async fn should_refresh_stopped_keys_after_an_indexed_split_refusal() {
    refresh_stopped_keys_after_an_indexed_split_refusal(false).await;
}

/// The SDK reads the switches for a custom relay too: the relay cannot do it itself.
#[tokio::test]
async fn should_refresh_stopped_keys_after_a_custom_relay_refusal() {
    refresh_stopped_keys_after_an_indexed_split_refusal(true).await;
}

async fn refresh_stopped_keys_after_an_indexed_split_refusal(custom_relay: bool) {
    let mut sdk = sdk(0).await;
    let switch = EmergencySwitch::KeyTypeEcdsaSecp256k1;
    let time = 1_800_000_000_000;
    let paused = EmergencySwitchStatus::default()
        .advance(1, 4, time, sdk.version())
        .unwrap();
    sdk.mock().set_response_time_ms(time);
    sdk.mock()
        .expect_fetch(
            EmergencySwitchStatusesQuery,
            Some(EmergencySwitchStatuses([(switch, paused)].into())),
        )
        .await
        .unwrap();
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let request = intent.attempts()[0]
        .raw()
        .broadcast_request_for_state_transition()
        .unwrap();
    let cause = ConsensusError::from(StateTransitionRefusedByEmergencySwitchError::new(
        switch,
        Some(time + 3_600_000),
    ));
    let mut status = Status::invalid_argument("refused");
    status
        .metadata_mut()
        .insert("dash-batch-item-index", "1".parse().unwrap());
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(
            &cause
                .serialize_to_bytes_with_platform_version(sdk.version())
                .unwrap(),
        ),
    );
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Err(refused(status.clone(), false)))
        .unwrap();
    assert!(sdk.stopped_key_types().is_empty());
    let relay = StatusRelay(status);
    let relay = custom_relay.then_some(&relay as &dyn SplitBatchTransport);
    let error = intent.submit(&signer, None, relay).await.unwrap_err();
    assert_eq!(
        sdk.mock_dapi().lock().await.request_count(&request),
        usize::from(!custom_relay)
    );
    assert!(
        matches!(error, BatchError::Refused(ref refusal) if refusal.item_index == Some(1)),
        "{error:?}"
    );
    assert!(sdk.stopped_key_types().contains(KeyType::ECDSA_SECP256K1));
}

#[tokio::test(start_paused = true)]
async fn should_keep_retries_and_fall_back_through_the_default_split_relay() {
    let original = sdk(0).await;
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let legacy = two(u64::MAX)
        .build_at(&original, &key, &signer, None, &version)
        .await
        .unwrap();
    let expected = legacy.attempts()[0]
        .raw()
        .broadcast_request_for_state_transition()
        .unwrap();
    let mut settings = PutSettings::default();
    settings.request_settings.retries = Some(3);
    let mut intent = two(u64::MAX)
        .with_settings(settings)
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let first = intent.attempts()[0]
        .raw()
        .broadcast_request_for_state_transition()
        .unwrap();
    {
        let mut dapi = sdk.mock_dapi().lock().await;
        dapi.expect(&first, &Err(witness_refusal(false))).unwrap();
        dapi.expect(
            &expected,
            &Ok(response(BroadcastStateTransitionResponse {})),
        )
        .unwrap();
    }
    intent.submit(&signer, None, None).await.unwrap();
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.last_request_settings(&first).unwrap().retries, Some(3));
    let retries = dapi
        .last_request_settings(&expected)
        .unwrap()
        .retries
        .unwrap();
    assert_eq!(retries, 3);
    assert_eq!(dapi.request_count(&expected), 1);
    assert_eq!(intent.attempts().len(), 2);
    assert_eq!(intent.attempts()[1].raw(), legacy.attempts()[0].raw());
    drop(dapi);
    let mut cache = Status::already_exists("cached");
    cache
        .metadata_mut()
        .insert("code", "-32000".parse().unwrap());
    let (outcome, sent, _) = retrying_broadcast(
        signed_inside(&intent.attempts()[1]),
        vec![Attempt::Error(cache), Attempt::Success],
        retries,
    )
    .await;
    outcome.unwrap();
    assert_eq!(
        sent,
        vec![expected.state_transition.clone(), expected.state_transition]
    );
    intent
        .submit(&BatchSigner([0; 32]), None, None)
        .await
        .unwrap();
    assert_eq!(intent.attempts().len(), 2);
}

fn transfer_owner(key: &IdentityPublicKey) -> Identity {
    IdentityV0 {
        id: OWNER,
        public_keys: [(17, key.clone())].into(),
        balance: u64::MAX / 2,
        revision: 0,
    }
    .into()
}

#[test]
fn should_reject_unrecognized_transfer_construction_versions() {
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let mut version = version();
    version
        .dpp
        .state_transition_conversion_versions
        .identity_to_identity_transfer_transition = 99;
    assert!(matches!(
        IdentityCreditTransferTransition::prepare_transfer(
            &transfer_owner(&key),
            OTHER,
            1_000_000,
            0,
            &signer,
            Some(&key),
            1,
            &version
        ),
        Err(ProtocolError::UnknownVersionMismatch { received: 99, .. })
    ));
}

#[derive(Debug)]
struct CountingSigner<'a>(&'a BatchSigner, &'a AtomicUsize);

#[async_trait]
impl Signer<IdentityPublicKey> for CountingSigner<'_> {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.sign(key, data).await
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

fn unsigned_transfer() -> StateTransition {
    IdentityCreditTransferTransitionV0 {
        identity_id: OWNER,
        recipient_id: OTHER,
        nonce: 1,
        amount: 1_000_000,
        ..Default::default()
    }
    .into()
}

#[tokio::test]
async fn should_only_resign_a_transfer_after_a_definite_witness_refusal() {
    for uncertain in [false, true] {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(&TEST_PLATFORM_V8)
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(OWNER, Some(IdentityNonceFetcher(0)))
            .await
            .unwrap();
        let (mut key, signer) = signer();
        key.set_purpose(Purpose::TRANSFER);
        let split =
            sign_identity_transition(unsigned_transfer(), &key, &signer, None, sdk.version())
                .await
                .unwrap();
        let legacy =
            sign_identity_transition(unsigned_transfer(), &key, &signer, Some(0), sdk.version())
                .await
                .unwrap();
        let first = split.broadcast_request_for_state_transition().unwrap();
        let fallback = legacy.broadcast_request_for_state_transition().unwrap();
        let wait =
            default_wait_request(if uncertain { &split } else { &legacy }.id(), sdk.version());
        {
            let mut dapi = sdk.mock_dapi().lock().await;
            dapi.expect(&first, &Err(witness_refusal(uncertain)))
                .unwrap();
            dapi.expect(
                &fallback,
                &Ok(response(BroadcastStateTransitionResponse {})),
            )
            .unwrap();
            dapi.expect(
                &wait,
                &Ok(response(WaitForStateTransitionResultResponse::default())),
            )
            .unwrap();
        }
        let count = AtomicUsize::new(0);
        let result = transfer_owner(&key)
            .transfer_credits(
                &sdk,
                OTHER,
                1_000_000,
                Some(&key),
                CountingSigner(&signer, &count),
                None,
            )
            .await;
        assert!(result.unwrap_err().is_state_transition_result_unconfirmed());
        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(count.load(Ordering::SeqCst), if uncertain { 1 } else { 2 });
        assert_eq!(dapi.request_count(&first), 1);
        assert_eq!(dapi.request_count(&fallback), usize::from(!uncertain));
        assert_eq!(dapi.request_count(&wait), 1);
    }
}

#[tokio::test]
async fn should_retain_single_signature_fallback_persistence_and_admission_across_retries() {
    let sdk = SdkBuilder::new_mock()
        .with_version(&TEST_PLATFORM_V8)
        .build()
        .unwrap();
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let mut intent =
        IdentityTransitionIntent::sign(unsigned_transfer(), &key, &signer, None, sdk.version())
            .await
            .unwrap();
    let first = intent
        .current_attempt()
        .broadcast_request_for_state_transition()
        .unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&first, &Err(witness_refusal(false)))
        .unwrap();
    let require = StateTransitionProofGuarantee::AffectedState;
    for _ in 0..2 {
        let result = intent
            .submit_with_before_fallback_send(&sdk, &signer, require, None, |_| async {
                Err(Error::Generic("store failed".into()))
            })
            .await;
        assert!(matches!(result,Err(Error::Generic(ref message)) if message=="store failed"));
    }
    let fallback = intent.current_attempt().clone();
    assert_ne!(fallback.id(), intent.first_attempt().id());
    assert_eq!(fallback.form(), StateTransitionForm::Legacy);
    let request = fallback.broadcast_request_for_state_transition().unwrap();
    let wait = default_wait_request(fallback.id(), sdk.version());
    {
        let mut dapi = sdk.mock_dapi().lock().await;
        assert_eq!(dapi.request_count(&first), 1);
        assert_eq!(dapi.request_count(&request), 0);
        dapi.expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
            .unwrap();
        dapi.expect(
            &wait,
            &Ok(response(WaitForStateTransitionResultResponse::default())),
        )
        .unwrap();
    }
    let error = intent
        .submit_with_before_fallback_send(&sdk, &BatchSigner([0; 32]), require, None, |raw| {
            assert_eq!(raw, &fallback);
            async { Ok(()) }
        })
        .await
        .unwrap_err();
    assert!(error.is_state_transition_result_unconfirmed());
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&request), 1);

    // A second node's refusal cannot rule out delivery before the failed proof wait.
    let cause = ConsensusError::from(IdentityInsufficientBalanceError::new(OWNER, 1, 100));
    let mut status = Status::invalid_argument("insufficient balance");
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(
            &cause
                .serialize_to_bytes_with_platform_version(sdk.version())
                .unwrap(),
        ),
    );
    {
        let mut dapi = sdk.mock_dapi().lock().await;
        assert!(dapi.remove(&request));
        dapi.expect(&request, &Err(refused(status, false))).unwrap();
    }
    let error = intent
        .submit_with_before_fallback_send(&sdk, &BatchSigner([0; 32]), require, None, |_| async {
            panic!("already persisted")
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::StateTransitionResultUnconfirmed(inner)
        if inner.is_definite_consensus_refusal()),
        "{error:?}"
    );
    assert_eq!(intent.current_attempt(), &fallback);
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&wait), 1);
}

#[tokio::test]
async fn should_check_single_signature_size_before_prompting_the_signer() {
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let count = AtomicUsize::new(0);
    let error = sign_identity_transition(
        unsigned_transfer(),
        &key,
        &CountingSigner(&signer, &count),
        Some(1),
        &TEST_PLATFORM_V8,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)));
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_discover_the_codec_before_replaying_a_retained_split_pair() {
    let legacy = PlatformVersion::get(15).unwrap();
    let active = PlatformVersion::latest();
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let raw = sign_identity_transition(unsigned_transfer(), &key, &signer, None, active)
        .await
        .unwrap();
    let request = raw.broadcast_request_for_state_transition().unwrap();
    // The replay waits at the version it discovers
    let wait = default_wait_request(raw.id(), active);
    enum Replay {
        Broadcast,
        Wait,
        BroadcastAndWait,
    }
    for mode in [Replay::Broadcast, Replay::Wait, Replay::BroadcastAndWait] {
        let mut sdk = SdkBuilder::new_mock()
            .with_initial_version(legacy)
            .build()
            .unwrap();
        expect_epoch_refresh(&mut sdk).await;
        sdk.mock()
            .set_response_protocol_version(active.protocol_version);
        {
            let mut dapi = sdk.mock_dapi().lock().await;
            dapi.expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
                .unwrap();
            dapi.expect(
                &wait,
                &Ok(response(WaitForStateTransitionResultResponse::default())),
            )
            .unwrap();
        }
        let require = StateTransitionProofGuarantee::AffectedState;
        match mode {
            Replay::Broadcast => raw.broadcast(&sdk, None).await.unwrap(),
            Replay::Wait => {
                raw.wait_for_outcome(&sdk, require, None).await.unwrap_err();
            }
            Replay::BroadcastAndWait => {
                raw.broadcast_and_wait_for_outcome(&sdk, require, None)
                    .await
                    .unwrap_err();
            }
        }
        assert_eq!(sdk.protocol_version_number(), active.protocol_version);
        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(
            dapi.request_count(&request),
            usize::from(!matches!(mode, Replay::Wait))
        );
        assert_eq!(
            dapi.request_count(&wait),
            usize::from(!matches!(mode, Replay::Broadcast))
        );
    }
    let mut pinned = SdkBuilder::new_mock().with_version(legacy).build().unwrap();
    expect_epoch_refresh(&mut pinned).await;
    pinned
        .mock()
        .set_response_protocol_version(active.protocol_version);
    raw.broadcast(&pinned, None).await.unwrap_err();
    assert_eq!(pinned.protocol_version_number(), legacy.protocol_version);
    assert_eq!(pinned.mock_dapi().lock().await.request_count(&request), 0);
}

#[tokio::test]
async fn should_keep_the_construction_version_for_identity_fallback() {
    let sdk = sdk(0).await;
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let mut intent =
        IdentityTransitionIntent::sign(unsigned_transfer(), &key, &signer, None, &TEST_PLATFORM_V8)
            .await
            .unwrap();
    let request = intent
        .first_attempt()
        .broadcast_request_for_state_transition()
        .unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Err(witness_refusal(false)))
        .unwrap();
    let error = intent
        .submit_with_before_fallback_send(
            &sdk,
            &signer,
            StateTransitionProofGuarantee::AffectedState,
            None,
            |_| async { Err(Error::Generic("stored".into())) },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error,Error::Generic(ref m) if m=="stored"),
        "{error:?}"
    );
    assert_eq!(intent.current_attempt().form(), StateTransitionForm::Legacy);
}

#[tokio::test]
async fn should_remember_uncertain_identity_dispatch_before_a_later_witness_refusal() {
    for cancelled in [false, true] {
        let sdk = SdkBuilder::new_mock()
            .with_version(&TEST_PLATFORM_V8)
            .build()
            .unwrap();
        let (mut key, signer) = signer();
        key.set_purpose(Purpose::TRANSFER);
        let count = AtomicUsize::new(0);
        let signer = CountingSigner(&signer, &count);
        let mut intent = IdentityTransitionIntent::sign(
            unsigned_transfer(),
            &key,
            &signer,
            None,
            &TEST_PLATFORM_V8,
        )
        .await
        .unwrap();
        let request = intent
            .first_attempt()
            .broadcast_request_for_state_transition()
            .unwrap();
        let require = StateTransitionProofGuarantee::AffectedState;
        let hook = |_: &RawStateTransition| async { Ok(()) };
        if cancelled {
            let _lock = sdk.mock_dapi().lock().await;
            let mut submit = Box::pin(
                intent.submit_with_before_fallback_send(&sdk, &signer, require, None, hook),
            );
            assert!(futures::poll!(&mut submit).is_pending());
        } else {
            sdk.mock_dapi()
                .lock()
                .await
                .expect(
                    &request,
                    &Err(refused(Status::deadline_exceeded("timeout"), true)),
                )
                .unwrap();
            let error = intent
                .submit_with_before_fallback_send(&sdk, &signer, require, None, hook)
                .await
                .unwrap_err();
            assert!(error.is_state_transition_result_unconfirmed());
            assert!(sdk.mock_dapi().lock().await.remove(&request));
        }
        sdk.mock_dapi()
            .lock()
            .await
            .expect(&request, &Err(witness_refusal(false)))
            .unwrap();
        let error = intent
            .submit_with_before_fallback_send(&sdk, &signer, require, None, hook)
            .await
            .unwrap_err();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(intent.current_attempt(), intent.first_attempt());
        assert!(error.is_state_transition_result_unconfirmed());
    }
}

struct TimedOutRelay;

#[async_trait]
impl SplitBatchTransport for TimedOutRelay {
    async fn broadcast_pair(&self, _: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        Err(Error::DapiClientError(DapiClientError::Transport(
            TransportError::Grpc(Status::deadline_exceeded("uncertain delivery")),
        )))
    }
}

struct StalledRelay;
#[async_trait]
impl SplitBatchTransport for StalledRelay {
    async fn broadcast_pair(&self, _: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn should_remember_uncertain_batch_dispatch_before_a_later_witness_refusal() {
    for relay in [
        None,
        Some(&TimedOutRelay as &dyn SplitBatchTransport),
        Some(&StalledRelay),
    ] {
        let sdk = sdk(0).await;
        let version = version();
        let (key, signer) = signer();
        let mut intent = two(u64::MAX)
            .with_verified_max_witness_bytes(9999)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        if let Some(relay) = relay {
            let mut submit = Box::pin(intent.submit(&signer, None, Some(relay)));
            if let std::task::Poll::Ready(result) = futures::poll!(&mut submit) {
                assert!(
                    matches!(result, Err(BatchError::Sdk(e)) if e.is_state_transition_result_unconfirmed())
                );
            }
        } else {
            let first = intent.attempts()[0]
                .raw()
                .broadcast_request_for_state_transition()
                .unwrap();
            sdk.mock_dapi()
                .lock()
                .await
                .expect(
                    &first,
                    &Err(refused(Status::deadline_exceeded("timeout"), true)),
                )
                .unwrap();
            assert!(
                matches!(intent.submit(&signer, None, None).await, Err(BatchError::Sdk(e)) if e.is_state_transition_result_unconfirmed())
            );
        }
        let error = intent
            .submit(&signer, None, Some(&Forbidden(AtomicUsize::new(0))))
            .await
            .unwrap_err();
        assert_eq!(intent.attempts().len(), 1);
        assert!(matches!(error, BatchError::Sdk(e) if e.is_state_transition_result_unconfirmed()));
    }
}

/// A relay whose node answers that Drive failed to evaluate the CheckTx of the pair.
struct FailedCheckTxRelay;

#[async_trait]
impl SplitBatchTransport for FailedCheckTxRelay {
    async fn broadcast_pair(&self, _: &RawStateTransition, _: PutSettings) -> Result<(), Error> {
        Err(
            DapiClientError::Transport(TransportError::Grpc(failed_check_tx("drive failed")))
                .into(),
        )
    }
}

/// A failed CheckTx is one node's word: it leaves the batch unresolved, on the split relay and
/// on the legacy fallback, whether or not the batch was sent before.
#[tokio::test]
async fn should_keep_a_batch_unresolved_when_a_failed_check_tx_follows_a_possible_delivery() {
    for (legacy, delivered_before) in [(false, false), (false, true), (true, false), (true, true)] {
        let sdk = sdk(0).await;
        let version = version();
        let (key, signer) = signer();
        let witness_limit = if legacy { 0 } else { 9999 };
        let mut intent = two(u64::MAX)
            .with_verified_max_witness_bytes(witness_limit)
            .build_at(&sdk, &key, &signer, None, &version)
            .await
            .unwrap();
        let request = intent.attempts()[0]
            .raw()
            .broadcast_request_for_state_transition()
            .unwrap();
        if delivered_before {
            if legacy {
                let mut dapi = sdk.mock_dapi().lock().await;
                dapi.expect(
                    &request,
                    &Err(refused(Status::deadline_exceeded("timeout"), true)),
                )
                .unwrap();
                drop(dapi);
                assert!(intent.submit(&signer, None, None).await.is_err());
                assert!(sdk.mock_dapi().lock().await.remove(&request));
            } else {
                assert!(intent
                    .submit(&signer, None, Some(&TimedOutRelay))
                    .await
                    .is_err());
            }
        }
        let result = if legacy {
            sdk.mock_dapi()
                .lock()
                .await
                .expect(
                    &request,
                    &Err(refused(failed_check_tx("drive failed"), false)),
                )
                .unwrap();
            intent.submit(&signer, None, None).await
        } else {
            intent
                .submit(&signer, None, Some(&FailedCheckTxRelay))
                .await
        };
        let Err(BatchError::Sdk(error)) = result else {
            panic!("expected the broadcast to fail: {result:?}");
        };
        assert!(
            error.is_state_transition_result_unconfirmed(),
            "legacy {legacy}, delivered before {delivered_before}: {error:?}"
        );
        assert_eq!(intent.attempts().len(), 1);
        assert!(!intent.is_resolved());
    }
}

enum PriorLegacyDispatch {
    None,
    Accepted,
    TimedOut,
    Cancelled,
}

#[test_case::test_case(0, PriorLegacyDispatch::None; "first legacy refusal")]
#[test_case::test_case(1024, PriorLegacyDispatch::None; "first fallback refusal")]
#[test_case::test_case(0, PriorLegacyDispatch::Accepted; "accepted legacy")]
#[test_case::test_case(1024, PriorLegacyDispatch::Accepted; "accepted fallback")]
#[test_case::test_case(1024, PriorLegacyDispatch::TimedOut; "timed out fallback")]
#[test_case::test_case(0, PriorLegacyDispatch::Cancelled; "cancelled legacy dispatch")]
#[tokio::test]
async fn should_classify_legacy_batch_refusal_by_admission_history(
    witness_limit: u64,
    prior: PriorLegacyDispatch,
) {
    let version = version();
    let (key, signer) = signer();
    let template = sdk(0).await;
    let legacy = two(u64::MAX)
        .with_verified_max_witness_bytes(0)
        .build_at(&template, &key, &signer, None, &version)
        .await
        .unwrap();
    let request = legacy.attempts()[0]
        .raw()
        .broadcast_request_for_state_transition()
        .unwrap();
    let sdk = sdk(0).await;
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(witness_limit)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let relay = Forbidden(AtomicUsize::new(0));
    match prior {
        PriorLegacyDispatch::None => {}
        PriorLegacyDispatch::Cancelled => {
            let _lock = sdk.mock_dapi().lock().await;
            let mut submit = Box::pin(intent.submit(&signer, None, Some(&relay)));
            assert!(futures::poll!(&mut submit).is_pending());
        }
        PriorLegacyDispatch::Accepted | PriorLegacyDispatch::TimedOut => {
            let accepted = matches!(prior, PriorLegacyDispatch::Accepted);
            let reply = if accepted {
                Ok(response(BroadcastStateTransitionResponse {}))
            } else {
                Err(refused(Status::deadline_exceeded("timeout"), true))
            };
            sdk.mock_dapi()
                .lock()
                .await
                .expect(&request, &reply)
                .unwrap();
            let result = intent.submit(&signer, None, Some(&relay)).await;
            if accepted {
                result.unwrap();
            } else {
                assert!(
                    matches!(result, Err(BatchError::Sdk(e)) if e.is_state_transition_result_unconfirmed())
                );
            }
            assert!(sdk.mock_dapi().lock().await.remove(&request));
        }
    }

    let cause = ConsensusError::from(BatchDocumentEraseError::new(1));
    let mut status = Status::invalid_argument("refused");
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(
            &cause
                .serialize_to_bytes_with_platform_version(sdk.version())
                .unwrap(),
        ),
    );
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Err(refused(status, false)))
        .unwrap();
    let error = intent
        .submit(&signer, None, Some(&relay))
        .await
        .unwrap_err();
    if matches!(prior, PriorLegacyDispatch::None) {
        assert!(matches!(error, BatchError::Refused(_)), "{error:?}");
    } else {
        let BatchError::Sdk(error) = error else {
            panic!("{error:?}");
        };
        assert!(
            matches!(*error, Error::StateTransitionResultUnconfirmed(inner)
            if inner.is_definite_consensus_refusal())
        );
    }
    assert_eq!(
        relay.0.load(Ordering::SeqCst),
        usize::from(witness_limit > 0)
    );
    assert_eq!(
        intent.attempts().last().unwrap().raw(),
        legacy.attempts()[0].raw()
    );
}

#[tokio::test]
async fn should_preserve_unconfirmed_indexed_batch_refusals() {
    let sdk = sdk(0).await;
    let version = version();
    let (key, signer) = signer();
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    let request = intent.attempts()[0]
        .raw()
        .broadcast_request_for_state_transition()
        .unwrap();
    let cause = ConsensusError::from(BatchDocumentEraseError::new(1));
    let mut status = Status::invalid_argument("indexed");
    status
        .metadata_mut()
        .insert("dash-batch-item-index", "1".parse().unwrap());
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(
            &cause
                .serialize_to_bytes_with_platform_version(sdk.version())
                .unwrap(),
        ),
    );
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Err(refused(status, true)))
        .unwrap();
    assert!(
        matches!(intent.submit(&signer, None, None).await, Err(BatchError::Sdk(e)) if e.is_state_transition_result_unconfirmed())
    );
}

#[tokio::test]
async fn should_replay_after_a_proved_epoch_probe_even_when_confirmation_fails() {
    let legacy = PlatformVersion::get(15).unwrap();
    let active = PlatformVersion::latest();
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(legacy)
        .build()
        .unwrap();
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let raw = sign_identity_transition(unsigned_transfer(), &key, &signer, None, active)
        .await
        .unwrap();

    // Only the genesis probe has an answer. Its proved metadata suffices to
    // select the codec even though the current epoch cannot be confirmed.
    let protocol_version = active.protocol_version;
    sdk.mock().set_response_protocol_version(protocol_version);
    sdk.mock()
        .expect_fetch(
            current_epoch_probe_query(),
            Some(ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
                index: 0,
                first_block_time: 0,
                first_block_height: 0,
                first_core_block_height: 0,
                fee_multiplier_permille: 0,
                protocol_version,
            })),
        )
        .await
        .unwrap();
    let version = sdk.retained_submission_version(&raw, None).await;
    assert_eq!(sdk.protocol_version_number(), protocol_version);
    assert_eq!(version.unwrap().protocol_version, protocol_version);
}

#[tokio::test]
async fn should_replay_with_the_signing_version_for_batch_wait_requests() {
    let sdk = sdk(0).await;
    let (key, signer) = signer();
    let mut signing_version = version();
    signing_version
        .drive
        .methods
        .prove
        .prove_batch_state_transition = None;
    let mut intent = two(u64::MAX)
        .with_verified_max_witness_bytes(9999)
        .build_at(&sdk, &key, &signer, None, &signing_version)
        .await
        .unwrap();
    let raw = intent.attempts()[0].raw().clone();
    let request = raw.broadcast_request_for_state_transition().unwrap();
    let wait = raw.wait_for_state_transition_result_request().unwrap();
    {
        let mut dapi = sdk.mock_dapi().lock().await;
        dapi.expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
            .unwrap();
        dapi.expect(
            &wait,
            &Ok(response(WaitForStateTransitionResultResponse::default())),
        )
        .unwrap();
    }
    // The empty answer cannot establish execution. Count the V0 requests to
    // distinguish the signing version from the SDK's V1 receipt policy.
    intent.wait().await.unwrap_err();
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&wait), 1);
    let require = StateTransitionProofGuarantee::AffectedState;
    sdk.wait_for_raw_outcome_in_version(&raw, require, None, &signing_version)
        .await
        .unwrap_err();
    sdk.broadcast_and_wait_raw_in_version(&raw, require, None, &signing_version)
        .await
        .unwrap_err();
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.request_count(&request), 1);
    assert_eq!(dapi.request_count(&wait), 3);
}

#[tokio::test]
async fn should_replay_with_the_signing_limits_on_an_explicit_sdk_relay() {
    let sdk = sdk(0).await;
    let (mut key, signer) = signer();
    key.set_purpose(Purpose::TRANSFER);
    let raw = sign_identity_transition(unsigned_transfer(), &key, &signer, None, &TEST_PLATFORM_V8)
        .await
        .unwrap();
    let request = raw.broadcast_request_for_state_transition().unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Ok(response(BroadcastStateTransitionResponse {})))
        .unwrap();
    let relay: &dyn SplitBatchTransport = &sdk;
    let mut limited = TEST_PLATFORM_V8;
    limited.system_limits.max_state_transition_size = raw.transaction.len() as u64 - 1;
    relay
        .broadcast_pair_in_version(&raw, PutSettings::default(), &limited)
        .await
        .unwrap_err();
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&request), 0);
    relay
        .broadcast_pair_in_version(&raw, PutSettings::default(), &TEST_PLATFORM_V8)
        .await
        .unwrap();
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&request), 1);
}

#[tokio::test]
async fn should_wait_for_a_receipt_after_nonce_discovery_without_changing_the_signed_attempt() {
    let initial = PlatformVersion::get(15).unwrap();
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(initial)
        .build()
        .unwrap();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    sdk.mock()
        .set_response_protocol_version(PlatformVersion::latest().protocol_version);
    sdk.mock()
        .expect_fetch((OWNER, CONTRACT), Some(IdentityContractNonceFetcher(0)))
        .await
        .unwrap();
    let (key, signer) = signer();
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(mint(0, Some(OWNER)))
        .build(&sdk, &key, &signer, None)
        .await
        .unwrap();
    assert_eq!(
        sdk.protocol_version_number(),
        PlatformVersion::latest().protocol_version
    );
    assert_eq!(intent.protocol_version(), initial.protocol_version);
    let attempt = &intent.attempts()[0];
    let signed = attempt.raw().clone();
    answer(&sdk, attempt, refusal(attempt, true)).await;
    assert!(matches!(intent.wait().await, Err(BatchError::Refused(_))));
    assert_eq!(intent.resolution().unwrap().0, signed.id());
    assert_eq!(intent.attempts()[0].raw(), &signed);
}

/// A batch intent that stops after one attempt, so a refused answer ends its wait.
async fn one_attempt_intent<'s>(sdk: &'s Sdk, version: &'s PlatformVersion) -> BatchIntent<'s> {
    let (key, signer) = signer();
    two(u64::MAX)
        .with_settings(PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        })
        .build_at(sdk, &key, &signer, None, version)
        .await
        .unwrap()
}

/// [`refusal`] with its consensus detail (`with_detail`) or without it, and with the state of
/// the batch's keys at the block before the receipt's block and at that block, the two proofs
/// naming those blocks as an honest node's do.
fn refusal_with_pair(
    attempt: &BatchAttempt,
    with_detail: bool,
) -> WaitForStateTransitionResultResponseV1 {
    let mut wait = refusal(attempt, true);
    if !with_detail {
        let Some(WaitResult::Error(error)) = wait.result.as_mut() else {
            unreachable!("a refusal")
        };
        error.data.clear();
    }
    let block = wait
        .transaction_receipt
        .as_ref()
        .and_then(|receipt| receipt.block_proof.as_ref())
        .unwrap();
    let (before, after) = state_proofs_around(block);
    let metadata_at = |height| ResponseMetadata {
        height,
        chain_id: CHAIN_ID.into(),
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    };
    wait.state_before_block = Some(StateBeforeBlockInResponse {
        proof: Some(before),
        metadata: Some(metadata_at(41)),
    });
    wait.state_after_block = Some(StateAfterBlock {
        proof: Some(after),
        metadata: Some(metadata_at(42)),
    });
    wait
}

/// The pair the stubbed reader returns for a refused batch: the owner's balance and the batch's
/// keys at block 41 and block 42.
fn batch_refusal_pair() -> RefusalStateAroundBlock {
    let side = |height, balance| StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedBatchFinalState(snapshot()),
        owner_balance: Some(balance),
        metadata: ResponseMetadata {
            height,
            chain_id: CHAIN_ID.into(),
            ..Default::default()
        },
        proof: Default::default(),
    };
    RefusalStateAroundBlock {
        before: side(41, 10_000),
        after: side(42, 9_877),
    }
}

/// Stub the reading of the two state proofs of the pair `attempt`'s wait carries.
async fn stub_refusal_state(sdk: &Sdk, attempt: &BatchAttempt, state: RefusalStateVerification) {
    let submission = TransitionSubmission::from_request(
        attempt.transition().transition(),
        attempt
            .raw()
            .broadcast_request_for_state_transition()
            .unwrap(),
    );
    sdk.stub_mock_refusal_state(submission.id(), state).await;
}

/// The receipt and the pair of a refused batch, whichever form of refusal its wait returns.
fn batch_refusal_proof(
    error: &BatchError,
) -> (
    Option<VerifiedTransactionReceipt>,
    Option<&RefusalStateAroundBlock>,
) {
    match error {
        BatchError::Refused(refusal) => (refusal.receipt, refusal.state_around_block.as_deref()),
        BatchError::MissingDetail {
            receipt,
            state_around_block,
            ..
        } => (*receipt, state_around_block.as_deref()),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A refused batch whose answer carries its receipt and the pair around its block returns both
/// through its intent's wait, in the refusal form with the node's detail and in the one
/// without it: the pair is read once, beside the receipt, and joined to the refusal where any
/// other refusal's is. The refusal's `Display` names the pair's blocks, not its proofs.
#[tokio::test]
async fn should_return_the_receipt_and_both_sides_of_a_refused_batch_through_its_intent() {
    for with_detail in [true, false] {
        let sdk = sdk(0).await;
        let version = version();
        let mut intent = one_attempt_intent(&sdk, &version).await;
        let attempt = &intent.attempts()[0];
        answer(&sdk, attempt, refusal_with_pair(attempt, with_detail)).await;
        stub_refusal_state(
            &sdk,
            attempt,
            RefusalStateVerification::Verified(Box::new(batch_refusal_pair())),
        )
        .await;

        let error = intent.wait().await.unwrap_err();

        assert_eq!(
            matches!(error, BatchError::Refused(_)),
            with_detail,
            "{error:?}"
        );
        let (receipt, state) = batch_refusal_proof(&error);
        assert_eq!(
            receipt,
            Some(VerifiedTransactionReceipt {
                block_height: 42,
                code: 10431,
                gas_used: 123
            })
        );
        assert_eq!(state, Some(&batch_refusal_pair()));
        assert!(intent.resolution().is_some());
        if with_detail {
            assert!(
                error
                    .to_string()
                    .contains("before_height: 41, after_height: 42"),
                "{error}"
            );
        }
    }
}

/// A refused batch whose answer carries its receipt and no pair, or a pair this SDK does not
/// read, returns the receipt and no pair, in both refusal forms.
#[tokio::test]
async fn should_return_a_refused_batch_with_its_receipt_and_no_pair_when_none_is_read() {
    for with_detail in [true, false] {
        for carried in [false, true] {
            let sdk = sdk(0).await;
            let version = version();
            let mut intent = one_attempt_intent(&sdk, &version).await;
            let attempt = &intent.attempts()[0];
            let mut wait = refusal_with_pair(attempt, with_detail);
            if carried {
                stub_refusal_state(&sdk, attempt, RefusalStateVerification::NotReadable).await;
            } else {
                wait.state_before_block = None;
                wait.state_after_block = None;
            }
            answer(&sdk, attempt, wait).await;

            let error = intent.wait().await.unwrap_err();

            let (receipt, state) = batch_refusal_proof(&error);
            assert_eq!(receipt.map(|receipt| receipt.block_height), Some(42));
            assert_eq!(state, None, "detail {with_detail}, carried {carried}");
        }
    }
}

/// A pair that does not verify fails a batch intent's wait as a whole: no refusal, receipt or
/// pair is returned, and the intent is not resolved by it. The real reader refuses the test
/// proofs, which hold no state.
#[tokio::test]
async fn should_fail_a_batch_intents_wait_when_the_pair_of_its_refusal_does_not_verify() {
    let sdk = sdk(0).await;
    let version = version();
    let mut intent = one_attempt_intent(&sdk, &version).await;
    let attempt = &intent.attempts()[0];
    answer(&sdk, attempt, refusal_with_pair(attempt, true)).await;

    let error = intent.wait().await.unwrap_err();

    let BatchError::Sdk(error) = error else {
        panic!("expected the answer to fail, got {error:?}")
    };
    let error = match *error {
        Error::NoAvailableAddressesToRetry(inner) => *inner,
        error => error,
    };
    assert!(
        matches!(
            error,
            Error::Proof(drive_proof_verifier::Error::ResponseDecodeError { .. })
        ),
        "{error:?}"
    );
    assert!(intent.resolution().is_none());
}

mod refused_batches;
