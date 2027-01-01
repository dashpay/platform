//! The top-up of an identity whose inputs the wallet selects
//! ([`PlatformWallet::top_up_identity_from_account_addresses`]): what the paying input keeps,
//! the size the selection is held to, and the inputs that reach the signer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use super::super::test_versions::split_version;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityV0, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{StateTransition, StateTransitionEstimatedFeeValidation};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::{Mnemonic, Network};

use super::{
    top_up_fee_for_inputs, top_up_fee_for_selection, top_up_intent_key, top_up_size_for_inputs,
};
use crate::error::PlatformWalletError;
use crate::outbox::kind::{AddressTopUp, OperationKind};
use crate::outbox::record::Gate;
use crate::test_support::overlap::assert_waits;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::P2pqkhStoringTestPersister;
use crate::wallet::platform_addresses::version_charging_archive_fee;
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhSeedSigner, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::{PaymentDelivery, PlatformWallet};

const AMOUNT: Credits = 100_000_000;
const TARGET: [u8; 32] = [9; 32];

/// What the paying address is asked to keep for the fee.
const RESERVE: Credits = 50_000_000;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn target() -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from(TARGET),
        public_keys: Default::default(),
        balance: 123_000,
        revision: 0,
    })
}

/// The paying input keeps the reserve the caller names, and never less than the fee the
/// version's own rule requires of a top-up with that many inputs, raised by the fee increase
/// in percent. A selection of more inputs than a transition takes keeps what one of the most
/// inputs keeps, so that the selector's cap on the inputs is what refuses it.
#[test]
fn should_keep_the_reserve_the_caller_names_and_no_less_than_the_version_requires() {
    let platform_version = PlatformVersion::latest();
    let required = |inputs: &[PlatformAddress]| {
        let StateTransition::IdentityTopUpFromAddresses(top_up) = futures::executor::block_on(
            IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
                &target(),
                inputs
                    .iter()
                    .map(|address| (*address, (1, AMOUNT)))
                    .collect(),
                &SignsP2pkh::default(),
                0,
                platform_version,
                None,
            ),
        )
        .expect("signs") else {
            unreachable!("a top-up from addresses");
        };
        top_up
            .calculate_min_required_fee(platform_version)
            .expect("a fee")
    };
    let one = required(&[PlatformAddress::P2pkh([1; 20])]);
    let two = required(&[
        PlatformAddress::P2pkh([1; 20]),
        PlatformAddress::P2pkh([2; 20]),
    ]);

    assert!(two > one);
    let kept = top_up_fee_for_inputs(RESERVE, 0, platform_version);
    assert!(RESERVE > two);
    assert_eq!(kept(1), RESERVE);
    assert_eq!(kept(2), RESERVE);

    // A reserve below the version's rule is raised to it, and the rule by the fee increase.
    let floor = top_up_fee_for_inputs(0, 0, platform_version);
    assert_eq!(floor(1), one);
    assert_eq!(floor(2), two);
    assert_eq!(top_up_fee_for_inputs(0, 100, platform_version)(1), 2 * one);
    assert_eq!(
        top_up_fee_for_inputs(0, 50, platform_version)(1),
        one + one / 2
    );
    assert_eq!(
        top_up_fee_for_inputs(one + 1, 0, platform_version)(1),
        one + 1
    );
    // An SDK at version 15 can meet a network at version 16, which raises its minimum.
    let before = PlatformVersion::get(15).expect("version 15");
    assert_eq!(top_up_fee_for_inputs(0, 0, before)(1), one);
    assert_eq!(top_up_fee_for_inputs(0, 100, before)(1), 2 * one);

    let max_inputs = usize::from(platform_version.dpp.state_transitions.max_address_inputs);
    assert_eq!(floor(max_inputs + 1), floor(max_inputs));
    assert!(floor(max_inputs) < Credits::MAX);
}

