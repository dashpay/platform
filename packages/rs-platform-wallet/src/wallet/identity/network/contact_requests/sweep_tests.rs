use super::super::contacts::receiving_scan_checkpoint;
use super::*;
use crate::{
    broadcaster::SpvBroadcaster,
    changeset::{ContactChangeSet, SentContactRequestKey},
    test_support::{prelude::*, RecordingPersister},
};
use dpp::identity::accessors::IdentitySettersV0;
use dpp::platform_value::Value;
use key_wallet::wallet::{managed_wallet_info::ManagedWalletInfo, Wallet};
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

fn failing_persister() -> WalletPersister {
    let backend = RecordingPersister::new();
    backend.refuse_stores(Some(PersistenceErrorKind::Fatal));
    WalletPersister::new([0u8; 32], Arc::new(backend))
}

fn build_test_wallet() -> Wallet {
    Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).unwrap()
}

fn empty_info(wallet: &Wallet) -> PlatformWalletInfo {
    PlatformWalletInfo::fixture(ManagedWalletInfo::from_wallet(wallet, 0))
}

fn test_identity(id_byte: u8) -> Identity {
    fixtures::identity(identifier(id_byte), BTreeMap::new())
}

fn test_request(sender: u8, recipient: u8, account_reference: u32) -> ContactRequest {
    ContactRequest::new(
        identifier(sender),
        identifier(recipient),
        1,
        2,
        account_reference,
        vec![7u8; 96],
        100_000,
        0,
    )
}

fn info_with_established_contact(our: u8, contact: u8) -> (Wallet, PlatformWalletInfo) {
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let our_id = identifier(our);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();
    let managed = info.managed_mut(&our_id);
    managed
        .add_incoming_contact_request(test_request(contact, our, 0), &p)
        .unwrap();
    managed
        .add_sent_contact_request(test_request(our, contact, 0), &p)
        .unwrap();
    assert_eq!(managed.dashpay().established_contacts().len(), 1);
    (wallet, info)
}

fn info_with_bare_identity(our: u8) -> PlatformWalletInfo {
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &noop_persister())
        .unwrap();
    info
}

fn one_received(sender: u8, recipient: u8, reference: u32) -> BTreeMap<Identifier, ContactRequest> {
    newest_received_per_sender([test_request(sender, recipient, reference)])
}

#[test]
fn a_received_ingest_that_persists_reports_success() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    let ok = ingest_received_requests(
        managed,
        &noop_persister(),
        our_id,
        one_received(2, our, 0),
        &mut rotated,
        &mut all_requests,
    );

    assert!(ok);
    assert_eq!(all_requests.len(), 1);
    assert_eq!(managed.dashpay().incoming_contact_requests().len(), 1);
}

#[test]
fn an_older_request_than_the_tracked_one_is_no_rotation() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let contact_id = identifier(contact);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);
    let at = |sender: u8, recipient: u8, version: u32, account: u32, created_at: u64| {
        let mut request = test_request(
            sender,
            recipient,
            (version << ACCOUNT_REFERENCE_VERSION_SHIFT) | account,
        );
        request.created_at = created_at;
        request
    };
    let tracked_incoming = |managed: &ManagedIdentity| {
        managed
            .dashpay()
            .incoming_request(&contact_id)
            .map(|request| request.account_reference)
    };

    let rotated = at(contact, our, 1, 5, 100);
    for (case, candidate, expected) in [
        (
            "the rotated request",
            rotated.clone(),
            rotated.account_reference,
        ),
        (
            "a replay of the request it rotated past, appended later",
            at(contact, our, 0, 4, 200),
            rotated.account_reference,
        ),
        (
            "an earlier request of the same version",
            at(contact, our, 1, 6, 50),
            rotated.account_reference,
        ),
    ] {
        assert!(ingest_received_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_received_per_sender([candidate]),
            &mut Vec::new(),
            &mut Vec::new(),
        ));
        assert_eq!(tracked_incoming(managed), Some(expected), "{case}");
    }
    let newer = at(contact, our, 2, 7, 300);
    assert!(ingest_received_requests(
        managed,
        &noop_persister(),
        our_id,
        newest_received_per_sender([newer.clone()]),
        &mut Vec::new(),
        &mut Vec::new(),
    ));
    assert_eq!(tracked_incoming(managed), Some(newer.account_reference));

    let sent = at(our, contact, 1, 5, 100);
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest_sent_per_recipient([sent.clone()]),
        &mut Vec::new(),
    ));
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest_sent_per_recipient([at(our, contact, 0, 4, 200)]),
        &mut Vec::new(),
    ));
    assert_eq!(
        managed
            .dashpay()
            .outgoing_request(&contact_id)
            .map(|request| request.account_reference),
        Some(sent.account_reference)
    );
}

