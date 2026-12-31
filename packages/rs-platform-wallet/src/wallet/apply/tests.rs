use crate::{test_support::prelude::*, wallet::identity::DashPayProfile};
use key_wallet::{
    managed_account::managed_platform_account::ManagedPlatformAccount, PlatformP2PKHAddress,
};

use dashcore::OutPoint;

use crate::{
    changeset::{
        AssetLockChangeSet, AssetLockEntry, ContactChangeSet, ContactRequestEntry,
        DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry, IdentityChangeSet,
        IdentityEntry, PlatformAddressChangeSet, ReceivedContactRequestKey, SentContactRequestKey,
        TokenBalanceChangeSet,
    },
    wallet::{
        asset_lock::tracked::AssetLockStatus,
        identity::{state::managed_identity::ManagedIdentity, ContactRequest, EstablishedContact},
    },
};
use key_wallet::wallet::{
    managed_wallet_info::{asset_lock_builder::AssetLockFundingType, ManagedWalletInfo},
    Wallet,
};

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

fn build_test_wallet() -> Wallet {
    Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).unwrap()
}

fn empty_info(wallet: &Wallet) -> PlatformWalletInfo {
    PlatformWalletInfo::fixture(ManagedWalletInfo::from_wallet(wallet, 0))
}

fn make_test_identity(id_byte: u8, revision: u64) -> Identity {
    Identity::V0(IdentityV0 {
        id: identifier(id_byte),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision,
    })
}

fn make_test_contact_request(sender: u8, recipient: u8) -> ContactRequest {
    fixtures::request(identifier(sender), identifier(recipient), 100_000, 0)
}

#[test]
fn apply_empty_changeset_is_noop() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let cs = PlatformWalletChangeSet::default();
    info.apply_changeset(&mut wallet, cs).unwrap();
    assert!(info.identity_manager.is_empty());
    assert!(info.tracked_asset_locks.is_empty());
}

#[test]
fn apply_identity_insert_then_remove() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let id_a = identifier(1u8);
    let id_b = identifier(2u8);

    let mut cs = PlatformWalletChangeSet::default();
    let mut id_cs = IdentityChangeSet::default();
    let mut managed_a = ManagedIdentity::new(make_test_identity(1, 0), 0);
    managed_a.wallet_id = Some([1u8; 32]);
    let mut managed_b = ManagedIdentity::new(make_test_identity(2, 0), 1);
    managed_b.wallet_id = Some([1u8; 32]);
    id_cs
        .identities
        .insert(id_a, IdentityEntry::from_managed(&managed_a));
    id_cs
        .identities
        .insert(id_b, IdentityEntry::from_managed(&managed_b));
    cs.identities = Some(id_cs);

    info.apply_changeset(&mut wallet, cs).unwrap();
    assert_eq!(info.identity_manager.identity_count(), 2);

    let mut cs = PlatformWalletChangeSet::default();
    let mut id_cs = IdentityChangeSet::default();
    id_cs.removed.insert(id_a);
    cs.identities = Some(id_cs);

    info.apply_changeset(&mut wallet, cs).unwrap();
    assert_eq!(info.identity_manager.identity_count(), 1);
    assert!(info.identity_manager.identity(&id_b).is_some());
}

#[test]
fn should_not_keep_a_name_row_of_an_identity_the_same_changeset_removes() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let (removed, kept) = (identifier(1u8), identifier(2u8));
    let row = |owner| DpnsNameStateEntry {
        document_id: identifier(3u8),
        wallet_identity_id: owner,
        label: "Alice".to_string(),
        normalized_label: "a11ce".to_string(),
        normalized_parent_domain_name: "dash".to_string(),
        price: None,
        status: DpnsNameSaleStatus::Owned,
        created_at_ms: None,
        updated_at_ms: None,
        transferred_at_ms: None,
        last_synced_at_ms: 1,
    };
    let cs = PlatformWalletChangeSet {
        identities: Some(IdentityChangeSet {
            removed: [removed].into(),
            ..Default::default()
        }),
        dpns_name_states: Some(DpnsNameStateChangeSet {
            names: [removed, kept].map(|id| (row(id).key(), row(id))).into(),
            removed: Default::default(),
        }),
        ..Default::default()
    };

    info.apply_changeset(&mut wallet, cs).unwrap();

    assert_eq!(
        info.dpns_name_states.into_values().collect::<Vec<_>>(),
        [row(kept)]
    );
}

#[test]
fn apply_identity_double_apply_is_idempotent() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let id = identifier(7u8);
    let mut managed = ManagedIdentity::new(make_test_identity(7, 1), 3);
    managed.wallet_id = Some([2u8; 32]);

    let mut cs = PlatformWalletChangeSet::default();
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(&managed));
    cs.identities = Some(id_cs);

    info.apply_changeset(&mut wallet, cs.clone()).unwrap();
    info.apply_changeset(&mut wallet, cs).unwrap();

    let restored = info.managed(&id);
    assert_eq!(restored.identity_index, Some(3));
    assert_eq!(restored.wallet_id, Some([2u8; 32]));
}

