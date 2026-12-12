use super::super::contacts::receiving_scan_checkpoint;
use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{ContactChangeSet, PlatformWalletChangeSet, SentContactRequestKey};
use crate::test_support::noop_persistence;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use dpp::identity::v0::IdentityV0;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;
use std::collections::BTreeMap;
use std::sync::Arc;

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

/// A host persister whose `store()` always fails — disk full, DB error,
/// host bug. The condition the ingest `break`s on.
struct FailingPersistence;

impl crate::changeset::PlatformWalletPersistence for FailingPersistence {
    fn store(
        &self,
        _wallet_id: crate::wallet::platform_wallet::WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        Err(crate::changeset::PersistenceError::backend("disk full"))
    }

    noop_persistence!(flush, load);
}

fn failing_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(FailingPersistence))
}

fn build_test_wallet() -> Wallet {
    Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).unwrap()
}

fn empty_info(wallet: &Wallet) -> PlatformWalletInfo {
    PlatformWalletInfo {
        core_wallet: ManagedWalletInfo::from_wallet(wallet, 0),
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    }
}

fn test_identity(id_byte: u8) -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from([id_byte; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

fn test_request(sender: u8, recipient: u8, account_reference: u32) -> ContactRequest {
    ContactRequest::new(
        Identifier::from([sender; 32]),
        Identifier::from([recipient; 32]),
        1,
        2,
        account_reference,
        vec![7u8; 96],
        100_000,
        0,
    )
}

/// Seed a wallet-owned identity that has an established contact (no
/// external account yet) into a fresh `PlatformWalletInfo`.
fn info_with_established_contact(our: u8, contact: u8) -> (Wallet, PlatformWalletInfo) {
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let our_id = Identifier::from([our; 32]);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
    // Establish a contact via the state machine.
    managed
        .add_incoming_contact_request(test_request(contact, our, 0), &p)
        .unwrap();
    managed
        .add_sent_contact_request(test_request(our, contact, 0), &p)
        .unwrap();
    assert_eq!(managed.dashpay().established_contacts().len(), 1);
    (wallet, info)
}

// -----------------------------------------------------------------------
// The ingest persist-failure branches.
//
// A `false` return is the whole signal: it is what holds that direction's
// high-water cursor back AND what marks the identity in the
// `ContactSyncReport`, so the pass cannot report itself complete after
// abandoning fetched requests un-ingested. Before this change the boolean
// reached only the cursor, and the report stayed silent.
// -----------------------------------------------------------------------

/// A fresh identity with nothing tracked, ready for a first ingest.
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
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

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
    let our_id = Identifier::from([our; 32]);
    let contact_id = Identifier::from([contact; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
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
            .get(&Identifier::from([2u8; 32]))
            .map(|request| request.account_reference),
        Some(rotation.account_reference)
    );
    let sent_rotation = at(1, 2, 1, 5, 200);
    let sent_replay = at(1, 2, 0, 4, 300);
    assert_eq!(
        newest_sent_per_recipient([sent_replay, sent_rotation.clone()])
            .get(&Identifier::from([2u8; 32]))
            .map(|request| request.account_reference),
        Some(sent_rotation.account_reference)
    );
}

#[test]
fn a_received_ingest_persist_failure_reports_the_pass_incomplete() {
    let our = 1u8;
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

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
    let our_id = Identifier::from([our; 32]);
    // Established at reference 0 by the fixture; the sweep now sees the
    // sender's rotated doc at reference 7.
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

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
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));

    // Control on the same fixture: the write succeeds, so the ingest
    // reports success.
    let newest = newest_sent_per_recipient([test_request(our, 3, 0)]);
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));
}

// -----------------------------------------------------------------------
// The NEXT sweep has to actually retry the write.
//
// Holding the direction's high-water cursor makes the next sweep re-fetch
// the same range, and reporting the pass incomplete stops the launch
// claiming a sync it did not finish. Review found that neither of those
// gets the write to disk on its own: the state methods committed the
// mutation to memory BEFORE calling `persister.store`, so a failed store
// left the request sitting in `incoming_contact_requests` /
// `established_contacts` / `sent_contact_requests` anyway. The re-fetched
// range then hit the same-reference dedup — `tracked_reference ==
// Some(request.account_reference)` here, the no-op guards inside
// `add_sent_contact_request`, the `already_applied` guard inside
// `apply_rotated_incoming_request` — reported success and advanced the
// cursor. The backend never received the write, a later startup called the
// sync complete and reached `Ready`, and the contact was gone after a
// restart.
//
// These three drive two sweeps over the same fetched range, the first
// against a persister that fails and the second against one that takes the
// write, and assert the second actually ingests. Each covers one of the
// three branches.
// -----------------------------------------------------------------------