/// The size worked out before signing is never below the size of the top-up the seed signer
/// then makes from `P2pqkh` inputs, and above it only by the bytes a small nonce saves.
#[tokio::test]
async fn should_work_out_a_size_no_smaller_than_the_signed_top_up() {
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed, Network::Testnet, &[branch])
        .expect("derives")
        .into_iter()
        .take(3)
    {
        book.insert_derived(slot, hash).expect("a new address");
    }
    let signer = P2pqkhSeedSigner::new(&seed, Network::Testnet, &book);
    let key_types: BTreeMap<PlatformAddress, KeyType> = book
        .records()
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect();
    let inputs: BTreeMap<PlatformAddress, Credits> =
        key_types.keys().map(|address| (*address, AMOUNT)).collect();
    let platform_version = PlatformVersion::latest();

    let size_of = top_up_size_for_inputs(Identifier::from(TARGET), 0, || platform_version);
    let estimated = size_of(&inputs, &key_types).expect("a size");
    let signed = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
        &target(),
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        &signer,
        0,
        platform_version,
        None,
    )
    .await
    .expect("signs")
    .serialize_to_bytes()
    .expect("serializes")
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    // Four bytes of nonce an input.
    assert!(
        estimated <= signed + 4 * inputs.len(),
        "{estimated} > {signed} + 12"
    );

    let error = size_of(&inputs, &BTreeMap::new()).expect_err("no key type, no size");
    assert!(
        error.to_string().contains("no witness of a known size"),
        "{error}"
    );
}

/// The paying input keeps the archive fee of the top-up's bytes on top of the reserve the caller
/// names, for the inputs selected, and nothing more where no archive fee is charged.
#[test]
fn should_keep_the_archive_fee_of_the_selected_inputs_on_top_of_the_reserve() {
    let (classic, post_quantum) = (
        PlatformAddress::P2pkh([1; 20]),
        PlatformAddress::P2pqkh([2; 32]),
    );
    let candidates = vec![(classic, AMOUNT), (post_quantum, AMOUNT)];
    let key_types = BTreeMap::from([(post_quantum, KeyType::ML_DSA_65)]);
    let identity_id = Identifier::from(TARGET);
    let kept = |inputs: &Vec<(PlatformAddress, Credits)>, version: &PlatformVersion| {
        top_up_fee_for_selection(identity_id, RESERVE, 0, &candidates, &key_types, version)
            .expect("a fee")(inputs)
    };
    // Legacy top-ups pay the transaction rate for every byte, including signatures.
    let mut charging = version_charging_archive_fee();
    charging.consensus.segregated_witness_active = false;
    for inputs in [
        vec![(classic, AMOUNT)],
        vec![(post_quantum, AMOUNT)],
        candidates.clone(),
    ] {
        let size = top_up_size_for_inputs(identity_id, 0, || &charging)(
            &inputs.iter().copied().collect(),
            &key_types,
        )
        .expect("a size") as Credits;
        let archive = size * charging.fee_version.archive.transaction_credit_per_byte;
        assert_eq!(kept(&inputs, &charging), RESERVE + archive);
        let before = PlatformVersion::get(15).expect("version 15");
        assert_eq!(kept(&inputs, before), RESERVE);
    }
}

#[test]
fn should_leave_an_oversized_split_top_up_to_the_input_limit_check() {
    let version = split_version();
    let candidates: Vec<_> = (0..17)
        .map(|i| (PlatformAddress::P2pkh([i; 20]), AMOUNT))
        .collect();
    let identity = Identifier::from(TARGET);
    let keys = BTreeMap::new();
    let reserve =
        top_up_fee_for_selection(identity, RESERVE, 0, &candidates, &keys, version).unwrap();
    let mut legacy = version.clone();
    legacy.consensus.segregated_witness_active = false;
    let fallback =
        top_up_fee_for_selection(identity, RESERVE, 0, &candidates, &keys, &legacy).unwrap();
    assert!(reserve(&candidates) < Credits::MAX);
    assert_eq!(reserve(&candidates), fallback(&candidates));
}

