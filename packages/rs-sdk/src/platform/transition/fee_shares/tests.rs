//! The builders of the fee share items, alone and in a batch of several, and the state their
//! results are.

use super::*;
use crate::platform::transition::batch::{
    BatchBuilder, BatchError, BatchItem, BatchItemRequest, ResolvedBatch,
};
use crate::platform::transition::broadcast::transition_protocol_requirement;
use crate::platform::{Query, QuerySettings};
use crate::sdk::put_test_support::{
    assert_answered_wait, expect_executed, verify_receipts_of_test_quorum, CountingSigner,
    PutFixture,
};
use crate::sdk::test::expect_epoch_refresh;
use crate::SdkBuilder;
use dapi_grpc::platform::v0::GetDataContractRequest;
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareHolding, ContractFeeShares,
};
use dpp::data_contract::DataContract;
use dpp::data_contract::TokenConfiguration;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Purpose, SecurityLevel};
use dpp::prelude::CoreBlockHeight;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::state_transition::StateTransitionIdentitySigned;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use rs_dapi_client::RequestSettings;
use std::sync::Arc;

const SIGNER: [u8; 32] = [0x21; 32];
const OTHER: [u8; 32] = [0x42; 32];

fn id(bytes: [u8; 32]) -> Identifier {
    Identifier::from(bytes)
}

fn version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

fn contract() -> DataContract {
    let mut contract = get_data_contract_fixture(Some(id(OTHER)), 0, version().protocol_version)
        .data_contract_owned();
    contract.set_id(id([0xC0; 32]));
    contract
}

fn critical_key() -> IdentityPublicKey {
    IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version())
        .expect("expected a key")
        .0
}

/// A mock SDK that verifies with the test quorum, holds the contract of the items and answers
/// the signer's nonce for it with `stored_nonce`.
async fn sdk_with_nonce(stored_nonce: u64) -> Sdk {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version())
        .build()
        .expect("expected a mock sdk");
    verify_receipts_of_test_quorum(&sdk);
    expect_contract(&mut sdk).await;
    sdk.mock()
        .expect_fetch(
            (id(SIGNER), contract().id()),
            Some(IdentityContractNonceFetcher(stored_nonce)),
        )
        .await
        .expect("expected the nonce fetch to be mocked");
    sdk
}

/// The network holds the contract of the items: an SDK whose context provider does not
/// resolve it fetches it before it signs one.
async fn expect_contract(sdk: &mut Sdk) {
    sdk.mock()
        .expect_fetch(contract().id(), Some(contract()))
        .await
        .expect("expected the contract fetch to be mocked");
}

fn transfer() -> FeeShareTransferTransitionBuilder {
    FeeShareTransferTransitionBuilder::new(contract().id(), id(SIGNER), id(OTHER), 100_000)
}

fn offer() -> FeeShareSetPriceTransitionBuilder {
    FeeShareSetPriceTransitionBuilder::offer(contract().id(), id(SIGNER), 200_000, 1_000)
}

fn purchase() -> FeeSharePurchaseTransitionBuilder {
    FeeSharePurchaseTransitionBuilder::new(
        contract().id(),
        id(SIGNER),
        id(OTHER),
        50_000,
        60_000_000,
    )
}

fn items_of(transition: &StateTransition) -> Vec<BatchedTransition> {
    let StateTransition::Batch(batch) = transition else {
        panic!("expected a batch, got {transition:?}");
    };
    batch
        .transitions_iter()
        .map(|item| item.to_owned_transition())
        .collect()
}

#[test]
fn should_build_each_item_as_dpp_builds_it_at_the_nonce_given() {
    let contract_id = contract().id();
    assert_eq!(
        transfer().item(7),
        ShareTransition::new_transfer(contract_id, 7, id(OTHER), 100_000)
    );
    assert_eq!(
        offer().item(0),
        ShareTransition::new_set_price(
            contract_id,
            0,
            Some(ContractFeeShareOffer {
                shares: 200_000,
                price_per_share: 1_000,
            })
        )
    );
    assert_eq!(
        FeeShareSetPriceTransitionBuilder::withdraw(contract_id, id(SIGNER)).item(3),
        ShareTransition::new_set_price(contract_id, 3, None)
    );
    assert_eq!(
        purchase().item(9),
        ShareTransition::new_purchase(contract_id, 9, id(OTHER), 50_000, 60_000_000)
    );
    for (builder_contract, builder_owner) in [
        (transfer().contract_id(), transfer().owner_id()),
        (offer().contract_id(), offer().owner_id()),
        (purchase().contract_id(), purchase().owner_id()),
    ] {
        assert_eq!((builder_contract, builder_owner), (contract_id, id(SIGNER)));
    }
}