#[test]
fn apply_contacts_with_orphan_owner_skips_silently() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let owner = identifier(99u8);
    let other = identifier(1u8);
    let mut cs = PlatformWalletChangeSet::default();
    let mut contact_cs = ContactChangeSet::default();
    contact_cs.sent_requests.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: other,
        },
        ContactRequestEntry {
            request: make_test_contact_request(99, 1),
        },
    );
    cs.contacts = Some(contact_cs);

    // Apply must not error.
    info.apply_changeset(&mut wallet, cs).unwrap();
}

#[test]
fn apply_established_drops_pending_entries() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let owner_id = identifier(1u8);
    let other_id = identifier(2u8);

    let mut id_cs = IdentityChangeSet::default();
    let mut managed = ManagedIdentity::new(make_test_identity(1, 0), 0);
    managed.apply_sent_contact_request(make_test_contact_request(1, 2));
    managed.apply_incoming_contact_request(make_test_contact_request(2, 1));
    id_cs
        .identities
        .insert(owner_id, IdentityEntry::from_managed(&managed));
    let mut cs = PlatformWalletChangeSet::default();
    cs.identities = Some(id_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();

    let established = EstablishedContact::new(
        other_id,
        make_test_contact_request(1, 2),
        make_test_contact_request(2, 1),
    );
    let mut contact_cs = ContactChangeSet::default();
    contact_cs.established.insert(
        SentContactRequestKey {
            owner_id,
            recipient_id: other_id,
        },
        established,
    );
    let mut cs = PlatformWalletChangeSet::default();
    cs.contacts = Some(contact_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();

    let managed = info.managed(&owner_id);
    assert!(managed
        .dashpay()
        .established_contacts()
        .contains_key(&other_id));
    assert!(!managed
        .dashpay()
        .sent_contact_requests()
        .contains_key(&other_id));
    assert!(!managed
        .dashpay()
        .incoming_contact_requests()
        .contains_key(&other_id));
}

#[test]
fn apply_platform_addresses_insert_and_remove() {
    use key_wallet::bip32::{ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};

    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let base_path = DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(1)),
        ChildNumber::Hardened(ChildIndex::new_const(17)),
        ChildNumber::Hardened(ChildIndex::ZERO),
        ChildNumber::Hardened(ChildIndex::ZERO),
    ]);
    let pool = AddressPool::new_without_generation(
        base_path,
        AddressPoolType::Absent,
        20,
        Network::Testnet,
    );
    let platform_account =
        ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
    info.core_wallet
        .accounts
        .insert_platform_account(platform_account);

    let p2pkh1 = PlatformP2PKHAddress::new([10u8; 20]);
    let p2pkh2 = PlatformP2PKHAddress::new([20u8; 20]);

    use dash_sdk::platform::address_sync::AddressFunds;
    let funds = |balance, nonce| AddressFunds {
        balance,
        nonce,
        as_of_height: 0,
    };
    let wallet_id: WalletId = [0u8; 32];
    let entry = |address_index, address, funds| crate::PlatformAddressBalanceEntry {
        wallet_id,
        account_index: 0,
        address_index,
        address,
        funds,
    };

    let mut addr_cs = PlatformAddressChangeSet::default();
    addr_cs.addresses.push(entry(0, p2pkh1, funds(100, 0)));
    addr_cs.addresses.push(entry(1, p2pkh2, funds(200, 0)));
    let mut cs = PlatformWalletChangeSet::default();
    cs.platform_addresses = Some(addr_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();
    let account = info
        .core_wallet
        .first_platform_payment_managed_account()
        .unwrap();
    assert_eq!(account.address_credit_balance(&p2pkh1), 100);
    assert_eq!(account.address_credit_balance(&p2pkh2), 200);

    let mut addr_cs = PlatformAddressChangeSet::default();
    addr_cs.addresses.push(entry(0, p2pkh1, funds(150, 0)));
    addr_cs.addresses.push(entry(1, p2pkh2, funds(0, 0)));
    let mut cs = PlatformWalletChangeSet::default();
    cs.platform_addresses = Some(addr_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();
    let account = info
        .core_wallet
        .first_platform_payment_managed_account()
        .unwrap();
    assert_eq!(account.address_credit_balance(&p2pkh1), 150);
    assert_eq!(account.address_credit_balance(&p2pkh2), 0);
}

#[test]
fn apply_asset_locks_field_rename() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let out_point = OutPoint::default();
    let mut al_cs = AssetLockChangeSet::default();
    al_cs.asset_locks.insert(
        out_point,
        AssetLockEntry {
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
            out_point,
            transaction: fixtures::transaction(3, vec![], vec![]),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount_duffs: 5_000,
            status: AssetLockStatus::Built,
            proof: None,
        },
    );
    let mut cs = PlatformWalletChangeSet::default();
    cs.asset_locks = Some(al_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();
    let lock = info.tracked_asset_locks.get(&out_point).unwrap();
    assert_eq!(lock.amount, 5_000);

    let mut consumed_entry: AssetLockEntry = lock.into();
    consumed_entry.status = AssetLockStatus::Consumed;
    consumed_entry.proof = None;
    let mut al_cs = AssetLockChangeSet::default();
    al_cs.asset_locks.insert(out_point, consumed_entry);
    let mut cs = PlatformWalletChangeSet::default();
    cs.asset_locks = Some(al_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();
    assert_eq!(
        info.tracked_asset_locks.get(&out_point).unwrap().status,
        AssetLockStatus::Consumed
    );

    let mut al_cs = AssetLockChangeSet::default();
    al_cs.removed.insert(out_point);
    let mut cs = PlatformWalletChangeSet::default();
    cs.asset_locks = Some(al_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();
    assert_eq!(
        info.tracked_asset_locks[&out_point].status,
        AssetLockStatus::Consumed
    );
}

fn recovery_asset_lock(status: AssetLockStatus, operation_id: Option<[u8; 16]>) -> AssetLockEntry {
    AssetLockEntry {
        operation_id,
        out_point: OutPoint::default(),
        transaction: fixtures::transaction(3, vec![], vec![]),
        account_index: 0,
        funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
        identity_index: 0,
        amount_duffs: 5_000,
        status,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    }
}

fn apply_recovery_asset_lock(
    info: &mut PlatformWalletInfo,
    wallet: &mut Wallet,
    entry: AssetLockEntry,
) {
    let mut locks = AssetLockChangeSet::default();
    locks.asset_locks.insert(entry.out_point, entry);
    info.apply_changeset(
        wallet,
        PlatformWalletChangeSet {
            asset_locks: Some(locks),
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn should_preserve_asset_lock_recovery_metadata_when_applying_stale_snapshots() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let operation_id = Some([42; 16]);
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::Broadcast, operation_id),
    );

    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::RecoveredFromChain, None),
    );
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.operation_id, operation_id);
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);

    let newest = recovery_asset_lock(AssetLockStatus::ChainLocked, operation_id);
    apply_recovery_asset_lock(&mut info, &mut wallet, newest.clone());
    apply_recovery_asset_lock(&mut info, &mut wallet, newest);
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.operation_id, operation_id);
    assert_eq!(restored.status, AssetLockStatus::ChainLocked);
}