#[test]
fn a_sweep_collapses_to_the_highest_version_before_the_latest_time() {
    let at = |sender: u8, recipient: u8, version: u32, account: u32, created_at: u64| {
        let mut request = test_request(
            sender,
            recipient,
            (version << ACCOUNT_REFERENCE_VERSION_SHIFT) | account,
        );
        request.created_at = created_at;
        request
    };
    let rotation = at(2, 1, 1, 5, 200);
    let replay = at(2, 1, 0, 4, 300);
    assert_eq!(
        newest_received_per_sender([rotation.clone(), replay.clone()])
            .get(&identifier(2u8))
            .map(|request| request.account_reference),
        Some(rotation.account_reference)
    );
    let sent_rotation = at(1, 2, 1, 5, 200);
    let sent_replay = at(1, 2, 0, 4, 300);
    assert_eq!(
        newest_sent_per_recipient([sent_replay, sent_rotation.clone()])
            .get(&identifier(2u8))
            .map(|request| request.account_reference),
        Some(sent_rotation.account_reference)
    );
}

#[test]
fn a_received_ingest_persist_failure_reports_the_pass_incomplete() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    let ok = ingest_received_requests(
        managed,
        &failing_persister(),
        our_id,
        one_received(2, our, 0),
        &mut rotated,
        &mut all_requests,
    );

    assert!(!ok);
    assert!(all_requests.is_empty());
}

#[test]
fn a_received_rotation_persist_failure_reports_the_pass_incomplete() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let managed = info.managed_mut(&our_id);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    let ok = ingest_received_requests(
        managed,
        &failing_persister(),
        our_id,
        one_received(contact, our, 7),
        &mut rotated,
        &mut all_requests,
    );

    assert!(!ok);
    assert!(rotated.is_empty());
}

#[test]
fn a_sent_ingest_persist_failure_reports_the_pass_incomplete() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));

    let newest = newest_sent_per_recipient([test_request(our, 3, 0)]);
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));
}

fn counting_persister() -> (WalletPersister, Arc<RecordingPersister>) {
    let backend = Arc::new(RecordingPersister::default());
    (WalletPersister::new([0u8; 32], backend.clone()), backend)
}

fn store_count(backend: &Arc<RecordingPersister>) -> usize {
    backend.stored().len()
}

#[test]
fn a_received_ingest_that_failed_to_persist_is_retried_by_the_next_sweep() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        our_id,
        one_received(2, our, 0),
        &mut rotated,
        &mut all_requests,
    ));
    assert_eq!(all_requests, vec![]);
    assert!(managed.dashpay().incoming_contact_requests().is_empty());

    let (persister, backend) = counting_persister();
    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(ingest_received_requests(
        managed,
        &persister,
        our_id,
        one_received(2, our, 0),
        &mut rotated,
        &mut all_requests,
    ));

    assert_eq!(store_count(&backend), 1);
    assert_eq!(all_requests.len(), 1);
    assert_eq!(managed.dashpay().incoming_contact_requests().len(), 1);
}

#[test]
fn a_received_rotation_that_failed_to_persist_is_retried_by_the_next_sweep() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let managed = info.managed_mut(&our_id);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        our_id,
        one_received(contact, our, 7),
        &mut rotated,
        &mut all_requests,
    ));
    assert_eq!(
        managed.dashpay().established_contacts()[&identifier(contact)]
            .incoming_request
            .account_reference,
        0
    );

    let (persister, backend) = counting_persister();
    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(ingest_received_requests(
        managed,
        &persister,
        our_id,
        one_received(contact, our, 7),
        &mut rotated,
        &mut all_requests,
    ));

    assert_eq!(store_count(&backend), 1);
    assert_eq!(rotated, vec![identifier(contact)]);
    assert_eq!(
        managed.dashpay().established_contacts()[&identifier(contact)]
            .incoming_request
            .account_reference,
        7
    );
}

