//! The hold of a shielded transfer of unknown outcome: what the saved records say holds a
//! wallet, and the refusals of a second transfer and of a payment into the pool for the same
//! recipient.

use crate::test_support::{
    prelude::*, NoopTestEventHandler as NoopEventHandler, UnreachableProver,
};
use crate::PaymentDelivery;
use std::collections::HashSet;

use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};
use tokio_util::sync::CancellationToken;

use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::unshield_transition::{v0::UnshieldTransitionV0, UnshieldTransition};
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::PaymentAddress;
use simple_signer::signer::SimpleSigner;

use super::super::{
    activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    },
    rebroadcast_pace::{claim_next_rebroadcast, rebroadcasts_allowed},
    store::{InMemoryShieldedStore, PendingRedrive, ShieldedStore, SubwalletId},
    tip_payment_tests::{
        arm_spend, input_note, keys_of, output_to, record_of, store_at, transfer_paying,
        transfer_record,
    },
    viewing_key_bind_tests::{coordinator_at, CapturingPersistence},
    AccountViewingKeys, FileBackedShieldedStore, NetworkShieldedCoordinator, OrchardKeySet,
};
use super::{transfer_hold, ShieldedTransferHold, UnresolvedShieldedTransfer};

const WALLET: [u8; 32] = [7; 32];
const SEED: [u8; 64] = [0x42; 64];

fn raw(address: PaymentAddress) -> [u8; 43] {
    address.to_raw_address_bytes()
}

fn history_row(record: &PendingRedrive, recipient: [u8; 43]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id: record.activity_id,
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: 1_234,
        fee: Some(56),
        counterparty: Some(recipient.to_vec()),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1_700_000_000_000,
        min_note_position: None,
        note_cmxs: Vec::new(),
        spent_nullifiers: record.nullifiers.clone(),
    }
}

#[test]
fn should_hold_a_wallet_while_a_transfer_record_is_on_file_and_free_it_when_the_record_goes() {
    let (mut store, path) = store_at("hold_record_on_file");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = raw(keys_of(2, 0).default_address);
    let other = raw(keys_of(3, 0).default_address);

    assert_eq!(
        transfer_hold(&store, WALLET, Some(&keys)).unwrap(),
        ShieldedTransferHold::default()
    );

    let record = transfer_paying(&payer, keys_of(2, 0).default_address);
    let spent = record.nullifiers[0];
    store
        .save_activity(id, &history_row(&record, paid))
        .unwrap();
    arm_spend(&mut store, id, record.clone());

    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert_eq!(
        hold,
        ShieldedTransferHold {
            transfers: vec![UnresolvedShieldedTransfer {
                account_index: 0,
                activity_id: record.activity_id,
                recipient: Some(paid),
                amount: Some(1_234),
                fee: Some(56),
                started_at_ms: Some(1_700_000_000_000),
                rebroadcasts: 0,
            }],
            unreadable: false,
        }
    );
    assert!(hold.is_held());
    assert!(hold.holds_recipient(&paid));
    assert!(!hold.holds_recipient(&other));
    // Another wallet in the same store is not held by it.
    assert!(!transfer_hold(&store, [9; 32], Some(&keys))
        .unwrap()
        .is_held());

    // A restart restores the hold with the record, before any history row is given back.
    drop(store);
    let mut store = fixtures::open_store(&path);
    let restored = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert_eq!(restored.transfers.len(), 1);
    assert_eq!(restored.transfers[0].recipient, Some(paid));
    // With no row, the record says what it can: the amount its saved transition pays, and
    // when it was first saved.
    assert_eq!(restored.transfers[0].amount, Some(1_000));
    assert_eq!(restored.transfers[0].fee, None);
    assert!(restored.transfers[0]
        .started_at_ms
        .is_some_and(|started| started > 1_700_000_000_000));
    assert!(restored.is_held());

    // One of its notes seen spent settles the transfer either way, and the hold ends. The host
    // hands the notes back at bind; the store keeps only the record across a restart.
    store.save_note(id, &input_note(spent)).unwrap();
    assert!(store.mark_spent(id, &spent).unwrap());
    assert!(!transfer_hold(&store, WALLET, Some(&keys))
        .unwrap()
        .is_held());
}

#[test]
fn should_take_the_recipient_from_the_history_row_when_the_paying_account_has_no_keys() {
    let (mut store, _) = store_at("hold_recipient_from_row");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let paid = raw(keys_of(2, 0).default_address);
    let record = transfer_paying(&payer, keys_of(2, 0).default_address);
    store
        .save_activity(id, &history_row(&record, paid))
        .unwrap();
    arm_spend(&mut store, id, record);

    for keys in [None, Some(BTreeMap::from([(5, keys_of(1, 5))]))] {
        let hold = transfer_hold(&store, WALLET, keys.as_ref()).unwrap();
        assert_eq!(hold.transfers[0].recipient, Some(paid));
        assert!(hold.holds_recipient(&paid));
        assert!(!hold.holds_recipient(&raw(keys_of(3, 0).default_address)));
    }
}