#[test]
fn should_preserve_the_shielded_recipient_when_applying_stale_snapshots() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let recipient = [0x81u8; crate::changeset::SHIELDED_RECIPIENT_SIZE];
    let mut recorded = recovery_asset_lock(AssetLockStatus::Broadcast, None);
    recorded.shielded_recipient = Some(recipient);
    apply_recovery_asset_lock(&mut info, &mut wallet, recorded);

    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::RecoveredFromChain, None),
    );
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.shielded_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);

    let mut redirected = recovery_asset_lock(AssetLockStatus::ChainLocked, None);
    redirected.shielded_recipient = Some([0x82; crate::changeset::SHIELDED_RECIPIENT_SIZE]);
    apply_recovery_asset_lock(&mut info, &mut wallet, redirected);
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.shielded_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);
}

#[test]
fn should_preserve_the_identity_recipient_when_applying_stale_snapshots() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let recipient = dpp::prelude::Identifier::from([0x83u8; 32]);
    let mut recorded = recovery_asset_lock(AssetLockStatus::Broadcast, None);
    recorded.identity_recipient = Some(recipient);
    apply_recovery_asset_lock(&mut info, &mut wallet, recorded);

    // A stale snapshot without the recipient keeps it.
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::RecoveredFromChain, None),
    );
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.identity_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);

    // A snapshot naming another identity is dropped whole.
    let mut redirected = recovery_asset_lock(AssetLockStatus::ChainLocked, None);
    redirected.identity_recipient = Some(dpp::prelude::Identifier::from([0x84u8; 32]));
    apply_recovery_asset_lock(&mut info, &mut wallet, redirected);
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.identity_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);
}