#[test]
fn should_report_only_what_a_sent_ingest_recorded() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);
    let request = test_request(our, 2, 0);

    let mut recorded = Vec::new();
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        our_id,
        newest_sent_per_recipient([request.clone()]),
        &mut recorded,
    ));
    assert_eq!(recorded, vec![]);

    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest_sent_per_recipient([request.clone()]),
        &mut recorded,
    ));
    assert_eq!(recorded, vec![request.clone()]);

    let mut again = Vec::new();
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest_sent_per_recipient([request]),
        &mut again,
    ));
    assert_eq!(again, vec![]);
}

#[test]
fn a_sent_ingest_that_failed_to_persist_is_retried_by_the_next_sweep() {
    let our = 1u8;
    let our_id = identifier(our);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));
    assert!(managed.dashpay().sent_contact_requests().is_empty());

    let (persister, backend) = counting_persister();
    let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
    assert!(ingest_sent_requests(
        managed,
        &persister,
        our_id,
        newest,
        &mut Vec::new()
    ));

    assert_eq!(store_count(&backend), 1);
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);
}

#[test]
fn a_failed_auto_establish_leaves_both_sides_intact_for_the_retry() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let contact_id = identifier(contact);
    let mut info = info_with_bare_identity(our);
    let managed = info.managed_mut(&our_id);

    managed
        .add_sent_contact_request(test_request(our, contact, 0), &noop_persister())
        .unwrap();
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);

    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        our_id,
        one_received(contact, our, 0),
        &mut rotated,
        &mut all_requests,
    ));
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);
    assert!(managed.dashpay().established_contacts().is_empty());

    let (persister, backend) = counting_persister();
    let mut rotated = Vec::new();
    let mut all_requests = Vec::new();
    assert!(ingest_received_requests(
        managed,
        &persister,
        our_id,
        one_received(contact, our, 0),
        &mut rotated,
        &mut all_requests,
    ));

    assert_eq!(store_count(&backend), 1);
    assert!(managed
        .dashpay()
        .established_contacts()
        .contains_key(&contact_id));
    assert!(managed.dashpay().sent_contact_requests().is_empty());
}

#[test]
fn established_contact_missing_external_account_is_a_build_candidate() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let (_wallet, info) = info_with_established_contact(our, contact);

    let candidates =
        DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our_id);

    assert_eq!(candidates.len(), 1);
    let c = &candidates[0];
    assert_eq!(c.contact_id, identifier(contact));
    let external = c.external.as_ref().unwrap();
    assert_eq!(external.encrypted_public_key, vec![7u8; 96]);
    assert_eq!(external.contact_encryption_key_index, 1);
    assert_eq!(external.our_decryption_key_index, 2);
}

#[test]
fn should_recover_missing_receiving_account_for_broken_payment_channel() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let contact_id = identifier(contact);
    let (_wallet, mut info) = info_with_established_contact(our, contact);

    info.managed_mut(&our_id)
        .established_contact_mut(&contact_id)
        .unwrap()
        .payment_channel_broken = true;

    let candidates =
        DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our_id);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].contact_id, contact_id);
    assert!(candidates[0].external.is_none());
}

#[test]
fn external_account_needs_rebuild_detects_stale_registered_account() {
    let contact_id = identifier(2u8);
    let outgoing = test_request(1, 2, 0);
    let mut incoming = test_request(2, 1, 0);
    incoming.account_reference = 200; // the CURRENT (post-rotation) reference
    let mut contact = EstablishedContact::new(contact_id, outgoing, incoming);

    contact.external_account_reference = Some(100);
    assert!(external_account_needs_rebuild(&contact, true));

    contact.external_account_reference = None;
    assert!(external_account_needs_rebuild(&contact, true));

    contact.external_account_reference = Some(200);
    assert!(!external_account_needs_rebuild(&contact, true));

    contact.external_account_reference = None;
    assert!(!external_account_needs_rebuild(&contact, false));

    contact.external_account_reference = Some(100);
    contact.payment_channel_broken = true;
    assert!(!external_account_needs_rebuild(&contact, true));
}