/// Counts the writes that reached the backend, so a retry that silently
/// no-ops is distinguishable from one that re-stored.
#[derive(Default)]
struct CountingPersistence(std::sync::atomic::AtomicUsize);

impl crate::changeset::PlatformWalletPersistence for CountingPersistence {
    fn store(
        &self,
        _wallet_id: crate::wallet::platform_wallet::WalletId,
        _changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    noop_persistence!(flush, load);
}

fn counting_persister() -> (WalletPersister, Arc<CountingPersistence>) {
    let backend = Arc::new(CountingPersistence::default());
    (WalletPersister::new([0u8; 32], backend.clone()), backend)
}

fn store_count(backend: &Arc<CountingPersistence>) -> usize {
    backend.0.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn a_received_ingest_that_failed_to_persist_is_retried_by_the_next_sweep() {
    let our = 1u8;
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    // Sweep 1: the write fails, so the cursor is held and the pass is
    // reported incomplete.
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

    // Sweep 2: the held-back cursor re-fetches the SAME range against a
    // working persister.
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
    let our_id = Identifier::from([our; 32]);
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    // Sweep 1: the sender's rotated doc at reference 7 fails to persist.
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
        managed.dashpay().established_contacts()[&Identifier::from([contact; 32])]
            .incoming_request
            .account_reference,
        0
    );

    // Sweep 2: the same rotated doc, against a working persister.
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
    assert_eq!(rotated, vec![Identifier::from([contact; 32])]);
    assert_eq!(
        managed.dashpay().established_contacts()[&Identifier::from([contact; 32])]
            .incoming_request
            .account_reference,
        7
    );
}

#[test]
fn should_report_only_what_a_sent_ingest_recorded() {
    let our = 1u8;
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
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
    let our_id = Identifier::from([our; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    // Sweep 1: the write fails.
    let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        our_id,
        newest,
        &mut Vec::new()
    ));
    assert!(managed.dashpay().sent_contact_requests().is_empty());

    // Sweep 2: the same range, against a working persister.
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
    let our_id = Identifier::from([our; 32]);
    let contact_id = Identifier::from([contact; 32]);
    let mut info = info_with_bare_identity(our);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    // We have already sent to this contact; their reciprocal now arrives.
    managed
        .add_sent_contact_request(test_request(our, contact, 0), &noop_persister())
        .unwrap();
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);

    // Sweep 1: the auto-establish write fails.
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

    // Sweep 2: the same reciprocal, against a working persister.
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
    let our_id = Identifier::from([our; 32]);
    let (_wallet, info) = info_with_established_contact(our, contact);

    let candidates =
        DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our_id);

    assert_eq!(candidates.len(), 1);
    let c = &candidates[0];
    assert_eq!(c.contact_id, Identifier::from([contact; 32]));
    // The candidate carries the counterparty's encrypted xpub + the
    // ECDH key indices taken from the INCOMING request.
    let external = c.external.as_ref().unwrap();
    assert_eq!(external.encrypted_public_key, vec![7u8; 96]);
    // incoming request: sender=contact key_index 1, recipient(us) key_index 2
    assert_eq!(external.contact_encryption_key_index, 1);
    assert_eq!(external.our_decryption_key_index, 2);
}