#[test]
fn should_hold_every_recipient_when_a_transfer_does_not_say_whom_it_pays() {
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let anyone = raw(keys_of(3, 0).default_address);
    let id = SubwalletId::new(WALLET, 0);

    // Outputs the paying account cannot read back, and no history row.
    let (mut store, _) = store_at("hold_unreadable_outputs");
    arm_spend(
        &mut store,
        id,
        transfer_record(1, vec![output_to(paid, None)]),
    );
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert_eq!(hold.transfers.len(), 1);
    assert_eq!(hold.transfers[0].recipient, None);
    assert!(hold.is_held());
    assert!(hold.holds_recipient(&anyone));

    // Keys of another seed read none of its outputs.
    let (mut store, _) = store_at("hold_keys_of_another_seed");
    arm_spend(&mut store, id, transfer_paying(&payer, paid));
    let foreign = BTreeMap::from([(0, keys_of(3, 0))]);
    let hold = transfer_hold(&store, WALLET, Some(&foreign)).unwrap();
    assert_eq!(hold.transfers[0].recipient, None);
    assert!(hold.holds_recipient(&anyone));

    // A saved spend whose bytes do not decode: what it is and whom it pays is not known.
    let (mut store, _) = store_at("hold_undecodable_spend");
    arm_spend(
        &mut store,
        id,
        PendingRedrive {
            st_bytes: vec![0xAB; 96],
            ..transfer_paying(&payer, paid)
        },
    );
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert!(hold.transfers.is_empty());
    assert!(hold.unreadable);
    assert!(hold.is_held());
    assert!(hold.holds_recipient(&anyone));

    // A transfer saved without the notes it spends: nothing would settle it by them.
    let (mut store, _) = store_at("hold_transfer_without_notes");
    store
        .arm_redrive(
            id,
            PendingRedrive {
                nullifiers: Vec::new(),
                ..transfer_paying(&payer, paid)
            },
        )
        .unwrap();
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert!(hold.transfers.is_empty());
    assert!(hold.unreadable);
}

#[test]
fn should_hold_a_wallet_whose_saved_spend_row_is_damaged() {
    let (mut store, path) = store_at("hold_damaged_row");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    arm_spend(
        &mut store,
        id,
        transfer_paying(&payer, keys_of(2, 0).default_address),
    );
    drop(store);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE shielded_pending_spends SET nullifiers = x''", [])
        .unwrap();

    let store = fixtures::open_store(&path);
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert!(hold.transfers.is_empty());
    assert!(hold.unreadable);
    assert!(hold.is_held());
    assert!(hold.holds_recipient(&raw(keys_of(3, 0).default_address)));
}

#[test]
fn should_not_hold_a_wallet_for_a_spend_that_is_no_transfer() {
    let (mut store, _) = store_at("hold_other_spend_kinds");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let actions = vec![output_to(
        payer.default_address,
        Some(payer.outgoing_viewing_key.clone()),
    )];
    let unshield = StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
        output_address: PlatformAddress::P2pkh([1; 20]),
        actions: actions.clone(),
        unshielding_amount: 1,
        anchor: [0; 32],
        proof: Vec::new(),
        binding_signature: [0; 64],
    }));
    arm_spend(&mut store, id, record_of(1, unshield, &actions));

    assert_eq!(
        transfer_hold(&store, WALLET, Some(&keys)).unwrap(),
        ShieldedTransferHold::default()
    );
}

type Manager = PlatformWalletManager<CapturingPersistence>;

