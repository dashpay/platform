use std::collections::BTreeMap;

use dashcore::OutPoint;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::Identity;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use simple_signer::signer::SimpleSigner;
use std::assert_matches;

use super::*;
use crate::outbox::kind::{AssetLockIdentityCreate, IdentityCreateOrigin, OperationKind};
use crate::outbox::now;
use crate::outbox::record::{Attempt, DispatchState, Gate, IntentKey, NewOperation, OperationId};
use crate::outbox::store::InsertOutcome;
use crate::test_support::fixtures::FixtureWallets;
use crate::test_support::{fixtures, test_platform_wallet_manager_on, NoopTestPersister};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::UNKNOWN_REGISTRATION_SLOT;
use crate::wallet::identity::network::key_admission::network_has_key_exchanges_at;
use crate::wallet::identity::network::master_key_lookup::test_support::{
    expect_hash160_holders_at_index, expect_index_lookups, planted_hash160_identity,
    post_quantum_identity, too_many_hash160_holders,
};
use crate::wallet::identity::network::new_identity_keys::new_identity_funding_minimum;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::PlatformWallet;
use crate::IdentityFundingInputs;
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
            fixtures::identity(
                Identifier::from([0xB0 + identity_index as u8; 32]),
                BTreeMap::new(),
            ),
            identity_index,
            identity.core.wallet_id,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &identity.persister,
        );
}

/// Provisions a new identity and stores its keys, as a host does before registering: the slot
/// stays held afterwards. Returns the slot.
async fn provision(identity: &IdentityWallet, with_classical_dashpay_keys: bool) -> u32 {
    let provisioned = identity
        .provision_new_identity_keys(&seed(), with_classical_dashpay_keys)
        .await
        .unwrap();
    identity
        .persist_provisioned_identity_keys(provisioned, |_| Ok(()))
        .await
        .unwrap()
        .identity_index
}

#[test]
fn should_pick_the_lowest_slot_no_one_uses() {
    let used = |taken: &'static [u32]| move |index: u32| taken.contains(&index);
    assert_eq!(lowest_free_identity_slot(used(&[])).unwrap(), 0);
    assert_eq!(lowest_free_identity_slot(used(&[0, 1, 3])).unwrap(), 2);
    assert_eq!(lowest_free_identity_slot(used(&[1, 2])).unwrap(), 0);
    let error = lowest_free_identity_slot(|_| true).unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// Two flows provisioning at the same moment get different slots, each held.
#[tokio::test]
async fn should_give_concurrent_provisionings_different_slots() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity().clone();
    let (first, second) = tokio::join!(provision(&identity, true), provision(&identity, true));
    let mut slots = vec![first, second];
    slots.sort();
    assert_eq!(slots, vec![0, 1]);
    assert_eq!(identity.held_identity_slots(), vec![0, 1]);
}

/// The slot is the lowest that no stored identity and no unconsumed registration lock takes; a
/// consumed registration lock and a lock of another funding type take no identity slot.
#[tokio::test]
async fn should_skip_stored_identities_and_unconsumed_registration_locks() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    store_identity_at(&wallet, 0).await;
    store_identity_at(&wallet, 2).await;
    track_registration_lock(
        &wallet,
        11,
        AssetLockFundingType::IdentityRegistration,
        1,
        AssetLockStatus::RecoveredFromChain,
    )
    .await;
    track_registration_lock(
        &wallet,
        12,
        AssetLockFundingType::IdentityRegistration,
        3,
        AssetLockStatus::Consumed,
    )
    .await;
    track_registration_lock(
        &wallet,
        13,
        AssetLockFundingType::IdentityInvitation,
        4,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 3);
    assert_eq!(provision(identity, false).await, 4);
    assert_eq!(provision(identity, false).await, 5);
}

/// A registration lock rebuilt from the chain keeps no slot from a new identity, one an earlier
/// build recorded for slot 0 included once another identity is there.
#[tokio::test]
async fn should_keep_no_slot_for_a_registration_lock_whose_slot_is_not_known() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    track_registration_lock(
        &wallet,
        11,
        AssetLockFundingType::IdentityRegistration,
        UNKNOWN_REGISTRATION_SLOT,
        AssetLockStatus::RecoveredFromChain,
    )
    .await;
    assert_eq!(provision(wallet.identity(), false).await, 0);
    assert_eq!(provision(wallet.identity(), false).await, 1);
}