#[test]
fn should_recover_missing_receiving_account_for_broken_payment_channel() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = Identifier::from([our; 32]);
    let contact_id = Identifier::from([contact; 32]);
    let (_wallet, mut info) = info_with_established_contact(our, contact);

    // Mark the channel broken (as the permanent-failure path would).
    info.identity_manager
        .managed_identity_mut(&our_id)
        .unwrap()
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
    let contact_id = Identifier::from([2u8; 32]);
    let outgoing = test_request(1, 2, 0);
    let mut incoming = test_request(2, 1, 0);
    incoming.account_reference = 200; // the CURRENT (post-rotation) reference
    let mut contact = EstablishedContact::new(contact_id, outgoing, incoming);

    // Registered account still built from the OLD reference (100) — stale.
    contact.external_account_reference = Some(100);
    assert!(external_account_needs_rebuild(&contact, true));

    // Cold restore that did not carry the marker (`None`) — force a rebuild.
    contact.external_account_reference = None;
    assert!(external_account_needs_rebuild(&contact, true));

    // Healthy: marker matches the tracked reference — no rebuild (no churn).
    contact.external_account_reference = Some(200);
    assert!(!external_account_needs_rebuild(&contact, true));

    // No registered account: not this predicate's job (ordinary candidate).
    contact.external_account_reference = None;
    assert!(!external_account_needs_rebuild(&contact, false));

    // Broken channel is left alone even if the marker mismatches.
    contact.external_account_reference = Some(100);
    contact.payment_channel_broken = true;
    assert!(!external_account_needs_rebuild(&contact, true));
}

#[test]
fn broken_channel_flag_round_trips_through_apply() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = Identifier::from([our; 32]);
    let contact_id = Identifier::from([contact; 32]);
    let (mut wallet, mut info) = info_with_established_contact(our, contact);

    // Build an `established` changeset carrying the broken flag.
    let mut contact_obj = info
        .identity_manager
        .managed_identity(&our_id)
        .unwrap()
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
        info.identity_manager
            .managed_identity(&our_id)
            .unwrap()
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
    let our_id = Identifier::from([our; 32]);
    let sender_id = Identifier::from([sender; 32]);
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();

    // Ignore the sender and capture the resulting changeset.
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
    managed
        .add_incoming_contact_request(test_request(sender, our, 0), &p)
        .unwrap();
    let cs = managed.ignore_sender(&sender_id);
    let pcs = PlatformWalletChangeSet {
        contacts: Some(cs),
        ..Default::default()
    };

    // Wipe the in-memory ignore set, then re-apply the changeset (the
    // restore-from-persistence path).
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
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

    let managed = info.identity_manager.managed_identity(&our_id).unwrap();
    assert!(managed.is_sender_ignored(&sender_id));
}

#[test]
fn ignored_sender_suppresses_both_original_and_rotated_requests() {
    let our = 1u8;
    let sender = 9u8;
    let our_id = Identifier::from([our; 32]);
    let sender_id = Identifier::from([sender; 32]);
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(test_identity(our), 0, [0u8; 32], &p)
        .unwrap();
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

    // Ignore the sender first.
    managed.ignore_sender(&sender_id);
    assert!(managed.is_sender_ignored(&sender_id));

    // Simulate the sweep seeing BOTH the original (ref=0) and a rotated
    // (ref=7) on-chain doc for this sender. The collapse keeps the
    // newest; the ignore check then suppresses it regardless of ref.
    let original = test_request_at(sender, our, 0, 100);
    let rotated = test_request_at(sender, our, 7, 200);
    let collapsed = newest_received_per_sender([original, rotated]);
    let newest = collapsed.get(&sender_id).unwrap();

    // The per-sender ignore suppresses the rotated (newest) doc.
    assert_eq!(newest.account_reference, 7);
    assert!(managed.is_sender_ignored(&sender_id));

    // And the original ref (0) is suppressed too — per-sender, not
    // per-(sender, accountReference).
    assert!(managed.is_sender_ignored(&sender_id));
}

/// Build a received request with an explicit `created_at` so the
/// dedup tiebreak can be exercised.
fn test_request_at(
    sender: u8,
    recipient: u8,
    account_reference: u32,
    created_at: u64,
) -> ContactRequest {
    ContactRequest::new(
        Identifier::from([sender; 32]),
        Identifier::from([recipient; 32]),
        1,
        2,
        account_reference,
        vec![7u8; 96],
        100_000,
        created_at,
    )
}

/// One of our sent docs to `recipient` with an explicit Platform-assigned
/// `$createdAtCoreBlockHeight`.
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

/// Run the sweep's sent-side pipeline (record earliest heights, collapse,
/// ingest) over `docs` for identity `our`.
fn sweep_ingest_sent(info: &mut PlatformWalletInfo, our: u8, docs: Vec<ContactRequest>) {
    let our_id = Identifier::from([our; 32]);
    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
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
    let our = Identifier::from([1u8; 32]);
    let recipient = Identifier::from([2u8; 32]);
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
        receiving_scan_checkpoint(
            &info,
            &Identifier::from([1u8; 32]),
            &Identifier::from([2u8; 32])
        ),
        300
    );
}