async fn bound_wallet(
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> (Arc<Manager>, Arc<PlatformWallet>, AccountViewingKeys) {
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::new(CapturingPersistence::default()),
        Arc::new(NoopEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &SEED).await;
    wallet
        .bind_shielded(&SEED, &[0], coordinator)
        .await
        .unwrap();
    let payer = wallet
        .shielded()
        .keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .unwrap();
    (manager, wallet, payer)
}

async fn transfer_to(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
    recipient: &[u8; 43],
) -> WalletResult<()> {
    wallet
        .shielded_transfer_to(
            coordinator,
            &SEED,
            0,
            recipient,
            1_000,
            [0; 36],
            UnreachableProver,
        )
        .await
        .map(drop)
}

fn assert_held(result: WalletResult<()>, what: &str) {
    let error = result.expect_err(what);
    assert_matches!(
        error,
        PlatformWalletError::ShieldedTransferUnresolved,
        "{what}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent, "{what}");
}

fn assert_not_held(result: WalletResult<()>, what: &str) {
    assert!(
        !matches!(
            result,
            Ok(()) | Err(PlatformWalletError::ShieldedTransferUnresolved)
        ),
        "{what}: {result:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_second_shielded_transfer_while_one_is_unresolved() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = keys_of(2, 0).default_address;
    let other = raw(keys_of(3, 0).default_address);

    assert!(!wallet
        .shielded_transfer_hold(&coordinator)
        .await
        .unwrap()
        .is_held());
    assert_not_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "a wallet with nothing on file",
    );

    let record = transfer_paying(&payer, paid);
    let activity_id = record.activity_id;
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, record)
        .unwrap();

    let hold = wallet.shielded_transfer_hold(&coordinator).await.unwrap();
    assert_eq!(hold.transfers.len(), 1);
    assert_eq!(hold.transfers[0].recipient, Some(raw(paid)));
    // The hold is the wallet's: a transfer to anyone is refused, with nothing sent.
    assert_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "the same recipient",
    );
    assert_held(
        transfer_to(&wallet, &coordinator, &other).await,
        "another recipient",
    );
    let keyset = OrchardKeySet::from_seed(&SEED, Network::Testnet, 0).unwrap();
    assert_held(
        wallet
            .shielded_transfer_to_with_keyset(
                &coordinator,
                &keyset,
                0,
                &other,
                1_000,
                [0; 36],
                UnreachableProver,
            )
            .await
            .map(drop),
        "a transfer authorized with a keyset",
    );

    coordinator
        .store()
        .write()
        .await
        .clear_redrive(id, &activity_id)
        .unwrap();
    assert_not_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "once the record is gone",
    );
}

#[tokio::test]
async fn should_refuse_a_shielded_transfer_while_another_is_being_sent() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, _payer) = bound_wallet(&coordinator).await;
    let paid = raw(keys_of(2, 0).default_address);
    let other = raw(keys_of(3, 0).default_address);

    let in_flight = wallet.claim_transfer_in_flight(&paid).unwrap();
    assert_matches!(
        wallet.claim_transfer_in_flight(&other),
        Err(PlatformWalletError::ShieldedTransferUnresolved)
    );
    assert_held(
        transfer_to(&wallet, &coordinator, &other).await,
        "a second transfer",
    );
    // A payment into the pool for the address the transfer in flight pays waits too.
    assert_held(
        wallet
            .ensure_no_unresolved_transfer_to(&coordinator, &paid)
            .await,
        "its recipient",
    );
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &other)
        .await
        .unwrap();

    drop(in_flight);
    assert_not_held(
        transfer_to(&wallet, &coordinator, &other).await,
        "once the first returned",
    );
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &paid)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_refuse_a_payment_into_the_pool_only_for_the_recipient_of_an_unresolved_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = keys_of(2, 0).default_address;
    let other = raw(keys_of(3, 0).default_address);
    let own = raw(payer.default_address);
    let signer = SimpleSigner::default();
    let identity_id = Identifier::from([0xA1; 32]);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, transfer_paying(&payer, paid))
        .unwrap();

    assert_held(
        wallet
            .ensure_no_unresolved_transfer_to(&coordinator, &raw(paid))
            .await,
        "the recipient of the open transfer",
    );
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &other)
        .await
        .unwrap();
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &own)
        .await
        .unwrap();

    // From Platform addresses.
    let from_addresses = async |recipient: &[u8; 43]| {
        wallet
            .begin_shield_from_account(0, 0, Some(recipient), 1_000, [0; 36], None)?
            .send_with_p2pqkh_seed(&coordinator, None, &signer, UnreachableProver)
            .await
            .map(drop)
    };
    assert_held(from_addresses(&raw(paid)).await, "from Platform addresses");
    assert_not_held(
        from_addresses(&other).await,
        "from Platform addresses to another recipient",
    );

    // From an identity.
    let from_identity = async |recipient: &[u8; 43]| {
        wallet
            .shielded_shield_from_identity_to_recipient(
                &coordinator,
                0,
                &identity_id,
                recipient,
                1_000,
                [0; 36],
                &signer,
                UnreachableProver,
            )
            .await
            .map(drop)
    };
    assert_held(from_identity(&raw(paid)).await, "from an identity");
    assert_not_held(
        from_identity(&other).await,
        "from an identity to another recipient",
    );
}

#[tokio::test]
async fn should_let_a_payment_to_the_wallets_own_address_through_whatever_is_on_file() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    // A saved spend that does not decode holds every recipient but the wallet itself.
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            id,
            PendingRedrive {
                st_bytes: vec![0xAB; 96],
                ..transfer_paying(&payer, keys_of(2, 0).default_address)
            },
        )
        .unwrap();

    assert!(
        wallet
            .shielded_transfer_hold(&coordinator)
            .await
            .unwrap()
            .unreadable
    );
    assert_held(
        wallet
            .ensure_no_unresolved_transfer_to(&coordinator, &raw(keys_of(3, 0).default_address))
            .await,
        "anyone else",
    );
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &raw(payer.default_address))
        .await
        .unwrap();
}

