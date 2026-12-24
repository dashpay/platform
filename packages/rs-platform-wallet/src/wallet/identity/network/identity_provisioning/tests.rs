use std::collections::BTreeMap;

use dashcore::OutPoint;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::Identity;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use std::assert_matches;

use super::*;
use crate::test_support::fixtures::FixtureWallets;
use crate::test_support::{fixtures, test_platform_wallet_manager_on, NoopTestPersister};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::identity::network::key_admission::network_has_key_exchanges_at;
use crate::wallet::identity::network::master_key_lookup::test_support::{
    expect_index_lookups, post_quantum_identity,
};
use crate::wallet::identity::network::new_identity_keys::new_identity_funding_minimum;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

/// The newest protocol version without the key exchange contract: the classical DashPay pair is
/// still taken there.
fn before_key_exchanges() -> u32 {
    (1..latest())
        .rev()
        .find(|version| !network_has_key_exchanges_at(*version).expect("a known version"))
        .expect("a version before key exchanges")
}

/// The slots the tests provision at, each looked up on Platform first.
const LOOKED_UP_SLOTS: std::ops::Range<u32> = 0..10;

/// A wallet of the test mnemonic whose network runs `network_version` and holds the identities
/// in `registered` (by slot) and no other: every slot of [`LOOKED_UP_SLOTS`] is answered.
async fn wallet_on_network_holding(
    network_version: u32,
    registered: &[(u32, Identity)],
) -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
) {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(network_version).unwrap();
    for slot in LOOKED_UP_SLOTS {
        let at_slot: Vec<(KeyType, Identity)> = registered
            .iter()
            .filter(|(at, _)| *at == slot)
            .map(|(_, identity)| (KeyType::ML_DSA_65_ECDSA_P384, identity.clone()))
            .collect();
        expect_index_lookups(
            &mut sdk,
            &seed(),
            dashcore::Network::Testnet,
            slot,
            &at_slot,
        )
        .await;
    }
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    (manager, wallet)
}

async fn wallet_on_network_version(
    network_version: u32,
) -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
) {
    wallet_on_network_holding(network_version, &[]).await
}

fn seed() -> [u8; 64] {
    *crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap()
}

async fn track_registration_lock(
    wallet: &PlatformWallet,
    tx_version: u16,
    funding_type: AssetLockFundingType,
    identity_index: u32,
    status: AssetLockStatus,
) {
    let identity = wallet.identity();
    let transaction = fixtures::transaction(tx_version, vec![], vec![]);
    let out_point = OutPoint::new(transaction.txid(), 0);
    let mut wm = identity.core.wallet_manager.write().await;
    wm.info_mut(&identity.core.wallet_id)
        .tracked_asset_locks
        .insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index,
                amount: 10_000,
                status,
                proof: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
            },
        );
}

async fn store_identity_at(wallet: &PlatformWallet, identity_index: u32) {
    let identity = wallet.identity();
    let mut wm = identity.core.wallet_manager.write().await;
    wm.info_mut(&identity.core.wallet_id)
        .identity_manager
        .record_new_identity(
            fixtures::identity(Identifier::from([0xB2; 32]), BTreeMap::new()),
            identity_index,
            identity.core.wallet_id,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &identity.persister,
        );
}

#[test]
fn should_pick_the_slot_after_the_highest_used_one() {
    assert_eq!(next_free_identity_slot([]).unwrap(), 0);
    assert_eq!(next_free_identity_slot([0, 3, 1]).unwrap(), 4);
    assert_eq!(
        next_free_identity_slot([LAST_IDENTITY_INDEX - 1]).unwrap(),
        LAST_IDENTITY_INDEX
    );
    let error = next_free_identity_slot([LAST_IDENTITY_INDEX]).unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// Two flows provisioning at the same moment get different slots, each held.
#[tokio::test]
async fn should_give_concurrent_provisionings_different_slots() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity().clone();
    let seed = seed();
    let (first, second) = tokio::join!(
        identity.provision_new_identity_keys(&seed, true),
        identity.provision_new_identity_keys(&seed, true),
    );
    let mut slots = vec![
        first.unwrap().identity_index,
        second.unwrap().identity_index,
    ];
    slots.sort();
    assert_eq!(slots, vec![0, 1]);
    assert_eq!(identity.held_identity_slots().await, vec![0, 1]);
}

