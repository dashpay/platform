use super::*;
use crate::runtime::runtime;
use crate::test_fixtures::{mock_manager_over, noop_persister, refusing_signer};
use crate::types::platform_wallet_string_free;
use dash_context_provider::MockContextProvider;
use dash_sdk::dapi_client::transport::TransportRequest;
use dash_sdk::dapi_client::{DumpData, ExecutionResponse};
use dash_sdk::dapi_grpc::platform::v0::get_blocks_request::{self, GetBlocksRequestV0};
use dash_sdk::dapi_grpc::platform::v0::get_blocks_response::{
    self, get_blocks_response_v0::Block, GetBlocksResponseV0,
};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
    GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion,
};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{
    Committed, Status,
};
use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_response::{
    GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion,
};
use dash_sdk::dapi_grpc::platform::v0::{
    GetBlocksRequest, GetBlocksResponse, GetRecentStateTransitionStatusRequest,
    GetRecentStateTransitionStatusResponse,
};
use dash_sdk::dapi_grpc::Message;
use dash_sdk::platform::transition::batch::{BatchError, BatchRefusal, VerifiedTransactionReceipt};
use dash_sdk::platform::transition::broadcast::{
    StateBeforeBlockVerification, StateTransitionWaitResult,
};
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
use dash_sdk::{Sdk, SdkBuilder};
use dpp::consensus::basic::document::BatchDocumentEraseError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::consensus::state::document::document_action_not_permitted_error::{DocumentActionNotPermittedError,DocumentActionRefusal};
use rs_sdk_ffi::consensus_error_detail_c_string;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::DataContractFactory;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{platform_value, BinaryData};
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionInForm};
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_wallet::wallet::identity::network::{
    InMemoryPendingBatchStore, PendingBatch, PendingBatchAttempt, PendingBatchStore, ReservedNonces,
};
use platform_wallet::PaymentDelivery;
use rs_sdk_ffi::batch_failure_to_json;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::Arc;

const OWNER: [u8; 32] = [0xB2; 32];
const CONTRACT: Identifier = Identifier::new([3; 32]);

fn attempt(transaction: Vec<u8>, witness: Option<Vec<u8>>) -> PendingBatchAttempt {
    let raw = RawStateTransition {
        transaction,
        witness,
    };
    PendingBatchAttempt {
        id: raw.id(),
        transaction: raw.transaction,
        witness: raw.witness,
    }
}

fn record(state: PendingBatchState) -> PendingBatch {
    let first = attempt(vec![0xff, 1], Some(vec![2]));
    PendingBatch {
        protocol_version: None,
        intent_id: first.id,
        wallet_id: [0; 32],
        identity_id: Identifier::new(OWNER),
        attempts: vec![first, attempt(vec![0, 1], None)],
        first_contract: CONTRACT,
        nonces: vec![ReservedNonces {
            contract_id: CONTRACT,
            first: 1,
            last: 2,
        }],
        notes_spent_elsewhere: vec![[9; 32]],
        refused_on_arrival: false,
        state,
    }
}

const PAID: VerifiedTransactionReceipt = VerifiedTransactionReceipt {
    block_height: 42,
    code: 10431,
    gas_used: 7,
};

#[test]
fn should_write_the_wallets_record_of_a_batch() {
    let contract = CONTRACT.to_string(Encoding::Base58);
    let batch = record(PendingBatchState::Unresolved);
    let first = batch.attempts[0].raw().id();
    let second = batch.attempts[1].raw().id();
    let unresolved = pending_batch_to_json(&batch);
    assert_eq!(unresolved["intent_id"], hex::encode(first));
    assert_eq!(unresolved["state"], json!({"type": "unresolved", "tag": 0}));
    assert_eq!(unresolved["may_still_execute"], true);
    assert_eq!(unresolved["never_sent"], false);
    assert_eq!(
        unresolved["attempts"],
        json!([
            {"id": hex::encode(first), "form": "split", "transaction": "ff01", "witness": "02"},
            {"id": hex::encode(second), "form": "legacy", "transaction": "0001", "witness": null},
        ])
    );
    assert_eq!(
        unresolved["held_nonces"],
        json!([{"contract_id": contract, "first": 1, "last": 2}])
    );
    assert_eq!(unresolved["consumed_nonces"], json!([]));
    assert_eq!(
        unresolved["notes_spent_elsewhere"],
        json!([hex::encode([9u8; 32])])
    );

    let paid = pending_batch_to_json(&record(PendingBatchState::Included {
        attempt_id: second,
        receipt: PAID,
    }));
    assert_eq!(
        paid["state"],
        json!({"type": "included", "tag": 1, "attempt_id": hex::encode(second),
               "receipt": {"block_height": 42, "code": 10431, "gas_used": 7}})
    );
    assert_eq!(paid["may_still_execute"], false);
    assert_eq!(paid["never_sent"], false);
    assert_eq!(paid["held_nonces"], json!([]));
    assert_eq!(
        paid["consumed_nonces"],
        json!([{"contract_id": contract, "nonce": 1}])
    );
    let consumed = pending_batch_to_json(&record(PendingBatchState::FirstNonceConsumed));
    assert_eq!(
        consumed["state"],
        json!({"type": "first_nonce_consumed", "tag": 2})
    );
    assert_eq!(consumed["may_still_execute"], false);
}