#[test]
fn should_serialize_the_transfer_fixture_as_a_shielded_transfer() {
    // The fixtures above stand for what a transfer saves: a record that decodes as one.
    let record = transfer_paying(&keys_of(1, 0), keys_of(2, 0).default_address);
    let transition = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes).unwrap();
    assert_matches!(transition, StateTransition::ShieldedTransfer(_));
    assert_eq!(transition.serialize_to_bytes().unwrap(), record.st_bytes);
}

const ANCHOR: [u8; 32] = [0xA1; 32];

/// A transfer as one is saved now: with the height its anchor was recorded at.
fn anchored_transfer(payer: &AccountViewingKeys, paid: PaymentAddress) -> PendingRedrive {
    PendingRedrive {
        anchor: ANCHOR,
        anchor_height: Some(10),
        ..transfer_paying(payer, paid)
    }
}

/// `record` once the user released it.
fn released_copy(record: &PendingRedrive) -> PendingRedrive {
    PendingRedrive {
        attempts: u32::MAX,
        ..record.clone()
    }
}

fn unshield_record(payer: &AccountViewingKeys) -> PendingRedrive {
    let actions = vec![output_to(
        payer.default_address,
        Some(payer.outgoing_viewing_key.clone()),
    )];
    let unshield = StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
        output_address: PlatformAddress::P2pkh([1; 20]),
        actions: actions.clone(),
        unshielding_amount: 1,
        anchor: [0; 32],
        proof: Vec::new(),
        binding_signature: [0; 64],
    }));
    PendingRedrive {
        anchor_height: Some(10),
        ..record_of(1, unshield, &actions)
    }
}

#[test]
fn should_keep_an_open_transfer_and_its_reservation_through_its_wallets_removal() {
    let (mut store, path) = store_at("hold_through_removal");
    let id = SubwalletId::new(WALLET, 0);
    let other_wallet = SubwalletId::new([9; 32], 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let transfer = anchored_transfer(&payer, paid);
    let spent = transfer.nullifiers[0];
    store
        .save_activity(id, &history_row(&transfer, raw(paid)))
        .unwrap();
    arm_spend(&mut store, id, transfer.clone());
    arm_spend(&mut store, id, unshield_record(&payer));
    arm_spend(&mut store, other_wallet, anchored_transfer(&payer, paid));
    assert!(store.transfers_of_removed_wallets().unwrap().is_empty());

    store.purge_wallet(WALLET).unwrap();

    // Only the transfer stays: the other spend, the notes and the history row are gone.
    let records = store.pending_redrives_for_wallet(WALLET).unwrap();
    assert_eq!(records, vec![(id, transfer.clone())]);
    assert!(store.get_all_notes(id).unwrap().is_empty());
    assert_eq!(
        store
            .get_activity_by_entry_id(id, &transfer.activity_id)
            .unwrap(),
        None
    );
    assert_eq!(
        store.transfers_of_removed_wallets().unwrap(),
        BTreeSet::from([(id, transfer.activity_id)])
    );
    // The other wallet keeps everything, unmarked.
    assert_eq!(
        store
            .pending_redrives_for_wallet(other_wallet.wallet_id)
            .unwrap()
            .len(),
        1
    );

    // The wallet is still held, and the record alone says whom it pays, how much and since when.
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert_eq!(hold.transfers.len(), 1);
    let kept = &hold.transfers[0];
    assert_eq!(kept.recipient, Some(raw(paid)));
    assert_eq!(kept.amount, Some(1_000));
    assert_eq!(kept.fee, None);
    assert!(kept
        .started_at_ms
        .is_some_and(|started| started > 1_600_000_000_000));

    // So is the same wallet in a new process.
    let started = kept.started_at_ms;
    drop(store);
    let mut store = fixtures::open_store(&path);
    let hold = transfer_hold(&store, WALLET, Some(&keys)).unwrap();
    assert_eq!(hold.transfers.len(), 1);
    assert_eq!(hold.transfers[0].started_at_ms, started);
    assert_eq!(
        store.transfers_of_removed_wallets().unwrap(),
        BTreeSet::from([(id, transfer.activity_id)])
    );

    // The wallet added again finds the note the transfer spends reserved, once a scan
    // restores it, and its spend then settles the record.
    store.save_note(id, &input_note(spent)).unwrap();
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    assert!(store.mark_spent(id, &spent).unwrap());
    assert!(!transfer_hold(&store, WALLET, Some(&keys))
        .unwrap()
        .is_held());
    assert!(store.transfers_of_removed_wallets().unwrap().is_empty());
}

/// An older build saved no anchor height. The record stays through the removal, and can be
/// proven expired once a set was seen holding its anchor.
#[tokio::test]
async fn should_keep_a_transfer_saved_without_its_anchor_height_through_a_removal() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let id = SubwalletId::new(WALLET, 0);
    let record = PendingRedrive {
        anchor_height: None,
        ..anchored_transfer(&keys_of(1, 0), keys_of(2, 0).default_address)
    };
    arm_spend(&mut *coordinator.store().write().await, id, record);

    coordinator.unregister_wallet(WALLET).await;

    let held = async || {
        transfer_hold(&*coordinator.store().read().await, WALLET, None)
            .unwrap()
            .is_held()
    };
    let away = async || coordinator.transfers_of_wallets_away(&[]).await.unwrap();
    assert!(held().await);
    // A set without its anchor proves nothing: the anchor may be newer than the set.
    coordinator
        .drop_transfers_pruned_by(away().await, &HashSet::new(), 20)
        .await;
    assert!(held().await);
    coordinator
        .drop_transfers_pruned_by(away().await, &HashSet::from([ANCHOR]), 20)
        .await;
    assert!(held().await);
    coordinator
        .drop_transfers_pruned_by(away().await, &HashSet::new(), 21)
        .await;
    assert!(!held().await);
}