/// The price a purchase agrees to is what the caller names: a total, or the most for one
/// share, which dpp multiplies. Nothing is read from a network.
#[test]
fn should_take_the_agreed_price_of_a_purchase_from_the_caller_alone() {
    let named_total = purchase();
    assert_eq!(named_total.total_agreed_price, 60_000_000);

    let per_share = FeeSharePurchaseTransitionBuilder::at_most_per_share(
        contract().id(),
        id(SIGNER),
        id(OTHER),
        50_000,
        1_200,
    )
    .expect("expected the total to fit");
    assert_eq!(per_share.total_agreed_price, 60_000_000);
    assert_eq!(per_share.item(0), named_total.item(0));

    // A total above the credits there are is the caller's mistake, told before anything is
    // signed.
    let error = FeeSharePurchaseTransitionBuilder::at_most_per_share(
        contract().id(),
        id(SIGNER),
        id(OTHER),
        1_000_000,
        u64::MAX,
    )
    .expect_err("expected the total to be refused");
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}

/// The signed batch holds the one item at the signer's next nonce, signed with the key given,
/// and asks of a key what dpp asks: CRITICAL, of a purpose the item's action takes.
#[tokio::test]
async fn should_sign_a_batch_of_the_one_item_at_the_next_nonce() {
    let key = critical_key();
    let signer = CountingSigner::default();
    let contract_id = contract().id();
    let cases: [(StateTransition, ShareTransition, Vec<Purpose>); 4] = [
        (
            transfer()
                .sign(&sdk_with_nonce(4).await, &key, &signer)
                .await
                .expect("expected the transfer to be signed"),
            ShareTransition::new_transfer(contract_id, 5, id(OTHER), 100_000),
            vec![Purpose::AUTHENTICATION, Purpose::TRANSFER],
        ),
        (
            offer()
                .sign(&sdk_with_nonce(4).await, &key, &signer)
                .await
                .expect("expected the offer to be signed"),
            offer().item(5),
            vec![Purpose::AUTHENTICATION],
        ),
        (
            FeeShareSetPriceTransitionBuilder::withdraw(contract_id, id(SIGNER))
                .sign(&sdk_with_nonce(4).await, &key, &signer)
                .await
                .expect("expected the withdrawal to be signed"),
            ShareTransition::new_set_price(contract_id, 5, None),
            vec![Purpose::AUTHENTICATION],
        ),
        (
            purchase()
                .sign(&sdk_with_nonce(4).await, &key, &signer)
                .await
                .expect("expected the purchase to be signed"),
            purchase().item(5),
            vec![Purpose::AUTHENTICATION],
        ),
    ];
    for (transition, item, purposes) in cases {
        assert_eq!(items_of(&transition), [BatchedTransition::Share(item)]);
        let StateTransition::Batch(batch) = &transition else {
            panic!("expected a batch");
        };
        assert_eq!(batch.signature_public_key_id(), key.id());
        assert_eq!(batch.purpose_requirement(), purposes);
        for purpose in purposes {
            assert_eq!(
                batch.security_level_requirement(purpose),
                [SecurityLevel::CRITICAL]
            );
        }
        // Every node takes such a batch from protocol version 16 only.
        assert_eq!(
            transition_protocol_requirement(&transition),
            Some(fee_shares_requirement())
        );
    }
    assert_eq!(fee_shares_requirement().protocol_version, 16);
}