#[test]
fn should_preserve_platform_address_recipients_when_applying_stale_snapshots() {
    use crate::changeset::PlatformAddressRecipients;
    use dpp::address_funds::PlatformAddress;
    let recipients = |hash: u8| {
        PlatformAddressRecipients::new(
            [
                (PlatformAddress::P2pkh([hash; 20]), Some(1_000)),
                (PlatformAddress::P2pkh([0x01; 20]), None),
            ]
            .into(),
        )
        .unwrap()
    };
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let mut recorded = recovery_asset_lock(AssetLockStatus::Broadcast, None);
    recorded.platform_address_recipients = Some(recipients(0x91));
    apply_recovery_asset_lock(&mut info, &mut wallet, recorded);

    // A stale snapshot without the recipients (reconstruction, a status
    // advance from an older row) keeps them.
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::RecoveredFromChain, None),
    );
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.platform_address_recipients, Some(recipients(0x91)));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);

    // A snapshot naming other recipients is dropped whole.
    let mut redirected = recovery_asset_lock(AssetLockStatus::ChainLocked, None);
    redirected.platform_address_recipients = Some(recipients(0x92));
    apply_recovery_asset_lock(&mut info, &mut wallet, redirected);
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.platform_address_recipients, Some(recipients(0x91)));
    assert_eq!(restored.status, AssetLockStatus::RecoveredFromChain);
}

#[test]
fn should_keep_consumed_asset_locks_terminal_when_applying_stale_snapshots() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let operation_id = Some([42; 16]);
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::Consumed, operation_id),
    );
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::Broadcast, None),
    );
    let mut removed = AssetLockChangeSet::default();
    removed.removed.insert(OutPoint::default());
    info.apply_changeset(
        &mut wallet,
        PlatformWalletChangeSet {
            asset_locks: Some(removed),
            ..Default::default()
        },
    )
    .unwrap();
    let restored = &info.tracked_asset_locks[&OutPoint::default()];
    assert_eq!(restored.operation_id, operation_id);
    assert_eq!(restored.status, AssetLockStatus::Consumed);
}

#[test]
fn should_preserve_a_completion_receipt_over_generic_consumption_and_removal() {
    for receipt in [AssetLockStatus::DrainCompleted, AssetLockStatus::Refunded] {
        let mut wallet = build_test_wallet();
        let mut info = empty_info(&wallet);
        for status in [
            AssetLockStatus::Consumed,
            receipt.clone(),
            AssetLockStatus::Consumed,
            AssetLockStatus::Broadcast,
        ] {
            apply_recovery_asset_lock(
                &mut info,
                &mut wallet,
                recovery_asset_lock(status.clone(), Some([42; 16])),
            );
            if status == receipt {
                assert_eq!(
                    info.tracked_asset_locks[&OutPoint::default()].status,
                    status
                );
            }
        }
        let mut removed = AssetLockChangeSet::default();
        removed.removed.insert(OutPoint::default());
        info.apply_changeset(
            &mut wallet,
            PlatformWalletChangeSet {
                asset_locks: Some(removed),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            info.tracked_asset_locks[&OutPoint::default()].status,
            receipt
        );
    }
}

#[test]
fn should_ignore_conflicting_asset_lock_operation_snapshots() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let original = recovery_asset_lock(AssetLockStatus::Broadcast, Some([42; 16]));
    apply_recovery_asset_lock(&mut info, &mut wallet, original.clone());
    apply_recovery_asset_lock(
        &mut info,
        &mut wallet,
        recovery_asset_lock(AssetLockStatus::Consumed, Some([43; 16])),
    );
    assert_eq!(
        AssetLockEntry::from(&info.tracked_asset_locks[&OutPoint::default()]),
        original
    );
}

#[test]
fn apply_token_balance_changeset_is_noop_on_info() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let identity = identifier(5u8);
    let token = identifier(10u8);

    let mut tok_cs = TokenBalanceChangeSet::default();
    tok_cs.balances.insert((identity, token), 999);
    tok_cs.removed_balances.insert((identity, token));
    let mut cs = PlatformWalletChangeSet::default();
    cs.token_balances = Some(tok_cs);
    info.apply_changeset(&mut wallet, cs).unwrap();

    // No assertion against `info` — the field is gone. The point
    // of this test is the call must not error.
}

fn wrap_id(id_cs: IdentityChangeSet) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        identities: Some(id_cs),
        ..Default::default()
    }
}

fn wrap_contacts(contact_cs: ContactChangeSet) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        contacts: Some(contact_cs),
        ..Default::default()
    }
}

const ROUND_TRIP_WALLET_ID: [u8; 32] = [9u8; 32];

#[test]
fn round_trip_add_identity() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    info_a
        .identity_manager
        .add_identity(make_test_identity(1, 1), 7, ROUND_TRIP_WALLET_ID, &p)
        .unwrap();
    let id = identifier(1u8);

    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let a = info_a.managed(&id);
    let b = info_b.managed(&id);
    assert_eq!(a.identity_index, b.identity_index);
    assert_eq!(a.identity_index, Some(7));
    assert_eq!(a.wallet_id, b.wallet_id);
    assert_eq!(a.wallet_id, Some(ROUND_TRIP_WALLET_ID));
    assert_eq!(
        info_a
            .identity_manager
            .highest_registration_index(&ROUND_TRIP_WALLET_ID),
        info_b
            .identity_manager
            .highest_registration_index(&ROUND_TRIP_WALLET_ID),
    );
}

