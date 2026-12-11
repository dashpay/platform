//! The top-up of an identity whose inputs the wallet selects
//! ([`PlatformWallet::top_up_identity_from_account_addresses`]): what the paying input keeps,
//! the size the selection is held to, and the inputs that reach the signer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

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
use dpp::state_transition::{StateTransition, StateTransitionEstimatedFeeValidation};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Mnemonic, Network};

use super::{top_up_fee_for_inputs, top_up_size_for_inputs};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhSeedSigner, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::{PaymentDelivery, PlatformWallet, PlatformWalletManager};

const AMOUNT: Credits = 100_000_000;
const TARGET: [u8; 32] = [9; 32];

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

/// The paying input keeps the fee the version's own rule requires of a top-up with that many
/// inputs, raised by the fee increase in percent, and more for every further input.
#[test]
fn should_keep_the_fee_the_version_requires_raised_by_the_fee_increase() {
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

    assert_eq!(top_up_fee_for_inputs(1, 0, platform_version), one);
    assert_eq!(top_up_fee_for_inputs(2, 0, platform_version), two);
    assert!(two > one);
    assert_eq!(top_up_fee_for_inputs(1, 100, platform_version), 2 * one);
    assert_eq!(
        top_up_fee_for_inputs(1, 50, platform_version),
        one + one / 2
    );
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

    let estimated =
        top_up_size_for_inputs(Identifier::from(TARGET), 0)(&inputs, &key_types).expect("a size");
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

    let error = top_up_size_for_inputs(Identifier::from(TARGET), 0)(&inputs, &BTreeMap::new())
        .expect_err("no key type, no size");
    assert!(
        error.to_string().contains("no witness of a known size"),
        "{error}"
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

struct NoopEvents;
impl EventHandler for NoopEvents {}
impl PlatformEventHandler for NoopEvents {}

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
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk.clone()),
        Arc::new(NoPlatformPersistence),
        Arc::new(NoopEvents),
    ));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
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
        .top_up_identity_from_account_addresses(&Identifier::from(TARGET), 0, AMOUNT, &signer, None)
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(*signer.signed_for.lock().unwrap(), vec![funded], "{error}");
}

/// An account that cannot give the amount and keep the fee is refused before anything is
/// signed: the whole balance covers the amount, but leaves the paying input no fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_the_account_cannot_fund_before_signing() {
    let (wallet, _, _sdk) = wallet_with(AMOUNT).await;
    let signer = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses(&Identifier::from(TARGET), 0, AMOUNT, &signer, None)
        .await
        .expect_err("nothing is left for the fee");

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
        .top_up_identity_from_account_addresses(&Identifier::from(TARGET), 0, AMOUNT, &signer, None)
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