/// An item dpp's structure rules refuse is not signed: the refusal is dpp's consensus error,
/// given before a nonce is taken.
#[tokio::test]
async fn should_refuse_an_item_dpp_refuses_before_taking_a_nonce() {
    let key = critical_key();
    let signer = CountingSigner::default();
    let contract_id = contract().id();
    let sdk = sdk_with_nonce(4).await;

    type Refusal = fn(&BasicError) -> bool;
    let refused: [(&str, Result<StateTransition, Error>, Refusal); 5] = [
        (
            "a transfer to the signer",
            FeeShareTransferTransitionBuilder::new(contract_id, id(SIGNER), id(SIGNER), 1)
                .sign(&sdk, &key, &signer)
                .await,
            |error| matches!(error, BasicError::FeeShareTransferToOurselfError(_)),
        ),
        (
            "a transfer of no shares",
            FeeShareTransferTransitionBuilder::new(contract_id, id(SIGNER), id(OTHER), 0)
                .sign(&sdk, &key, &signer)
                .await,
            |error| matches!(error, BasicError::InvalidFeeShareAmountError(_)),
        ),
        (
            "an offer at no price",
            FeeShareSetPriceTransitionBuilder::offer(contract_id, id(SIGNER), 5, 0)
                .sign(&sdk, &key, &signer)
                .await,
            |error| matches!(error, BasicError::InvalidFeeSharePriceError(_)),
        ),
        (
            "a purchase from the signer",
            FeeSharePurchaseTransitionBuilder::new(contract_id, id(SIGNER), id(SIGNER), 5, 5)
                .sign(&sdk, &key, &signer)
                .await,
            |error| matches!(error, BasicError::FeeSharePurchaseFromOurselfError(_)),
        ),
        (
            "a purchase for less than a credit a share",
            FeeSharePurchaseTransitionBuilder::new(contract_id, id(SIGNER), id(OTHER), 5, 4)
                .sign(&sdk, &key, &signer)
                .await,
            |error| matches!(error, BasicError::InvalidFeeShareAgreedPriceError(_)),
        ),
    ];
    for (what, result, is_the_refusal) in refused {
        let error = result.expect_err(what);
        let Some(ConsensusError::BasicError(basic)) = error.consensus_error() else {
            panic!("{what}: expected dpp's refusal, got {error:?}");
        };
        assert!(is_the_refusal(basic), "{what}: {basic:?}");
    }

    // No refusal took a nonce, and none asked the signer: the next item signed is at the
    // signer's next nonce.
    assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    let signed = transfer()
        .sign(&sdk, &key, &signer)
        .await
        .expect("expected the transfer to be signed");
    assert_eq!(
        items_of(&signed),
        [BatchedTransition::Share(transfer().item(5))]
    );
}

/// A mock SDK that starts at protocol version 15, as an SDK that has not heard from the
/// network yet starts below 16: seeded there, with a network that answers the question for
/// its version at the latest, or pinned there.
async fn sdk_starting_at_15(pinned: bool) -> Sdk {
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    let builder = SdkBuilder::new_mock();
    let mut sdk = if pinned {
        builder.with_version(version_15)
    } else {
        builder.with_initial_version(version_15)
    }
    .build()
    .expect("expected a mock sdk");
    if !pinned {
        expect_epoch_refresh(&mut sdk).await;
    }
    // The mock SDK's own context provider keeps the contract the SDK fetches before it signs.
    expect_contract(&mut sdk).await;
    sdk.mock()
        .expect_fetch(
            (id(SIGNER), contract().id()),
            Some(IdentityContractNonceFetcher(4)),
        )
        .await
        .expect("expected the nonce fetch to be mocked");
    sdk
}