#[test]
fn should_keep_an_open_transfer_through_a_removal_in_the_memory_store() {
    let mut store = InMemoryShieldedStore::default();
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let transfer = anchored_transfer(&payer, keys_of(2, 0).default_address);
    let spent = transfer.nullifiers[0];
    store.save_note(id, &input_note(spent)).unwrap();
    store.mark_pending(id, &spent).unwrap();
    store.arm_redrive(id, transfer.clone()).unwrap();
    store.arm_redrive(id, unshield_record(&payer)).unwrap();

    store.purge_wallet(WALLET).unwrap();

    assert_eq!(
        store.pending_redrives_for_wallet(WALLET).unwrap(),
        vec![(id, transfer)]
    );
    assert!(store.get_all_notes(id).unwrap().is_empty());
    store.save_note(id, &input_note(spent)).unwrap();
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

#[tokio::test]
async fn should_drop_a_removed_wallets_transfer_only_once_its_anchor_is_proven_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let transfer = anchored_transfer(&payer, keys_of(2, 0).default_address);
    {
        let mut store = coordinator.store().write().await;
        arm_spend(&mut store, id, transfer.clone());
    }
    // A record of a wallet that was never removed is none of this pass's.
    assert!(coordinator
        .transfers_of_wallets_away(&[])
        .await
        .unwrap()
        .is_empty());

    coordinator.unregister_wallet(WALLET).await;

    let away = coordinator.transfers_of_wallets_away(&[]).await.unwrap();
    assert_eq!(away.len(), transfer.nullifiers.len());
    assert!(away.iter().all(|(owner, (_, anchor, spend, height))| {
        (*owner, *anchor, *spend, *height) == (id, ANCHOR, Some(transfer.activity_id), Some(10))
    }));
    // An account bound again is settled by the pass's own release, which knows what it scanned.
    assert!(coordinator
        .transfers_of_wallets_away(&[(id, payer.clone())])
        .await
        .unwrap()
        .is_empty());

    let held = async || {
        transfer_hold(&*coordinator.store().read().await, WALLET, None)
            .unwrap()
            .is_held()
    };
    // Its anchor is still recorded: it may yet execute.
    coordinator
        .drop_transfers_pruned_by(away.clone(), &HashSet::from([ANCHOR]), 20)
        .await;
    assert!(held().await);
    // A set proved below the height the anchor was read at says nothing about it.
    coordinator
        .drop_transfers_pruned_by(away.clone(), &HashSet::new(), 9)
        .await;
    assert!(held().await);
    // A set proved at or above that height without the anchor: pruned, and it never comes back.
    coordinator
        .drop_transfers_pruned_by(away, &HashSet::new(), 20)
        .await;
    assert!(!held().await);
    let store = coordinator.store().read().await;
    assert!(store.transfers_of_removed_wallets().unwrap().is_empty());
    assert!(store.stale_pending_spends(id).unwrap().is_empty());
}

/// The wallet can be added again while the pass waits for the recorded anchor set.
#[tokio::test]
async fn should_leave_a_transfer_to_the_scan_of_an_account_bound_while_the_anchors_were_read() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let transfer = anchored_transfer(&payer, keys_of(2, 0).default_address);
    arm_spend(&mut *coordinator.store().write().await, id, transfer);
    coordinator.unregister_wallet(id.wallet_id).await;
    let away = coordinator.transfers_of_wallets_away(&[]).await.unwrap();
    assert!(!away.is_empty());

    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    coordinator
        .drop_transfers_pruned_by(away, &HashSet::new(), 20)
        .await;

    assert!(wallet
        .shielded_transfer_hold(&coordinator)
        .await
        .unwrap()
        .is_held());
}

