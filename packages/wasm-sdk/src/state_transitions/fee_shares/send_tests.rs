//! What lies between the options of a write of fee shares and its JavaScript result: the
//! contract is resolved, the Rust SDK signs, broadcasts and waits, and its typed result or its
//! error comes back as the SDK classified it. The network is the Rust SDK's mock.

use super::*;
use crate::context_provider::WasmTrustedContext;
use crate::error::WasmSdkErrorKind;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::Result as WaitResult, Version,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{Proof, ResponseMetadata, WaitForStateTransitionResultResponse};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
use dash_sdk::dpp::data_contract::config::fee_shares::{
    ContractFeeShareHolding, ContractFeeShareOffer,
};
use dash_sdk::dpp::data_contract::DataContract;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, ShareTransition,
};
use dash_sdk::dpp::state_transition::batch_transition::BatchTransition;
use dash_sdk::dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome,
};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::broadcast::StateBeforeBlockVerification;
use dash_sdk::{Sdk, SdkBuilder};
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use secp256k1::{PublicKey, SecretKey};

const SIGNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OTHER: Identifier = Identifier::new([4; 32]);
/// Above what a JavaScript number holds exactly.
const LARGE_PRICE: u64 = 9_007_199_254_740_993;
/// The nonce the network holds for the signer and the contract: the writes sign at the next.
const STORED_NONCE: u64 = 5;

fn write() -> FeeShareWrite {
    let secret = [43; 32];
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 17,
        key_type: KeyType::ECDSA_SECP256K1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
            .serialize()
            .to_vec()
            .into(),
        ..Default::default()
    }
    .into();
    let mut signer = IdentitySignerWasm::default();
    signer
        .add_identity_key(&IdentityPublicKeyWasm::from(key.clone()), secret.to_vec())
        .unwrap();
    FeeShareWrite {
        contract_id: CONTRACT,
        identity_key: key,
        signer,
        settings: None,
    }
}

fn transfer() -> FeeShareTransferTransitionBuilder {
    FeeShareTransferTransitionBuilder::new(CONTRACT, SIGNER, OTHER, 100_000)
}

fn offer() -> FeeShareSetPriceTransitionBuilder {
    FeeShareSetPriceTransitionBuilder::offer(CONTRACT, SIGNER, 1_000, LARGE_PRICE)
}

fn withdrawal() -> FeeShareSetPriceTransitionBuilder {
    FeeShareSetPriceTransitionBuilder::withdraw(CONTRACT, SIGNER)
}

fn purchase() -> FeeSharePurchaseTransitionBuilder {
    FeeSharePurchaseTransitionBuilder::new(CONTRACT, SIGNER, OTHER, 50_000, LARGE_PRICE)
}

fn contract() -> DataContract {
    let mut contract =
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest()).unwrap();
    contract.set_id(CONTRACT);
    contract
}

/// A mock SDK at the latest protocol version, which answers the signer's nonce for the
/// contract.
async fn inner_sdk() -> Sdk {
    let mut inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(
            (SIGNER, CONTRACT),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    inner
}

/// The binding over `inner`, with the contract of the writes in its contract cache.
fn sdk_over(inner: Sdk) -> WasmSdk {
    let context = WasmTrustedContext::for_testing(vec![]);
    context.add_known_contract(contract());
    binding(inner, context)
}

/// The binding over `inner` and `context`, wired as a built SDK is: the context is the
/// contract cache of the binding and the context provider of the Rust SDK, which asks it for
/// the contract of a write before it signs one.
fn binding(inner: Sdk, context: WasmTrustedContext) -> WasmSdk {
    inner
        .set_context_provider(context.clone())
        .expect("the context provider is set");
    WasmSdk::new_for_testing(inner, Some(context))
}

/// A network that takes the broadcast of `signed` and answers its wait with a proof whose
/// state is `proved`, with the signer's balance beside it and no receipt.
async fn answering(signed: &StateTransition, proved: StateTransitionProofResult) -> WasmSdk {
    let mut inner = inner_sdk().await;
    let answer = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Proof(Proof::default())),
            metadata: Some(ResponseMetadata {
                height: 42,
                protocol_version: PlatformVersion::latest().protocol_version,
                ..Default::default()
            }),
            state_before_block: None,
            state_after_block: None,
            transaction_receipt: None,
        })),
    };
    inner
        .mock()
        .expect_wait_with_state_before_block(
            signed,
            answer,
            StateTransitionProofOutcome::affected_state(proved).with_owner_balance(Some(123)),
            StateBeforeBlockVerification::NotInResponse,
        )
        .await
        .unwrap();
    sdk_over(inner)
}