/// After a restart no hold is left, and the lock's row does not always give the slot of the
/// registration it pays for: an invitation taken back registers at another slot than its lock's,
/// and a rebuilt one's slot is not known. The registration's record does.
#[tokio::test]
async fn should_keep_the_slot_of_a_registration_whose_outcome_is_not_known() {
    for (funding_type, recorded, status, origin, registering_at) in [
        (
            AssetLockFundingType::IdentityInvitation,
            0,
            AssetLockStatus::ChainLocked,
            IdentityCreateOrigin::InvitationReclaim,
            1,
        ),
        (
            AssetLockFundingType::IdentityRegistration,
            UNKNOWN_REGISTRATION_SLOT,
            AssetLockStatus::RecoveredFromChain,
            IdentityCreateOrigin::Registration,
            0,
        ),
    ] {
        let (_manager, wallet) = wallet_on_network_version(latest()).await;
        track_registration_lock(&wallet, 11, funding_type, recorded, status).await;
        let operation = send_registration(&wallet, 11, origin, registering_at);

        let identity = wallet.identity();
        let mut given = Vec::new();
        for _ in 0..2 {
            given.push(identity.reserve_next_identity_slot().await.unwrap().keep());
        }
        assert!(!given.contains(&registering_at), "{origin:?}: {given:?}");

        // The user gave up on it, and it may still register for as long as its lock can pay.
        give_up_on(&wallet, operation);
        let next = identity.reserve_next_identity_slot().await.unwrap();
        assert_ne!(next.identity_index, registering_at, "{origin:?}");
        drop(next);
        {
            let mut info = wallet.core().write_info().await.unwrap();
            let lock = info.tracked_asset_locks.get_mut(&tracked_out_point(11));
            lock.unwrap().status = AssetLockStatus::Consumed;
        }
        assert_eq!(
            identity.reserve_next_identity_slot().await.unwrap().keep(),
            registering_at,
            "{origin:?}"
        );
    }
}

/// A rebuilt lock is resumed at a slot the wallet offers, and Platform does not know yet of a
/// registration that may still land there.
#[tokio::test]
async fn should_not_take_a_slot_a_given_up_registration_may_still_register_at() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    track_registration_lock(
        &wallet,
        11,
        AssetLockFundingType::IdentityInvitation,
        0,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let reclaim = send_registration(&wallet, 11, IdentityCreateOrigin::InvitationReclaim, 0);
    give_up_on(&wallet, reclaim);
    track_registration_lock(
        &wallet,
        12,
        AssetLockFundingType::IdentityRegistration,
        UNKNOWN_REGISTRATION_SLOT,
        AssetLockStatus::RecoveredFromChain,
    )
    .await;

    let error = take_slot(&wallet, 12, 0).await.unwrap_err();

    assert_matches!(error, PlatformWalletError::InvalidParameter(_));
    assert_eq!(recorded_slot(&wallet, 12).await, UNKNOWN_REGISTRATION_SLOT);
    // Held, so that the wallet offers another one.
    assert_eq!(wallet.identity().held_identity_slots(), vec![0]);
    take_slot(&wallet, 12, 1).await.unwrap();
    assert_eq!(recorded_slot(&wallet, 12).await, 1);
}

/// Record a registration paid by the lock of `tx_version` at `identity_index`, as sent, with no
/// outcome known.
fn send_registration(
    wallet: &PlatformWallet,
    tx_version: u16,
    origin: IdentityCreateOrigin,
    identity_index: u32,
) -> OperationId {
    let out_point = tracked_out_point(tx_version);
    let store = wallet.outbox().store();
    let inserted = store
        .insert(NewOperation {
            wallet_id: wallet.wallet_id(),
            kind: OperationKind::IdentityCreateFromAssetLock(AssetLockIdentityCreate {
                out_point,
                identity_index,
                origin,
                seed_verified: Default::default(),
            }),
            intent_key: IntentKey::new("identity-create"),
            gates: vec![Gate::AssetLockOutPoint(out_point)],
            created_at: now(),
        })
        .unwrap();
    let InsertOutcome::Inserted(operation) = inserted else {
        panic!("{inserted:?}");
    };
    let bytes = fixtures::registration_bytes(out_point, 1);
    let attempt = Attempt {
        hash: hash_single(&bytes),
        bytes,
        witness: None,
        protocol_version: latest(),
        dispatch: DispatchState::NotYet,
    };
    store.record_attempt(operation, attempt).unwrap();
    store.claim_dispatch(operation, now()).unwrap();
    operation
}

