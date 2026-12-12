//! Network ordering and the fetch fold, end to end: a load by index or a
//! refresh answered by a node behind the block an update landed in, and a
//! fetch that lands between an update's snapshot and its post-broadcast
//! apply.

use std::sync::Arc;

use dash_sdk::platform::transition::update_identity_key_limits::raised_key_limits;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::Network;

use super::super::identity_handle::{derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX};
use super::IdentityWallet;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::persister::NoPlatformPersistence;
use crate::{BlockTime, PlatformWallet, PlatformWalletManager};

const SEED: [u8; 64] = [7; 64];
const BALANCE_BEFORE: u64 = 10_000_000;
const BALANCE_AFTER: u64 = 9_000_000;
const LANDED_AT: u64 = 100;

fn key(id: u32, level: SecurityLevel) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: level,
        key_type: KeyType::ECDSA_SECP256K1,
        data: vec![id as u8 + 1; KeyType::ECDSA_SECP256K1.default_size()].into(),
        ..Default::default()
    }
    .into()
}

fn identity_at_revision_1() -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    identity.add_public_key(key(0, SecurityLevel::MASTER));
    identity.add_public_key(key(1, SecurityLevel::HIGH));
    identity.add_public_key(key(2, SecurityLevel::CRITICAL));
    identity.set_revision(1);
    identity.set_balance(BALANCE_BEFORE);
    identity
}

fn update_payload() -> (Vec<IdentityPublicKey>, Vec<u32>) {
    (vec![key(3, SecurityLevel::HIGH)], vec![1])
}

fn identity_at_revision_2() -> Identity {
    let mut identity = identity_at_revision_1();
    let mut key_1 = identity.public_keys()[&1].clone();
    key_1.set_disabled_at(1_700_000_000_000);
    identity.add_public_key(key_1);
    identity.add_public_key(key(3, SecurityLevel::HIGH));
    identity.set_revision(2);
    identity.set_balance(BALANCE_AFTER);
    identity
}

fn master() -> ExtendedPrivKey {
    ExtendedPrivKey::new_master(Network::Testnet, &SEED).unwrap()
}

fn probe() -> PublicKeyHash {
    PublicKeyHash(
        derive_identity_auth_key_hash_from_master(&master(), Network::Testnet, 0, MASTER_KEY_INDEX)
            .unwrap(),
    )
}

async fn wallet_on(sdk: dash_sdk::Sdk) -> Arc<PlatformWallet> {
    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(NoPlatformPersistence),
        Arc::new(Events),
    );
    let wallet = manager.seeded_wallet(Network::Testnet, &SEED).await;
    let mut wm = manager.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .add_identity(
            identity_at_revision_1(),
            0,
            wallet.wallet_id(),
            &wallet.identity().persister,
        )
        .unwrap();
    drop(wm);
    wallet
}

async fn cached(wallet: &IdentityWallet) -> Identity {
    let wm = wallet.core.wallet_manager.read().await;
    wm.get_wallet_info(&wallet.core.wallet_id)
        .unwrap()
        .identity_manager
        .identity(&Identifier::default())
        .unwrap()
        .identity
        .clone()
}

async fn update_snapshot(wallet: &IdentityWallet) -> u64 {
    cached(wallet).await.revision() + 1
}

async fn land_update(
    wallet: &IdentityWallet,
    transition_revision: u64,
    added: Vec<IdentityPublicKey>,
    disabled: Vec<u32>,
) {
    wallet
        .apply_landed_update(
            &Identifier::default(),
            Some(0),
            transition_revision,
            added,
            disabled,
        )
        .await
        .unwrap();
}

async fn balance_read_after_update(wallet: &IdentityWallet) {
    let mut wm = wallet.core.wallet_manager.write().await;
    let managed = wm
        .get_wallet_info_mut(&wallet.core.wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity_mut(&Identifier::default())
        .unwrap();
    managed
        .persist_refreshed_balance(
            BALANCE_AFTER,
            BlockTime::new(LANDED_AT, 0, 1_700_000_000_000),
            &wallet.persister,
        )
        .unwrap();
}

#[derive(Debug)]
struct Seen {
    revision: u64,
    key_1_disabled: bool,
    has_key_3: bool,
    balance: u64,
}

fn seen(identity: &Identity) -> Seen {
    Seen {
        revision: identity.revision(),
        key_1_disabled: identity.public_keys()[&1].is_disabled(),
        has_key_3: identity.public_keys().contains_key(&3),
        balance: identity.balance(),
    }
}

#[derive(Clone, Copy, Debug)]
enum Fetch {
    Load,
    Refresh,
}

async fn sdk_answering(fetch: Fetch, answer: Identity) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::Sdk::new_mock();
    match fetch {
        Fetch::Load => {
            sdk.mock()
                .expect_fetch(probe(), Some(answer))
                .await
                .unwrap();
        }
        Fetch::Refresh => {
            sdk.mock()
                .expect_fetch(Identifier::default(), Some(answer))
                .await
                .unwrap();
        }
    }
    sdk
}