#[tokio::test]
async fn should_hold_a_wallet_added_again_and_bind_it_without_the_account_of_the_kept_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::new(CapturingPersistence::default()),
        Arc::new(NoopEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &SEED).await;
    let wallet_id = wallet.wallet_id();
    wallet
        .bind_shielded(&SEED, &[0, 1], &coordinator)
        .await
        .unwrap();
    // The transfer is paid from account 1, as a move of an identity's private balance is paid
    // from the identity's account.
    let payer = wallet.shielded().keys.read().await.as_ref().unwrap()[&1].clone();
    let paid = keys_of(2, 0).default_address;
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            SubwalletId::new(wallet_id, 1),
            anchored_transfer(&payer, paid),
        )
        .unwrap();
    drop(wallet);

    // The removal detaches the wallet from the coordinator its manager configured; this one
    // is the test's own, so it is told as the manager tells its own.
    manager.remove_wallet(&wallet_id).await.unwrap();
    coordinator.unregister_wallet(wallet_id).await;
    let again = manager.seeded_wallet(Network::Testnet, &SEED).await;
    assert_eq!(again.wallet_id(), wallet_id);

    // Before any bind the wallet reads as held, with what the history row would have said
    // unknown: the host deleted its rows with the wallet.
    let hold = again.shielded_transfer_hold(&coordinator).await.unwrap();
    assert_eq!(hold.transfers.len(), 1);
    assert_eq!(hold.transfers[0].account_index, 1);
    assert_eq!(hold.transfers[0].recipient, None);

    // A first bind that does not know account 1 yet is not refused for it.
    again
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    assert_held(
        transfer_to(&again, &coordinator, &raw(paid)).await,
        "the wallet added again",
    );
    // With no keys of the paying account, whom it pays is not known: anyone is held.
    assert_held(
        again
            .ensure_no_unresolved_transfer_to(&coordinator, &raw(keys_of(3, 0).default_address))
            .await,
        "a payment into the pool for anyone",
    );

    // Once the account is bound again, the record says whom it pays and how much.
    again
        .bind_shielded(&SEED, &[0, 1], &coordinator)
        .await
        .unwrap();
    let hold = again.shielded_transfer_hold(&coordinator).await.unwrap();
    assert_eq!(hold.transfers[0].recipient, Some(raw(paid)));
    assert_eq!(hold.transfers[0].amount, Some(1_000));
    again
        .ensure_no_unresolved_transfer_to(&coordinator, &raw(keys_of(3, 0).default_address))
        .await
        .unwrap();
}

/// A coordinator with no wallet registered, on a network whose recorded anchor set, proved at
/// height 20, is `recorded`.
async fn coordinator_on_a_network_recording(
    dir: &std::path::Path,
    recorded: Vec<[u8; 32]>,
) -> NetworkShieldedCoordinator {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(recorded)))
        .await
        .unwrap();
    sdk.mock().set_response_height_of::<ShieldedAnchors>(20);
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    NetworkShieldedCoordinator::new(Arc::new(sdk), Network::Testnet, db_path, store)
}

#[tokio::test]
async fn should_drop_a_removed_wallets_expired_transfer_in_a_pass_with_no_wallet_registered() {
    for (recorded, dropped) in [(vec![ANCHOR], false), (Vec::new(), true)] {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_on_a_network_recording(dir.path(), recorded).await;
        let id = SubwalletId::new(WALLET, 0);
        {
            let mut store = coordinator.store().write().await;
            arm_spend(
                &mut store,
                id,
                anchored_transfer(&keys_of(1, 0), keys_of(2, 0).default_address),
            );
            store.purge_wallet(WALLET).unwrap();
        }

        coordinator.sync(true, &CancellationToken::new()).await;

        let store = coordinator.store().read().await;
        assert_eq!(
            !transfer_hold(&store, WALLET, None).unwrap().is_held(),
            dropped,
            "a pruned anchor: {dropped}"
        );
        assert_eq!(
            store.transfers_of_removed_wallets().unwrap().is_empty(),
            dropped
        );
    }
}