fn give_up_on(wallet: &PlatformWallet, operation: OperationId) {
    let store = wallet.outbox().store();
    store.abandon(wallet.wallet_id(), operation, now()).unwrap();
}

/// The outpoint [`track_registration_lock`] tracks a lock at.
fn tracked_out_point(tx_version: u16) -> OutPoint {
    OutPoint::new(fixtures::transaction(tx_version, vec![], vec![]).txid(), 0)
}

async fn recorded_slot(wallet: &PlatformWallet, tx_version: u16) -> u32 {
    let wallets = wallet.wallet_manager().read().await;
    wallets.info(&wallet.wallet_id()).tracked_asset_locks[&tracked_out_point(tx_version)]
        .identity_index
}

async fn take_slot(
    wallet: &PlatformWallet,
    tx_version: u16,
    identity_index: u32,
) -> WalletResult<()> {
    wallet
        .identity()
        .take_slot_for_lock(&tracked_out_point(tx_version), identity_index, &seed())
        .await
}

#[tokio::test]
async fn should_record_the_slot_a_rebuilt_registration_lock_is_resumed_at() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    store_identity_at(&wallet, 0).await;
    // The second as a build before the unknown slot recorded it.
    for (tx_version, recorded, resumed_at) in [(11, UNKNOWN_REGISTRATION_SLOT, 6), (12, 0, 2)] {
        track_registration_lock(
            &wallet,
            tx_version,
            AssetLockFundingType::IdentityRegistration,
            recorded,
            AssetLockStatus::RecoveredFromChain,
        )
        .await;

        take_slot(&wallet, tx_version, resumed_at).await.unwrap();

        assert_eq!(recorded_slot(&wallet, tx_version).await, resumed_at);
    }
    // From now on each lock is for its slot: no new identity gets it, and no other resume moves it.
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 1);
    assert_eq!(provision(identity, false).await, 3);
    take_slot(&wallet, 11, 7).await.unwrap();
    assert_eq!(recorded_slot(&wallet, 11).await, 6);
}

#[tokio::test]
async fn should_leave_a_rebuilt_lock_for_any_slot_when_the_one_asked_for_is_used() {
    // Slot 1 is registered on Platform only: the wallet has not found that identity.
    let undiscovered = post_quantum_identity(&seed(), dashcore::Network::Testnet, 1, 0xC1);
    let (_manager, wallet) = wallet_on_network_holding(latest(), &[(1, undiscovered)]).await;
    store_identity_at(&wallet, 0).await;
    for (tx_version, recorded) in [(11, UNKNOWN_REGISTRATION_SLOT), (12, 2)] {
        track_registration_lock(
            &wallet,
            tx_version,
            AssetLockFundingType::IdentityRegistration,
            recorded,
            AssetLockStatus::ChainLocked,
        )
        .await;
    }

    let identity = wallet.identity();
    // The last slot is one this network gives no answer about. Slot 1 stays held, so that it is not
    // offered again.
    for (identity_index, answered, held) in [
        (0, true, vec![]),
        (1, true, vec![1]),
        (2, true, vec![1]),
        (99, false, vec![1]),
    ] {
        let error = take_slot(&wallet, 11, identity_index).await.unwrap_err();

        assert_eq!(
            matches!(error, PlatformWalletError::InvalidParameter(_)),
            answered,
            "slot {identity_index}: {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(recorded_slot(&wallet, 11).await, UNKNOWN_REGISTRATION_SLOT);
        assert_eq!(identity.held_identity_slots(), held);
    }

    // A slot a new identity is provisioned at is not taken from it.
    assert_eq!(provision(identity, false).await, 3);
    let error = take_slot(&wallet, 11, 3).await.unwrap_err();
    assert_matches!(error, PlatformWalletError::InvalidParameter(_));
    assert_eq!(identity.held_identity_slots(), vec![1, 3]);
    assert_eq!(recorded_slot(&wallet, 11).await, UNKNOWN_REGISTRATION_SLOT);
}

/// Slots given back while other provisionings still hold theirs are taken again, lowest first,
/// so after overlapping abandoned attempts the next provisioning lands on the lowest given-back
/// slot instead of past them all.
#[tokio::test]
async fn should_take_given_back_slots_again_when_attempts_overlap() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 0);
    assert_eq!(provision(identity, false).await, 1);
    for _ in 0..5 {
        // The older attempt is abandoned while the newer one is still held.
        assert!(identity.release_provisioned_identity_slot(0));
        assert_eq!(provision(identity, false).await, 0);
        assert!(identity.release_provisioned_identity_slot(1));
        assert_eq!(provision(identity, false).await, 1);
    }
    assert_eq!(identity.held_identity_slots(), vec![0, 1]);
}