fn share_item(transition: &StateTransition) -> ShareTransition {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a batch, got {transition:?}")
    };
    let [BatchedTransition::Share(share)] = batch.transitions.as_slice() else {
        panic!("expected one fee share item")
    };
    assert_eq!(batch.owner_id, SIGNER);
    assert!(!batch.signature.is_empty());
    share.clone()
}

fn holding(shares: u32) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index: u128::from(u64::MAX) + 1,
        unclaimed: 7,
    }
}

fn transfer_state() -> ContractFeeShareTransferState {
    ContractFeeShareTransferState {
        contract_id: CONTRACT,
        sender_id: SIGNER,
        sender_holding: Some(holding(500_000)),
        sender_offer: None,
        recipient_id: OTHER,
        recipient_holding: Some(holding(100_000)),
    }
}

fn offer_state(offer: Option<ContractFeeShareOffer>) -> ContractFeeShareOfferState {
    ContractFeeShareOfferState {
        contract_id: CONTRACT,
        seller_id: SIGNER,
        offer,
    }
}

fn purchase_state() -> ContractFeeSharePurchaseState {
    ContractFeeSharePurchaseState {
        contract_id: CONTRACT,
        buyer_id: SIGNER,
        buyer_holding: Some(holding(50_000)),
        buyer_balance: 40_000_000,
        seller_id: OTHER,
        seller_holding: None,
        seller_offer: None,
        seller_balance: Some(LARGE_PRICE),
    }
}

/// The transition a write of `write` signs, at the signer's next nonce: the mock network
/// answers the bytes it is told to expect, and an ECDSA signature of the same bytes with the
/// same key is the same signature.
macro_rules! signed {
    ($builder:expr) => {{
        let write = write();
        // The Rust SDK resolves the contract through its context provider before it signs.
        let inner = inner_sdk().await;
        let context = WasmTrustedContext::for_testing(vec![]);
        context.add_known_contract(contract());
        inner
            .set_context_provider(context)
            .expect("the context provider is set");
        $builder
            .sign(&inner, &write.identity_key, &write.signer)
            .await
            .expect("expected the item to be signed")
    }};
}

/// A transfer goes out as the Rust SDK signs it, at the signer's next nonce, and comes back
/// as the state its proof shows with what the wait established. The proof is the affected
/// state: without a receipt nothing says the transfer executed, and the result does not say
/// it did.
#[tokio::test]
async fn should_send_a_transfer_and_return_the_state_its_wait_proved() {
    let signed = signed!(transfer());
    assert_eq!(
        share_item(&signed),
        ShareTransition::new_transfer(CONTRACT, STORED_NONCE + 1, OTHER, 100_000)
    );
    let sdk = answering(
        &signed,
        StateTransitionProofResult::VerifiedContractFeeShareTransfer(transfer_state()),
    )
    .await;

    let waited = sdk
        .send_fee_share_transfer(&write(), transfer())
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));

    assert_eq!(waited.value, transfer_state());
    assert_eq!(
        waited.guarantee,
        StateTransitionProofGuarantee::AffectedState
    );
    assert_eq!(waited.owner_balance, Some(123));
    assert_eq!(waited.metadata.height, 42);
    assert_eq!(waited.receipt, None);
    assert!(!waited.is_execution_proved());
    assert_eq!(
        waited.state_before_block,
        StateBeforeBlockVerification::NotInResponse
    );
}

/// An offer, its withdrawal and a purchase go out and come back the same way, each as the
/// state its own proof shows. A purchase is sent for the total the caller named.
#[tokio::test]
async fn should_send_an_offer_a_withdrawal_and_a_purchase_and_return_their_states() {
    let offered = ContractFeeShareOffer {
        shares: 1_000,
        price_per_share: LARGE_PRICE,
    };
    let signed = signed!(offer());
    assert_eq!(
        share_item(&signed),
        ShareTransition::new_set_price(CONTRACT, STORED_NONCE + 1, Some(offered))
    );
    let sdk = answering(
        &signed,
        StateTransitionProofResult::VerifiedContractFeeShareOffer(offer_state(Some(offered))),
    )
    .await;
    let waited = sdk
        .send_fee_share_set_price(&write(), offer())
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));
    assert_eq!(waited.value, offer_state(Some(offered)));

    let signed = signed!(withdrawal());
    assert_eq!(
        share_item(&signed),
        ShareTransition::new_set_price(CONTRACT, STORED_NONCE + 1, None)
    );
    let sdk = answering(
        &signed,
        StateTransitionProofResult::VerifiedContractFeeShareOffer(offer_state(None)),
    )
    .await;
    let waited = sdk
        .send_fee_share_set_price(&write(), withdrawal())
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));
    assert_eq!(waited.value, offer_state(None));

    let signed = signed!(purchase());
    assert_eq!(
        share_item(&signed),
        ShareTransition::new_purchase(CONTRACT, STORED_NONCE + 1, OTHER, 50_000, LARGE_PRICE)
    );
    let sdk = answering(
        &signed,
        StateTransitionProofResult::VerifiedContractFeeSharePurchase(purchase_state()),
    )
    .await;
    let waited = sdk
        .send_fee_share_purchase(&write(), purchase())
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));
    assert_eq!(waited.value, purchase_state());
    assert_eq!(waited.owner_balance, Some(123));
}