#[test]
fn should_reject_an_unknown_split_top_up_conversion_version() {
    let mut version = split_version().clone();
    version
        .dpp
        .state_transition_conversion_versions
        .identity_to_identity_top_up_from_addresses_transition = 1;
    let inputs = BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), (1, AMOUNT))]);
    let error =
        super::unsigned_split_top_up(Identifier::from(TARGET), inputs, 0, &version).unwrap_err();
    assert!(matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::UnknownVersionMismatch {
            method, known_versions, received: 1,
        })) if method == "sign_top_up_from_addresses" && known_versions == vec![0]
    ));
}

#[test]
fn should_size_and_price_both_fields_of_a_split_top_up() {
    let mut version = version_charging_archive_fee();
    version.consensus = split_version().consensus.clone();
    version
        .dpp
        .state_transition_serialization_versions
        .split_form = split_version()
        .dpp
        .state_transition_serialization_versions
        .split_form
        .clone();
    let identity = Identifier::from(TARGET);
    let candidates = vec![
        (PlatformAddress::P2pkh([1; 20]), AMOUNT),
        (PlatformAddress::P2pkh([2; 20]), AMOUNT),
    ];
    let inputs = candidates.iter().copied().collect();
    let keys = BTreeMap::new();
    let top_up = super::top_up_with_full_witnesses(identity, 0, &inputs, &keys).unwrap();
    let raw = RawStateTransition::split(&top_up, None, &version).unwrap();
    let tx = raw.transaction.len();
    let witness = raw.witness.unwrap().len();
    let size = top_up_size_for_inputs(identity, 0, || &version)(&inputs, &keys).unwrap();
    assert_eq!(size, tx + witness);
    let reserve =
        top_up_fee_for_selection(identity, RESERVE, 0, &candidates, &keys, &version).unwrap();
    let rates = &version.fee_version.archive;
    assert_eq!(
        reserve(&candidates),
        RESERVE
            + tx as u64 * rates.transaction_credit_per_byte
            + witness as u64 * rates.witness_credit_per_byte
    );
}

/// A signer for `P2pkh` addresses alone that records the addresses it signed for; with
/// `stores_a_public_key`, its witness is a `P2pqkh` one asking Platform to store its key.
#[derive(Debug, Default)]
struct SignsP2pkh {
    signed_for: Mutex<Vec<PlatformAddress>>,
    stores_a_public_key: bool,
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for SignsP2pkh {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(vec![7; 65].into())
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.signed_for.lock().unwrap().push(*key);
        if self.stores_a_public_key {
            let Some(AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                ..
            }) = AddressWitness::unsigned_placeholder(
                &PlatformAddress::P2pqkh([1; 32]),
                Some(KeyType::ML_DSA_65),
            )
            else {
                unreachable!("a P2pqkh address has a P2pqkh witness");
            };
            return Ok(AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key: true,
            });
        }
        Ok(AddressWitness::P2pkh {
            signature: self.sign(key, data).await?,
        })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        key.is_p2pkh()
    }
}

/// A wallet with the default accounts on a mock SDK that knows the identity [`TARGET`] and
/// holds `balance` on the first platform address of account 0, nothing on the others; and
/// that address. The SDK answers no broadcast.
async fn wallet_with(balance: Credits) -> (Arc<PlatformWallet>, PlatformAddress, Sdk) {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .unwrap();
    let (_manager, wallet) = WalletScenario::on(sdk.clone()).seed([42; 64]).build().await;
    let candidates = wallet.platform().candidate_address_set(0).await.unwrap();
    let funded = *candidates.first().expect("the account has addresses");
    let info = |address: PlatformAddress| {
        (address == funded).then_some(AddressInfo {
            address,
            nonce: 0,
            balance,
        })
    };
    // The selection's lookup of every candidate, then the signing's lookup of the input.
    for lookup in [candidates, BTreeSet::from([funded])] {
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                lookup.clone(),
                Some(AddressInfos::from_iter(
                    lookup.into_iter().map(|address| (address, info(address))),
                )),
            )
            .await
            .unwrap();
    }
    sdk.mock()
        .expect_fetch(target().id(), Some(target()))
        .await
        .unwrap();
    (wallet, funded, sdk)
}