/// Every answer comes from the wallet, and the record carries it: a block that refused the
/// batch settles it, while its class stays `MaybeSent`.
#[test]
fn should_carry_the_wallets_answer_on_a_failed_batch_in_its_record() {
    let states = [
        (PendingBatchState::Unresolved, true),
        (
            PendingBatchState::Included {
                attempt_id: record(PendingBatchState::Unresolved).attempts[0].id,
                receipt: PAID,
            },
            false,
        ),
        (PendingBatchState::FirstNonceConsumed, false),
    ];
    for (state, may_still_execute) in states {
        for error in [
            refused(),
            BatchError::from(dash_sdk::Error::Generic("down".into())),
        ] {
            let (envelope, result) = batch_failure(WalletBatchError::Batch {
                error,
                intent: Some(Box::new(record(state))),
            });
            let intent = &envelope.expect("a signed batch is reported")["intent"];
            assert_eq!(intent["may_still_execute"], may_still_execute, "{state:?}");
            assert_eq!(intent["never_sent"], false);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(!result.retryable);
        }
    }
}

/// An SDK error reads as possibly sent on its own. The wallet knows that it stopped before
/// sending, and the code and message stay those of the error.
#[test]
fn should_say_nothing_was_sent_when_the_wallet_stopped_before_sending() {
    let down = || PlatformWalletError::Sdk(dash_sdk::Error::Generic("down".into()));
    let alone = PlatformWalletFFIResult::from(down());
    assert_eq!(
        alone.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    let (envelope, result) = batch_failure(WalletBatchError::Wallet(down()));
    assert_eq!(envelope, None);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert_eq!(result.code, alone.code);
    assert_eq!(unsafe { message(&result) }, unsafe { message(&alone) });

    // A batch that was sent and whose outcome cannot be handed back says so by its class.
    let lost = not_handed_back(PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorSerialization,
        "unwritable",
    ));
    assert_eq!(
        lost.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!lost.retryable);
}

#[test]
fn should_carry_the_detail_of_a_batch_refusal() {
    let error: ConsensusError = DocumentActionNotPermittedError::new(
        Identifier::new([0; 32]),
        "page".into(),
        "replace".into(),
        Identifier::new([1; 32]),
        DocumentActionRefusal::NotPermitted,
    )
    .into();
    let expected = consensus_error_detail_c_string(&error).unwrap();
    let batch = BatchError::Refused(Box::new(BatchRefusal {
        error,
        item_index: Some(0),
        receipt: None,
        state_around_block: None,
    }));
    let result =
        PlatformWalletFFIResult::from_batch_error(batch, (PaymentDelivery::MaybeSent, false));
    assert_eq!(result.consensus_code, 40156);
    assert_eq!(result.consensus_detail(), Some(expected.as_c_str()));
}

fn refused() -> BatchError {
    BatchError::Refused(Box::new(BatchRefusal {
        error: BatchDocumentEraseError::new(1).into(),
        item_index: Some(1),
        receipt: None,
        state_around_block: None,
    }))
}

#[test]
fn should_write_a_failure_with_its_typed_refusal_and_its_record() {
    let pending = record(PendingBatchState::Unresolved);
    let both = batch_failure_to_json(&refused(), Some(pending_batch_to_json(&pending))).unwrap();
    assert_eq!(both["error"]["type"], "refused");
    assert_eq!(both["error"]["item_index"], 1);
    assert_eq!(both["intent"]["state"]["type"], "unresolved");

    let before_signing = batch_failure_to_json(&refused(), None).unwrap();
    assert_eq!(before_signing["intent"], Value::Null);

    // A network failure after the batch was signed has no typed form, and the record says
    // the batch may still execute.
    let network = BatchError::from(dash_sdk::Error::Generic("down".into()));
    let sent = batch_failure_to_json(&network, Some(pending_batch_to_json(&pending))).unwrap();
    assert_eq!(sent["error"], Value::Null);
    assert_eq!(sent["intent"]["held_nonces"][0]["first"], 1);
    assert!(batch_failure_to_json(&network, None).is_none());
}

/// The failure a wallet batch call writes for a refused batch carries the state around its
/// receipt's block, written by rs-sdk-ffi's serializer as for any batch error: the wallet
/// hands the batch intent's error over as it is.
#[test]
fn should_write_the_state_around_a_refused_batchs_block_in_the_wallets_failure() {
    use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_sdk::platform::transition::broadcast::{RefusalStateAroundBlock, StateBeforeBlock};
    use dpp::state_transition::proof_result::VerifiedBatchFinalState;

    let side = |height| StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
            items: vec![],
            batch_entries: vec![],
        }),
        owner_balance: Some(height),
        metadata: ResponseMetadata {
            height,
            ..Default::default()
        },
        proof: Proof::default(),
    };
    let refused = BatchError::Refused(Box::new(BatchRefusal {
        error: BatchDocumentEraseError::new(1).into(),
        item_index: Some(1),
        receipt: Some(VerifiedTransactionReceipt {
            block_height: 42,
            code: 10431,
            gas_used: 9,
        }),
        state_around_block: Some(Box::new(RefusalStateAroundBlock {
            before: side(41),
            after: side(42),
        })),
    }));
    let pending = record(PendingBatchState::Unresolved);
    let (envelope, _) = batch_failure(WalletBatchError::Batch {
        error: refused,
        intent: Some(Box::new(pending)),
    });

    let state = &envelope.unwrap()["error"]["state_around_block"];
    assert_eq!(state["before"]["metadata"]["height"], 41);
    assert_eq!(state["after"]["metadata"]["height"], 42);
    assert_eq!(state["after"]["type"], "verified");
}