#[test]
fn broken_channel_flag_round_trips_through_apply() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let contact_id = identifier(contact);
    let (mut wallet, mut info) = info_with_established_contact(our, contact);

    let mut contact_obj = info
        .managed(&our_id)
        .dashpay()
        .established_contacts()
        .get(&contact_id)
        .unwrap()
        .clone();
    contact_obj.payment_channel_broken = true;
    let mut cs = ContactChangeSet::default();
    cs.established.insert(
        SentContactRequestKey {
            owner_id: our_id,
            recipient_id: contact_id,
        },
        contact_obj,
    );
    let pcs = PlatformWalletChangeSet {
        contacts: Some(cs),
        ..Default::default()
    };

    info.apply_changeset(&mut wallet, pcs).unwrap();

    assert!(
        info.managed(&our_id)
            .dashpay()
            .established_contacts()
            .get(&contact_id)
            .unwrap()
            .payment_channel_broken
    );
}

#[test]
fn ignored_sender_round_trips_through_changeset_apply() {
    let our = 1u8;
    let sender = 9u8;
    let our_id = identifier(our);
    let sender_id = identifier(sender);
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();

    let managed = info.managed_mut(&our_id);
    managed
        .add_incoming_contact_request(test_request(sender, our, 0), &p)
        .unwrap();
    let cs = managed.ignore_sender(&sender_id);
    let pcs = PlatformWalletChangeSet {
        contacts: Some(cs),
        ..Default::default()
    };

    let managed = info.managed_mut(&our_id);
    let wiped: Vec<_> = managed
        .dashpay()
        .ignored_senders()
        .iter()
        .copied()
        .collect();
    for sender in &wiped {
        managed.apply_unignored_sender(sender);
    }
    let mut wallet = wallet;
    info.apply_changeset(&mut wallet, pcs).unwrap();

    let managed = info.managed(&our_id);
    assert!(managed.is_sender_ignored(&sender_id));
}

#[test]
fn ignored_sender_suppresses_both_original_and_rotated_requests() {
    let our = 1u8;
    let sender = 9u8;
    let our_id = identifier(our);
    let sender_id = identifier(sender);
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();
    let managed = info.managed_mut(&our_id);

    managed.ignore_sender(&sender_id);
    assert!(managed.is_sender_ignored(&sender_id));

    let original = test_request_at(sender, our, 0, 100);
    let rotated = test_request_at(sender, our, 7, 200);
    let collapsed = newest_received_per_sender([original, rotated]);
    let newest = collapsed.get(&sender_id).unwrap();

    assert_eq!(newest.account_reference, 7);
    assert!(managed.is_sender_ignored(&sender_id));

    assert!(managed.is_sender_ignored(&sender_id));
}

fn test_request_at(
    sender: u8,
    recipient: u8,
    account_reference: u32,
    created_at: u64,
) -> ContactRequest {
    ContactRequest::new(
        identifier(sender),
        identifier(recipient),
        1,
        2,
        account_reference,
        vec![7u8; 96],
        100_000,
        created_at,
    )
}

fn sent_at_core_height(
    our: u8,
    recipient: u8,
    account_reference: u32,
    created_at: u64,
    core_height: u32,
) -> ContactRequest {
    let mut request = test_request_at(our, recipient, account_reference, created_at);
    request.core_height_created_at = core_height;
    request
}

fn sweep_ingest_sent(info: &mut PlatformWalletInfo, our: u8, docs: Vec<ContactRequest>) {
    let our_id = identifier(our);
    let managed = info.managed_mut(&our_id);
    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        our_id,
        docs,
        true
    ));
}

#[test]
fn should_base_receiving_checkpoint_on_earliest_sent_doc_ingested_by_sweep() {
    let mut info = info_with_bare_identity(1);
    sweep_ingest_sent(
        &mut info,
        1,
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 2, 101, 200, 500),
        ],
    );
    let our = identifier(1u8);
    let recipient = identifier(2u8);
    let tracked = info
        .identity_manager
        .managed_identity(&our)
        .and_then(|m| m.dashpay().sent_contact_requests().get(&recipient).cloned())
        .unwrap();
    assert_eq!(tracked.core_height_created_at, 500);
    assert_eq!(receiving_scan_checkpoint(&info, &our, &recipient), 100);
}

