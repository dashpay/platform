//! The wallet's fee share operations: which key signs one, what is refused before anything is
//! sent, and that a failure after the send is never read as a payment that did not happen.

use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::fixtures::sdk_behind_its_network;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::{
    lock_checking_signer, sdk_stopping, wallet_with_signing_keys_on, CancelledPrompt,
};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::Identity;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;

const STORED_NONCE: u64 = 9;

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

fn contract() -> DataContract {
    let mut contract = get_data_contract_fixture(
        Some(id(0x0A)),
        0,
        PlatformVersion::latest().protocol_version,
    )
    .data_contract_owned();
    contract.set_id(id(0xC0));
    contract
}

fn transfer_item() -> ShareTransition {
    ShareTransition::new_transfer(contract().id(), 0, id(2), 5)
}

fn offer_item() -> ShareTransition {
    ShareTransition::new_set_price(
        contract().id(),
        0,
        Some(
            dash_sdk::platform::transition::fee_shares::ContractFeeShareOffer {
                shares: 5,
                price_per_share: 1_000,
            },
        ),
    )
}

fn purchase_item() -> ShareTransition {
    ShareTransition::new_purchase(contract().id(), 0, id(2), 5, 5_000)
}

/// An identity with one key per `(id, purpose, level, bounds)`.
fn identity_with_keys(keys: &[(u32, Purpose, SecurityLevel, Option<ContractBounds>)]) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    for (key_id, purpose, security_level, contract_bounds) in keys {
        identity.add_public_key(
            IdentityPublicKeyV0 {
                id: *key_id,
                purpose: *purpose,
                security_level: *security_level,
                key_type: KeyType::ECDSA_SECP256K1,
                contract_bounds: contract_bounds.clone(),
                data: vec![*key_id as u8; KeyType::ECDSA_SECP256K1.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
    }
    identity
}

/// A mock SDK that answers the fetch of the contract and, with `nonce`, the signer's nonce
/// for it. It answers no broadcast and no wait.
async fn sdk_holding_the_contract(nonce: bool) -> dash_sdk::Sdk {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract().id(), Some(contract()))
        .await
        .unwrap();
    if nonce {
        sdk.mock()
            .expect_fetch(
                (owner(), contract().id()),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .unwrap();
    }
    sdk
}

async fn chosen_key(identity: Identity, item: &ShareTransition) -> WalletResult<IdentityPublicKey> {
    let wallet = WalletScenario::on(proposals_sdk())
        .managing(identity)
        .wallet()
        .await;
    wallet
        .identity()
        .fee_share_resolve_signing_key(&owner(), contract().id(), item, &FixedSignatureSigner)
        .await
}

/// The purposes are dpp's: a lone transfer takes an AUTHENTICATION or a TRANSFER key, the
/// setting of a price and a purchase an AUTHENTICATION key alone.
#[test]
fn should_ask_dpp_for_the_purposes_of_the_key_of_each_item() {
    assert_eq!(
        fee_share_signing_purposes(&transfer_item()),
        [Purpose::AUTHENTICATION, Purpose::TRANSFER]
    );
    for item in [offer_item(), purchase_item()] {
        assert_eq!(fee_share_signing_purposes(&item), [Purpose::AUTHENTICATION]);
    }
}

#[tokio::test]
async fn should_sign_with_a_critical_key_of_a_purpose_the_item_takes() {
    // An AUTHENTICATION key is taken before a TRANSFER key, and only at CRITICAL.
    let both = || {
        identity_with_keys(&[
            (1, Purpose::AUTHENTICATION, SecurityLevel::HIGH, None),
            (2, Purpose::TRANSFER, SecurityLevel::CRITICAL, None),
            (3, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL, None),
        ])
    };
    for item in [transfer_item(), offer_item(), purchase_item()] {
        assert_eq!(chosen_key(both(), &item).await.unwrap().id(), 3);
    }

    // A TRANSFER key signs a lone transfer, and neither the setting of a price nor a purchase.
    let transfer_only = || {
        identity_with_keys(&[
            (1, Purpose::AUTHENTICATION, SecurityLevel::HIGH, None),
            (2, Purpose::TRANSFER, SecurityLevel::CRITICAL, None),
        ])
    };
    assert_eq!(
        chosen_key(transfer_only(), &transfer_item())
            .await
            .unwrap()
            .id(),
        2
    );
    for item in [offer_item(), purchase_item()] {
        let error = chosen_key(transfer_only(), &item).await.unwrap_err();
        assert_matches!(
            &error,
            PlatformWalletError::NoUsableSigningKey {
                purposes,
                security_levels,
                transition,
                ..
            } if purposes == &[Purpose::AUTHENTICATION]
                && security_levels == &[SecurityLevel::CRITICAL]
                && transition.contains("fee share")
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// A key bound to the whole contract covers its fee shares. One bound to another contract, to
/// a document type or to a contract group covers none, by dpp's rule.
#[tokio::test]
async fn should_take_a_contract_bound_key_only_for_the_fee_shares_of_its_contract() {
    let bound = |bounds| {
        identity_with_keys(&[(
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            Some(bounds),
        )])
    };
    let covering = ContractBounds::SingleContract {
        id: contract().id(),
    };
    assert_eq!(
        chosen_key(bound(covering), &purchase_item())
            .await
            .unwrap()
            .id(),
        1
    );
    for bounds in [
        ContractBounds::SingleContract { id: id(0x77) },
        ContractBounds::SingleContractDocumentType {
            id: contract().id(),
            document_type_name: "niceDocument".to_string(),
        },
        ContractBounds::ContractGroup { id: id(0x55) },
    ] {
        let error = chosen_key(bound(bounds), &purchase_item())
            .await
            .unwrap_err();
        assert_matches!(error, PlatformWalletError::NoUsableSigningKey { .. });
    }
}

/// A contract Platform does not hold, and an identity this wallet does not hold, are refused
/// before anything is signed.
#[tokio::test]
async fn should_refuse_before_dispatch_what_it_cannot_prepare() {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch::<DataContract, _>(contract().id(), None)
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let error = wallet
        .identity()
        .fee_share_transfer_with_external_signer(
            owner(),
            contract().id(),
            id(2),
            5,
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    let not_found = |error: &PlatformWalletError| {
        matches!(error, PlatformWalletError::ContractNotFound { contract_id }
            if *contract_id == contract().id())
    };
    assert!(
        not_found(&error)
            || matches!(&error, PlatformWalletError::RefusedBeforeDispatch { source }
                if not_found(source)),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);

    let wallet = wallet_with_signing_keys_on(
        sdk_holding_the_contract(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let stranger = id(5);
    let error = wallet
        .identity()
        .fee_share_purchase_with_external_signer(
            stranger,
            contract().id(),
            id(2),
            5,
            5_000,
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(missing) if missing == stranger);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// What dpp's rules refuse is refused before the contract is fetched, a key chosen or a nonce
/// read, none of which this SDK has an answer for: the refusal is dpp's, and nothing was sent.
#[tokio::test]
async fn should_refuse_what_dpp_refuses_before_anything_is_read_or_signed() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let identity = wallet.identity();

    // A purchase from the buyer itself, a total below one credit a share, and a transfer of
    // no shares.
    let refusals = [
        identity
            .fee_share_purchase_with_external_signer(
                owner(),
                contract().id(),
                owner(),
                5,
                5_000,
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .fee_share_purchase_with_external_signer(
                owner(),
                contract().id(),
                id(2),
                5,
                4,
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .fee_share_transfer_with_external_signer(
                owner(),
                contract().id(),
                id(2),
                0,
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .fee_share_offer_with_external_signer(
                owner(),
                contract().id(),
                5,
                0,
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
    ];
    for refusal in refusals {
        let error = refusal.unwrap_err();
        assert!(error.consensus_error().is_some(), "{error:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// The key is asked of the signer with the wallet's lock released, and a signer that holds no
/// key of the identity ends the operation before anything is sent.
#[tokio::test]
async fn should_ask_the_signer_for_a_key_with_the_wallet_lock_released() {
    let wallet = wallet_with_signing_keys_on(
        sdk_holding_the_contract(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .fee_share_withdraw_offer_with_external_signer(owner(), contract().id(), &signer)
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A wallet's first write may be a fee share item, with an SDK that has not heard from the
/// network yet and still holds a version from before protocol version 16, at which dpp
/// refuses every fee share item as not active. The network is asked for its version before
/// the item is judged, so the item is judged at the version the network runs: it gets as far
/// as the fetch of its contract, which this SDK has no answer for.
#[tokio::test]
async fn should_ask_the_network_for_its_version_before_judging_the_first_fee_share_item() {
    let latest = PlatformVersion::latest().protocol_version;
    let sdk = sdk_behind_its_network(15, latest).await;
    assert_eq!(sdk.version().protocol_version, 15);
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .fee_share_transfer_with_external_signer(
            owner(),
            contract().id(),
            id(2),
            5,
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();

    assert_eq!(sdk.version().protocol_version, latest);
    // Not dpp's refusal of an item that is not active, and not a refusal of the version.
    assert!(error.consensus_error().is_none(), "{error:?}");
    assert!(
        !format!("{error:?}").contains("ProtocolVersionNotActive"),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A network a verified answer shows below protocol version 16, and an SDK pinned below it,
/// are refused before the item is judged, with the structured activation error, unsent.
#[tokio::test]
async fn should_refuse_a_fee_share_item_the_network_does_not_serve_before_anything_is_signed() {
    let pinned = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    // An SDK seeded at the latest version, on a network a verified answer shows at 15.
    let ahead = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap()
        .with_protocol_gate_enforced();
    ahead.mock_verified_protocol_version(15).unwrap();
    for sdk in [sdk_behind_its_network(15, 15).await, pinned, ahead] {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = CancelledPrompt::default();
        let error = wallet
            .identity()
            .fee_share_purchase_with_external_signer(
                owner(),
                contract().id(),
                id(2),
                5,
                5_000,
                &signer,
            )
            .await
            .unwrap_err();
        let not_active = |error: &PlatformWalletError| {
            matches!(
                error,
                PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                    required: 16,
                    ..
                })
            )
        };
        assert!(
            not_active(&error)
                || matches!(&error, PlatformWalletError::RefusedBeforeDispatch { source }
                    if not_active(source)),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(signer.times_asked(), 0);
    }
}

/// A failure before the signer returned a signature is of an item nobody signed, which cannot
/// have been sent. The signer confirming it holds the key does not change that: a nonce that
/// cannot be fetched, and a signer that then does not sign, both end as not sent. For a
/// purchase that is a payment that did not leave.
#[tokio::test]
async fn should_report_a_failure_before_a_signature_as_not_sent() {
    // The contract is answered and the nonce is not: the key is chosen and checked, and the
    // nonce fetch fails before the signer is asked to sign.
    let wallet = wallet_with_signing_keys_on(
        sdk_holding_the_contract(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = CancelledPrompt::default();
    let error = wallet
        .identity()
        .fee_share_purchase_with_external_signer(owner(), contract().id(), id(2), 5, 5_000, &signer)
        .await
        .unwrap_err();
    assert_eq!(signer.times_asked(), 0, "{error:?}");
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );

    // The nonce is answered, and the signer is asked and does not sign.
    let wallet = wallet_with_signing_keys_on(
        sdk_holding_the_contract(true).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = CancelledPrompt::default();
    let error = wallet
        .identity()
        .fee_share_purchase_with_external_signer(owner(), contract().id(), id(2), 5, 5_000, &signer)
        .await
        .unwrap_err();
    assert_eq!(signer.times_asked(), 1, "{error:?}");
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
}

/// An identity with a CRITICAL AUTHENTICATION key of `authentication` and a CRITICAL TRANSFER
/// key of `transfer`, ids 1 and 2.
fn identity_with_key_types(authentication: KeyType, transfer: KeyType) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    for (key_id, purpose, key_type) in [
        (1, Purpose::AUTHENTICATION, authentication),
        (2, Purpose::TRANSFER, transfer),
    ] {
        identity.add_public_key(
            IdentityPublicKeyV0 {
                id: key_id,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                key_type,
                data: vec![key_id as u8; key_type.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
    }
    identity
}

/// A key of a type an emergency switch stops is refused by the network, so it signs only when
/// no working key can: a working TRANSFER key signs a transfer before a stopped
/// AUTHENTICATION key, while the AUTHENTICATION key stays the first choice when both work,
/// and the stopped key is still the choice when it is the only one the item takes.
#[tokio::test]
async fn should_sign_with_a_working_key_of_a_later_purpose_before_a_stopped_key_of_an_earlier_one()
{
    let chosen = |stopped: &StoppedKeyTypes, identity: &Identity, item: &ShareTransition| {
        usable_signing_key_of_purposes(
            identity,
            &FixedSignatureSigner,
            fee_share_signing_purposes(item),
            &FEE_SHARE_SIGNING_LEVELS,
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::FeeShares {
                contract_id: contract().id(),
            },
            stopped,
        )
        .unwrap()
        .map(IdentityPublicKey::id)
    };
    let hash160_stopped = StoppedKeyTypes::new([KeyType::ECDSA_HASH160]);
    let none = StoppedKeyTypes::none();
    let stopped_authentication =
        identity_with_key_types(KeyType::ECDSA_HASH160, KeyType::ECDSA_SECP256K1);

    // The stopped AUTHENTICATION key is passed over for the working TRANSFER key.
    assert_eq!(
        chosen(&hash160_stopped, &stopped_authentication, &transfer_item()),
        Some(2)
    );
    // With no switch on, AUTHENTICATION is the first purpose.
    assert_eq!(
        chosen(&none, &stopped_authentication, &transfer_item()),
        Some(1)
    );
    // Both stopped: the earlier purpose, as before.
    let both_stopped = identity_with_key_types(KeyType::ECDSA_HASH160, KeyType::ECDSA_HASH160);
    assert_eq!(
        chosen(&hash160_stopped, &both_stopped, &transfer_item()),
        Some(1)
    );
    // A purchase takes an AUTHENTICATION key alone: the stopped one is all there is.
    assert_eq!(
        chosen(&hash160_stopped, &stopped_authentication, &purchase_item()),
        Some(1)
    );

    // The wallet's own choice, with the switch its SDK read.
    let wallet = WalletScenario::on(sdk_stopping(KeyType::ECDSA_HASH160).await)
        .managing(stopped_authentication)
        .wallet()
        .await;
    let key = wallet
        .identity()
        .fee_share_resolve_signing_key(
            &owner(),
            contract().id(),
            &transfer_item(),
            &FixedSignatureSigner,
        )
        .await
        .unwrap();
    assert_eq!(key.id(), 2);
}

/// The item the wallet signs, as rs-sdk signs it at the signer's next nonce.
async fn signed(wallet: &PlatformWallet, item: ShareTransition) -> StateTransition {
    let signer_identity = {
        let wm = wallet.identity().core.wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .wallet_identity(&wallet.wallet_id(), &owner())
            .unwrap()
            .identity
            .clone()
    };
    let key = signer_identity
        .public_keys()
        .values()
        .find(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == SecurityLevel::CRITICAL
        })
        .unwrap()
        .clone();
    BatchTransition::new_share_transition(
        item,
        owner(),
        &key,
        0,
        &FixedSignatureSigner,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap()
}

/// Each operation sends a batch of its one item at the signer's next nonce for the contract.
/// The mock network answers no broadcast, so every operation ends in an error after its
/// send: one that leaves it open whether the item reached a node. For the purchase, which
/// moves credits, that is a payment that may have been sent, and the wallet read no balance to
/// call it failed.
#[tokio::test]
async fn should_send_each_item_at_the_next_nonce_and_leave_a_sent_item_open() {
    let contract_id = contract().id();
    let next = STORED_NONCE + 1;
    let offer = dash_sdk::platform::transition::fee_shares::ContractFeeShareOffer {
        shares: 5,
        price_per_share: 1_000,
    };
    let cases = [
        ShareTransition::new_transfer(contract_id, next, id(2), 5),
        ShareTransition::new_set_price(contract_id, next, Some(offer)),
        ShareTransition::new_set_price(contract_id, next, None),
        ShareTransition::new_purchase(contract_id, next, id(2), 5, 5_000),
    ];
    for item in cases {
        let mut sdk = sdk_holding_the_contract(true).await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let identity = wallet.identity();
        let signer = &FixedSignatureSigner;
        let result = match &item {
            ShareTransition::Transfer(_) => identity
                .fee_share_transfer_with_external_signer(owner(), contract_id, id(2), 5, signer)
                .await
                .map(|_| ()),
            ShareTransition::SetPrice(set_price) => {
                use dpp::state_transition::batch_transition::batched_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
                if set_price.offer().is_some() {
                    identity
                        .fee_share_offer_with_external_signer(
                            owner(),
                            contract_id,
                            5,
                            1_000,
                            signer,
                        )
                        .await
                        .map(|_| ())
                } else {
                    identity
                        .fee_share_withdraw_offer_with_external_signer(owner(), contract_id, signer)
                        .await
                        .map(|_| ())
                }
            }
            ShareTransition::Purchase(_) => identity
                .fee_share_purchase_with_external_signer(
                    owner(),
                    contract_id,
                    id(2),
                    5,
                    5_000,
                    signer,
                )
                .await
                .map(|_| ()),
        };
        let error = result.unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{item}: {error:?}"
        );

        let broadcast = signed(&wallet, item.clone())
            .await
            .broadcast_request_for_state_transition()
            .unwrap();
        assert!(
            sdk.mock().request_count(&broadcast).await > 0,
            "{item} must be broadcast at nonce {next}"
        );
    }
}

/// What a sent item's wait established reaches the caller whole, under the step the item's
/// builder names, and the signer's proved balance is stored as before.
#[tokio::test]
async fn should_return_the_evidence_of_a_fee_share_items_wait_and_store_the_signers_balance() {
    use crate::write_evidence::test_waits::full_wait;

    let state = FeeShareItemState::Offer(ContractFeeShareOfferState {
        contract_id: contract().id(),
        seller_id: owner(),
        offer: None,
    });
    for step in [
        WriteStep::FeeShareTransfer,
        WriteStep::FeeShareOffer,
        WriteStep::FeeShareOfferWithdrawal,
        WriteStep::FeeSharePurchase,
    ] {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;

        let written = wallet
            .identity()
            .settle_fee_share_item(
                owner(),
                step,
                FeeShareSent {
                    state,
                    wait: full_wait(()),
                },
            )
            .await;

        assert_eq!(
            written,
            Written {
                value: state,
                evidence: WriteEvidence::waited(step, full_wait(())),
            }
        );
        // `full_wait` proves the signer 1,000 credits.
        assert_eq!(wallet.managed_balance(&owner()).await, 1_000);
    }
}

/// The step of a fee share write is read off what it sends, so no write names one beside it:
/// each kind of item has its step, and an offer and its withdrawal, which share a builder,
/// are told apart by the offer the builder holds.
#[test]
fn should_give_each_fee_share_item_the_step_of_what_it_sends() {
    let contract_id = contract().id();
    let steps = [
        FeeShareSend::Transfer(FeeShareTransferTransitionBuilder::new(
            contract_id,
            owner(),
            id(2),
            5,
        ))
        .step(),
        FeeShareSend::SetPrice(FeeShareSetPriceTransitionBuilder::offer(
            contract_id,
            owner(),
            5,
            100,
        ))
        .step(),
        FeeShareSend::SetPrice(FeeShareSetPriceTransitionBuilder::withdraw(
            contract_id,
            owner(),
        ))
        .step(),
        FeeShareSend::Purchase(FeeSharePurchaseTransitionBuilder::new(
            contract_id,
            owner(),
            id(2),
            5,
            500,
        ))
        .step(),
    ];

    assert_eq!(
        steps,
        [
            WriteStep::FeeShareTransfer,
            WriteStep::FeeShareOffer,
            WriteStep::FeeShareOfferWithdrawal,
            WriteStep::FeeSharePurchase,
        ]
    );
    let fee_share_steps: Vec<WriteStep> = crate::write_evidence::test_steps::every_write_step()
        .into_iter()
        .filter(|step| step.name().starts_with("fee_share_"))
        .collect();
    assert_eq!(steps.as_slice(), fee_share_steps);
}

/// A state of another kind than the item sent is refused, and the state of the kind sent
/// comes back with the evidence it came with.
#[test]
fn should_keep_the_evidence_beside_the_state_of_the_kind_sent() {
    use crate::write_evidence::test_waits::full_wait;

    let offer = ContractFeeShareOfferState {
        contract_id: contract().id(),
        seller_id: owner(),
        offer: None,
    };
    let written = || Written {
        value: FeeShareItemState::Offer(offer),
        evidence: WriteEvidence::waited(WriteStep::FeeShareOffer, full_wait(())),
    };

    let kept = state_of_kind(written(), |state| match state {
        FeeShareItemState::Offer(state) => Ok(state),
        other => Err(other),
    })
    .expect("the state is an offer's");
    assert_eq!(
        kept,
        Written {
            value: offer,
            evidence: WriteEvidence::waited(WriteStep::FeeShareOffer, full_wait(())),
        }
    );

    let refused = state_of_kind(written(), |state| match state {
        FeeShareItemState::Transfer(state) => Ok(state),
        other => Err(other),
    });
    assert_matches!(
        refused,
        Err(PlatformWalletError::Sdk(
            dash_sdk::Error::InvalidProvedResponse(_)
        ))
    );
}