/// The first thing an SDK does may be a fee share item. It then still holds a version from
/// before protocol version 16, at which dpp refuses every such item as not active. The
/// network is asked for its version first, so the item is judged and signed at the version
/// the network runs, by each of the three builders.
#[tokio::test]
async fn should_ask_the_network_for_its_version_before_judging_the_first_fee_share_item() {
    let key = critical_key();
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    // What the item meets without the question: dpp, at the version the SDK starts at.
    let refused_at_15 = transfer()
        .item(0)
        .validate_structure(id(SIGNER), version_15);
    assert!(
        refused_at_15.as_ref().is_ok_and(|rules| !rules.is_valid()) || refused_at_15.is_err(),
        "{refused_at_15:?}"
    );

    for kind in 0..3 {
        let sdk = sdk_starting_at_15(false).await;
        assert_eq!(sdk.version().protocol_version, 15);
        let signer = CountingSigner::default();
        let signed = match kind {
            0 => transfer().sign(&sdk, &key, &signer).await,
            1 => offer().sign(&sdk, &key, &signer).await,
            _ => purchase().sign(&sdk, &key, &signer).await,
        }
        .unwrap_or_else(|error| panic!("kind {kind}: expected the item to be signed: {error:?}"));
        assert_eq!(sdk.version().protocol_version, version().protocol_version);
        assert_eq!(items_of(&signed).len(), 1);
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

/// An SDK pinned below protocol version 16 cannot build a fee share item, whatever the
/// network runs: it is refused with the structured activation error, before a nonce is taken
/// and before anything is signed.
#[tokio::test]
async fn should_refuse_a_fee_share_item_of_an_sdk_pinned_before_protocol_version_16() {
    let key = critical_key();
    let sdk = sdk_starting_at_15(true).await;
    let signer = CountingSigner::default();

    let error = transfer()
        .sign(&sdk, &key, &signer)
        .await
        .expect_err("expected the pinned SDK to be refused");

    assert!(
        matches!(
            &error,
            Error::ProtocolVersionNotActive {
                required: 16,
                pinned: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(sdk.version().protocol_version, 15);
}

/// The same holds for a batch of several items that carries a fee share item, built from
/// items or described by their inputs: the network is asked before the version to build at
/// is read.
#[tokio::test]
async fn should_ask_the_network_for_its_version_before_building_a_batch_with_a_fee_share_item() {
    let key = critical_key();

    let sdk = sdk_starting_at_15(false).await;
    let intent = BatchBuilder::new(id(SIGNER), u64::MAX)
        .with_item(BatchItem::Share(transfer().item(0)))
        .with_verified_max_witness_bytes(0)
        .build(&sdk, &key, &CountingSigner::default(), None)
        .await
        .expect("expected the batch to be built");
    assert_eq!(intent.protocol_version(), version().protocol_version);

    // The helper mocks the contract's fetch, which resolving the batch reads as well.
    let sdk = sdk_starting_at_15(false).await;
    let resolved = ResolvedBatch::resolve(
        &sdk,
        id(SIGNER),
        vec![BatchItemRequest::FeeShareTransfer {
            contract_id: contract().id(),
            recipient_id: id(OTHER),
            shares: 100_000,
        }],
    )
    .await
    .expect("expected the batch to be resolved");
    assert_eq!(resolved.len(), 1);
    assert_eq!(sdk.version().protocol_version, version().protocol_version);

    // Pinned before protocol version 16: refused, by both.
    let sdk = sdk_starting_at_15(true).await;
    let Err(refused) = BatchBuilder::new(id(SIGNER), u64::MAX)
        .with_item(BatchItem::Share(transfer().item(0)))
        .with_verified_max_witness_bytes(0)
        .build(&sdk, &key, &CountingSigner::default(), None)
        .await
    else {
        panic!("expected the pinned SDK to be refused");
    };
    assert!(refused.to_string().contains("16"), "{refused:?}");
    let Err(refused) = ResolvedBatch::resolve(
        &sdk,
        id(SIGNER),
        vec![BatchItemRequest::FeeShareSetPrice {
            contract_id: contract().id(),
            offer: None,
        }],
    )
    .await
    else {
        panic!("expected the pinned SDK to be refused");
    };
    assert!(refused.to_string().contains("16"), "{refused:?}");
}

/// What needs fee shares of the network is what a node before protocol version 16 cannot
/// decode: a batch carrying a fee share item, and a contract create or update whose config
/// declares fee shares. A batch and a contract without them name no requirement.
#[tokio::test]
async fn should_name_protocol_version_16_for_every_transition_that_carries_fee_shares() {
    let requirement = |transition: &StateTransition| transition_protocol_requirement(transition);
    let declaring = || {
        let mut declaring = contract();
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 100,
            locked_until: None,
            allocations: vec![ContractFeeShareAllocation {
                identity: id(OTHER),
                shares: 100,
                release: None,
            }],
        });
        declaring.set_config(declaring.config().clone().with_fee_shares(Some(fee_shares)));
        declaring
    };
    let create = |contract: DataContract| -> StateTransition {
        DataContractCreateTransition::try_from_platform_versioned(contract, version())
            .expect("expected a create")
            .into()
    };
    let update = |contract: DataContract| -> StateTransition {
        DataContractUpdateTransition::try_from_platform_versioned((contract, 1), version())
            .expect("expected an update")
            .into()
    };

    assert_eq!(
        requirement(&create(declaring())),
        Some(fee_shares_requirement())
    );
    assert_eq!(
        requirement(&update(declaring())),
        Some(fee_shares_requirement())
    );
    assert_eq!(requirement(&create(contract())), None);
    assert_eq!(requirement(&update(contract())), None);
    assert_eq!(fee_shares_requirement().protocol_version, 16);

    let batch = transfer()
        .sign(
            &sdk_with_nonce(4).await,
            &critical_key(),
            &CountingSigner::default(),
        )
        .await
        .expect("expected the transfer to be signed");
    assert_eq!(requirement(&batch), Some(fee_shares_requirement()));
}

/// The proof of an item is checked through the contract the context provider resolves. So
/// before a nonce is taken the contract is fetched for a provider that does not hold it, and
/// an item of a contract that does not exist is refused there: nothing is signed, and the
/// next item is at the signer's next nonce.
#[tokio::test]
async fn should_refuse_an_item_of_a_contract_that_does_not_exist_before_taking_a_nonce() {
    let key = critical_key();
    let signer = CountingSigner::default();
    let missing = id([0x77; 32]);
    let mut sdk = sdk_with_nonce(4).await;
    sdk.mock()
        .expect_fetch(missing, None as Option<DataContract>)
        .await
        .expect("expected the missing contract's fetch to be mocked");

    let error = FeeShareTransferTransitionBuilder::new(missing, id(SIGNER), id(OTHER), 1)
        .sign(&sdk, &key, &signer)
        .await
        .expect_err("expected an item of a missing contract to be refused");
    assert!(
        matches!(&error, Error::MissingDependency(what, named) if what == "data contract" && *named == format!("{missing}")),
        "expected the missing contract to be named, got {error:?}"
    );
    assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);

    let signed = transfer()
        .sign(&sdk, &key, &signer)
        .await
        .expect("expected the transfer to be signed");
    assert_eq!(
        items_of(&signed),
        [BatchedTransition::Share(transfer().item(5))]
    );
}

fn holding(shares: u32) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index: 12,
        unclaimed: 0,
    }
}