/// A provisioning whose keys are never stored (cancelled, or its result dropped) gives its slot
/// back by itself, and a stale result never ends a later reservation of the same slot.
#[tokio::test]
async fn should_give_back_the_slot_of_a_result_that_is_dropped() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    let dropped = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(dropped.identity_index, 0);
    assert_eq!(identity.held_identity_slots(), vec![0]);
    drop(dropped);
    assert!(identity.held_identity_slots().is_empty());

    let stale = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(stale.identity_index, 0);
    // The host gives the slot back, and another provisioning takes it again.
    assert!(identity.release_provisioned_identity_slot(0));
    assert_eq!(provision(identity, false).await, 0);
    drop(stale);
    assert_eq!(identity.held_identity_slots(), vec![0]);
}

/// A flow that fails with nothing sent ends the hold, so the slot is provisioned again; one that
/// may have sent something, or succeeded, keeps it.
#[tokio::test]
async fn should_end_the_hold_only_when_the_flow_sent_nothing() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();

    assert_eq!(provision(identity, false).await, 0);
    let not_sent: WalletResult<()> =
        Err(PlatformWalletError::InvalidParameter("refused".to_string()));
    assert_eq!(
        not_sent.as_ref().unwrap_err().payment_delivery(),
        PaymentDelivery::NotSent
    );
    identity.settle_identity_slot(0, &not_sent);
    assert!(identity.held_identity_slots().is_empty());

    assert_eq!(provision(identity, false).await, 0);
    let maybe_sent: WalletResult<()> = Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
        "no answer".to_string(),
    ));
    assert_eq!(
        maybe_sent.as_ref().unwrap_err().payment_delivery(),
        PaymentDelivery::MaybeSent
    );
    identity.settle_identity_slot(0, &maybe_sent);
    identity.settle_identity_slot(0, &Ok(()));
    assert_eq!(identity.held_identity_slots(), vec![0]);
    assert_eq!(provision(identity, false).await, 1);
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

    let without = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert!(!without.includes_classical_dashpay_keys);
    let own_count = without.keys.keys.len();

    let with = identity
        .provision_new_identity_keys(&seed(), true)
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
        let key_id = (own_count + offset) as u32;
        assert_eq!(key.key.id(), key_id);
        assert_eq!(key.key.purpose(), purpose);
        assert_eq!(key.key.security_level(), SecurityLevel::MEDIUM);
        assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.key.contract_bounds(), Some(&bounds));
        // DIP-9's ECDSA identity path on testnet, at the provisioned slot and the key's id.
        assert_eq!(
            key.derivation_path.to_string(),
            format!("m/9'/1'/5'/0'/0'/{}'/{key_id}'", with.identity_index)
        );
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

    let provisioned = identity
        .provision_new_identity_keys(&seed(), true)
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
    assert_eq!(identity.held_identity_slots(), vec![0]);

    let provisioned = identity
        .provision_new_identity_keys(&seed(), true)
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
    assert_eq!(identity.held_identity_slots(), vec![0]);
}

/// Keys another wallet provisioned are refused before any is stored, and that wallet's hold
/// ends; a seed of another wallet is refused before any slot is held.
#[tokio::test]
async fn should_refuse_another_wallets_keys_and_seed() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let (_other_manager, other) = wallet_on_network_version(latest()).await;

    let provisioned = other
        .identity()
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    assert_eq!(other.identity().held_identity_slots(), vec![0]);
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
    assert!(other.identity().held_identity_slots().is_empty());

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
    assert!(wallet.identity().held_identity_slots().is_empty());
}