#[test]
fn should_keep_the_signed_intent_when_the_wait_has_no_merged_state() {
    let pending = record(PendingBatchState::Unresolved);
    let intent = pending_batch_to_json(&pending);
    let error = batch_outcome_to_json(WalletBatchOutcome {
        result: StateTransitionWaitResult {
            outcome: StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::new(OWNER)),
            ),
            metadata: Default::default(),
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        },
        intent: pending,
    })
    .unwrap_err();
    let (envelope, result) = batch_failure(error);
    assert_eq!(envelope, Some(json!({"error": null, "intent": intent})));
    assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!result.retryable);
}

#[test]
fn should_classify_a_batch_failure_by_whether_it_was_signed() {
    let erase: ConsensusError = BatchDocumentEraseError::new(1).into();
    let unsigned = |error| {
        batch_failure(WalletBatchError::Batch {
            error,
            intent: None,
        })
        .1
    };
    let (_, sent) = batch_failure(WalletBatchError::Batch {
        error: refused(),
        intent: Some(Box::new(record(PendingBatchState::Unresolved))),
    });
    assert_eq!(sent.code, PlatformWalletFFIResultCode::ErrorWalletOperation);
    assert_eq!(sent.consensus_code, erase.code());
    assert_eq!(
        sent.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!sent.retryable);
    // A signed batch Platform refused reads as Platform's refusal; the delivery stays.
    assert!(sent.platform_refusal);

    let local = unsigned(BatchError::InsufficientBalance {
        required: 2,
        found: 1,
    });
    assert_eq!(
        local.code,
        PlatformWalletFFIResultCode::ErrorWalletOperation
    );
    assert_eq!(
        local.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(local.retryable);
    assert!(!local.platform_refusal);

    let strict = unsigned(BatchError::from(dash_sdk::Error::ExecutionNotProved(
        "batch".into(),
    )));
    assert_eq!(
        strict.code,
        PlatformWalletFFIResultCode::ErrorInvalidParameter
    );
    assert_eq!(
        unsafe { message(&strict) },
        "state transition execution was not proved: batch"
    );
}

/// A host signer that holds every key and signs with a fixed signature.
fn signing_signer() -> *mut SignerHandle {
    unsafe extern "C" fn sign(
        _signer: *const c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut c_void,
        completion: rs_sdk_ffi::SignCompletionCallback,
    ) {
        let signature = [7u8; 65];
        completion(
            completion_ctx,
            signature.as_ptr(),
            signature.len(),
            0,
            std::ptr::null(),
        );
    }
    unsafe extern "C" fn can_sign(
        _signer: *const c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
    ) -> bool {
        true
    }
    unsafe { rs_sdk_ffi::dash_sdk_signer_create(sign, can_sign, None) }
}

/// Memory standing in for a database that outlives the process.
#[derive(Default)]
struct DurableStore {
    records: InMemoryPendingBatchStore,
    lookup_failure: Option<LookupFailure>,
}

enum LookupFailure {
    Read,
    Panic,
}

#[async_trait::async_trait]
impl PendingBatchStore for DurableStore {
    fn is_durable(&self) -> bool {
        true
    }

    fn supports_pool_deposits(&self) -> bool {
        false
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        self.records.unresolved_batches().await
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        self.records.store_pending_batch(batch).await
    }

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        self.records
            .set_refused_on_arrival(intent_id, refused_on_arrival)
            .await
    }

    async fn pending_batches(
        &self,
        wallet_id: [u8; 32],
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        match self.lookup_failure {
            Some(LookupFailure::Read) => Err(PlatformWalletError::ShieldedStoreError(
                "read failed".into(),
            )),
            Some(LookupFailure::Panic) => panic!("store panicked"),
            None => self.records.pending_batches(wallet_id, identity_id).await,
        }
    }

    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&StateTransitionInForm],
    ) -> Result<(), PlatformWalletError> {
        self.records.store_signed_batch(batch, transitions).await
    }
}

/// A wallet with a durable store for its batches.
fn durable_wallet_handle(sdk: dash_sdk::Sdk) -> Handle {
    let handle = wallet_handle(sdk);
    PLATFORM_WALLET_STORAGE
        .with_item(handle, |wallet| {
            crate::runtime::runtime()
                .block_on(wallet.set_pending_batch_store(Arc::new(DurableStore::default())))
        })
        .expect("the wallet")
        .expect("a durable store is attached");
    handle
}

/// A wallet whose manager is gone, as every wallet here that attaches its own store.
fn wallet_handle(sdk: dash_sdk::Sdk) -> Handle {
    managed_wallet_handle(sdk).1
}

/// A wallet and the manager it is registered on.
fn managed_wallet_handle(
    sdk: dash_sdk::Sdk,
) -> (
    platform_wallet::PlatformWalletManager<crate::persistence::FFIPersister>,
    Handle,
) {
    let manager = mock_manager_over(sdk, noop_persister());
    let wallet = crate::runtime::runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[9; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("a wallet");
    let key = secp256k1::PublicKey::from_secret_key(
        &secp256k1::SecretKey::from_secret_bytes([4; 32]).expect("a secret key"),
    );
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::new(OWNER),
        public_keys: [(
            1,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: 1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(key.serialize().to_vec()),
                disabled_at: None,
            }),
        )]
        .into_iter()
        .collect(),
        balance: 0,
        revision: 0,
    });
    crate::runtime::runtime().block_on(async {
        let mut wm = wallet.wallet_manager().write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("the wallet's info")
            .identity_manager
            .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
            .expect("the identity");
    });
    (manager, PLATFORM_WALLET_STORAGE.insert(wallet))
}