/// The slot comes after the stored identities and the registration locks not yet consumed;
/// a consumed registration lock and a lock of another funding type hold no identity slot.
#[tokio::test]
async fn should_skip_stored_identities_and_unconsumed_registration_locks() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    store_identity_at(&wallet, 2).await;
    let provisioned = wallet
        .identity()
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(provisioned.identity_index, 3);

    track_registration_lock(
        &wallet,
        11,
        AssetLockFundingType::IdentityRegistration,
        6,
        AssetLockStatus::RecoveredFromChain,
    )
    .await;
    track_registration_lock(
        &wallet,
        12,
        AssetLockFundingType::IdentityRegistration,
        9,
        AssetLockStatus::Consumed,
    )
    .await;
    track_registration_lock(
        &wallet,
        13,
        AssetLockFundingType::IdentityInvitation,
        20,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let provisioned = wallet
        .identity()
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(provisioned.identity_index, 7);
}

/// A flow that fails with nothing sent ends the hold, so the slot is provisioned again; one that
/// may have sent something, or holds the lock, keeps it.
#[tokio::test]
async fn should_end_the_hold_only_when_the_flow_sent_nothing() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    let seed = seed();

    let first = identity
        .provision_new_identity_keys(&seed, false)
        .await
        .unwrap();
    assert_eq!(first.identity_index, 0);
    let not_sent: WalletResult<()> =
        Err(PlatformWalletError::InvalidParameter("refused".to_string()));
    assert_eq!(
        not_sent.as_ref().unwrap_err().payment_delivery(),
        PaymentDelivery::NotSent
    );
    identity.settle_identity_slot(0, &not_sent).await;
    assert!(identity.held_identity_slots().await.is_empty());

    let again = identity
        .provision_new_identity_keys(&seed, false)
        .await
        .unwrap();
    assert_eq!(again.identity_index, 0);
    let maybe_sent: WalletResult<()> = Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
        "no answer".to_string(),
    ));
    assert_eq!(
        maybe_sent.as_ref().unwrap_err().payment_delivery(),
        PaymentDelivery::MaybeSent
    );
    identity.settle_identity_slot(0, &maybe_sent).await;
    identity.settle_identity_slot(0, &Ok(())).await;
    assert_eq!(identity.held_identity_slots().await, vec![0]);

    let next = identity
        .provision_new_identity_keys(&seed, false)
        .await
        .unwrap();
    assert_eq!(next.identity_index, 1);
}

/// Where the network has the key exchange contract, no classical DashPay pair is added even when
/// asked for: the keys are the SDK's six.
#[tokio::test]
async fn should_add_no_classical_dashpay_pair_where_the_network_has_key_exchanges() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let provisioned = wallet
        .identity()
        .provision_new_identity_keys(&seed(), true)
        .await
        .unwrap();
    assert!(!provisioned.includes_classical_dashpay_keys);
    assert_eq!(provisioned.keys.network_version, latest());
    assert!(provisioned
        .keys
        .keys
        .iter()
        .all(|key| key.key.purpose() != Purpose::ENCRYPTION));
    assert_eq!(
        provisioned.keys.funding_minimum_credits,
        new_identity_funding_minimum(dashcore::Network::Testnet, true, latest()).unwrap()
    );
}

/// Before the key exchange contract, the classical DashPay pair follows the identity's own keys
/// when asked for, at the two key ids after them, derived at the provisioned slot, and the
/// funding minimum counts it; not asked for, the keys are the own keys alone.
#[tokio::test]
async fn should_add_the_classical_dashpay_pair_where_the_network_takes_it() {
    let version = before_key_exchanges();
    let (_manager, wallet) = wallet_on_network_version(version).await;
    let identity = wallet.identity();
    let seed = seed();

    let without = identity
        .provision_new_identity_keys(&seed, false)
        .await
        .unwrap();
    assert!(!without.includes_classical_dashpay_keys);
    let own_count = without.keys.keys.len();

    let with = identity
        .provision_new_identity_keys(&seed, true)
        .await
        .unwrap();
    assert_eq!(with.identity_index, 1);
    assert!(with.includes_classical_dashpay_keys);
    assert_eq!(with.keys.keys.len(), own_count + 2);
    let bounds = ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: "contactRequest".to_string(),
    };
    for (offset, purpose) in [Purpose::ENCRYPTION, Purpose::DECRYPTION]
        .into_iter()
        .enumerate()
    {
        let key = &with.keys.keys[own_count + offset];
        assert_eq!(key.key.id(), (own_count + offset) as u32);
        assert_eq!(key.key.purpose(), purpose);
        assert_eq!(key.key.security_level(), SecurityLevel::MEDIUM);
        assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.key.contract_bounds(), Some(&bounds));
        // Derived at the provisioned slot, as a host derives a key there.
        assert!(key.derivation_path.to_string().contains("/1'/"));
    }
    assert_eq!(
        with.keys.funding_minimum_credits,
        new_identity_funding_minimum(dashcore::Network::Testnet, true, version).unwrap()
    );
    assert!(with.keys.funding_minimum_credits > without.keys.funding_minimum_credits);
}