fn transfer_state() -> ContractFeeShareTransferState {
    ContractFeeShareTransferState {
        contract_id: contract().id(),
        sender_id: id(SIGNER),
        sender_holding: Some(holding(500_000)),
        sender_offer: None,
        recipient_id: id(OTHER),
        recipient_holding: Some(holding(100_000)),
    }
}

fn offer_state() -> ContractFeeShareOfferState {
    ContractFeeShareOfferState {
        contract_id: contract().id(),
        seller_id: id(SIGNER),
        offer: Some(ContractFeeShareOffer {
            shares: 200_000,
            price_per_share: 1_000,
        }),
    }
}

fn purchase_state() -> ContractFeeSharePurchaseState {
    ContractFeeSharePurchaseState {
        contract_id: contract().id(),
        buyer_id: id(SIGNER),
        buyer_holding: Some(holding(50_000)),
        buyer_balance: 40_000_000,
        seller_id: id(OTHER),
        seller_holding: Some(holding(550_000)),
        seller_offer: None,
        seller_balance: Some(90_000_000),
    }
}

/// A mock network that answers the batch of `item`, signed at nonce 5, as a node that
/// executed it, with `result` as the state its proof shows.
async fn executed(item: ShareTransition, result: StateTransitionProofResult) -> Sdk {
    let mut sdk = sdk_with_nonce(4).await;
    let mut transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: id(SIGNER),
        transitions: vec![BatchedTransition::Share(item)],
        user_fee_increase: 0,
        signature_public_key_id: critical_key().id(),
        signature: Default::default(),
    })
    .into();
    // The signature the counting signer gives
    transition.set_signature(vec![7; 65].into());
    expect_executed(
        &mut sdk,
        &transition,
        StateTransitionProofOutcome::affected_state(result).with_owner_balance(Some(123)),
        None,
    )
    .await;
    sdk
}