#[tokio::test]
async fn should_end_the_hold_of_a_transfer_the_user_released_and_keep_its_record() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = keys_of(2, 0).default_address;
    let record = anchored_transfer(&payer, paid);
    let activity_id = record.activity_id;
    let spent = record.nullifiers[0];
    {
        let mut store = coordinator.store().write().await;
        store
            .save_activity(id, &history_row(&record, raw(paid)))
            .unwrap();
        arm_spend(&mut store, id, record.clone());
    }
    assert_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "before the release",
    );

    // The user's word is required, and nothing changes without it.
    assert_matches!(
        wallet
            .release_shielded_transfer_hold(&coordinator, 0, activity_id, false)
            .await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
    assert!(wallet
        .shielded_transfer_hold(&coordinator)
        .await
        .unwrap()
        .is_held());

    wallet
        .release_shielded_transfer_hold(&coordinator, 0, activity_id, true)
        .await
        .unwrap();

    // The hold is over, for a transfer and for a payment into the pool for the same recipient.
    assert_eq!(
        wallet.shielded_transfer_hold(&coordinator).await.unwrap(),
        ShieldedTransferHold::default()
    );
    assert_not_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "after the release",
    );
    wallet
        .ensure_no_unresolved_transfer_to(&coordinator, &raw(paid))
        .await
        .unwrap();

    // The transfer is not forgotten: its record and its note's reservation stay for a proof to
    // settle, no pass sends it again, and its row reads unknown.
    let store = coordinator.store().read().await;
    let released = released_copy(&record);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![released]);
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    assert_eq!(
        store
            .get_activity_by_entry_id(id, &activity_id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Unknown
    );
    drop(store);

    // A second release, and one of a transfer that is settled, are no error.
    wallet
        .release_shielded_transfer_hold(&coordinator, 0, activity_id, true)
        .await
        .unwrap();
    let mut store = coordinator.store().write().await;
    assert!(store.mark_spent(id, &spent).unwrap());
    assert!(store.pending_redrives(id).unwrap().is_empty());
    drop(store);
    wallet
        .release_shielded_transfer_hold(&coordinator, 0, activity_id, true)
        .await
        .unwrap();
}

#[test]
fn should_keep_a_release_across_a_restart_a_resave_and_the_wallets_removal() {
    let (mut store, path) = store_at("hold_release_durable");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let record = anchored_transfer(&payer, keys_of(2, 0).default_address);
    arm_spend(&mut store, id, record.clone());
    // Nothing to release under another id.
    assert!(!store.release_transfer(id, &[9; 32]).unwrap());

    assert!(store.release_transfer(id, &record.activity_id).unwrap());
    let released = released_copy(&record);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![released.clone()]);
    assert!(!transfer_hold(&store, WALLET, Some(&keys))
        .unwrap()
        .is_held());

    // Saved again as it is, it stays released.
    store.arm_redrive(id, released.clone()).unwrap();

    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![released.clone()]);
    assert!(!transfer_hold(&store, WALLET, Some(&keys))
        .unwrap()
        .is_held());

    // The record outlives the wallet's removal, and so does the user's release of it.
    store.purge_wallet(WALLET).unwrap();
    assert_eq!(store.pending_redrives(id).unwrap(), vec![released]);
    assert!(!transfer_hold(&store, WALLET, Some(&keys))
        .unwrap()
        .is_held());
}

/// A build that knows no release reads the count of re-broadcasts, and its pace allows none.
#[test]
fn should_leave_an_older_build_nothing_to_send_of_a_released_transfer() {
    let (mut store, path) = store_at("hold_release_older_build");
    let id = SubwalletId::new(WALLET, 0);
    let record = anchored_transfer(&keys_of(1, 0), keys_of(2, 0).default_address);
    arm_spend(&mut store, id, record.clone());
    store.release_transfer(id, &record.activity_id).unwrap();
    drop(store);

    let attempts: u32 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT attempts FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(attempts, u32::MAX);
    let height = 1_000_000_000;
    let allowed = rebroadcasts_allowed(record.anchor_height, height);
    assert_eq!(claim_next_rebroadcast(u64::from(attempts), allowed), None);
}

#[tokio::test]
async fn should_release_the_hold_of_a_spend_that_does_not_read_back_only_on_the_users_word() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = keys_of(2, 0).default_address;
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            id,
            PendingRedrive {
                st_bytes: vec![0xAB; 96],
                ..anchored_transfer(&payer, paid)
            },
        )
        .unwrap();
    assert_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "a spend that does not read back",
    );

    assert_matches!(
        wallet
            .release_unreadable_shielded_transfer_hold(&coordinator, false)
            .await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
    assert!(
        wallet
            .shielded_transfer_hold(&coordinator)
            .await
            .unwrap()
            .unreadable
    );

    wallet
        .release_unreadable_shielded_transfer_hold(&coordinator, true)
        .await
        .unwrap();
    assert_eq!(
        wallet.shielded_transfer_hold(&coordinator).await.unwrap(),
        ShieldedTransferHold::default()
    );
    assert_not_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "after the release",
    );
    // It releases nothing but what does not read: a transfer saved later holds as any other.
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, anchored_transfer(&payer, paid))
        .unwrap();
    assert_held(
        transfer_to(&wallet, &coordinator, &raw(paid)).await,
        "a readable transfer saved after it",
    );

    // Nor what stops reading back later: it was not what the user released.
    let later = PendingRedrive {
        activity_id: [0xEE; 32],
        st_bytes: vec![0xCD; 96],
        ..anchored_transfer(&payer, paid)
    };
    {
        let mut store = coordinator.store().write().await;
        store
            .clear_redrive(id, &anchored_transfer(&payer, paid).activity_id)
            .unwrap();
        store.arm_redrive(id, later).unwrap();
    }
    assert!(
        wallet
            .shielded_transfer_hold(&coordinator)
            .await
            .unwrap()
            .unreadable
    );
}

