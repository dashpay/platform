use super::super::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::test_support::signing::CapturingStore;
use crate::{PlatformWallet, PlatformWalletManager};
use dash_sdk::platform::identity_keys::{
    derive_identity_key, derive_new_identity_keys, hash_only_master_key_hashes, master_key_hashes,
};
use dash_sdk::platform::types::identity::{NonUniquePublicKeyHashQuery, PublicKeyHash};
use dash_sdk::Sdk;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::util::hash::ripemd160_sha256;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use std::sync::Arc;

pub(crate) async fn expect_index_lookups(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    registered: &[(KeyType, Identity)],
) {
    for hash in master_key_hashes(seed, network, identity_index).expect("derives") {
        let answer = registered
            .iter()
            .find(|(key_type, _)| *key_type == hash.key_type)
            .map(|(_, identity)| identity.clone());
        sdk.mock()
            .expect_fetch(PublicKeyHash(hash.hash), answer)
            .await
            .expect("expect the lookup");
    }
    if registered.is_empty() {
        expect_no_hash_only_holder(sdk, seed, network, identity_index).await;
    }
}

/// Answers the lookups by the hash-only MASTER keys of an index with no identity.
async fn expect_no_hash_only_holder(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) {
    for asked in hash_only_master_key_hashes(seed, network, identity_index).expect("derives") {
        expect_hash_only_holders(sdk, asked.hash, &[]).await;
    }
}

/// Answers the lookups of `identity_index` by no identity, except the one by the hash of its
/// secp256k1 MASTER key: `holders` name that hash.
pub(crate) async fn expect_hash160_holders_at_index(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    holders: &[Identity],
) {
    let key_type = KeyType::ECDSA_HASH160;
    expect_hash_only_holders_at_index(sdk, seed, network, identity_index, key_type, holders).await;
}

/// Answers the lookups of `identity_index` by no identity, except the one by its hash-only MASTER
/// key of `key_type`: `holders` name that hash.
pub(crate) async fn expect_hash_only_holders_at_index(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_type: KeyType,
    holders: &[Identity],
) {
    expect_index_lookups(sdk, seed, network, identity_index, &[]).await;
    let asked = hash_only_master_key_hashes(seed, network, identity_index)
        .expect("derives")
        .into_iter()
        .find(|asked| asked.key_type == key_type)
        .expect("a hash-only key type the index is looked up by");
    sdk.mock()
        .remove_fetch_expectation::<Identity, _>(NonUniquePublicKeyHashQuery {
            key_hash: asked.hash,
            after: None,
        })
        .await;
    expect_hash_only_holders(sdk, asked.hash, holders).await;
}

/// An identity as older versions of Dash Evo Tool registered it: a MASTER and a HIGH key, each
/// the hash of the secp256k1 key the seed gives at its id.
pub(crate) fn hash160_identity(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    id: u8,
) -> Identity {
    let master = ExtendedPrivKey::new_master(network, seed).expect("a master key");
    let key = |key_id: u32, security_level: SecurityLevel| -> (u32, IdentityPublicKey) {
        let derived = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            network,
            identity_index,
            key_id,
        )
        .expect("derives");
        let key = IdentityPublicKeyV0 {
            id: key_id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(ripemd160_sha256(&derived.public_key).to_vec()),
            disabled_at: None,
        };
        (key_id, key.into())
    };
    Identity::V0(IdentityV0 {
        id: Identifier::from([id; 32]),
        public_keys: [key(0, SecurityLevel::MASTER), key(1, SecurityLevel::HIGH)].into(),
        balance: 1_000_000,
        revision: 0,
    })
}

/// An identity whose MASTER key is the hashed composite key the seed gives, beside the other keys
/// a new identity registers.
pub(crate) fn hashed_composite_identity(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    id: u8,
) -> Identity {
    let mut identity = post_quantum_identity(seed, network, identity_index, id);
    let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
    let derived = derive_identity_key(seed, network, key_type, identity_index, 0).expect("derives");
    let master = IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: BinaryData::new(derived.public_key_data),
        disabled_at: None,
    };
    identity.public_keys_mut().insert(0, master.into());
    identity
}

/// [`hash160_identity`] registered by someone else, who added a CRITICAL key of their own.
pub(crate) fn planted_hash160_identity(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    id: u8,
) -> Identity {
    let mut planted = hash160_identity(seed, network, identity_index, id);
    let foreign: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 2,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: BinaryData::new(vec![0x99; 20]),
        disabled_at: None,
    }
    .into();
    planted.public_keys_mut().insert(2, foreign);
    planted
}

/// One identity more than a lookup reads, each holding the hash of the wallet's secp256k1 MASTER
/// key in another role, so that the lookup finds none and cannot tell that there is none.
pub(crate) fn too_many_hash160_holders(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Vec<Identity> {
    let mut holder = hash160_identity(seed, network, identity_index, 0);
    let master = holder.public_keys()[&0].data().clone();
    holder.public_keys_mut().remove(&0);
    if let Some(high) = holder.public_keys_mut().get_mut(&1) {
        high.set_data(master);
    }
    (0..=100)
        .map(|id| {
            let mut holder = holder.clone();
            holder.set_id(Identifier::from([id; 32]));
            holder
        })
        .collect()
}

/// Answers the lookup by the hash-only key `key_hash` with `holders`, one to a query.
pub(crate) async fn expect_hash_only_holders(
    sdk: &mut Sdk,
    key_hash: [u8; 20],
    holders: &[Identity],
) {
    let mut after = None;
    for answer in holders.iter().map(Some).chain([None]) {
        sdk.mock()
            .expect_fetch(
                NonUniquePublicKeyHashQuery { key_hash, after },
                answer.cloned(),
            )
            .await
            .expect("expect the lookup");
        after = answer.map(|identity| identity.id().to_buffer());
    }
}

pub(crate) async fn expect_one_index_lookup(
    sdk: &mut Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_type: KeyType,
    answer: Option<Identity>,
) {
    let hash = master_key_hashes(seed, network, identity_index)
        .expect("derives")
        .into_iter()
        .find(|hash| hash.key_type == key_type)
        .expect("the index is looked up by a master key of this type");
    sdk.mock()
        .expect_fetch(PublicKeyHash(hash.hash), answer)
        .await
        .expect("expect the lookup");
}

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

/// A wallet restored by a version that did not register top-up accounts knows its identities but
/// holds no account for them.
pub(crate) async fn forget_top_up_accounts(wallet: &PlatformWallet) {
    let mut wm = wallet.wallet_manager().write().await;
    let (keys, info) = wm.get_wallet_mut_and_info_mut(&wallet.wallet_id()).unwrap();
    keys.accounts.identity_topup.clear();
    info.core_wallet.accounts.identity_topup.clear();
}
