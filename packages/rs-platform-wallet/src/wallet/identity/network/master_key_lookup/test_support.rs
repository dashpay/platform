use super::super::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
use super::super::signing_key::tests::CapturingStore;
use super::seed_master_key_hashes;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::{PlatformWallet, PlatformWalletManager};
use dash_sdk::platform::identity_keys::derive_new_identity_keys;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dash_sdk::Sdk;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use std::sync::Arc;

/// Has the mock `sdk` answer the lookups of `identity_index` of the wallet whose seed is
/// `seed`: the lookup by the MASTER key of a type listed in `registered` with its
/// identity, every other one with no identity.
pub(crate) async fn expect_index_lookups(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    registered: &[(KeyType, Identity)],
) {
    for hash in seed_master_key_hashes(seed, network, identity_index).expect("derives") {
        let answer = registered
            .iter()
            .find(|(key_type, _)| *key_type == hash.key_type)
            .map(|(_, identity)| identity.clone());
        sdk.mock()
            .expect_fetch(PublicKeyHash(hash.hash), answer)
            .await
            .expect("expect the lookup");
    }
}

/// Has the mock `sdk` answer one lookup of `identity_index`, the one by the MASTER key of
/// `key_type`, and leaves the others without an answer, which fails them.
pub(crate) async fn expect_one_index_lookup(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_type: KeyType,
    answer: Option<Identity>,
) {
    let hash = seed_master_key_hashes(seed, network, identity_index)
        .expect("derives")
        .into_iter()
        .find(|hash| hash.key_type == key_type)
        .expect("the index is looked up by a master key of this type");
    sdk.mock()
        .expect_fetch(PublicKeyHash(hash.hash), answer)
        .await
        .expect("expect the lookup");
}

/// The identity a wallet registers at `identity_index` from protocol version 16: the
/// four post-quantum keys the SDK derives for a new identity.
pub(crate) fn post_quantum_identity(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    id: u8,
) -> Identity {
    let keys = derive_new_identity_keys(seed, network, identity_index, PlatformVersion::latest())
        .expect("derives");
    Identity::V0(IdentityV0 {
        id: Identifier::from([id; 32]),
        public_keys: keys
            .into_iter()
            .map(|key| (key.public_key.id(), key.public_key))
            .collect(),
        balance: 1_000_000,
        revision: 0,
    })
}

/// The identity a wallet registered at `identity_index` before protocol version 16: a
/// secp256k1 MASTER key at key 0 of DIP-9's BIP32 path.
pub(crate) fn bip32_identity(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    id: u8,
) -> Identity {
    let master = ExtendedPrivKey::new_master(network, seed).expect("a master key");
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(&master, network, identity_index, 0)
            .expect("derives");
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(derived.public_key.to_vec()),
        disabled_at: None,
    }
    .into();
    Identity::V0(IdentityV0 {
        id: Identifier::from([id; 32]),
        public_keys: [(key.id(), key)].into(),
        balance: 1_000_000,
        revision: 0,
    })
}

/// A wallet restored from `seed` that holds no identity yet, over `sdk`, with the store
/// its changesets go to (emptied of the wallet's creation).
pub(crate) async fn restored_wallet(
    sdk: Sdk,
    seed: &[u8; 64],
    network: Network,
) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    let store = Arc::new(CapturingStore::default());
    let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("a wallet from the seed");
    store.take();
    (wallet, store)
}
