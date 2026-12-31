//! The hold of a shielded transfer of unknown outcome: what the saved records say holds a
//! wallet, and the refusals of a second transfer and of a payment into the pool for the same
//! recipient.

use crate::test_support::{
    prelude::*, NoopTestEventHandler as NoopEventHandler, UnreachableProver,
};
use crate::PaymentDelivery;

use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::unshield_transition::{v0::UnshieldTransitionV0, UnshieldTransition};
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::PaymentAddress;
use simple_signer::signer::SimpleSigner;

use super::super::{
    activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    },
    store::{PendingRedrive, ShieldedStore, SubwalletId},
    tip_payment_tests::{
        arm_spend, input_note, keys_of, output_to, record_of, store_at, transfer_paying,
        transfer_record,
    },
    viewing_key_bind_tests::{coordinator_at, CapturingPersistence},
    AccountViewingKeys, NetworkShieldedCoordinator, OrchardKeySet,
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
    assert_eq!(restored.transfers[0].amount, None);
    assert_eq!(restored.transfers[0].started_at_ms, None);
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
            .shielded_shield_from_account_to_recipient(
                &coordinator,
                0,
                0,
                recipient,
                1_000,
                [0; 36],
                &signer,
                UnreachableProver,
            )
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