#[test]
fn round_trip_remove_identity() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
        info.identity_manager
            .add_identity(make_test_identity(2, 1), 1, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let id1 = identifier(1u8);
    let id2 = identifier(2u8);

    info_a.identity_manager.remove_identity(&id1, &p).unwrap();

    let mut id_cs = IdentityChangeSet::default();
    id_cs.removed.insert(id1);

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    assert_eq!(info_a.identity_manager.identity_count(), 1);
    assert_eq!(info_b.identity_manager.identity_count(), 1);
    assert!(info_a.identity_manager.identity(&id2).is_some());
    assert!(info_b.identity_manager.identity(&id2).is_some());
}

#[test]
fn round_trip_dpns_name() {
    use crate::wallet::identity::state::managed_identity::DpnsNameInfo;

    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let id = identifier(1u8);

    info_a.managed_mut(&id).add_dpns_name(
        DpnsNameInfo {
            label: "alice".into(),
            acquired_at: Some(123_456),
        },
        &p,
    );

    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let a = info_a.managed(&id);
    let b = info_b.managed(&id);
    assert_eq!(a.dpns_names.len(), b.dpns_names.len());
    assert_eq!(
        a.dpns_names.first().map(|n| n.label.as_str()),
        Some("alice")
    );
    assert_eq!(
        b.dpns_names.first().map(|n| n.label.as_str()),
        Some("alice")
    );
}

#[test]
fn round_trip_block_time_updates() {
    use crate::wallet::identity::state::managed_identity::BlockTime;

    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let id = identifier(1u8);
    let bt = BlockTime::new(100, 200, 1_700_000_000);

    info_a.managed_mut(&id).update_balance_block_time(bt, &p);
    info_a.managed_mut(&id).update_keys_sync_block_time(bt, &p);

    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let a = info_a.managed(&id);
    let b = info_b.managed(&id);
    assert_eq!(
        a.last_updated_balance_block_time,
        b.last_updated_balance_block_time
    );
    assert_eq!(a.last_synced_keys_block_time, b.last_synced_keys_block_time);
    assert_eq!(b.last_updated_balance_block_time, Some(bt));
}

#[test]
fn highest_registration_index_advances_on_add() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let p = noop_persister();

    assert_eq!(
        info_a
            .identity_manager
            .highest_registration_index(&ROUND_TRIP_WALLET_ID),
        None
    );
    info_a
        .identity_manager
        .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
        .unwrap();
    info_a
        .identity_manager
        .add_identity(make_test_identity(2, 1), 5, ROUND_TRIP_WALLET_ID, &p)
        .unwrap();

    assert_eq!(
        info_a
            .identity_manager
            .highest_registration_index(&ROUND_TRIP_WALLET_ID),
        Some(5)
    );
}

#[test]
fn round_trip_sent_contact_request_no_auto_establish() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let recipient = identifier(2u8);

    info_a
        .managed_mut(&owner)
        .add_sent_contact_request(make_test_contact_request(1, 2), &p)
        .unwrap();

    let request = make_test_contact_request(1, 2);
    let mut contact_cs = ContactChangeSet::default();
    contact_cs.sent_requests.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: recipient,
        },
        ContactRequestEntry { request },
    );
    assert!(contact_cs.established.is_empty());

    info_b
        .apply_changeset(&mut wallet_b, wrap_contacts(contact_cs))
        .unwrap();

    let b_owner = info_b.managed(&owner);
    assert!(b_owner
        .dashpay()
        .sent_contact_requests()
        .contains_key(&recipient));
    assert!(b_owner.dashpay().incoming_contact_requests().is_empty());
    assert!(b_owner.dashpay().established_contacts().is_empty());
}