#[test]
fn should_use_earliest_known_height_for_rotated_relationship() {
    let mut info = info_with_bare_identity(1);
    info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
    sweep_ingest_sent(
        &mut info,
        1,
        vec![
            sent_at_core_height(1, 2, 100, 100, 300),
            sent_at_core_height(1, 2, (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7, 200, 900),
        ],
    );
    assert_eq!(
        receiving_scan_checkpoint(&info, &identifier(1u8), &identifier(2u8)),
        300
    );
}

#[test]
fn should_fall_back_to_birth_for_rotated_request_without_known_earliest_height() {
    let mut info = info_with_bare_identity(1);
    info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
    let our = identifier(1u8);
    info.managed_mut(&our)
        .apply_sent_contact_request(sent_at_core_height(
            1,
            2,
            (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7,
            200,
            900,
        ));
    assert_eq!(receiving_scan_checkpoint(&info, &our, &identifier(2u8)), 49);
}

/// A request through a key exchange gives the contact no key of our Core account: it neither
/// lowers the height that account is scanned from nor has it scanned again.
#[test]
fn should_not_rescan_core_for_a_request_through_a_key_exchange() {
    let mut info = info_with_bare_identity(1);
    let (our, recipient) = (identifier(1u8), identifier(2u8));
    sweep_ingest_sent(&mut info, 1, vec![sent_at_core_height(1, 2, 100, 100, 300)]);
    let managed = info.managed_mut(&our);
    managed.dashpay_rescan_triggered_mut().insert(recipient);
    let mut rotation = sent_at_core_height(1, 2, 0, 900, 0);
    rotation.encrypted_public_key = Vec::new();
    assert!(rotation.came_through_key_exchange());
    managed
        .add_sent_contact_request(rotation.clone(), &noop_persister())
        .unwrap();
    let dashpay = managed.dashpay();
    assert_eq!(dashpay.outgoing_request(&recipient), Some(&rotation));
    assert!(dashpay.rescan_triggered.contains(&recipient));
    assert_eq!(receiving_scan_checkpoint(&info, &our, &recipient), 300);
}

/// A contact made through key exchanges needs no Core account, also where the identity holds a
/// secp256k1 key and so could have sent an older request. Where either side's request is an older one,
/// or the sweep finds an older one the identity sent, the account to receive at is built as ever,
/// and the one to pay from where the contact's own request gives its key.
#[test]
fn should_build_core_accounts_only_where_an_older_request_is_known() {
    use crate::changeset::PendingContactCryptoKind::{RegisterExternal, RegisterReceiving};

    let older = |from, to| sent_at_core_height(from, to, 100, 100, 300);
    let exchange = |from, to| {
        let mut request = sent_at_core_height(from, to, 0, 900, 0);
        request.encrypted_public_key = Vec::new();
        assert!(request.came_through_key_exchange());
        request
    };
    let our = identifier(1u8);
    for (case, sent, received, swept, expected) in [
        ("sent through one", exchange(1, 2), None, vec![], vec![]),
        (
            "both through one",
            exchange(1, 2),
            Some(exchange(2, 1)),
            vec![],
            vec![],
        ),
        (
            "both through one, after an older one of ours",
            exchange(1, 2),
            Some(exchange(2, 1)),
            vec![older(1, 2)],
            vec![RegisterReceiving],
        ),
        (
            "ours older",
            older(1, 2),
            Some(exchange(2, 1)),
            vec![],
            vec![RegisterReceiving],
        ),
        (
            "theirs older",
            exchange(1, 2),
            Some(older(2, 1)),
            vec![],
            vec![RegisterReceiving, RegisterExternal],
        ),
        (
            "both older",
            older(1, 2),
            Some(older(2, 1)),
            vec![],
            vec![RegisterReceiving, RegisterExternal],
        ),
        (
            "sent an older one",
            older(1, 2),
            None,
            vec![],
            vec![RegisterReceiving],
        ),
    ] {
        let mut info = info_with_bare_identity(1);
        let managed = info.managed_mut(&our);
        managed.identity.set_public_keys(BTreeMap::from([(
            0,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                key_type: KeyType::ECDSA_SECP256K1,
                ..Default::default()
            }),
        )]));
        managed
            .add_sent_contact_request(sent, &noop_persister())
            .unwrap();
        if let Some(received) = received {
            managed
                .add_incoming_contact_request(received, &noop_persister())
                .unwrap();
        }
        sweep_ingest_sent(&mut info, 1, swept);
        let builds: Vec<_> =
            DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our)
                .iter()
                .flat_map(|candidate| candidate.account_builds(&our, 0))
                .map(|build| build.key().kind)
                .collect();
        assert_eq!(builds, expected, "{case}");
    }
}