/// A row that is damaged is held as unreadable until the user releases it, through a restart and
/// a removal of its wallet, and another wallet is not held for it.
#[test]
fn should_keep_a_damaged_transfer_through_a_removal_until_the_user_releases_it() {
    let (mut store, path) = store_at("hold_damaged_removal");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    arm_spend(
        &mut store,
        id,
        anchored_transfer(&payer, keys_of(2, 0).default_address),
    );
    drop(store);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE shielded_pending_spends SET nullifiers = x''", [])
        .unwrap();
    let unreadable = |store: &FileBackedShieldedStore, wallet_id| {
        transfer_hold(store, wallet_id, None).unwrap().unreadable
    };

    let mut store = fixtures::open_store(&path);
    assert!(unreadable(&store, WALLET));
    assert!(!unreadable(&store, [8; 32]));
    store.purge_wallet(WALLET).unwrap();
    assert!(unreadable(&store, WALLET));
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert!(unreadable(&store, WALLET));

    store.release_unreadable_transfers(WALLET).unwrap();
    assert!(!unreadable(&store, WALLET));
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert!(!unreadable(&store, WALLET));

    // Released, it goes with the wallet.
    store.purge_wallet(WALLET).unwrap();
    assert!(!store.has_unloaded_note_spends(WALLET));
    drop(store);
    let store = fixtures::open_store(&path);
    assert!(!store.has_unloaded_note_spends(WALLET));
}

/// The same for a transfer whose saved context does not read back, with its note's reservation.
#[test]
fn should_keep_a_quarantined_transfer_and_its_reservation_through_a_removal() {
    let (mut store, path) = store_at("hold_quarantined_removal");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let record = anchored_transfer(&payer, keys_of(2, 0).default_address);
    let spent = record.nullifiers[0];
    arm_spend(&mut store, id, record.clone());
    drop(store);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE shielded_pending_spends SET spend_context = x'FF'",
            [],
        )
        .unwrap();

    let mut store = fixtures::open_store(&path);
    store.purge_wallet(WALLET).unwrap();
    for _ in 0..2 {
        assert!(transfer_hold(&store, WALLET, None).unwrap().unreadable);
        store.save_note(id, &input_note(spent)).unwrap();
        assert!(store.get_unspent_notes(id).unwrap().is_empty());
        drop(store);
        store = fixtures::open_store(&path);
    }

    store.release_unreadable_transfers(WALLET).unwrap();
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert!(!transfer_hold(&store, WALLET, None).unwrap().is_held());
    store.purge_wallet(WALLET).unwrap();
    assert!(store.stale_pending_spends(id).unwrap().is_empty());
}

#[tokio::test]
async fn should_refuse_a_release_while_a_tip_is_being_sent() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, _payer) = bound_wallet(&coordinator).await;
    let release = async || {
        wallet
            .release_shielded_transfer_hold(&coordinator, 0, [1; 32], true)
            .await
    };

    let tip = wallet.admit_shielded_tip().unwrap();
    assert_matches!(
        release().await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
    drop(tip);
    release().await.unwrap();
}

/// A pass that was already running when the user released a transfer, or when its wallet was
/// removed, starts no further sending for the account. One that starts later may.
#[tokio::test]
async fn should_stop_a_running_pass_from_sending_after_a_release_or_a_removal() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, payer) = bound_wallet(&coordinator).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let record = anchored_transfer(&payer, keys_of(2, 0).default_address);
    arm_spend(&mut *coordinator.store().write().await, id, record.clone());

    let running = coordinator.store_epoch().watch();
    assert!(running.may_send_again(&id));
    wallet
        .release_shielded_transfer_hold(&coordinator, 0, record.activity_id, true)
        .await
        .unwrap();
    assert!(!running.may_send_again(&id));

    let next = coordinator.store_epoch().watch();
    assert!(next.may_send_again(&id));
    coordinator.unregister_wallet(id.wallet_id).await;
    assert!(!next.may_send_again(&id));
}

#[tokio::test]
async fn should_refuse_a_release_while_a_transfer_is_being_sent() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let (_manager, wallet, _payer) = bound_wallet(&coordinator).await;
    let in_flight = wallet
        .claim_transfer_in_flight(&raw(keys_of(2, 0).default_address))
        .unwrap();

    assert_matches!(
        wallet
            .release_shielded_transfer_hold(&coordinator, 0, [1; 32], true)
            .await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
    assert_matches!(
        wallet
            .release_unreadable_shielded_transfer_hold(&coordinator, true)
            .await,
        Err(PlatformWalletError::InvalidParameter(_))
    );
    drop(in_flight);
    wallet
        .release_shielded_transfer_hold(&coordinator, 0, [1; 32], true)
        .await
        .unwrap();
}
