//! [`PlatformWallet::top_up_identity_from_account_addresses_with_p2pqkh_seed`]: which signer
//! is asked for which input, and what a seed of another wallet does.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityV0};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::{Mnemonic, Network};
use zeroize::Zeroizing;

use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::events::{EventHandler, PlatformEventHandler};
use crate::test_support::P2pqkhStoringTestPersister;
use crate::{PlatformWallet, PlatformWalletManager};

const AMOUNT: Credits = 100_000_000;
const TARGET: [u8; 32] = [9; 32];

/// What the paying address is asked to keep for the fee.
const RESERVE: Credits = 50_000_000;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

fn target() -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from(TARGET),
        public_keys: Default::default(),
        balance: 123_000,
        revision: 0,
    })
}

/// The host's signer: signs for `P2pkh` addresses alone and records each one it is asked for.
#[derive(Debug, Default)]
struct SignsP2pkh(Mutex<Vec<PlatformAddress>>);

impl SignsP2pkh {
    fn signed_for(&self) -> Vec<PlatformAddress> {
        self.0.lock().unwrap().clone()
    }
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
        self.0.lock().unwrap().push(*key);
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

/// A wallet of [`MNEMONIC`] that holds `P2pqkh` addresses, on a mock SDK at the latest
/// protocol version that knows the identity [`TARGET`] and answers no broadcast; the first
/// `P2pkh` and the first `P2pqkh` address of account 0.
async fn wallet() -> (Arc<PlatformWallet>, PlatformAddress, PlatformAddress, Sdk) {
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
        Arc::new(P2pqkhStoringTestPersister),
        Arc::new(NoopEvents),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
    let classical = *wallet
        .platform()
        .candidate_address_set(0)
        .await
        .unwrap()
        .first()
        .expect("the account has P2pkh addresses");
    let post_quantum = post_quantum_addresses(&wallet)
        .into_iter()
        .next()
        .expect("the account has P2pqkh addresses");
    sdk.mock()
        .expect_fetch(target().id(), Some(target()))
        .await
        .unwrap();
    (wallet, classical, post_quantum, sdk)
}

fn post_quantum_addresses(wallet: &PlatformWallet) -> BTreeSet<PlatformAddress> {
    wallet
        .platform()
        .p2pqkh_addresses()
        .into_iter()
        .filter(|record| record.slot.branch.account_index == 0)
        .map(|record| record.address())
        .collect()
}

/// Has the mock SDK answer the lookup of `addresses` with the `balances` named and nothing on
/// the rest.
async fn expect_lookup(
    sdk: &mut Sdk,
    addresses: BTreeSet<PlatformAddress>,
    balances: &[(PlatformAddress, Credits)],
) {
    let info = |address: PlatformAddress| {
        balances
            .iter()
            .find(|(funded, _)| *funded == address)
            .map(|(_, balance)| AddressInfo {
                address,
                nonce: 0,
                balance: *balance,
            })
    };
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
            addresses.clone(),
            Some(AddressInfos::from_iter(
                addresses
                    .into_iter()
                    .map(|address| (address, info(address))),
            )),
        )
        .await
        .unwrap();
}

/// With the seed, a top-up neither kind of address funds alone takes from both: the host's
/// signer is asked for the `P2pkh` input alone, and the `P2pqkh` input is signed for with a
/// key from the seed, so the top-up gets as far as the broadcast.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_p2pqkh_inputs_from_the_seed_and_the_others_with_the_other_signer() {
    let (wallet, classical, post_quantum, mut sdk) = wallet().await;
    let balances = [(classical, 2 * AMOUNT), (post_quantum, 2 * AMOUNT)];
    let mut candidates = wallet.platform().candidate_address_set(0).await.unwrap();
    candidates.extend(post_quantum_addresses(&wallet));
    expect_lookup(&mut sdk, candidates, &balances).await;
    expect_lookup(
        &mut sdk,
        BTreeSet::from([classical, post_quantum]),
        &balances,
    )
    .await;
    let other = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses_with_p2pqkh_seed(
            &Identifier::from(TARGET),
            0,
            3 * AMOUNT,
            Some(RESERVE),
            Some(seed()),
            &other,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(other.signed_for(), vec![classical], "{error}");
    assert_ne!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "both inputs were signed for and the top-up was handed to the broadcast: {error}"
    );
}

/// Without a seed the other signer signs alone: no `P2pqkh` address is looked up.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_a_top_up_without_a_seed_to_the_other_signer() {
    let (wallet, classical, _, mut sdk) = wallet().await;
    let balances = [(classical, 10 * AMOUNT)];
    let candidates = wallet.platform().candidate_address_set(0).await.unwrap();
    expect_lookup(&mut sdk, candidates, &balances).await;
    expect_lookup(&mut sdk, BTreeSet::from([classical]), &balances).await;
    let other = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses_with_p2pqkh_seed(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            None,
            &other,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(other.signed_for(), vec![classical], "{error}");
}

/// A seed of another wallet is refused as not sent before the network or the other signer is
/// asked anything.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_the_seed_of_another_wallet_before_anything_is_signed() {
    let (wallet, ..) = wallet().await;
    let mut foreign = seed();
    foreign[0] ^= 1;
    let other = SignsP2pkh::default();

    let error = wallet
        .top_up_identity_from_account_addresses_with_p2pqkh_seed(
            &Identifier::from(TARGET),
            0,
            AMOUNT,
            Some(RESERVE),
            Some(foreign),
            &other,
            None,
        )
        .await
        .expect_err("the seed is not the wallet's");

    assert!(
        matches!(
            error,
            PlatformWalletError::SeedMismatch { .. }
                | PlatformWalletError::RefusedBeforeDispatch { .. }
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(other.signed_for().is_empty());
}