#[test]
fn should_record_all_heights_but_not_complete_sweep_when_sent_persist_fails() {
    let mut info = info_with_bare_identity(1);
    let our = identifier(1u8);
    let first = identifier(2u8);
    let second = identifier(3u8);
    let docs = || {
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 3, 100, 200, 200),
        ]
    };
    let managed = info.managed_mut(&our);

    assert!(!ingest_sent_sweep(
        managed,
        &failing_persister(),
        our,
        docs(),
        true
    ));
    assert_eq!(
        managed.dashpay().earliest_sent_core_height(&first),
        Some(100)
    );
    assert_eq!(
        managed.dashpay().earliest_sent_core_height(&second),
        Some(200)
    );
    assert!(managed.dashpay().sent_contact_requests().is_empty());
    assert!(!managed.dashpay().sent_sweep_completed());

    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        our,
        docs(),
        true
    ));
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 2);
    assert!(managed.dashpay().sent_sweep_completed());
}

#[test]
fn should_not_complete_sent_sweep_when_fetch_failed() {
    let mut info = info_with_bare_identity(1);
    let our = identifier(1u8);
    let managed = info.managed_mut(&our);
    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        our,
        Vec::new(),
        false
    ));
    assert!(!managed.dashpay().sent_sweep_completed());
}

#[test]
fn should_rearm_rescan_only_when_sweep_learns_an_older_publication() {
    let mut info = info_with_bare_identity(1);
    let our = identifier(1u8);
    let recipient = identifier(2u8);
    let managed = info.managed_mut(&our);
    managed.apply_sent_contact_request(sent_at_core_height(1, 2, 101, 200, 500));
    managed.dashpay_rescan_triggered_mut().insert(recipient);

    sweep_ingest_sent(&mut info, 1, vec![sent_at_core_height(1, 2, 101, 200, 500)]);
    let guarded = |info: &PlatformWalletInfo| {
        info.managed(&our)
            .dashpay()
            .rescan_triggered
            .contains(&recipient)
    };
    assert!(guarded(&info));

    sweep_ingest_sent(
        &mut info,
        1,
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 2, 101, 200, 500),
        ],
    );
    assert!(!guarded(&info));
}

#[test]
fn newest_received_per_sender_collapses_rotated_sender_to_latest_doc() {
    let sender = 2u8;
    let our = 1u8;
    let old_doc = test_request_at(sender, our, 0, 100);
    let rotated_doc = test_request_at(sender, our, 7, 200);
    let other = test_request_at(3, our, 0, 150);

    let collapsed =
        newest_received_per_sender([old_doc.clone(), other.clone(), rotated_doc.clone()]);

    assert_eq!(collapsed.len(), 2);
    let sender_id = identifier(sender);
    assert_eq!(
        collapsed.get(&sender_id).map(|r| r.account_reference),
        Some(7)
    );
    assert_eq!(
        collapsed.get(&identifier(3u8)).map(|r| r.account_reference),
        Some(0)
    );

    let again = newest_received_per_sender(collapsed.values().cloned());
    assert_eq!(again.get(&sender_id).map(|r| r.account_reference), Some(7));
}

#[test]
fn newest_sent_per_recipient_collapses_rotated_recipient_to_latest_doc() {
    let our = 1u8;
    let recipient = 2u8;
    let old_doc = test_request_at(our, recipient, 100, 100);
    let rotated_doc = test_request_at(our, recipient, 101, 200);
    let other = test_request_at(our, 3, 100, 150);

    let collapsed =
        newest_sent_per_recipient([old_doc.clone(), other.clone(), rotated_doc.clone()]);

    assert_eq!(collapsed.len(), 2);
    let recipient_id = identifier(recipient);
    assert_eq!(
        collapsed.get(&recipient_id).map(|r| r.account_reference),
        Some(101)
    );
    assert_eq!(
        collapsed.get(&identifier(3u8)).map(|r| r.account_reference),
        Some(100)
    );

    let again = newest_sent_per_recipient(collapsed.values().cloned());
    assert_eq!(
        again.get(&recipient_id).map(|r| r.account_reference),
        Some(101)
    );
}