/// A write that was sent and whose answer could not be read as its state may have executed.
/// The Rust SDK leaves its result unconfirmed, and the error here says so: it is not one to
/// send again before the holding was read.
#[tokio::test]
async fn should_report_a_sent_write_whose_proof_is_of_another_kind_as_unconfirmed() {
    let signed = signed!(transfer());
    let sdk = answering(
        &signed,
        StateTransitionProofResult::VerifiedContractFeeShareOffer(offer_state(None)),
    )
    .await;

    let error = sdk
        .send_fee_share_transfer(&write(), transfer())
        .await
        .expect_err("expected the state of an offer to be refused for a transfer");

    assert!(error.is_result_unconfirmed(), "{}", error.message());
    assert!(!error.is_retriable());
}

/// A write dpp refuses was never sent, and its error does not say it may have been. The
/// refusal is dpp's own consensus error, given by the Rust SDK: no rule of dpp's is copied
/// into the binding.
#[tokio::test]
async fn should_not_report_a_write_dpp_refuses_as_sent() {
    let sdk = sdk_over(
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    );

    // No shares: dpp's `InvalidFeeShareAmountError`, before a nonce is asked for, which this
    // network could not answer.
    let error = sdk
        .send_fee_share_transfer(
            &write(),
            FeeShareTransferTransitionBuilder::new(CONTRACT, SIGNER, OTHER, 0),
        )
        .await
        .expect_err("expected dpp to refuse a transfer of no shares");

    assert_eq!(error.code(), 10907, "{}", error.message());
    assert!(!error.is_result_unconfirmed());
}

/// The verifier of the write's proof needs the contract, and this SDK's context cannot fetch
/// one while it verifies. A contract that is not cached is fetched before anything is signed,
/// and one that does not exist ends the write with nothing sent: the mock network of this
/// test answers no nonce and no broadcast.
#[tokio::test]
async fn should_fetch_the_contract_of_a_write_before_signing_and_send_nothing_without_it() {
    let mut inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(CONTRACT, None as Option<DataContract>)
        .await
        .unwrap();
    let sdk = binding(inner, WasmTrustedContext::for_testing(vec![]));

    let error = sdk
        .send_fee_share_purchase(&write(), purchase())
        .await
        .expect_err("expected a contract that does not exist to end the write");

    assert_eq!(
        error.kind(),
        WasmSdkErrorKind::NotFound,
        "{}",
        error.message()
    );
    assert!(!error.is_result_unconfirmed());

    // One that exists is fetched into the contract cache, and the write goes on to be sent.
    let signed = signed!(purchase());
    let mut inner = inner_sdk().await;
    inner
        .mock()
        .expect_fetch(CONTRACT, Some(contract()))
        .await
        .unwrap();
    let answer = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Proof(Proof::default())),
            metadata: Some(ResponseMetadata {
                height: 42,
                protocol_version: PlatformVersion::latest().protocol_version,
                ..Default::default()
            }),
            state_before_block: None,
            state_after_block: None,
            transaction_receipt: None,
        })),
    };
    inner
        .mock()
        .expect_wait_with_state_before_block(
            &signed,
            answer,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedContractFeeSharePurchase(purchase_state()),
            ),
            StateBeforeBlockVerification::NotInResponse,
        )
        .await
        .unwrap();
    let sdk = binding(inner, WasmTrustedContext::for_testing(vec![]));
    assert!(sdk.get_cached_contract(&CONTRACT).is_none());

    let waited = sdk
        .send_fee_share_purchase(&write(), purchase())
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));

    assert_eq!(waited.value, purchase_state());
    assert!(sdk.get_cached_contract(&CONTRACT).is_some());
}