#[test]
fn round_trip_auto_establish_contact() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let other = identifier(2u8);

    info_a
        .managed_mut(&owner)
        .add_incoming_contact_request(make_test_contact_request(2, 1), &p)
        .unwrap();

    let incoming_req = make_test_contact_request(2, 1);
    let mut cs_in = ContactChangeSet::default();
    cs_in.incoming_requests.insert(
        ReceivedContactRequestKey {
            owner_id: owner,
            sender_id: other,
        },
        ContactRequestEntry {
            request: incoming_req,
        },
    );

    info_a
        .managed_mut(&owner)
        .add_sent_contact_request(make_test_contact_request(1, 2), &p)
        .unwrap();

    let a_established = info_a
        .managed(&owner)
        .dashpay()
        .established_contacts()
        .get(&other)
        .cloned()
        .unwrap();

    let mut cs_out = ContactChangeSet::default();
    cs_out.established.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: other,
        },
        a_established,
    );
    assert!(cs_out.sent_requests.is_empty());

    info_b
        .apply_changeset(&mut wallet_b, wrap_contacts(cs_in))
        .unwrap();
    info_b
        .apply_changeset(&mut wallet_b, wrap_contacts(cs_out))
        .unwrap();

    let a_owner = info_a.managed(&owner);
    let b_owner = info_b.managed(&owner);
    assert!(a_owner
        .dashpay()
        .established_contacts()
        .contains_key(&other));
    assert!(b_owner
        .dashpay()
        .established_contacts()
        .contains_key(&other));
    assert!(a_owner.dashpay().sent_contact_requests().is_empty());
    assert!(b_owner.dashpay().sent_contact_requests().is_empty());
    assert!(a_owner.dashpay().incoming_contact_requests().is_empty());
    assert!(b_owner.dashpay().incoming_contact_requests().is_empty());
}

#[test]
fn round_trip_remove_contact_request() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let recipient = identifier(2u8);

    info_a
        .managed_mut(&owner)
        .add_sent_contact_request(make_test_contact_request(1, 2), &p)
        .unwrap();
    let mut insert_cs = ContactChangeSet::default();
    insert_cs.sent_requests.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: recipient,
        },
        ContactRequestEntry {
            request: make_test_contact_request(1, 2),
        },
    );
    info_b
        .apply_changeset(&mut wallet_b, wrap_contacts(insert_cs))
        .unwrap();

    let (_, remove_cs) = info_a
        .managed_mut(&owner)
        .remove_sent_contact_request(&recipient);
    assert!(remove_cs.removed_sent.contains(&SentContactRequestKey {
        owner_id: owner,
        recipient_id: recipient
    }));

    info_b
        .apply_changeset(&mut wallet_b, wrap_contacts(remove_cs))
        .unwrap();

    let a_owner = info_a.managed(&owner);
    let b_owner = info_b.managed(&owner);
    assert!(a_owner.dashpay().sent_contact_requests().is_empty());
    assert!(b_owner.dashpay().sent_contact_requests().is_empty());
}

#[test]
fn apply_remove_sole_identity_empties_bucket() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let id = identifier(1u8);
    let mut id_cs = IdentityChangeSet::default();
    let mut managed = ManagedIdentity::new(make_test_identity(1, 0), 0);
    managed.wallet_id = Some([3u8; 32]);
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(&managed));
    info.apply_changeset(&mut wallet, wrap_id(id_cs)).unwrap();
    assert!(info.identity_manager.identity(&id).is_some());

    let mut id_cs = IdentityChangeSet::default();
    id_cs.removed.insert(id);
    info.apply_changeset(&mut wallet, wrap_id(id_cs)).unwrap();

    assert_eq!(info.identity_manager.identity_count(), 0);
    assert!(info.identity_manager.is_empty());
}

#[test]
fn apply_remove_tombstone_double_apply_is_noop() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let id_a = identifier(1u8);
    let id_b = identifier(2u8);
    let mut id_cs = IdentityChangeSet::default();
    let mut m_a = ManagedIdentity::new(make_test_identity(1, 0), 0);
    m_a.wallet_id = Some([3u8; 32]);
    let mut m_b = ManagedIdentity::new(make_test_identity(2, 0), 1);
    m_b.wallet_id = Some([3u8; 32]);
    id_cs
        .identities
        .insert(id_a, IdentityEntry::from_managed(&m_a));
    id_cs
        .identities
        .insert(id_b, IdentityEntry::from_managed(&m_b));
    info.apply_changeset(&mut wallet, wrap_id(id_cs)).unwrap();

    let mut tombstone = IdentityChangeSet::default();
    tombstone.removed.insert(id_a);
    let cs = wrap_id(tombstone);

    info.apply_changeset(&mut wallet, cs.clone()).unwrap();
    info.apply_changeset(&mut wallet, cs).unwrap();

    assert_eq!(info.identity_manager.identity_count(), 1);
    assert!(info.identity_manager.managed_identity(&id_a).is_none());
    assert!(info.identity_manager.managed_identity(&id_b).is_some());
}

#[test]
fn apply_lower_revision_does_not_overwrite_higher() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let id = identifier(1u8);
    let high = ManagedIdentity::new(make_test_identity(1, 5), 0);
    let mut high_cs = IdentityChangeSet::default();
    high_cs
        .identities
        .insert(id, IdentityEntry::from_managed(&high));
    info.apply_changeset(&mut wallet, wrap_id(high_cs)).unwrap();

    use dpp::identity::accessors::IdentityGettersV0;
    let stale = ManagedIdentity::new(make_test_identity(1, 2), 0);
    let mut stale_cs = IdentityChangeSet::default();
    stale_cs
        .identities
        .insert(id, IdentityEntry::from_managed(&stale));
    info.apply_changeset(&mut wallet, wrap_id(stale_cs))
        .unwrap();

    let restored = info.managed(&id);
    assert_eq!(restored.identity.revision(), 5);
}