/// Each call returns the state its proof shows, named for what it is, and the wait beside it
/// says the item executed: the proof alone is the affected state.
#[tokio::test]
async fn should_return_the_state_the_proof_shows_and_the_receipt_beside_it() {
    let key = critical_key();
    let settings = PutFixture::settings().expect("expected settings");

    let sdk = executed(
        transfer().item(5),
        StateTransitionProofResult::VerifiedContractFeeShareTransfer(transfer_state()),
    )
    .await;
    let waited = sdk
        .fee_share_transfer_with_wait_result(
            transfer().with_settings(settings),
            &key,
            &CountingSigner::default(),
        )
        .await
        .expect("expected the transfer to be read");
    assert_eq!(waited.value, transfer_state());
    // The proof shows state: that the item executed is the receipt's to say.
    assert_eq!(
        waited.guarantee,
        dpp::state_transition::proof_result::StateTransitionProofGuarantee::AffectedState
    );
    assert_eq!(waited.owner_balance, Some(123));
    assert_answered_wait(&waited, None);

    let sdk = executed(
        offer().item(5),
        StateTransitionProofResult::VerifiedContractFeeShareOffer(offer_state()),
    )
    .await;
    let state = sdk
        .fee_share_set_price(
            offer().with_settings(settings),
            &key,
            &CountingSigner::default(),
        )
        .await
        .expect("expected the offer to be read");
    assert_eq!(state, offer_state());

    let sdk = executed(
        purchase().item(5),
        StateTransitionProofResult::VerifiedContractFeeSharePurchase(purchase_state()),
    )
    .await;
    let state = sdk
        .fee_share_purchase(
            purchase().with_settings(settings),
            &key,
            &CountingSigner::default(),
        )
        .await
        .expect("expected the purchase to be read");
    assert_eq!(state, purchase_state());
}

/// A proof of another kind than the item's is not read as its state, and since the item was
/// sent its result is unconfirmed, not failed.
#[tokio::test]
async fn should_leave_an_item_unconfirmed_when_its_proof_is_of_another_kind() {
    let sdk = executed(
        transfer().item(5),
        StateTransitionProofResult::VerifiedContractFeeShareOffer(offer_state()),
    )
    .await;
    let error = sdk
        .fee_share_transfer(
            transfer().with_settings(PutFixture::settings().expect("expected settings")),
            &critical_key(),
            &CountingSigner::default(),
        )
        .await
        .expect_err("expected the state of an offer to be refused for a transfer");
    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
}

#[test]
fn should_read_the_state_of_an_item_of_any_kind_from_its_proof_result() {
    assert_eq!(
        FeeShareItemState::try_from(
            StateTransitionProofResult::VerifiedContractFeeShareTransfer(transfer_state())
        )
        .expect("expected a transfer"),
        FeeShareItemState::Transfer(transfer_state())
    );
    assert_eq!(
        FeeShareItemState::try_from(StateTransitionProofResult::VerifiedContractFeeShareOffer(
            offer_state()
        ))
        .expect("expected an offer"),
        FeeShareItemState::Offer(offer_state())
    );
    assert_eq!(
        FeeShareItemState::try_from(
            StateTransitionProofResult::VerifiedContractFeeSharePurchase(purchase_state())
        )
        .expect("expected a purchase"),
        FeeShareItemState::Purchase(purchase_state())
    );
    let error = FeeShareItemState::try_from(
        StateTransitionProofResult::VerifiedTokenBalanceAbsence(id(OTHER)),
    )
    .expect_err("expected another result to be refused");
    assert!(
        matches!(error, Error::InvalidProvedResponse(_)),
        "{error:?}"
    );
    for wrong in [
        fee_share_transfer_state(StateTransitionProofResult::VerifiedContractFeeShareOffer(
            offer_state(),
        ))
        .map(|_| ()),
        fee_share_offer_state(
            StateTransitionProofResult::VerifiedContractFeeSharePurchase(purchase_state()),
        )
        .map(|_| ()),
        fee_share_purchase_state(
            StateTransitionProofResult::VerifiedContractFeeShareTransfer(transfer_state()),
        )
        .map(|_| ()),
    ] {
        assert!(matches!(wrong, Err(Error::InvalidProvedResponse(_))));
    }
}