/// The wallet picks the funded address of the account as the input and asks the signer for
/// it once: the top-up is built, signed and handed to the broadcast, which this SDK does not
/// answer.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_top_up_from_the_address_the_wallet_selected() {
    let (wallet, funded, _sdk) = wallet_with(10 * AMOUNT).await;
    let signer = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(*signer.signed_for.lock().unwrap(), vec![funded], "{error}");
}

/// An account that cannot give the amount and keep the reserve is refused before anything is
/// signed: its balance covers the amount and the fee the version requires, and not the
/// reserve the caller named.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_the_account_cannot_fund_before_signing() {
    let (wallet, _, _sdk) = wallet_with(AMOUNT + RESERVE - 1).await;
    let signer = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("the reserve does not fit");

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error}"
    );
    assert!(signer.signed_for.lock().unwrap().is_empty());
}

/// The selection keeps the fee without the cost of storing a public key, so a signer whose
/// witness asks Platform to store one is refused when it signs: the top-up ends as not sent,
/// with the reason.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_automatic_top_up_whose_signer_stores_a_public_key() {
    let (wallet, _, _sdk) = wallet_with(10 * AMOUNT).await;
    let signer = SignsP2pkh {
        stores_a_public_key: true,
        ..Default::default()
    };

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("a stored key is not paid for");

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(&error, PlatformWalletError::RefusedBeforeDispatch { .. })
            && error
                .to_string()
                .contains("asked Platform to store an input's public key"),
        "{error}"
    );
}

/// An amount below the least an identity may be funded with is refused by the version's own
/// structure rules before the signer is asked: the selection would give it from one input,
/// which the per-input minimum allows.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_amount_the_rules_refuse_before_asking_the_signer() {
    let address_funds = &PlatformVersion::latest()
        .dpp
        .state_transitions
        .address_funds;
    let amount = address_funds.min_input_amount;
    assert!(amount < address_funds.min_identity_funding_amount);
    let (wallet, _, _sdk) = wallet_with(10 * AMOUNT).await;
    let signer = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            amount,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("too little to fund an identity with");

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error}"
    );
    assert!(signer.signed_for.lock().unwrap().is_empty(), "{error}");
}

/// A signer for `P2pqkh` addresses alone, with a witness of the full size that stores no
/// key, recording the addresses it signed for.
#[derive(Debug, Default)]
struct SignsP2pqkh(Mutex<Vec<PlatformAddress>>);

#[async_trait::async_trait]
impl Signer<PlatformAddress> for SignsP2pqkh {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(vec![7; 65].into())
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.lock().unwrap().push(*key);
        AddressWitness::unsigned_placeholder(key, Some(DEFAULT_P2PQKH_KEY_TYPE))
            .ok_or_else(|| ProtocolError::Generic("not a P2pqkh address".into()))
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        key.is_p2pqkh()
    }
}