#[test]
fn apply_contact_tombstone_drops_pending_for_present_owner() {
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let owner = identifier(1u8);
    let other = identifier(2u8);
    let mut managed = ManagedIdentity::new(make_test_identity(1, 0), 0);
    managed.apply_sent_contact_request(make_test_contact_request(1, 2));
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(&managed));
    info.apply_changeset(&mut wallet, wrap_id(id_cs)).unwrap();

    let mut contact_cs = ContactChangeSet::default();
    contact_cs.removed_sent.insert(SentContactRequestKey {
        owner_id: owner,
        recipient_id: other,
    });
    info.apply_changeset(&mut wallet, wrap_contacts(contact_cs))
        .unwrap();

    let restored = info.managed(&owner);
    assert!(!restored
        .dashpay()
        .sent_contact_requests()
        .contains_key(&other));
}

#[test]
fn round_trip_set_dashpay_profile() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let id = identifier(1u8);

    let profile = DashPayProfile {
        display_name: Some("alice".into()),
        bio: Some("test bio".into()),
        avatar_url: Some("https://example.com/avatar.png".into()),
        avatar_hash: Some([0xaa; 32]),
        avatar_fingerprint: Some([0xbb; 8]),
        public_message: Some("hello world".into()),
        core_payment_address: Some(vec![0x00; 21]),
        platform_payment_address: Some(vec![0x01; 21]),
        shielded_address: Some(vec![0x02; 43]),
    };

    info_a
        .managed_mut(&id)
        .set_dashpay_profile(Some(profile.clone()), &p);

    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let a = info_a.managed(&id);
    let b = info_b.managed(&id);
    assert_eq!(a.dashpay().profile, b.dashpay().profile);
    assert_eq!(b.dashpay().profile, Some(profile));
}

#[test]
fn round_trip_record_dashpay_payment() {
    use crate::wallet::identity::PaymentEntry;

    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let counterparty = identifier(2u8);

    let tx_id = "a".repeat(64);
    let payment = PaymentEntry::new_sent(counterparty, 12_000, Some("lunch".into()));
    info_a
        .managed_mut(&owner)
        .record_dashpay_payment(tx_id.clone(), payment.clone(), &p)
        .unwrap();

    let managed = info_a.managed(&owner);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let b_managed = info_b.managed(&owner);
    assert_eq!(b_managed.dashpay().payments.get(&tx_id), Some(&payment));
}

#[test]
fn round_trip_payment_status_update_overwrites() {
    use crate::wallet::identity::{PaymentEntry, PaymentStatus};

    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let counterparty = identifier(2u8);
    let tx_id = "b".repeat(64);

    let pending = PaymentEntry::new_sent(counterparty, 9_000, None);
    info_a
        .managed_mut(&owner)
        .record_dashpay_payment(tx_id.clone(), pending, &p)
        .unwrap();
    let managed = info_a.managed(&owner);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(managed));
    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let mut confirmed = PaymentEntry::new_sent(counterparty, 9_000, None);
    confirmed.status = PaymentStatus::Confirmed;
    info_a
        .managed_mut(&owner)
        .record_dashpay_payment(tx_id.clone(), confirmed.clone(), &p)
        .unwrap();
    let managed = info_a.managed(&owner);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(managed));
    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let b_managed = info_b.managed(&owner);
    assert_eq!(
        b_managed.dashpay().payments.get(&tx_id).map(|p| p.status),
        Some(PaymentStatus::Confirmed)
    );
}

#[test]
fn round_trip_contact_profile_persists_and_overwrites() {
    use crate::wallet::identity::{ContactProfileEntry, DashPayProfile};

    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
    }
    let owner = identifier(1u8);
    let contact = identifier(2u8);

    info_a.managed_mut(&owner).restore_dashpay_contact_profile(
        contact,
        ContactProfileEntry {
            profile: Some(DashPayProfile {
                display_name: Some("Bob".into()),
                avatar_url: Some("https://x/b.png".into()),
                ..Default::default()
            }),
            checked_at_ms: 100,
        },
    );
    let managed = info_a.managed(&owner);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(managed));
    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let b_managed = info_b.managed(&owner);
    assert_eq!(
        b_managed
            .dashpay()
            .contact_profiles
            .get(&contact)
            .and_then(|e| e.profile.as_ref())
            .and_then(|pr| pr.display_name.as_deref()),
        Some("Bob")
    );

    info_a.managed_mut(&owner).restore_dashpay_contact_profile(
        contact,
        ContactProfileEntry {
            profile: Some(DashPayProfile {
                display_name: Some("Bob".into()),
                avatar_url: None,
                ..Default::default()
            }),
            checked_at_ms: 200,
        },
    );
    let managed = info_a.managed(&owner);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(owner, IdentityEntry::from_managed(managed));
    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let b_managed = info_b.managed(&owner);
    assert_eq!(
        b_managed
            .dashpay()
            .contact_profiles
            .get(&contact)
            .and_then(|e| e.profile.as_ref())
            .and_then(|pr| pr.avatar_url.clone()),
        None
    );
}