/// The same items go into a batch of several, numbered by the batch in wire order, and a
/// batch carrying one takes a CRITICAL key.
#[tokio::test]
async fn should_number_fee_share_items_of_a_batch_of_several_in_wire_order() {
    let key = critical_key();
    let sdk = sdk_with_nonce(4).await;

    let intent = BatchBuilder::new(id(SIGNER), u64::MAX)
        .with_item(BatchItem::Share(offer().item(0)))
        .with_item(BatchItem::Share(transfer().item(0)))
        .with_item(BatchItem::Share(purchase().item(0)))
        .with_verified_max_witness_bytes(0)
        .build(&sdk, &key, &CountingSigner::default(), None)
        .await
        .expect("expected the batch to be built");

    let transition = intent
        .attempts()
        .last()
        .expect("expected an attempt")
        .transition()
        .transition();
    assert_eq!(
        items_of(transition),
        [
            BatchedTransition::Share(offer().item(5)),
            BatchedTransition::Share(transfer().item(6)),
            BatchedTransition::Share(purchase().item(7)),
        ]
    );
    let StateTransition::Batch(batch) = transition else {
        panic!("expected a batch");
    };
    assert_eq!(
        batch.security_level_requirement(Purpose::AUTHENTICATION),
        [SecurityLevel::CRITICAL]
    );
    assert_eq!(
        transition_protocol_requirement(transition),
        Some(fee_shares_requirement())
    );
}

/// A context provider that resolves no contract and keeps none it is given, as the trait
/// allows: registering a contract does nothing unless a provider keeps contracts.
struct KeepsNoContracts;

impl ContextProvider for KeepsNoContracts {
    fn get_data_contract(
        &self,
        _: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(None)
    }

    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _: u32,
        _: [u8; 32],
        _: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Generic(
            "no quorum is asked for".to_string(),
        ))
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

/// Giving a provider the contract is no promise that it resolves it afterwards. With one
/// that keeps no contracts the proof of an item could not be read, so the item is refused
/// before a nonce is taken and nothing is signed: by each builder, and by a batch of several.
#[tokio::test]
async fn should_refuse_an_item_when_the_provider_keeps_no_contract_it_is_given() {
    let key = critical_key();
    let signer = CountingSigner::default();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version())
        .build()
        .expect("expected a mock sdk");
    sdk.set_context_provider(KeepsNoContracts)
        .expect("the provider is set");
    expect_contract(&mut sdk).await;
    let not_resolved = |error: Error| {
        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::DataContractFailure(_))
            ),
            "expected the provider to be named as not resolving the contract, got {error:?}"
        );
    };

    not_resolved(
        transfer()
            .sign(&sdk, &key, &signer)
            .await
            .expect_err("expected the transfer to be refused"),
    );
    not_resolved(
        offer()
            .sign(&sdk, &key, &signer)
            .await
            .expect_err("expected the offer to be refused"),
    );
    not_resolved(
        purchase()
            .sign(&sdk, &key, &signer)
            .await
            .expect_err("expected the purchase to be refused"),
    );
    let Err(error) = BatchBuilder::new(id(SIGNER), u64::MAX)
        .with_item(BatchItem::Share(transfer().item(0)))
        .with_verified_max_witness_bytes(0)
        .build(&sdk, &key, &signer, None)
        .await
    else {
        panic!("expected the batch to be refused");
    };
    assert!(
        error.to_string().contains("does not resolve data contract"),
        "expected the provider to be named as not resolving the contract, got {error:?}"
    );
    // No nonce was asked for (the mock answers none), and nothing was signed.
    assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// The contract is fetched with the request settings of the write, not with the SDK's own:
/// a builder told not to retry asks for its contract without a retry.
#[tokio::test]
async fn should_fetch_the_contract_with_the_request_settings_of_the_write() {
    let sdk = sdk_with_nonce(4).await;
    let settings = PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        ..Default::default()
    };
    let fetch: GetDataContractRequest = contract()
        .id()
        .query(&QuerySettings {
            prove: true,
            ..sdk.query_settings()
        })
        .expect("expected the contract's request");
    assert!(sdk
        .mock_dapi()
        .lock()
        .await
        .last_request_settings(&fetch)
        .is_none());

    transfer()
        .with_settings(settings)
        .sign(&sdk, &critical_key(), &CountingSigner::default())
        .await
        .expect("expected the transfer to be signed");

    let sent = sdk.mock_dapi().lock().await.last_request_settings(&fetch);
    assert_eq!(
        sent.expect("expected the contract to be fetched").retries,
        Some(0)
    );
}