#[test]
fn parse_contact_request_doc_carries_encrypted_account_label() {
    use dpp::document::{Document, DocumentV0};

    let sender = identifier(2u8);
    let recipient = identifier(1u8);

    let label_ct = vec![0x2au8; 48];
    let mut properties = BTreeMap::new();
    properties.insert("senderKeyIndex".to_string(), Value::U32(0));
    properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
    properties.insert("accountReference".to_string(), Value::U32(5));
    properties.insert(
        "encryptedPublicKey".to_string(),
        Value::Bytes(vec![1u8; 96]),
    );
    properties.insert(
        "encryptedAccountLabel".to_string(),
        Value::Bytes(label_ct.clone()),
    );

    let doc = Document::V0(DocumentV0 {
        contract_version: None,
        id: identifier(9u8),
        owner_id: sender,
        properties,
        revision: None,
        created_at: Some(123),
        updated_at: None,
        transferred_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        transferred_at_block_height: None,
        created_at_core_block_height: Some(456),
        updated_at_core_block_height: None,
        transferred_at_core_block_height: None,
        creator_id: None,
        moderated_at: None,
        moderated_by: None,
        editor_id: None,
    });

    let parsed =
        DashPayView::<SpvBroadcaster>::parse_contact_request_doc(&doc, sender, recipient).unwrap();
    assert_eq!(parsed.encrypted_account_label, Some(label_ct));
}

#[test]
fn should_carry_the_encrypted_shielded_address_of_a_contact_request_document() {
    use dpp::document::{Document, DocumentV0};

    let sender = identifier(2u8);
    let recipient = identifier(1u8);
    let document = |shielded: Option<Vec<u8>>| {
        let mut properties = BTreeMap::new();
        properties.insert("senderKeyIndex".to_string(), Value::U32(0));
        properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
        properties.insert("accountReference".to_string(), Value::U32(5));
        properties.insert(
            "encryptedPublicKey".to_string(),
            Value::Bytes(vec![1u8; 96]),
        );
        if let Some(shielded) = shielded {
            properties.insert(
                "encryptedShieldedAddress".to_string(),
                Value::Bytes(shielded),
            );
        }
        Document::V0(DocumentV0 {
            contract_version: None,
            id: identifier(9u8),
            owner_id: sender,
            properties,
            revision: None,
            created_at: Some(123),
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: Some(456),
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        })
    };
    let parse = |doc: &Document| {
        DashPayView::<SpvBroadcaster>::parse_contact_request_doc(doc, sender, recipient).unwrap()
    };

    let field = vec![0x3cu8; 64];
    assert_eq!(
        parse(&document(Some(field.clone()))).encrypted_shielded_address,
        Some(field)
    );
    assert_eq!(parse(&document(None)).encrypted_shielded_address, None);
}

fn orchard_address(seed: u8) -> [u8; 43] {
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};

    let spending_key = SpendingKey::from_bytes([seed; 32]).unwrap();
    FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

#[test]
fn should_read_the_shielded_address_a_contact_request_carries() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

    assert_eq!(
        contact_request_shielded_address(&shared, &field, None),
        Some(address)
    );
    assert_eq!(
        contact_request_shielded_address(&shared, &field, Some(&orchard_address(8))),
        Some(address)
    );
}

#[test]
fn should_not_take_a_shielded_address_in_an_encoding_it_does_not_read() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

    let mut later = field.to_vec();
    later.extend_from_slice(&[0u8; 16]);
    assert_eq!(
        contact_request_shielded_address(&shared, &later, None),
        None
    );
    assert_eq!(
        contact_request_shielded_address(&shared, &field[..48], None),
        None
    );
    assert_eq!(contact_request_shielded_address(&shared, &[], None), None);
}

