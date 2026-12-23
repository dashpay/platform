//! [`PlatformWallet::register_from_account_addresses_with_p2pqkh_seed`]: which signer is asked
//! for which input, and what a seed of another wallet does.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::{Mnemonic, Network};
use zeroize::Zeroizing;

use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::events::{EventHandler, PlatformEventHandler};
use crate::test_support::P2pqkhStoringTestPersister;
use crate::wallet::identity::network::{new_identity_keys, NewIdentityKey};
use crate::{PlatformWallet, PlatformWalletManager};

/// The credits the new identity is created holding.
const AMOUNT: Credits = 1_000_000_000;

/// More than the fee of the registration, whatever its inputs.
const FEE_ROOM: Credits = 10_000_000_000;

const IDENTITY_INDEX: u32 = 0;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

/// The host's address signer: signs for `P2pkh` addresses alone and records each one it is
/// asked for.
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

/// The identity's signer: signs, through dpp, with the keys the new identity registers and
/// counts the signatures it made.
struct SignsIdentityKeys {
    keys: Vec<NewIdentityKey>,
    signed: Mutex<usize>,
}

impl std::fmt::Debug for SignsIdentityKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignsIdentityKeys").finish_non_exhaustive()
    }
}

impl SignsIdentityKeys {
    fn signed(&self) -> usize {
        *self.signed.lock().unwrap()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SignsIdentityKeys {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let held = self
            .keys
            .iter()
            .find(|held| held.key.id() == key.id())
            .expect("a key of the new identity");
        let signature = key.sign_with_private_key(&held.private_key, data, Network::Testnet)?;
        *self.signed.lock().unwrap() += 1;
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity key signs no address witness")
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.keys.iter().any(|held| held.key.id() == key.id())
    }
}

/// The identity to register, with the keys a new identity registers at the latest protocol
/// version, and the signer that holds them.
fn new_identity() -> (Identity, SignsIdentityKeys) {
    let keys = new_identity_keys(
        &seed(),
        Network::Testnet,
        IDENTITY_INDEX,
        PlatformVersion::latest().protocol_version,
    )
    .expect("the keys of a new identity")
    .keys;
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::default(),
        public_keys: keys
            .iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
        balance: 0,
        revision: 0,
    });
    let signer = SignsIdentityKeys {
        keys,
        signed: Mutex::new(0),
    };
    (identity, signer)
}

struct NoopEvents;
impl EventHandler for NoopEvents {}
impl PlatformEventHandler for NoopEvents {}

/// A wallet of [`MNEMONIC`] that holds `P2pqkh` addresses, on a mock SDK whose network is
/// proven at the latest protocol version and answers no broadcast; the first `P2pkh` and the
/// first `P2pqkh` address of account 0.
async fn wallet() -> (Arc<PlatformWallet>, PlatformAddress, PlatformAddress, Sdk) {
    let latest = PlatformVersion::latest();
    let sdk = SdkBuilder::new_mock()
        .with_version(latest)
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest.protocol_version)
        .expect("a mock SDK takes a verified version");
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

/// With the seed, a registration neither kind of address funds alone takes from both: the
/// host's signer is asked for the `P2pkh` input alone, and the `P2pqkh` input is signed for
/// with a key from the seed, so the registration gets as far as the broadcast.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_p2pqkh_inputs_from_the_seed_and_the_others_with_the_other_signer() {
    let (wallet, classical, post_quantum, mut sdk) = wallet().await;
    let balances = [
        (classical, AMOUNT / 2 + FEE_ROOM),
        (post_quantum, AMOUNT / 2 + FEE_ROOM),
    ];
    let mut candidates = wallet.platform().candidate_address_set(0).await.unwrap();
    candidates.extend(post_quantum_addresses(&wallet));
    expect_lookup(&mut sdk, candidates, &balances).await;
    expect_lookup(
        &mut sdk,
        BTreeSet::from([classical, post_quantum]),
        &balances,
    )
    .await;
    let (identity, identity_signer) = new_identity();
    let other = SignsP2pkh::default();

    let error = wallet
        .register_from_account_addresses_with_p2pqkh_seed(
            &identity,
            0,
            AMOUNT + FEE_ROOM,
            IDENTITY_INDEX,
            Some(seed()),
            &identity_signer,
            &other,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(other.signed_for(), vec![classical], "{error}");
    // Every key that signs gave its proof of possession: the key an exchange is written to
    // does not sign.
    assert_eq!(
        identity_signer.signed(),
        identity
            .public_keys()
            .values()
            .filter(|key| key.key_type().signs_with_private_key())
            .count(),
    );
    assert_ne!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "both inputs were signed for and the registration was handed to the broadcast: {error}"
    );
}

/// Without a seed the other signer signs alone: no `P2pqkh` address is looked up.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_a_registration_without_a_seed_to_the_other_signer() {
    let (wallet, classical, _, mut sdk) = wallet().await;
    let balances = [(classical, AMOUNT + FEE_ROOM)];
    let candidates = wallet.platform().candidate_address_set(0).await.unwrap();
    expect_lookup(&mut sdk, candidates, &balances).await;
    expect_lookup(&mut sdk, BTreeSet::from([classical]), &balances).await;
    let (identity, identity_signer) = new_identity();
    let other = SignsP2pkh::default();

    let error = wallet
        .register_from_account_addresses_with_p2pqkh_seed(
            &identity,
            0,
            AMOUNT,
            IDENTITY_INDEX,
            None,
            &identity_signer,
            &other,
            None,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(other.signed_for(), vec![classical], "{error}");
}

/// A seed of another wallet is refused as not sent before the network or either signer is
/// asked anything.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_the_seed_of_another_wallet_before_anything_is_signed() {
    let (wallet, ..) = wallet().await;
    let mut foreign = seed();
    foreign[0] ^= 1;
    let (identity, identity_signer) = new_identity();
    let other = SignsP2pkh::default();

    let error = wallet
        .register_from_account_addresses_with_p2pqkh_seed(
            &identity,
            0,
            AMOUNT,
            IDENTITY_INDEX,
            Some(foreign),
            &identity_signer,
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
    assert_eq!(identity_signer.signed(), 0);
}