fn mint(contract: &str) -> Value {
    json!({
        "kind": "token_mint",
        "contract_id": contract,
        "token_position": 0,
        "amount": 100,
        "recipient_id": Identifier::new(OWNER).to_string(Encoding::Base58),
    })
}

unsafe fn message(result: &PlatformWalletFFIResult) -> String {
    CStr::from_ptr(result.message)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn should_refuse_null_and_malformed_inputs_without_panicking() {
    let handle = wallet_handle(dash_sdk::Sdk::new_mock());
    let signer = refusing_signer();
    let contract = CONTRACT.to_string(Encoding::Base58);
    let two = CString::new(json!([mint(&contract), mint(&contract)]).to_string()).unwrap();
    let one = CString::new(json!([mint(&contract)]).to_string()).unwrap();
    let empty = CString::new("[]").unwrap();
    let unknown = CString::new(r#"[{"kind": "contract_create"}]"#).unwrap();
    let invalid_utf8: [u8; 3] = [0xff, 0xfe, 0];
    let mut result_json: *mut c_char = ptr::null_mut();
    let mut error_json: *mut c_char = ptr::null_mut();
    let call = |handle: Handle,
                identity: *const u8,
                items: *const c_char,
                signer: *mut SignerHandle,
                result_json: *mut *mut c_char,
                error_json: *mut *mut c_char| unsafe {
        platform_wallet_batch_execute(handle, identity, items, 0, signer, result_json, error_json)
    };
    let nulls = [
        call(
            handle,
            OWNER.as_ptr(),
            ptr::null(),
            signer,
            &mut result_json,
            &mut error_json,
        ),
        call(
            handle,
            OWNER.as_ptr(),
            two.as_ptr(),
            ptr::null_mut(),
            &mut result_json,
            &mut error_json,
        ),
        call(
            handle,
            OWNER.as_ptr(),
            two.as_ptr(),
            signer,
            ptr::null_mut(),
            &mut error_json,
        ),
        call(
            handle,
            OWNER.as_ptr(),
            two.as_ptr(),
            signer,
            &mut result_json,
            ptr::null_mut(),
        ),
    ];
    for result in nulls {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    for items in [
        empty.as_ptr(),
        unknown.as_ptr(),
        invalid_utf8.as_ptr() as *const c_char,
        one.as_ptr(),
    ] {
        let result = call(
            handle,
            OWNER.as_ptr(),
            items,
            signer,
            &mut result_json,
            &mut error_json,
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "{}",
            unsafe { message(&result) }
        );
        assert!(result_json.is_null());
        assert!(error_json.is_null());
    }
    let identity_null = call(
        handle,
        ptr::null(),
        two.as_ptr(),
        signer,
        &mut result_json,
        &mut error_json,
    );
    assert_ne!(identity_null.code, PlatformWalletFFIResultCode::Success);
    let unknown_wallet = call(
        Handle::MAX,
        OWNER.as_ptr(),
        two.as_ptr(),
        signer,
        &mut result_json,
        &mut error_json,
    );
    assert_ne!(unknown_wallet.code, PlatformWalletFFIResultCode::Success);
    assert!(result_json.is_null() && error_json.is_null());
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_carry_the_typed_refusal_of_a_batch_above_the_cap() {
    // The wallet refuses an oversized batch
    // before a nonce is reserved or anything is signed, and the host reads the typed refusal.
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let contract = DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::new([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned();
    let contract_id = contract.id().to_string(Encoding::Base58);
    crate::runtime::runtime().block_on(async {
        let mut mock = sdk.clone();
        mock.mock()
            .expect_fetch(contract.id(), Some(contract))
            .await
            .unwrap();
        mock.mock()
            .expect_fetch(
                Identifier::new(OWNER),
                Some(1_000_000_000 as IdentityBalance),
            )
            .await
            .unwrap();
    });
    let handle = durable_wallet_handle(sdk);
    let signer = signing_signer();
    let cap = PlatformVersion::latest()
        .system_limits
        .max_transitions_in_documents_batch;
    let items = vec![mint(&contract_id); usize::from(cap) + 1];
    let items = CString::new(json!(items).to_string()).unwrap();
    let mut result_json: *mut c_char = ptr::null_mut();
    let mut error_json: *mut c_char = ptr::null_mut();
    let result = unsafe {
        platform_wallet_batch_execute(
            handle,
            OWNER.as_ptr(),
            items.as_ptr(),
            0,
            signer,
            &mut result_json,
            &mut error_json,
        )
    };
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        "{}",
        unsafe { message(&result) }
    );
    assert_ne!(result.consensus_code, 0);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(result_json.is_null());
    assert!(!error_json.is_null());
    let failure: Value =
        serde_json::from_str(&unsafe { CStr::from_ptr(error_json) }.to_string_lossy()).unwrap();
    assert_eq!(failure["error"]["type"], "refused");
    assert_eq!(failure["error"]["consensus_code"], result.consensus_code);
    assert_eq!(failure["error"]["proved_included_paid"], false);
    assert_eq!(
        failure["intent"],
        Value::Null,
        "refused before it was signed"
    );
    unsafe {
        platform_wallet_string_free(error_json);
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
    }
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_carry_a_signed_batch_whose_record_could_not_be_kept() {
    let unkept = |attempts: usize| {
        let mut intent = record(PendingBatchState::Unresolved);
        intent.attempts.truncate(attempts);
        batch_failure(WalletBatchError::NotStored {
            error: PlatformWalletError::ShieldedStoreError("disk full".into()),
            intent: Box::new(intent),
        })
    };
    // Signed and never sent: the envelope carries the batch, so the host knows of it.
    let (json, result) = unkept(1);
    let json = json.expect("a signed batch is reported");
    assert_eq!(json["error"], Value::Null);
    assert_eq!(
        json["intent"]["intent_id"],
        hex::encode(record(PendingBatchState::Unresolved).intent_id)
    );
    assert_eq!(json["intent"]["state"]["type"], "unresolved");
    assert_eq!(
        json["intent"]["first_contract"],
        CONTRACT.to_string(Encoding::Base58)
    );
    assert_eq!(json["intent"]["never_sent"], true);
    assert_eq!(json["intent"]["may_still_execute"], false);
    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    // Its split attempt was sent before the fallback could not be kept: it may execute.
    let (json, result) = unkept(2);
    let intent = &json.unwrap()["intent"];
    assert_eq!(intent["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(intent["never_sent"], false);
    assert_eq!(intent["may_still_execute"], true);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!result.retryable);
}

#[test]
fn should_answer_a_host_calling_from_inside_a_tokio_runtime() {
    let handle = wallet_handle(dash_sdk::Sdk::new_mock());
    let signer = refusing_signer();
    let contract = CONTRACT.to_string(Encoding::Base58);
    let items = CString::new(json!([mint(&contract), mint(&contract)]).to_string()).unwrap();
    let host = tokio::runtime::Runtime::new().unwrap();
    let result = host.block_on(async {
        let mut result_json: *mut c_char = ptr::null_mut();
        let mut error_json: *mut c_char = ptr::null_mut();
        unsafe {
            platform_wallet_batch_execute(
                handle,
                OWNER.as_ptr(),
                items.as_ptr(),
                0,
                signer,
                &mut result_json,
                &mut error_json,
            )
        }
    });
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorWalletOperation
    );
    assert!(unsafe { message(&result) }.contains("Tokio runtime"));
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_sign_nothing_for_a_wallet_without_a_durable_store() {
    // Shielded support is not configured on the wallet's manager and no store is attached: the
    // batch is refused before its items are read from the network, a nonce is reserved or
    // anything is signed.
    let handle = wallet_handle(dash_sdk::Sdk::new_mock());
    let signer = refusing_signer();
    let contract = CONTRACT.to_string(Encoding::Base58);
    let items = CString::new(json!([mint(&contract), mint(&contract)]).to_string()).unwrap();
    let mut result_json: *mut c_char = ptr::null_mut();
    let mut error_json: *mut c_char = ptr::null_mut();
    let result = unsafe {
        platform_wallet_batch_execute(
            handle,
            OWNER.as_ptr(),
            items.as_ptr(),
            0,
            signer,
            &mut result_json,
            &mut error_json,
        )
    };
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
    );
    assert!(
        unsafe { message(&result) }.contains("durable pending-batch store"),
        "{}",
        unsafe { message(&result) }
    );
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(!result.retryable);
    assert!(result_json.is_null());
    assert!(error_json.is_null(), "nothing was signed: no envelope");
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    PLATFORM_WALLET_STORAGE.remove(handle);
}

fn restart_with(store: Arc<DurableStore>, nonce: u64) -> Handle {
    restart_at(store, nonce, PlatformVersion::latest())
}

/// An SDK whose network answers that `nonce` is the owner's last used one for the contract.
fn sdk_at_nonce(nonce: u64, version: &'static PlatformVersion) -> Sdk {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(version)
        .build()
        .unwrap();
    runtime()
        .block_on(sdk.mock().expect_fetch(
            (Identifier::new(OWNER), CONTRACT),
            Some(IdentityContractNonceFetcher(nonce)),
        ))
        .unwrap();
    sdk.mock().set_response_height(42);
    sdk
}

fn restart_at(store: Arc<DurableStore>, nonce: u64, version: &'static PlatformVersion) -> Handle {
    let handle = wallet_handle(sdk_at_nonce(nonce, version));
    PLATFORM_WALLET_STORAGE
        .with_item(handle, |wallet| {
            runtime()
                .block_on(wallet.set_pending_batch_store(store))
                .unwrap();
        })
        .unwrap();
    handle
}

fn take_json(output: *mut c_char) -> Value {
    assert!(!output.is_null());
    unsafe {
        let value = serde_json::from_slice(CStr::from_ptr(output).to_bytes()).unwrap();
        platform_wallet_string_free(output);
        value
    }
}

fn list_pending(handle: Handle, owner: &[u8; 32]) -> Value {
    let mut output = ptr::null_mut();
    let result = unsafe { platform_wallet_batch_list_pending(handle, owner.as_ptr(), &mut output) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    take_json(output)
}

fn resolve(handle: Handle, intent: [u8; 32]) -> (PlatformWalletFFIResult, Value, Value) {
    let mut output = ptr::null_mut();
    let mut error = ptr::null_mut();
    let result = unsafe {
        platform_wallet_batch_resolve_pending(
            handle,
            OWNER.as_ptr(),
            intent.as_ptr(),
            &mut output,
            &mut error,
        )
    };
    let read = |p: *mut c_char| {
        if p.is_null() {
            Value::Null
        } else {
            take_json(p)
        }
    };
    (result, read(output), read(error))
}

#[test]
fn should_list_only_the_wallet_and_identity_after_restart_and_settle_by_nonce_proof() {
    let store = Arc::new(DurableStore::default());
    let handle = restart_with(store.clone(), 0);
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = PLATFORM_WALLET_STORAGE
        .with_item(handle, |wallet| wallet.wallet_id())
        .unwrap();
    let mut other = batch.clone();
    other.wallet_id = [8; 32];
    other.intent_id = [8; 32];
    runtime().block_on(async {
        store.store_pending_batch(&batch).await.unwrap();
        store.store_pending_batch(&other).await.unwrap();
    });
    PLATFORM_WALLET_STORAGE.remove(handle);

    let restarted = restart_with(store.clone(), 0);
    let expected = pending_batch_to_json(&batch);
    assert_eq!(list_pending(restarted, &OWNER), json!([expected]));
    assert_eq!(list_pending(restarted, &[7; 32]), json!([]));
    let (missing, result, error) = resolve(restarted, other.intent_id);
    assert_eq!(
        missing.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchNotFound
    );
    assert_recovery_failure(&missing);
    assert!(result.is_null() && error.is_null());

    // No status response, and the nonce still usable. The host gets the signed
    // record back even on a failed lookup and the store keeps it for another try.
    let (failure, result, error) = resolve(restarted, batch.intent_id);
    assert_eq!(
        failure.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchResolution
    );
    assert_recovery_failure(&failure);
    assert!(result.is_null());
    assert_eq!(error, json!({"error":null,"intent":expected}));
    assert_eq!(list_pending(restarted, &OWNER), json!([expected]));
    PLATFORM_WALLET_STORAGE.remove(restarted);

    let restarted = restart_with(store.clone(), 1);
    let (settled, result, error) = resolve(restarted, batch.intent_id);
    assert_eq!(
        settled.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        unsafe { message(&settled) }
    );
    assert!(error.is_null());
    assert_eq!(
        settled.payment_delivery,
        PlatformWalletFFIPaymentDelivery::None
    );
    batch.record_first_nonce_consumed();
    assert_eq!(result, pending_batch_to_json(&batch));
    assert_eq!(result["held_nonces"], json!([]));
    assert_eq!(list_pending(restarted, &OWNER), json!([]));
    assert_eq!(
        runtime().block_on(store.unresolved_batches()).unwrap(),
        vec![other]
    );
    PLATFORM_WALLET_STORAGE.remove(restarted);
}

/// The batch calls of a wallet whose manager configured shielded support, with no
/// `platform_wallet_manager_bind_shielded` and no seed: they read the store the manager opened.
#[cfg(feature = "shielded")]
#[test]
fn should_list_and_settle_a_batch_once_shielded_is_configured_with_no_bind() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, handle) = managed_wallet_handle(sdk_at_nonce(1, PlatformVersion::latest()));
    let list_code = || {
        let mut output = ptr::null_mut();
        let result =
            unsafe { platform_wallet_batch_list_pending(handle, OWNER.as_ptr(), &mut output) };
        if !output.is_null() {
            unsafe { platform_wallet_string_free(output) };
        }
        result.code
    };
    assert_eq!(
        list_code(),
        PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
    );

    runtime()
        .block_on(manager.configure_shielded(directory.path().join("shielded.sqlite")))
        .unwrap();
    assert_eq!(list_pending(handle, &OWNER), json!([]));

    let wallet = PLATFORM_WALLET_STORAGE
        .with_item(handle, Clone::clone)
        .unwrap();
    assert!(!runtime().block_on(wallet.is_shielded_bound()));
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = wallet.wallet_id();
    let kept = runtime().block_on(async {
        let store = wallet.pending_batch_store().unwrap();
        store.store_pending_batch(&batch).await.unwrap();
        store
            .pending_batches(batch.wallet_id, batch.identity_id)
            .await
            .unwrap()
    });
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].intent_id, batch.intent_id);
    assert_eq!(
        list_pending(handle, &OWNER),
        json!([pending_batch_to_json(&kept[0])])
    );

    // The network proves the batch's first nonce consumed: the batch is settled by proof.
    let (settled, result, error) = resolve(handle, batch.intent_id);
    assert_eq!(
        settled.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        unsafe { message(&settled) }
    );
    assert!(error.is_null());
    assert_eq!(result["held_nonces"], json!([]));
    assert_eq!(list_pending(handle, &OWNER), json!([]));

    // The handle outlives its manager and keeps the manager's store open for nothing.
    drop(wallet);
    drop(manager);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while list_code() != PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable {
        assert!(
            std::time::Instant::now() < deadline,
            "the store closes with its manager"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    PLATFORM_WALLET_STORAGE.remove(handle);
}

fn mock_answer<R: TransportRequest>(path: &Path, request: R, inner: R::Response) {
    let dump = DumpData::new(
        &request,
        &Ok(ExecutionResponse {
            inner,
            retries: 0,
            address: "http://127.0.0.1:9000".parse().unwrap(),
        }),
    );
    dump.save(&path.join(dump.filename().unwrap())).unwrap();
}

fn mock_status(path: &Path, id: [u8; 32], status: Status) {
    mock_answer(
        path,
        GetRecentStateTransitionStatusRequest {
            version: Some(StatusRequestVersion::V0(
                GetRecentStateTransitionStatusRequestV0 {
                    state_transition_hash: id.to_vec(),
                },
            )),
        },
        GetRecentStateTransitionStatusResponse {
            version: Some(StatusResponseVersion::V0(
                GetRecentStateTransitionStatusResponseV0 {
                    status: Some(status),
                    metadata: None,
                },
            )),
        },
    );
}

#[test]
fn should_resolve_an_included_batch_only_after_a_proved_block() {
    // Synthetic protobuf from drive_proof_verifier::block_proof::fixtures::block_answer
    // at height 42, with one legacy BatchTransitionV1 (OWNER, otherwise default),
    // code 10431, empty result data and gas 7. Only its test quorum verifies it.
    let bytes = hex::decode(include_str!("included_block.hex").trim()).unwrap();
    let block = Block::decode(bytes.as_slice()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(
        path.join(format!("quorum_pubkey-106-{}.json", hex::encode([2u8; 32]))),
        "a355519968b7db86b1ceb2261e179f6cde1a6010b8588e4a1a59eae804c9eed5f3e3d433a69dabb1eb7403c9c2721116",
    )
    .unwrap();
    let mut provider = MockContextProvider::new();
    provider.quorum_keys_dir(Some(path.to_owned()));
    let store = Arc::new(DurableStore::default());
    let handle = restart_with(store.clone(), 1);
    let wallet = PLATFORM_WALLET_STORAGE
        .with_item(handle, Clone::clone)
        .unwrap();
    wallet.sdk().set_context_provider(provider).unwrap();
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = wallet.wallet_id();
    let tx = &block.transactions[0];
    let id = tx.hash.as_slice().try_into().unwrap();
    batch.intent_id = id;
    batch.attempts = vec![PendingBatchAttempt {
        id,
        transaction: tx.state_transition.clone(),
        witness: None,
    }];
    runtime()
        .block_on(store.store_pending_batch(&batch))
        .unwrap();
    mock_status(
        path,
        id,
        Status::Committed(Committed {
            height: 42,
            error: None,
        }),
    );
    mock_answer(
        path,
        GetBlocksRequest {
            version: Some(get_blocks_request::Version::V0(GetBlocksRequestV0 {
                start_height: 42,
                count: 1,
                prove: true,
            })),
        },
        GetBlocksResponse {
            version: Some(get_blocks_response::Version::V0(GetBlocksResponseV0 {
                blocks: vec![block],
            })),
        },
    );
    wallet
        .sdk()
        .clone()
        .mock()
        .load_expectations_sync(path)
        .unwrap();
    let (settled, result, error) = resolve(handle, id);
    assert_eq!(
        settled.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        unsafe { message(&settled) }
    );
    assert!(error.is_null());
    batch.record_inclusion(id, PAID);
    assert_eq!(result, pending_batch_to_json(&batch));
    assert_eq!(result["held_nonces"], json!([]));
    assert_eq!(list_pending(handle, &OWNER), json!([]));
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_keep_an_unresolved_batch_on_a_node_report_alone() {
    let store = Arc::new(DurableStore::default());
    let handle = restart_with(store.clone(), 0);
    let wallet = PLATFORM_WALLET_STORAGE
        .with_item(handle, Clone::clone)
        .unwrap();
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = wallet.wallet_id();
    // Use real transaction IDs so settlement reaches each mocked node report.
    for attempt in &mut batch.attempts {
        attempt.id = attempt.raw().id();
    }
    batch.intent_id = batch.attempts[0].id;
    runtime()
        .block_on(store.store_pending_batch(&batch))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for attempt in &batch.attempts {
        mock_status(dir.path(), attempt.id, Status::Pending(Default::default()));
    }
    wallet
        .sdk()
        .clone()
        .mock()
        .load_expectations_sync(dir.path())
        .unwrap();
    let (status, result, error) = resolve(handle, batch.intent_id);
    assert_eq!(
        status.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        unsafe { message(&status) }
    );
    assert!(error.is_null());
    assert_eq!(result, pending_batch_to_json(&batch));
    assert_eq!(list_pending(handle, &OWNER), json!([result]));
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_guard_pending_batch_inputs_and_report_a_missing_store() {
    let handle = wallet_handle(Sdk::new_mock());
    let mut output = ptr::null_mut();
    let mut error = ptr::null_mut();
    let id = OWNER.as_ptr();
    unsafe {
        let list = platform_wallet_batch_list_pending;
        let settle = platform_wallet_batch_resolve_pending;
        for result in [
            list(handle, ptr::null(), &mut output),
            list(handle, id, ptr::null_mut()),
        ] {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        output = ptr::dangling_mut();
        let no_slot = settle(handle, id, id, &mut output, ptr::null_mut());
        assert!(output.is_null());
        for result in [
            no_slot,
            settle(handle, ptr::null(), id, &mut output, &mut error),
            settle(handle, id, ptr::null(), &mut output, &mut error),
            settle(handle, id, id, ptr::null_mut(), &mut error),
        ] {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            assert_recovery_failure(&result);
        }
        let unknown = settle(u64::MAX, id, id, &mut output, &mut error);
        assert_eq!(unknown.code, PlatformWalletFFIResultCode::NotFound);
        assert_recovery_failure(&unknown);
        assert_eq!(
            list(handle, id, &mut output).code,
            PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
        );
        let missing = settle(handle, id, id, &mut output, &mut error);
        assert_eq!(
            missing.code,
            PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
        );
        assert_recovery_failure(&missing);
        runtime().block_on(async {
            assert_eq!(
                list(handle, id, &mut output).code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            let rejected = settle(handle, id, id, &mut output, &mut error);
            assert_eq!(
                rejected.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert_recovery_failure(&rejected);
        });
    }
    assert!(output.is_null() && error.is_null());
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_pin_pending_batch_codes() {
    use PlatformWalletFFIResultCode::*;
    assert_eq!(ErrorPendingBatchStoreUnavailable as i32, 110);
    assert_eq!(ErrorPendingBatchNotFound as i32, 111);
    assert_eq!(ErrorPendingBatchLookup as i32, 112);
    assert_eq!(ErrorPendingBatchResolution as i32, 113);
}

#[track_caller]
fn assert_recovery_failure(result: &PlatformWalletFFIResult) {
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!result.retryable);
}

#[test]
fn should_preserve_the_record_and_classify_only_resolution_when_lookup_fails() {
    let store = Arc::new(DurableStore {
        lookup_failure: Some(LookupFailure::Read),
        ..Default::default()
    });
    let handle = restart_with(store.clone(), 0);
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = PLATFORM_WALLET_STORAGE
        .with_item(handle, |wallet| wallet.wallet_id())
        .unwrap();
    runtime()
        .block_on(store.store_pending_batch(&batch))
        .unwrap();
    let mut output = ptr::dangling_mut();
    let mut error = ptr::dangling_mut();
    let list = unsafe { platform_wallet_batch_list_pending(handle, OWNER.as_ptr(), &mut output) };
    assert_eq!(
        list.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchLookup
    );
    assert_eq!(
        list.payment_delivery,
        PlatformWalletFFIPaymentDelivery::Unknown
    );
    assert!(output.is_null());
    output = ptr::dangling_mut();
    let result = unsafe {
        platform_wallet_batch_resolve_pending(
            handle,
            OWNER.as_ptr(),
            batch.intent_id.as_ptr(),
            &mut output,
            &mut error,
        )
    };
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchLookup
    );
    assert_recovery_failure(&result);
    assert!(output.is_null() && error.is_null());
    assert_eq!(
        runtime().block_on(store.unresolved_batches()).unwrap(),
        vec![batch]
    );
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_preserve_the_recovery_disposition_on_panic() {
    let store = Arc::new(DurableStore {
        lookup_failure: Some(LookupFailure::Panic),
        ..Default::default()
    });
    let handle = restart_with(store, 0);
    let (result, output, error) = resolve(handle, [1; 32]);
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorPendingBatchResolution
    );
    assert_recovery_failure(&result);
    assert!(output.is_null() && error.is_null());
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_retry_the_stored_pair_after_restart() {
    use dash_sdk::dapi_grpc::platform::v0::{
        BroadcastStateTransitionRequest, BroadcastStateTransitionResponse,
    };
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use dpp::state_transition::StateTransition;

    let store = Arc::new(DurableStore::default());
    let original = restart_at(store.clone(), 0, &TEST_PLATFORM_V8);
    let mut batch = record(PendingBatchState::Unresolved);
    batch.wallet_id = PLATFORM_WALLET_STORAGE
        .with_item(original, |w| w.wallet_id())
        .unwrap();
    let transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: batch.identity_id,
        transitions: vec![],
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![7; 65]),
    }));
    let raw = RawStateTransition::split(
        &transition,
        Some(KeyType::ECDSA_SECP256K1),
        &TEST_PLATFORM_V8,
    )
    .unwrap();
    batch.intent_id = raw.id();
    batch.attempts = vec![PendingBatchAttempt {
        id: raw.id(),
        transaction: raw.transaction.clone(),
        witness: raw.witness.clone(),
    }];
    runtime()
        .block_on(store.store_pending_batch(&batch))
        .unwrap();
    PLATFORM_WALLET_STORAGE.remove(original);

    let handle = restart_at(store, 0, &TEST_PLATFORM_V8);
    let wallet = PLATFORM_WALLET_STORAGE
        .with_item(handle, Clone::clone)
        .unwrap();
    let request = BroadcastStateTransitionRequest {
        state_transition: raw.transaction,
        witness: raw.witness.unwrap(),
    };
    let dir = tempfile::tempdir().unwrap();
    mock_answer(
        dir.path(),
        request.clone(),
        BroadcastStateTransitionResponse {},
    );
    let mut sdk = wallet.sdk().clone();
    sdk.mock().load_expectations_sync(dir.path()).unwrap();
    let mut output = ptr::null_mut();
    let status = unsafe {
        platform_wallet_batch_retry_pending(
            handle,
            OWNER.as_ptr(),
            batch.intent_id.as_ptr(),
            &mut output,
        )
    };
    assert_eq!(
        status.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        unsafe { message(&status) }
    );
    let retried = take_json(output);
    assert_eq!(
        retried["attempts"][0]["witness"],
        hex::encode(&request.witness)
    );
    assert_eq!(
        retried["attempts"][0]["transaction"],
        hex::encode(&request.state_transition)
    );
    assert_eq!(retried["intent_id"], hex::encode(batch.intent_id));
    assert_eq!(list_pending(handle, &OWNER), json!([retried]));
    assert_eq!(runtime().block_on(sdk.mock().request_count(&request)), 1);
    PLATFORM_WALLET_STORAGE.remove(handle);
}