/// A batch of several is given its fee share items already built, which takes no contract.
/// The contract of each is resolved all the same before a nonce is reserved: one that does
/// not exist ends the build, and nothing is signed.
#[tokio::test]
async fn should_refuse_a_batch_with_an_item_of_a_contract_that_does_not_exist() {
    let key = critical_key();
    let signer = CountingSigner::default();
    let missing = id([0x77; 32]);
    let mut sdk = sdk_with_nonce(4).await;
    sdk.mock()
        .expect_fetch(missing, None as Option<DataContract>)
        .await
        .expect("expected the missing contract's fetch to be mocked");
    let of_a_missing_contract =
        FeeShareTransferTransitionBuilder::new(missing, id(SIGNER), id(OTHER), 1).item(0);

    let result = BatchBuilder::new(id(SIGNER), u64::MAX)
        .with_item(BatchItem::Share(transfer().item(0)))
        .with_item(BatchItem::Share(of_a_missing_contract))
        .with_verified_max_witness_bytes(0)
        .build(&sdk, &key, &signer, None)
        .await;

    let Err(error) = result else {
        panic!("expected a batch with an item of a missing contract to be refused");
    };
    assert!(
        matches!(&error, BatchError::Sdk(sdk) if matches!(sdk.as_ref(), Error::MissingDependency(what, named) if what == "data contract" && *named == format!("{missing}"))),
        "expected the missing contract to be named, got {error:?}"
    );
    assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A batch of more items than dpp allows is refused for its count, which reads nothing,
/// before the contract of any fee share item is asked for.
#[tokio::test]
async fn should_refuse_a_batch_of_too_many_items_before_fetching_a_contract() {
    let sdk = sdk_with_nonce(4).await;
    let cap = version().system_limits.max_transitions_in_documents_batch;
    let mut builder = BatchBuilder::new(id(SIGNER), u64::MAX).with_verified_max_witness_bytes(0);
    for _ in 0..=cap {
        builder = builder.with_item(BatchItem::Share(transfer().item(0)));
    }

    let Err(error) = builder
        .build(&sdk, &critical_key(), &CountingSigner::default(), None)
        .await
    else {
        panic!("expected a batch above the limit to be refused");
    };

    let BatchError::Refused(refusal) = error else {
        panic!("expected dpp's refusal, got {error:?}");
    };
    assert!(
        matches!(
            refusal.error,
            ConsensusError::BasicError(BasicError::MaxDocumentsTransitionsExceededError(_))
        ),
        "{:?}",
        refusal.error
    );
    let fetch: GetDataContractRequest = contract()
        .id()
        .query(&QuerySettings {
            prove: true,
            ..sdk.query_settings()
        })
        .expect("expected the contract's request");
    assert!(sdk
        .mock_dapi()
        .lock()
        .await
        .last_request_settings(&fetch)
        .is_none());
}

/// Bindings describe a batch by the inputs of its single-item calls: the fee share items are
/// resolved into the items the builders make, with the price of a purchase as it was given.
#[tokio::test]
async fn should_resolve_fee_share_items_described_by_their_inputs() {
    // The helper mocks the contract's fetch, which resolving the batch reads as well.
    let sdk = sdk_with_nonce(4).await;
    let contract = contract();

    let resolved = ResolvedBatch::resolve(
        &sdk,
        id(SIGNER),
        vec![
            BatchItemRequest::FeeShareTransfer {
                contract_id: contract.id(),
                recipient_id: id(OTHER),
                shares: 100_000,
            },
            BatchItemRequest::FeeShareSetPrice {
                contract_id: contract.id(),
                offer: Some(ContractFeeShareOffer {
                    shares: 200_000,
                    price_per_share: 1_000,
                }),
            },
            BatchItemRequest::FeeShareSetPrice {
                contract_id: contract.id(),
                offer: None,
            },
            BatchItemRequest::FeeSharePurchase {
                contract_id: contract.id(),
                seller_id: id(OTHER),
                shares: 50_000,
                total_agreed_price: 60_000_000,
            },
        ],
    )
    .await
    .expect("expected the batch to be resolved");

    let items: Vec<ShareTransition> = resolved
        .batch_items()
        .expect("expected the items")
        .into_iter()
        .map(|item| match item {
            BatchItem::Share(share) => share,
            other => panic!("expected a fee share item, got {other:?}"),
        })
        .collect();
    assert_eq!(
        items,
        [
            transfer().item(0),
            offer().item(0),
            FeeShareSetPriceTransitionBuilder::withdraw(contract.id(), id(SIGNER)).item(0),
            purchase().item(0),
        ]
    );
    assert!(items
        .iter()
        .all(|item| item.data_contract_id() == contract.id()));
}