#[test]
fn round_trip_clear_dashpay_profile() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    for info in [&mut info_a, &mut info_b] {
        info.identity_manager
            .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&identifier(1u8))
            .unwrap()
            .set_dashpay_profile(
                Some(DashPayProfile {
                    display_name: Some("seed".into()),
                    ..Default::default()
                }),
                &p,
            );
    }
    let id = identifier(1u8);

    info_a.managed_mut(&id).set_dashpay_profile(None, &p);

    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    assert_eq!(info_a.managed(&id).dashpay().profile, None);
    assert_eq!(info_b.managed(&id).dashpay().profile, None);
}

#[test]
fn round_trip_double_apply_is_idempotent() {
    let wallet_a = build_test_wallet();
    let mut info_a = empty_info(&wallet_a);
    let mut wallet_b = build_test_wallet();
    let mut info_b = empty_info(&wallet_b);
    let p = noop_persister();

    info_a
        .identity_manager
        .add_identity(make_test_identity(1, 1), 0, ROUND_TRIP_WALLET_ID, &p)
        .unwrap();

    let id = identifier(1u8);
    let managed = info_a.managed(&id);
    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(id, IdentityEntry::from_managed(managed));

    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs.clone()))
        .unwrap();
    info_b
        .apply_changeset(&mut wallet_b, wrap_id(id_cs))
        .unwrap();

    let a = info_a.managed(&id);
    let b = info_b.managed(&id);
    assert_eq!(a.identity_index, b.identity_index);
    assert_eq!(a.wallet_id, b.wallet_id);
    assert_eq!(info_a.identity_manager.identity_count(), 1);
    assert_eq!(info_b.identity_manager.identity_count(), 1);
}

#[test]
fn apply_double_apply_full_changeset_is_idempotent() {
    use key_wallet::bip32::{ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};

    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);

    let base_path = DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(1)),
        ChildNumber::Hardened(ChildIndex::new_const(17)),
        ChildNumber::Hardened(ChildIndex::ZERO),
        ChildNumber::Hardened(ChildIndex::ZERO),
    ]);
    let pool = AddressPool::new_without_generation(
        base_path,
        AddressPoolType::Absent,
        20,
        Network::Testnet,
    );
    let platform_account =
        ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
    info.core_wallet
        .accounts
        .insert_platform_account(platform_account);

    let identity = identifier(3u8);
    let mut managed = ManagedIdentity::new(make_test_identity(3, 0), 0);
    managed.wallet_id = Some([4u8; 32]);

    let mut id_cs = IdentityChangeSet::default();
    id_cs
        .identities
        .insert(identity, IdentityEntry::from_managed(&managed));

    let addr = PlatformP2PKHAddress::new([42u8; 20]);
    let mut addr_cs = PlatformAddressChangeSet::default();
    addr_cs.addresses.push(crate::PlatformAddressBalanceEntry {
        wallet_id: [0u8; 32],
        account_index: 0,
        address_index: 0,
        address: addr,
        funds: dash_sdk::platform::address_sync::AddressFunds {
            balance: 1_000,
            nonce: 0,
            as_of_height: 0,
        },
    });

    // Token balance changesets are accepted for shape compat but
    // do not drive `PlatformWalletInfo` state — the manager
    // owns the balance cache. Include one anyway to confirm the
    // double-apply still works while the field is simply dropped.
    let mut tok_cs = TokenBalanceChangeSet::default();
    let token = identifier(8u8);
    tok_cs.balances.insert((identity, token), 42);

    let cs = PlatformWalletChangeSet {
        identities: Some(id_cs),
        platform_addresses: Some(addr_cs),
        token_balances: Some(tok_cs),
        ..Default::default()
    };

    info.apply_changeset(&mut wallet, cs.clone()).unwrap();
    info.apply_changeset(&mut wallet, cs).unwrap();

    assert_eq!(info.identity_manager.identity_count(), 1);
    let account = info
        .core_wallet
        .first_platform_payment_managed_account()
        .unwrap();
    assert_eq!(
        account.address_credit_balance(&PlatformP2PKHAddress::new([42u8; 20])),
        1_000
    );
}