async fn run_fetch(wallet: &IdentityWallet, fetch: Fetch) {
    match fetch {
        Fetch::Load => {
            wallet
                .load_identity_by_index_from_master(0, &master())
                .await
                .unwrap()
                .unwrap();
        }
        Fetch::Refresh => {
            wallet
                .refresh_identity(&Identifier::default())
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn should_keep_a_landed_update_when_a_lagging_fetch_answers_older() {
    for fetch in [Fetch::Load, Fetch::Refresh] {
        let wallet = wallet_on(sdk_answering(fetch, identity_at_revision_1()).await).await;
        let wallet = wallet.identity();

        let transition_revision = update_snapshot(wallet).await;
        let (added, disabled) = update_payload();
        land_update(wallet, transition_revision, added, disabled).await;
        balance_read_after_update(wallet).await;
        let after_update = seen(&cached(wallet).await);
        assert_eq!(after_update.revision, 2, "{fetch:?}");
        assert!(after_update.key_1_disabled && after_update.has_key_3);
        assert_eq!(after_update.balance, BALANCE_AFTER);

        run_fetch(wallet, fetch).await;
        let after_fetch = seen(&cached(wallet).await);
        assert_eq!(after_fetch.revision, 2, "{fetch:?}: cache revision kept");
        assert!(after_fetch.key_1_disabled, "{fetch:?}: disabled key stays");
        assert!(after_fetch.has_key_3, "{fetch:?}: added key stays");
        assert_eq!(
            after_fetch.balance, BALANCE_AFTER,
            "{fetch:?}: balance from the newer proof stays"
        );
        assert_eq!(after_fetch.revision + 1, 3, "{fetch:?}");
    }
}

#[tokio::test]
async fn should_keep_a_second_disable_when_two_lagging_fetches_answer_older() {
    for fetch in [Fetch::Load, Fetch::Refresh] {
        let wallet = wallet_on(sdk_answering(fetch, identity_at_revision_2()).await).await;
        let wallet = wallet.identity();
        {
            let mut wm = wallet.core.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.core.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity = identity_at_revision_2();
        }
        let transition_revision = update_snapshot(wallet).await;
        assert_eq!(transition_revision, 3);
        land_update(wallet, transition_revision, vec![], vec![1]).await;
        let after_update = cached(wallet).await;
        assert_eq!(after_update.revision(), 3, "{fetch:?}");

        for answer in 1..=2 {
            run_fetch(wallet, fetch).await;
            let held = cached(wallet).await;
            assert_eq!(held.revision(), 3, "{fetch:?}: answer {answer}");
            assert_eq!(
                held.public_keys()[&1].disabled_at(),
                after_update.public_keys()[&1].disabled_at(),
                "{fetch:?}: answer {answer} keeps the second disable"
            );
        }
    }
}

#[tokio::test]
async fn should_keep_raised_key_limits_when_a_lagging_fetch_answers_older() {
    const T1: u64 = 1_800_000_000_000;
    const T2: u64 = 1_900_000_000_000;
    let limited =
        |budget, expires| key(3, SecurityLevel::HIGH).with_limits(Some(budget), Some(expires));
    let mut before = identity_at_revision_1();
    before.add_public_key(limited(1_000, T1));

    for fetch in [Fetch::Load, Fetch::Refresh] {
        let wallet = wallet_on(sdk_answering(fetch, before.clone()).await).await;
        let wallet = wallet.identity();
        {
            let mut wm = wallet.core.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.core.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity = before.clone();
        }
        {
            let mut wm = wallet.core.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.core.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .replace_key(limited(5_000, T2), &wallet.persister)
                .unwrap();
        }

        run_fetch(wallet, fetch).await;
        let held = cached(wallet).await;
        let key_3 = held.public_keys()[&3].clone();
        assert_eq!(key_3.total_budget(), Some(5_000), "{fetch:?}: budget kept");
        assert_eq!(key_3.expires_at(), Some(T2), "{fetch:?}: expiry kept");
        let next_top_up = raised_key_limits(&held, 3, Some(500), None).unwrap();
        assert_eq!(next_top_up.0, Some(5_500), "{fetch:?}");
    }
}

#[tokio::test]
async fn should_not_put_the_cache_past_the_chain_when_a_fetch_lands_before_the_apply() {
    for fetch in [Fetch::Load, Fetch::Refresh] {
        let wallet = wallet_on(sdk_answering(fetch, identity_at_revision_2()).await).await;
        let wallet = wallet.identity();

        let transition_revision = update_snapshot(wallet).await;
        assert_eq!(transition_revision, 2);
        run_fetch(wallet, fetch).await;
        assert_eq!(
            cached(wallet).await.revision(),
            2,
            "{fetch:?}: fetch took the landed update"
        );
        let (added, disabled) = update_payload();
        land_update(wallet, transition_revision, added, disabled).await;

        let held = cached(wallet).await;
        assert_eq!(held.revision(), 2, "{fetch:?}: cache at the chain");
        assert_eq!(
            held.public_keys()[&1].disabled_at(),
            identity_at_revision_2().public_keys()[&1].disabled_at(),
            "{fetch:?}: on-chain disable time kept"
        );
        assert!(held.public_keys().contains_key(&3), "{fetch:?}");
    }
}