/// The host's store gets every key, private key included, and the provisioned identity comes
/// back without them; a store that refuses a key ends the hold.
#[tokio::test]
async fn should_hand_the_keys_to_the_store_and_end_the_hold_when_it_refuses() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    let seed = seed();

    let provisioned = identity
        .provision_new_identity_keys(&seed, true)
        .await
        .unwrap();
    let count = provisioned.keys.keys.len();
    let mut stored = Vec::new();
    let persisted = identity
        .persist_provisioned_identity_keys(provisioned, |key| {
            assert!(!key.private_key.is_empty());
            stored.push(key.key.id());
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(persisted.identity_index, 0);
    assert_eq!(stored.len(), count);
    assert_eq!(
        persisted
            .keys
            .iter()
            .map(|key| key.key.id())
            .collect::<Vec<_>>(),
        stored
    );
    assert_eq!(identity.held_identity_slots().await, vec![0]);

    let provisioned = identity
        .provision_new_identity_keys(&seed, true)
        .await
        .unwrap();
    assert_eq!(provisioned.identity_index, 1);
    let error = identity
        .persist_provisioned_identity_keys(provisioned, |_| {
            Err(PlatformWalletError::Persistence("refused".to_string()))
        })
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Persistence(_));
    assert_eq!(identity.held_identity_slots().await, vec![0]);
}

/// Keys another wallet provisioned are refused before any is stored, and a seed of another
/// wallet is refused before any slot is held.
#[tokio::test]
async fn should_refuse_another_wallets_keys_and_seed() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let (_other_manager, other) = wallet_on_network_version(latest()).await;
    let seed = seed();

    let provisioned = other
        .identity()
        .provision_new_identity_keys(&seed, false)
        .await
        .unwrap();
    let mut calls = 0;
    let error = wallet
        .identity()
        .persist_provisioned_identity_keys(provisioned, |_| {
            calls += 1;
            Ok(())
        })
        .await
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::KeyDerivation(_)
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(calls, 0);

    let error = wallet
        .identity()
        .provision_new_identity_keys(&[0x11; 64], false)
        .await
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::SeedMismatch { .. }
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(wallet.identity().held_identity_slots().await.is_empty());
}

/// A slot an identity is already registered at on Platform (another device of the seed, or an
/// earlier run whose outcome the wallet never learned) is skipped and stays held.
#[tokio::test]
async fn should_skip_a_slot_an_identity_is_registered_at_on_platform() {
    let registered = post_quantum_identity(&seed(), dashcore::Network::Testnet, 0, 0xC1);
    let (_manager, wallet) = wallet_on_network_holding(latest(), &[(0, registered)]).await;
    let identity = wallet.identity();
    let provisioned = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(provisioned.identity_index, 1);
    assert_eq!(identity.held_identity_slots().await, vec![0, 1]);
}

/// A slot Platform could not be asked about is not provisioned, and its hold ends.
#[tokio::test]
async fn should_refuse_a_slot_platform_could_not_be_asked_about() {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest()).unwrap();
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let error = wallet
        .identity()
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap_err();
    assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(wallet.identity().held_identity_slots().await.is_empty());
}

/// A host that provisioned a slot and registers nothing there gives it back, and the next
/// provisioning takes it again; giving back a slot that is not held ends nothing.
#[tokio::test]
async fn should_give_a_provisioned_slot_back_to_the_next_provisioning() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    let first = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(first.identity_index, 0);
    assert!(identity.release_provisioned_identity_slot(0).await);
    assert!(!identity.release_provisioned_identity_slot(0).await);
    let again = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(again.identity_index, 0);
}