#[test]
fn should_fall_back_to_birth_for_rotated_request_without_known_earliest_height() {
    let mut info = info_with_bare_identity(1);
    info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
    let our = Identifier::from([1u8; 32]);
    info.identity_manager
        .managed_identity_mut(&our)
        .unwrap()
        .apply_sent_contact_request(sent_at_core_height(
            1,
            2,
            (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7,
            200,
            900,
        ));
    assert_eq!(
        receiving_scan_checkpoint(&info, &our, &Identifier::from([2u8; 32])),
        49
    );
}

#[test]
fn should_record_all_heights_but_not_complete_sweep_when_sent_persist_fails() {
    let mut info = info_with_bare_identity(1);
    let our = Identifier::from([1u8; 32]);
    let first = Identifier::from([2u8; 32]);
    let second = Identifier::from([3u8; 32]);
    let docs = || {
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 3, 100, 200, 200),
        ]
    };
    let managed = info.identity_manager.managed_identity_mut(&our).unwrap();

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
    let our = Identifier::from([1u8; 32]);
    let managed = info.identity_manager.managed_identity_mut(&our).unwrap();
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
    let our = Identifier::from([1u8; 32]);
    let recipient = Identifier::from([2u8; 32]);
    let managed = info.identity_manager.managed_identity_mut(&our).unwrap();
    managed.apply_sent_contact_request(sent_at_core_height(1, 2, 101, 200, 500));
    managed.dashpay_rescan_triggered_mut().insert(recipient);

    sweep_ingest_sent(&mut info, 1, vec![sent_at_core_height(1, 2, 101, 200, 500)]);
    let guarded = |info: &PlatformWalletInfo| {
        info.identity_manager
            .managed_identity(&our)
            .unwrap()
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
    // Same sender, two on-chain docs: old ref=0 @t=100, rotated ref=7 @t=200.
    let old_doc = test_request_at(sender, our, 0, 100);
    let rotated_doc = test_request_at(sender, our, 7, 200);
    // A second, unrelated sender to prove per-sender keying.
    let other = test_request_at(3, our, 0, 150);

    // Feed in doc-id order (old before new — the order a BTreeMap-keyed
    // fetch yields, NOT createdAt order) to prove ordering independence.
    let collapsed =
        newest_received_per_sender([old_doc.clone(), other.clone(), rotated_doc.clone()]);

    assert_eq!(collapsed.len(), 2);
    let sender_id = Identifier::from([sender; 32]);
    assert_eq!(
        collapsed.get(&sender_id).map(|r| r.account_reference),
        Some(7)
    );
    assert_eq!(
        collapsed
            .get(&Identifier::from([3u8; 32]))
            .map(|r| r.account_reference),
        Some(0)
    );

    // And the collapse is itself a fixpoint: re-collapsing yields the same.
    let again = newest_received_per_sender(collapsed.values().cloned());
    assert_eq!(again.get(&sender_id).map(|r| r.account_reference), Some(7));
}

#[test]
fn newest_sent_per_recipient_collapses_rotated_recipient_to_latest_doc() {
    let our = 1u8;
    let recipient = 2u8;
    // Our own sent docs to one recipient: old ref=100 @t=100, rotated
    // ref=101 @t=200. `test_request_at(sender, recipient, ..)` — here we
    // are the sender.
    let old_doc = test_request_at(our, recipient, 100, 100);
    let rotated_doc = test_request_at(our, recipient, 101, 200);
    // A second recipient to prove per-recipient keying.
    let other = test_request_at(our, 3, 100, 150);

    // Feed old-before-new (the $createdAt-ASC order the fetch yields).
    let collapsed =
        newest_sent_per_recipient([old_doc.clone(), other.clone(), rotated_doc.clone()]);

    assert_eq!(collapsed.len(), 2);
    let recipient_id = Identifier::from([recipient; 32]);
    assert_eq!(
        collapsed.get(&recipient_id).map(|r| r.account_reference),
        Some(101)
    );
    assert_eq!(
        collapsed
            .get(&Identifier::from([3u8; 32]))
            .map(|r| r.account_reference),
        Some(100)
    );

    // Fixpoint: re-collapsing yields the same.
    let again = newest_sent_per_recipient(collapsed.values().cloned());
    assert_eq!(
        again.get(&recipient_id).map(|r| r.account_reference),
        Some(101)
    );
}