/// With its credits at a `P2pqkh` address and a signer that signs for it, on a network that
/// has the type, the wallet selects that address and asks the signer for it: the candidates
/// of the top-up include the wallet's post-quantum addresses.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_top_up_from_a_p2pqkh_address_the_signer_can_sign_for() {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .unwrap();
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let (_manager, wallet) = WalletScenario::on(sdk.clone())
        .persisting_to(Arc::new(P2pqkhStoringTestPersister))
        .seed(*seed)
        .build()
        .await;
    let mut post_quantum: BTreeSet<PlatformAddress> = wallet
        .platform()
        .p2pqkh_addresses()
        .into_iter()
        .filter(|record| record.slot.branch.account_index == 0)
        .map(|record| record.address())
        .collect();
    if post_quantum.is_empty() {
        post_quantum = wallet
            .platform()
            .derive_p2pqkh_addresses(&seed, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("derives")
            .into_iter()
            .filter(|record| record.slot.branch.account_index == 0)
            .map(|record| record.address())
            .collect();
    }
    let funded = *post_quantum
        .first()
        .expect("the account has P2pqkh addresses");
    // The signer signs for no `P2pkh` address, so the candidates looked up are the
    // post-quantum ones alone.
    let candidates = post_quantum;
    let info = |address: PlatformAddress| {
        (address == funded).then_some(AddressInfo {
            address,
            nonce: 0,
            balance: 10 * AMOUNT,
        })
    };
    for lookup in [candidates, BTreeSet::from([funded])] {
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                lookup.clone(),
                Some(AddressInfos::from_iter(
                    lookup.into_iter().map(|address| (address, info(address))),
                )),
            )
            .await
            .unwrap();
    }
    sdk.mock()
        .expect_fetch(target().id(), Some(target()))
        .await
        .unwrap();
    let signer = SignsP2pqkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert!(funded.is_p2pqkh());
    assert_eq!(*signer.0.lock().unwrap(), vec![funded], "{error}");
}

/// With no reserve named the top-up is refused as not sent, before the network or the signer
/// is asked anything: the wallet has no estimate of the fee to keep one by itself.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_automatic_top_up_with_no_fee_reserve_named() {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let (_manager, wallet) = WalletScenario::on(sdk).seed(*seed).build().await;
    let signer = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            None,
            &signer,
            None,
        )
        .await
        .expect_err("no reserve, no top-up");

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(error.to_string().contains("keeps for the fee"), "{error}");
    assert!(signer.signed_for.lock().unwrap().is_empty());
}

/// An automatic top-up is the same request as one with its inputs named: while another top-up of
/// the identity looks at the earlier operations and has not recorded its own, this one waits.
#[tokio::test(flavor = "multi_thread")]
async fn should_make_an_automatic_top_up_wait_for_one_that_is_not_recorded_yet() {
    let (wallet, funded, _sdk) = wallet_with(10 * AMOUNT).await;
    let target = Identifier::from(TARGET);
    let signer = SignsP2pkh::default();
    let other = wallet
        .outbox()
        .admit(wallet.wallet_id(), top_up_intent_key(&target))
        .await
        .expect("admitted");
    let mut top_up = Box::pin(wallet.top_up_identity_from_account_addresses(
        &target,
        0,
        AMOUNT,
        Some(RESERVE),
        &signer,
        None,
    ));

    assert_waits(top_up.as_mut()).await;
    assert!(signer.signed_for.lock().unwrap().is_empty());
    drop(other);
    let error = top_up.await.expect_err("the mock answers no broadcast");

    assert_eq!(*signer.signed_for.lock().unwrap(), vec![funded], "{error}");
}

/// The address the selection picks is held by a pending operation of the wallet, here a
/// top-up of another identity whose outcome is not known: the automatic top-up is refused
/// once it is recorded, before the signer is asked, and names the operation in its way.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_automatic_top_up_from_an_address_a_pending_operation_holds() {
    let (wallet, funded, _sdk) = wallet_with(10 * AMOUNT).await;
    let other_identity = Identifier::from([4; 32]);
    let pending = wallet.outbox().dispatched_for_test(
        wallet.wallet_id(),
        OperationKind::IdentityTopUpFromAddresses(AddressTopUp {
            identity_id: other_identity,
            balance_before: 0,
            submitted: BTreeMap::from([(funded, 1)]),
        }),
        top_up_intent_key(&other_identity),
        vec![Gate::PlatformAddress(funded)],
        vec![1, 2, 3],
    );
    let signer = SignsP2pkh::default();

    let refused = wallet
        .top_up_identity_from_account_addresses(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            &signer,
            None,
        )
        .await
        .expect_err("the address is held");

    assert!(
        matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == pending.to_string()),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(signer.signed_for.lock().unwrap().is_empty());
}