#[test]
fn should_not_take_a_shielded_address_opened_with_another_key() {
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&[0x55; 32], &[0x11; 16], &address);

    assert_eq!(
        contact_request_shielded_address(&[0x56; 32], &field, None),
        None
    );
}

#[test]
fn should_not_take_43_bytes_that_are_not_a_shielded_address() {
    let shared = [0x55u8; 32];
    let not_an_address = [0xffu8; 43];
    assert_eq!(validated_shielded_address(&not_an_address), None);
    let field =
        platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &not_an_address);

    assert_eq!(
        contact_request_shielded_address(&shared, &field, None),
        None
    );
}

#[test]
fn should_not_take_the_senders_profile_address_from_a_contact_request() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

    assert_eq!(
        contact_request_shielded_address(&shared, &field, Some(&address)),
        None
    );
}

#[test]
fn should_parse_own_sent_contact_request_whose_bytes_are_not_value_bytes() {
    use dpp::document::{Document, DocumentV0};

    let owner = identifier(2u8);
    let recipient = identifier(1u8);
    let as_u8_array = |bytes: &[u8]| Value::Array(bytes.iter().map(|b| Value::U8(*b)).collect());

    let public_key_ct = vec![1u8; 96];
    let label_ct = vec![0x2au8; 48];
    let proof = vec![3u8; 3];
    let mut properties = BTreeMap::new();
    properties.insert("toUserId".to_string(), Value::Identifier([1u8; 32]));
    properties.insert("senderKeyIndex".to_string(), Value::U32(0));
    properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
    properties.insert("accountReference".to_string(), Value::U32(5));
    properties.insert(
        "encryptedPublicKey".to_string(),
        as_u8_array(&public_key_ct),
    );
    properties.insert("encryptedAccountLabel".to_string(), as_u8_array(&label_ct));
    properties.insert(
        "autoAcceptProof".to_string(),
        Value::Text("AwMD".to_string()),
    );

    let doc = Document::V0(DocumentV0 {
        contract_version: None,
        id: identifier(9u8),
        owner_id: owner,
        properties,
        revision: None,
        created_at: Some(123),
        updated_at: None,
        transferred_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        transferred_at_block_height: None,
        created_at_core_block_height: Some(456),
        updated_at_core_block_height: None,
        transferred_at_core_block_height: None,
        creator_id: None,
        moderated_at: None,
        moderated_by: None,
        editor_id: None,
    });

    let parsed = DashPayView::<SpvBroadcaster>::parse_own_sent_contact_request_doc(&doc).unwrap();
    assert_eq!(parsed.sender_id, owner);
    assert_eq!(parsed.recipient_id, recipient);
    assert_eq!(parsed.encrypted_public_key, public_key_ct);
    assert_eq!(parsed.encrypted_account_label, Some(label_ct));
    assert_eq!(parsed.auto_accept_proof, Some(proof));
    assert_eq!(parsed.created_at, 123);
    assert_eq!(parsed.core_height_created_at, 456);
}

#[test]
fn prior_sent_account_reference_falls_back_to_established_outgoing() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let contact_id = identifier(contact);
    let (_wallet, mut info) = info_with_established_contact(our, contact);

    let managed = info.managed_mut(&our_id);
    assert!(!managed
        .dashpay()
        .sent_contact_requests()
        .contains_key(&contact_id));
    assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(0));

    let pending = identifier(9u8);
    managed
        .add_sent_contact_request(test_request(our, 9, 4), &noop_persister())
        .unwrap();
    assert_eq!(managed.prior_sent_account_reference(&pending), Some(4));
    assert_eq!(
        managed.prior_sent_account_reference(&identifier(42u8)),
        None
    );
}

#[test]
fn apply_rotated_incoming_request_is_idempotent() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = identifier(our);
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let p = noop_persister();

    let managed = info.managed_mut(&our_id);
    let rotated = test_request(contact, our, 7);

    assert!(managed
        .apply_rotated_incoming_request(rotated.clone(), &p)
        .unwrap());
    assert!(!managed
        .apply_rotated_incoming_request(rotated.clone(), &p)
        .unwrap());
    let stored = info
        .managed(&our_id)
        .dashpay()
        .established_contacts()
        .get(&identifier(contact))
        .unwrap();
    assert_eq!(stored.incoming_request.account_reference, 7);
}