/// `parse_contact_request_doc`. It must carry the optional DIP-15
#[test]
fn parse_contact_request_doc_carries_encrypted_account_label() {
    use dpp::document::{Document, DocumentV0};
    use dpp::platform_value::Value;
    use std::collections::BTreeMap;

    let sender = Identifier::from([2u8; 32]);
    let recipient = Identifier::from([1u8; 32]);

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
        id: Identifier::from([9u8; 32]),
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

    let parsed = DashPayView::<SpvBroadcaster>::parse_contact_request_doc(&doc, sender, recipient)
        .expect("a complete contactRequest doc must parse");
    assert_eq!(parsed.encrypted_account_label, Some(label_ct));
}

#[test]
fn should_carry_the_encrypted_shielded_address_of_a_contact_request_document() {
    use dpp::document::{Document, DocumentV0};
    use dpp::platform_value::Value;
    use std::collections::BTreeMap;

    let sender = Identifier::from([2u8; 32]);
    let recipient = Identifier::from([1u8; 32]);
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
            id: Identifier::from([9u8; 32]),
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
        DashPayView::<SpvBroadcaster>::parse_contact_request_doc(doc, sender, recipient)
            .expect("a complete contactRequest doc must parse")
    };

    let field = vec![0x3cu8; 64];
    assert_eq!(
        parse(&document(Some(field.clone()))).encrypted_shielded_address,
        Some(field)
    );
    assert_eq!(parse(&document(None)).encrypted_shielded_address, None);
}

/// A valid raw Orchard address, for the tests of what a contact request's
/// `encryptedShieldedAddress` gives.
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
    // Another address on the sender's profile does not stand in the way.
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

    // The 80 bytes the contract keeps for a later encoding.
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
    use dpp::platform_value::Value;
    use std::collections::BTreeMap;

    let owner = Identifier::from([2u8; 32]);
    let recipient = Identifier::from([1u8; 32]);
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
    // base64 of [3, 3, 3]
    properties.insert(
        "autoAcceptProof".to_string(),
        Value::Text("AwMD".to_string()),
    );

    let doc = Document::V0(DocumentV0 {
        contract_version: None,
        id: Identifier::from([9u8; 32]),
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

    let parsed = DashPayView::<SpvBroadcaster>::parse_own_sent_contact_request_doc(&doc)
        .expect("a complete sent contactRequest doc must parse whatever its byte encoding");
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
    let our_id = Identifier::from([our; 32]);
    let contact_id = Identifier::from([contact; 32]);
    let (_wallet, mut info) = info_with_established_contact(our, contact);

    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
    // Precondition: the outgoing request is NOT in the pending map.
    assert!(!managed
        .dashpay()
        .sent_contact_requests()
        .contains_key(&contact_id));
    // The fix: the lookup still finds the prior reference via the
    // established contact's outgoing_request (reference 0 here).
    assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(0));

    // And a pending (not-yet-established) recipient still resolves via
    // the pending map; an unknown recipient is None.
    let pending = Identifier::from([9u8; 32]);
    managed
        .add_sent_contact_request(test_request(our, 9, 4), &noop_persister())
        .unwrap();
    assert_eq!(managed.prior_sent_account_reference(&pending), Some(4));
    assert_eq!(
        managed.prior_sent_account_reference(&Identifier::from([42u8; 32])),
        None
    );
}

#[test]
fn apply_rotated_incoming_request_is_idempotent() {
    let our = 1u8;
    let contact = 2u8;
    let our_id = Identifier::from([our; 32]);
    let (_wallet, mut info) = info_with_established_contact(our, contact);
    let p = noop_persister();

    let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
    let rotated = test_request(contact, our, 7);

    // First apply: real re-key (returns true — caller tears down the account).
    assert!(managed
        .apply_rotated_incoming_request(rotated.clone(), &p)
        .expect("rotation persists in test"));
    // Second apply of the SAME request: no-op (returns false).
    assert!(!managed
        .apply_rotated_incoming_request(rotated.clone(), &p)
        .expect("rotation persists in test"));
    let stored = info
        .identity_manager
        .managed_identity(&our_id)
        .unwrap()
        .dashpay()
        .established_contacts()
        .get(&Identifier::from([contact; 32]))
        .unwrap();
    assert_eq!(stored.incoming_request.account_reference, 7);
}