/// A slot an identity is already registered at on Platform (another device of the seed, or an
/// earlier run whose outcome the wallet never learned) is skipped and stays held.
#[tokio::test]
async fn should_skip_a_slot_an_identity_is_registered_at_on_platform() {
    let registered = post_quantum_identity(&seed(), dashcore::Network::Testnet, 0, 0xC1);
    let (_manager, wallet) = wallet_on_network_holding(latest(), &[(0, registered)]).await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 1);
    assert_eq!(identity.held_identity_slots(), vec![0, 1]);
}

/// A slot where someone else registered an identity naming the wallet's key is skipped too.
#[tokio::test]
async fn should_skip_a_slot_a_planted_identity_names_the_wallets_key_at() {
    let network = dashcore::Network::Testnet;
    let planted = planted_hash160_identity(&seed(), network, 0, 0xC2);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(network)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest()).unwrap();
    expect_hash160_holders_at_index(&mut sdk, &seed(), network, 0, &[planted]).await;
    expect_index_lookups(&mut sdk, &seed(), network, 1, &[]).await;
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(provision(wallet.identity(), false).await, 1);
}

/// Anyone can register more identities with the hash of the wallet's key than a lookup reads. That
/// slot is passed over and does not keep the wallet from provisioning another.
#[tokio::test]
async fn should_skip_a_slot_whose_hash_too_many_identities_hold() {
    let network = dashcore::Network::Testnet;
    let holders = too_many_hash160_holders(&seed(), network, 0);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(network)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest()).unwrap();
    expect_hash160_holders_at_index(&mut sdk, &seed(), network, 0, &holders).await;
    expect_index_lookups(&mut sdk, &seed(), network, 1, &[]).await;
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(provision(wallet.identity(), false).await, 1);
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
    assert!(wallet.identity().held_identity_slots().is_empty());
}

/// A host that provisioned a slot and registers nothing there gives it back, and the next
/// provisioning takes it again; giving back a slot that is not held ends nothing.
#[tokio::test]
async fn should_give_a_provisioned_slot_back_to_the_next_provisioning() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 0);
    assert!(identity.release_provisioned_identity_slot(0));
    assert!(!identity.release_provisioned_identity_slot(0));
    assert_eq!(provision(identity, false).await, 0);
}

/// An invitation link that does not parse is refused before anything is looked up or sent, and
/// the claim gives the slot back.
#[tokio::test]
async fn should_give_back_the_slot_of_a_claim_whose_link_does_not_parse() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, true).await, 0);
    let error = identity
        .claim_invitation_link(
            "https://not-an-invite",
            0,
            BTreeMap::new(),
            &SimpleSigner::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity.held_identity_slots().is_empty());
}

/// An address-funded registration whose automatic input selection finds nothing to spend is
/// refused before anything is sent, and gives the slot back.
#[tokio::test]
async fn should_give_back_the_slot_when_automatic_address_funding_finds_no_inputs() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    let provisioned = identity
        .provision_new_identity_keys(&seed(), false)
        .await
        .unwrap();
    let provisioned = identity
        .persist_provisioned_identity_keys(provisioned, |_| Ok(()))
        .await
        .unwrap();
    let keys: BTreeMap<u32, dpp::identity::IdentityPublicKey> = provisioned
        .keys
        .into_iter()
        .map(|key| (key.key.id(), key.key))
        .collect();
    let placeholder = fixtures::identity(Identifier::default(), keys);
    let error = wallet
        .register_from_addresses(
            &placeholder,
            IdentityFundingInputs::Auto {
                account_index: 0,
                amount: 1_000_000,
            },
            None,
            provisioned.identity_index,
            &SimpleSigner::default(),
            &SimpleSigner::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity.held_identity_slots().is_empty());
}

/// An address-funded registration with no inputs given is refused before anything is fetched or
/// sent, and gives the slot back.
#[tokio::test]
async fn should_give_back_the_slot_when_explicit_address_funding_has_no_inputs() {
    let (_manager, wallet) = wallet_on_network_version(latest()).await;
    let identity = wallet.identity();
    assert_eq!(provision(identity, false).await, 0);
    let placeholder = fixtures::identity(Identifier::default(), BTreeMap::new());
    let error = wallet
        .register_from_addresses(
            &placeholder,
            IdentityFundingInputs::Explicit(BTreeMap::new()),
            None,
            0,
            &SimpleSigner::default(),
            &SimpleSigner::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity.held_identity_slots().is_empty());
}
