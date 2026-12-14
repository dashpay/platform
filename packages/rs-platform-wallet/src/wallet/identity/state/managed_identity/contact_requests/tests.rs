use super::*;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use dpp::identity::v0::IdentityV0;
use std::collections::BTreeMap;
use std::sync::Arc;

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

/// A persister whose every `store` fails — pins that a mutator surfaces the
/// failure instead of swallowing it.
fn failing_persister() -> WalletPersister {
    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::wallet::platform_wallet::WalletId;
    struct Failing;
    impl PlatformWalletPersistence for Failing {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Err(PersistenceError::backend("store armed to fail"))
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }
    WalletPersister::new([0u8; 32], Arc::new(Failing))
}

/// The private scan state replayed last decides an identity's load-time
/// hold: a later record cleared lifts an earlier marked one.
#[test]
fn should_take_the_last_replayed_private_payment_marker() {
    let mut managed = create_test_identity([0x31; 32]);
    let marked = |unresolved: bool| PrivateContactRequestsPosition {
        private_payments_unresolved: unresolved,
        ..managed_position()
    };
    managed.apply_private_contact_requests_position(marked(true));
    assert!(managed.dashpay().private_payments_unrestored());
    managed.apply_private_contact_requests_position(marked(false));
    assert!(!managed.dashpay().private_payments_unrestored());
}

/// A private scan state record with nothing marked.
fn managed_position() -> PrivateContactRequestsPosition {
    create_test_identity([0x32; 32]).private_contact_requests_position_record()
}

fn create_test_identity(id_bytes: [u8; 32]) -> ManagedIdentity {
    let identity_v0 = IdentityV0 {
        id: Identifier::from(id_bytes),
        public_keys: BTreeMap::new(),
        balance: 1000,
        revision: 1,
    };
    ManagedIdentity::new(dpp::identity::Identity::V0(identity_v0), 0)
}

fn create_contact_request(
    sender_id: Identifier,
    recipient_id: Identifier,
    timestamp: u64,
) -> ContactRequest {
    ContactRequest::new(
        sender_id,
        recipient_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        timestamp,
    )
}

#[test]
fn test_add_sent_contact_request_without_reciprocal() {
    let mut managed = create_test_identity([1u8; 32]);
    let recipient_id = Identifier::from([2u8; 32]);
    let sender_id = Identifier::from([1u8; 32]);
    let p = noop_persister();

    let request = create_contact_request(sender_id, recipient_id, 1234567890);

    managed
        .add_sent_contact_request(request.clone(), &p)
        .expect("setup persists");

    // Should be in sent requests
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
    assert!(managed
        .dashpay
        .sent_contact_requests
        .contains_key(&recipient_id));
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);
}

/// **Blocking — ignore must DELETE the persisted incoming row, not only
/// record the suppression.** The Rust SQLite contacts writer issues
/// `DELETE FROM contacts` only on a `removed_incoming` changeset entry;
/// its `ignored` branch upserts solely the ignored-senders table. So if
/// `ignore_sender` emits only `ignored`, the `state='received'` row
/// survives in SQLite and the ignored request rehydrates as live on the
/// next load — the user's ignore silently undone on that backend. Pin
/// that BOTH are emitted.
#[test]
fn ignore_sender_emits_removed_incoming_so_sqlite_deletes_the_row() {
    let mut managed = create_test_identity([1u8; 32]);
    let owner_id = managed.id();
    let sender_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    managed
        .add_incoming_contact_request(create_contact_request(sender_id, owner_id, 1234), &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

    let cs = managed.ignore_sender(&sender_id);

    // The per-sender ignore is recorded...
    assert!(
        cs.ignored.contains(&(owner_id, sender_id)),
        "ignore must record the per-sender suppression"
    );
    // ...AND the incoming-row deletion is emitted, so the SQLite writer
    // actually removes the persisted `state='received'` row.
    assert!(
        cs.removed_incoming.contains(&ReceivedContactRequestKey {
            owner_id,
            sender_id,
        }),
        "ignore must emit removed_incoming so the persisted contacts row is DELETEd"
    );
}

/// **Ignore of a sender with NO pending incoming entry must not emit a
/// `removed_incoming` tombstone.** The contacts table is one row per
/// pair, so a tombstone for an ESTABLISHED contact (ignore tapped after
/// auto-establish, or on an established pair directly) would DELETE the
/// established row — both request blobs plus the user's
/// alias/note/hidden/accepted-accounts — while memory keeps the contact
/// established. Mirrors the `removed.is_some()` guard already used by
/// `remove_incoming_contact_request`. Was red against the unconditional
/// emission.
#[test]
fn ignore_sender_without_pending_incoming_emits_no_tombstone() {
    let mut managed = create_test_identity([1u8; 32]);
    let owner_id = managed.id();
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Establish the pair (incoming + sent → auto-establish), leaving NO
    // pending incoming entry.
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, owner_id, 1), &p)
        .expect("setup persists");
    managed
        .add_sent_contact_request(create_contact_request(owner_id, contact_id, 2), &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed.dashpay.incoming_contact_requests.is_empty());

    let cs = managed.ignore_sender(&contact_id);

    // The suppression is recorded...
    assert!(
        cs.ignored.contains(&(owner_id, contact_id)),
        "ignore must record the per-sender suppression"
    );
    // ...but NO row tombstone is emitted — nothing pending was removed,
    // and an unconditional tombstone would destroy the established row.
    assert!(
        cs.removed_incoming.is_empty(),
        "no pending incoming entry was removed, so no tombstone may be emitted"
    );
    // The established contact survives in memory untouched.
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
}

#[test]
fn test_add_incoming_contact_request_without_reciprocal() {
    let mut managed = create_test_identity([1u8; 32]);
    let sender_id = Identifier::from([2u8; 32]);
    let recipient_id = Identifier::from([1u8; 32]);
    let p = noop_persister();

    let request = create_contact_request(sender_id, recipient_id, 1234567890);

    managed
        .add_incoming_contact_request(request.clone(), &p)
        .expect("setup persists");

    // Should be in incoming requests
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
    assert!(managed
        .dashpay
        .incoming_contact_requests
        .contains_key(&sender_id));
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);
}

/// A request's account reference stays issued once its contact
/// establishes, when the request moves out of the pending map.
#[test]
fn should_list_the_references_sent_to_pending_and_established_contacts() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let pending_id = Identifier::from([2u8; 32]);
    let established_id = Identifier::from([3u8; 32]);
    let p = noop_persister();
    for contact in [pending_id, established_id] {
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact, 1), &p)
            .expect("setup persists");
    }
    managed
        .add_incoming_contact_request(create_contact_request(established_id, our_id, 2), &p)
        .expect("setup persists");
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&established_id));

    let mut others = managed.other_sent_account_references(&Identifier::from([9u8; 32]));
    others.sort();
    assert_eq!(others, vec![(pending_id, 0), (established_id, 0)]);
    assert_eq!(
        managed.other_sent_account_references(&established_id),
        vec![(pending_id, 0)]
    );
    assert_eq!(
        managed.other_sent_account_references(&pending_id),
        vec![(established_id, 0)]
    );
}

/// A request held after its broadcast, with no proof of the outcome yet,
/// may already be on Platform: its account reference counts as issued.
#[test]
fn should_list_the_reference_of_a_request_whose_broadcast_is_not_settled() {
    use dpp::state_transition::batch_transition::BatchTransition;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::Network;
    let mut managed = create_test_identity([1u8; 32]);
    let unsettled_id = Identifier::from([4u8; 32]);
    let master = ExtendedPrivKey::new_master(Network::Testnet, &[42u8; 32]).expect("a key");
    managed.hold_unconfirmed_public_request(
        unsettled_id,
        StateTransition::Batch(BatchTransition::V0(Default::default())),
        7,
        0,
        ExtendedPubKey::from_priv(&master),
    );

    assert_eq!(
        managed.other_sent_account_references(&Identifier::from([9u8; 32])),
        vec![(unsettled_id, 7)]
    );
    assert!(managed
        .other_sent_account_references(&unsettled_id)
        .is_empty());
}

#[test]
fn test_add_sent_then_incoming_auto_establishes() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Add sent request first
    let outgoing = create_contact_request(our_id, contact_id, 1234567890);
    managed
        .add_sent_contact_request(outgoing, &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Add incoming request - should auto-establish
    let incoming = create_contact_request(contact_id, our_id, 1234567891);
    managed
        .add_incoming_contact_request(incoming, &p)
        .expect("setup persists");

    // Requests should be moved to established contacts
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact_id));
}

/// DIP-15 §8.5 receive-side label: a contact's account label is derived
/// from their incoming request, so a rotation (new incoming request →
/// new key material, stale external account torn down + rebuilt) MUST
/// drop the old label — otherwise the rebuilt channel would show the old
/// contact's label. Pins that the in-place rotation path clears
/// `contact_account_label` where it clears `payment_channel_broken` (the
/// constructor-based reset is unreachable for an already-established
/// contact, so this is the load-bearing reset).
#[test]
fn rotation_resets_contact_account_label() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // An established contact carrying a stale label and a broken channel.
    let outgoing = create_contact_request(our_id, contact_id, 1000);
    let incoming = create_contact_request(contact_id, our_id, 1001);
    let mut established = EstablishedContact::new(contact_id, outgoing, incoming);
    established.contact_account_label = Some("Old label".to_string());
    established.contact_shielded_address = Some([9u8; 43]);
    established.payment_channel_broken = true;
    managed
        .dashpay
        .established_contacts
        .insert(contact_id, established);

    // A superseding incoming request rotates the relationship.
    let rotated = create_contact_request(contact_id, our_id, 2000);
    let rekeyed = managed
        .apply_rotated_incoming_request(rotated, &p)
        .expect("rotation persists in test");

    assert!(
        rekeyed,
        "a superseding incoming request must re-key the established contact"
    );
    let contact = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .expect("still established after rotation");
    assert_eq!(
        contact.contact_account_label, None,
        "rotation must drop the stale label so it re-derives from the new request"
    );
    assert_eq!(
        contact.contact_shielded_address, None,
        "rotation must drop the shielded address the replaced request carried"
    );
    assert!(
        !contact.payment_channel_broken,
        "rotation clears the broken flag (existing behavior, regression guard)"
    );
}

/// A failed metadata persist must SURFACE as `Err`, not return `Ok(true)` —
/// else the alias/note is lost on restart AND the drain clears the only
/// retry hook. The pre-fix `set_contact_metadata` logged + returned `true`.
#[test]
fn set_contact_metadata_surfaces_persist_failure() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let outgoing = create_contact_request(our_id, contact_id, 1000);
    let incoming = create_contact_request(contact_id, our_id, 1001);
    managed.dashpay.established_contacts.insert(
        contact_id,
        EstablishedContact::new(contact_id, outgoing, incoming),
    );

    let result = managed.set_contact_metadata(
        &contact_id,
        ContactInfoPrivateData {
            alias_name: Some("New alias".to_string()),
            note: None,
            display_hidden: false,
            accepted_accounts: Vec::new(),
        },
        &failing_persister(),
    );
    assert!(
        result.is_err(),
        "a failed metadata persist must surface, not report success"
    );
}

/// A rotation supersede whose persist fails must leave the in-memory
/// `outgoing_request` on the OLD reference — else the retry hits the
/// same-reference no-op guard and the rotation is silently lost from disk
/// for the process lifetime (only a restart re-fetching from platform
/// would heal it). Mirror of the `set_contact_metadata` persist-order
/// tests below.
#[test]
fn rotation_supersede_failed_persist_leaves_memory_on_old_reference() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let outgoing = create_contact_request(our_id, contact_id, 1000);
    let incoming = create_contact_request(contact_id, our_id, 1001);
    managed.dashpay.established_contacts.insert(
        contact_id,
        EstablishedContact::new(contact_id, outgoing.clone(), incoming),
    );

    // A superseding re-send with a bumped account_reference.
    let mut rotated = create_contact_request(our_id, contact_id, 1002);
    rotated.account_reference = outgoing.account_reference + 1;

    let result = managed.add_sent_contact_request(rotated.clone(), &failing_persister());
    assert!(result.is_err(), "a failed supersede persist must surface");
    assert_eq!(
        managed.dashpay.established_contacts[&contact_id]
            .outgoing_request
            .account_reference,
        outgoing.account_reference,
        "memory must stay on the old reference so the retry re-persists"
    );

    // The retry against a working persister must take the supersede path
    // (not the same-reference no-op) and commit the rotation.
    managed
        .add_sent_contact_request(rotated.clone(), &noop_persister())
        .expect("retry persists");
    assert_eq!(
        managed.dashpay.established_contacts[&contact_id]
            .outgoing_request
            .account_reference,
        rotated.account_reference,
        "the retried rotation must land in memory"
    );
}

/// A retry after a failed metadata persist must actually re-store — it must
/// NOT be swallowed by the unchanged-equality short-circuit. Pre-fix,
/// `set_contact_metadata` mutated memory BEFORE persisting, so a failed
/// store left memory == metadata; the next retry hit the equality
/// short-circuit and returned `Ok(true)` WITHOUT persisting, permanently
/// losing the alias/note.
#[test]
fn set_contact_metadata_retry_after_failed_persist_actually_persists() {
    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::wallet::platform_wallet::WalletId;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(Arc<AtomicUsize>);
    impl PlatformWalletPersistence for Counting {
        fn store(
            &self,
            _w: WalletId,
            _cs: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn flush(&self, _w: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let outgoing = create_contact_request(our_id, contact_id, 1000);
    let incoming = create_contact_request(contact_id, our_id, 1001);
    managed.dashpay.established_contacts.insert(
        contact_id,
        EstablishedContact::new(contact_id, outgoing, incoming),
    );
    let meta = ContactInfoPrivateData {
        alias_name: Some("New alias".to_string()),
        note: None,
        display_hidden: false,
        accepted_accounts: Vec::new(),
    };

    // First attempt fails to persist → surfaces as Err.
    let r1 = managed.set_contact_metadata(&contact_id, meta.clone(), &failing_persister());
    assert!(
        r1.is_err(),
        "first attempt must surface the persist failure"
    );

    // Retry with the SAME metadata against a working persister. The fix
    // (persist-before-commit) leaves memory unchanged on the failed
    // attempt, so this retry must NOT short-circuit — it must re-store.
    let count = Arc::new(AtomicUsize::new(0));
    let working = WalletPersister::new([0u8; 32], Arc::new(Counting(count.clone())));
    let r2 = managed.set_contact_metadata(&contact_id, meta, &working);
    assert!(r2.is_ok(), "retry must succeed");
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "retry after a failed persist must actually re-store, not be swallowed \
             by the unchanged-equality short-circuit"
    );
    assert_eq!(
        managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap()
            .alias
            .as_deref(),
        Some("New alias"),
        "memory must reflect the persisted alias after a successful retry"
    );
}

#[test]
fn test_add_incoming_then_sent_auto_establishes() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Add incoming request first
    let incoming = create_contact_request(contact_id, our_id, 1234567890);
    managed
        .add_incoming_contact_request(incoming, &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Add sent request - should auto-establish
    let outgoing = create_contact_request(our_id, contact_id, 1234567891);
    managed
        .add_sent_contact_request(outgoing, &p)
        .expect("setup persists");

    // Requests should be moved to established contacts
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact_id));
}

#[test]
fn test_remove_sent_contact_request() {
    let mut managed = create_test_identity([1u8; 32]);
    let recipient_id = Identifier::from([2u8; 32]);
    let sender_id = Identifier::from([1u8; 32]);
    let p = noop_persister();

    let request = create_contact_request(sender_id, recipient_id, 1234567890);
    managed
        .add_sent_contact_request(request.clone(), &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

    // Remove the request
    let (removed, cs) = managed.remove_sent_contact_request(&recipient_id);
    assert!(removed.is_some());
    assert_eq!(removed.unwrap().recipient_id, recipient_id);
    assert!(cs.removed_sent.contains(&SentContactRequestKey {
        owner_id: managed.id(),
        recipient_id
    }));
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
}

#[test]
fn test_remove_nonexistent_sent_request() {
    let mut managed = create_test_identity([1u8; 32]);
    let nonexistent_id = Identifier::from([99u8; 32]);

    let (removed, cs) = managed.remove_sent_contact_request(&nonexistent_id);
    assert!(removed.is_none());
    assert!(cs.removed_sent.is_empty());
}

#[test]
fn test_remove_incoming_contact_request() {
    let mut managed = create_test_identity([1u8; 32]);
    let sender_id = Identifier::from([2u8; 32]);
    let recipient_id = Identifier::from([1u8; 32]);
    let p = noop_persister();

    let request = create_contact_request(sender_id, recipient_id, 1234567890);
    managed
        .add_incoming_contact_request(request.clone(), &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

    // Remove the request
    let (removed, cs) = managed.remove_incoming_contact_request(&sender_id);
    assert!(removed.is_some());
    assert_eq!(removed.unwrap().sender_id, sender_id);
    assert!(cs.removed_incoming.contains(&ReceivedContactRequestKey {
        owner_id: managed.id(),
        sender_id
    }));
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
}

#[test]
fn test_remove_nonexistent_incoming_request() {
    let mut managed = create_test_identity([1u8; 32]);
    let nonexistent_id = Identifier::from([99u8; 32]);

    let (removed, cs) = managed.remove_incoming_contact_request(&nonexistent_id);
    assert!(removed.is_none());
    assert!(cs.removed_incoming.is_empty());
}

#[test]
fn test_accept_incoming_request_success() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);

    // Add both requests without auto-establishment
    let outgoing = create_contact_request(our_id, contact_id, 1234567890);
    let incoming = create_contact_request(contact_id, our_id, 1234567891);

    managed
        .dashpay
        .sent_contact_requests
        .insert(contact_id, outgoing);
    managed
        .dashpay
        .incoming_contact_requests
        .insert(contact_id, incoming);

    // Accept the incoming request
    let (result, cs) = managed.accept_incoming_request(&contact_id);
    assert!(result.is_some());

    let contact = result.unwrap();
    assert_eq!(contact.contact_identity_id, contact_id);
    assert!(cs.established.contains_key(&SentContactRequestKey {
        owner_id: our_id,
        recipient_id: contact_id
    }));
    // Per the auto-establishment contract, `established` implies the
    // matching pending requests are dropped — no separate tombstones.
    assert!(cs.removed_sent.is_empty());
    assert!(cs.removed_incoming.is_empty());

    // Verify requests were removed and contact established
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact_id));
}

#[test]
fn test_accept_incoming_request_missing_incoming() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);

    // Only add outgoing request
    let outgoing = create_contact_request(our_id, contact_id, 1234567890);
    managed
        .dashpay
        .sent_contact_requests
        .insert(contact_id, outgoing);

    // Accept should fail - no incoming request
    let (result, cs) = managed.accept_incoming_request(&contact_id);
    assert!(result.is_none());
    assert!(<ContactChangeSet as crate::changeset::Merge>::is_empty(&cs));
}

#[test]
fn test_accept_incoming_request_missing_outgoing() {
    let mut managed = create_test_identity([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let our_id = Identifier::from([1u8; 32]);

    // Only add incoming request
    let incoming = create_contact_request(contact_id, our_id, 1234567891);
    managed
        .dashpay
        .incoming_contact_requests
        .insert(contact_id, incoming);

    // Accept should fail - no outgoing request
    let (result, cs) = managed.accept_incoming_request(&contact_id);
    assert!(result.is_none());
    assert!(<ContactChangeSet as crate::changeset::Merge>::is_empty(&cs));
}

/// Re-ingesting one's own already-tracked sent request must be a
/// no-op — no phantom pending-sent row, no second changeset write. The
/// sent-side guard mirrors the received-side dedup.
#[test]
fn test_add_sent_contact_request_is_idempotent_when_already_tracked() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let recipient_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    let request = create_contact_request(our_id, recipient_id, 1234567890);
    managed
        .add_sent_contact_request(request.clone(), &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

    // Re-ingest the SAME sent request (recurring sweep). It must not
    // create a duplicate / phantom row.
    managed
        .add_sent_contact_request(request, &p)
        .expect("setup persists");
    assert_eq!(
        managed.dashpay.sent_contact_requests.len(),
        1,
        "re-ingesting an already-tracked sent request must not duplicate it"
    );
    assert_eq!(managed.dashpay.established_contacts.len(), 0);
}

/// Re-ingesting a sent request to an ALREADY-established contact
/// must be a no-op — it must NOT wipe the existing contact's user
/// metadata (alias/note/is_hidden/accepted_accounts).
#[test]
fn test_add_sent_contact_request_preserves_established_metadata() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Establish a contact and attach user metadata.
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
        .expect("setup persists");
    managed
        .add_sent_contact_request(create_contact_request(our_id, contact_id, 2), &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    let established = managed
        .dashpay
        .established_contacts
        .get_mut(&contact_id)
        .unwrap();
    established.set_alias("Alice".to_string());
    established.set_note("from work".to_string());
    established.hide();

    // Recurring sweep re-ingests our own sent request for an already
    // established contact — must not reset metadata.
    managed
        .add_sent_contact_request(create_contact_request(our_id, contact_id, 3), &p)
        .expect("setup persists");

    let established = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .unwrap();
    assert_eq!(established.alias, Some("Alice".to_string()));
    assert_eq!(established.note, Some("from work".to_string()));
    assert_eq!(established.is_hidden, true);
}

/// Sent-side rotation supersede: re-sending to an already-established
/// contact with a DIFFERENT outgoing `accountReference` must advance
/// the established contact's `outgoing_request` in place (mirroring the
/// receive-side `apply_rotated_incoming_request`) while preserving user
/// metadata. Without this the tracked outgoing reference freezes at the
/// first send and the next rotation re-derives the same reference,
/// colliding on the contract's unique index. Two consecutive rotation
/// re-sends must therefore be tracked with DISTINCT references, and the
/// tracked reference must match the newest re-send.
#[test]
fn add_sent_contact_request_rotation_supersedes_outgoing_reference() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Establish, then attach user metadata.
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
        .expect("setup persists");
    let mut first_send = create_contact_request(our_id, contact_id, 2);
    first_send.account_reference = 100; // R0
    managed
        .add_sent_contact_request(first_send, &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    let est = managed
        .dashpay
        .established_contacts
        .get_mut(&contact_id)
        .unwrap();
    est.set_alias("Carol".to_string());
    assert_eq!(est.outgoing_request.account_reference, 100);
    managed.dashpay.rescan_triggered.insert(contact_id);

    // Rotation #1: re-send with a bumped reference R1.
    let mut rotation1 = create_contact_request(our_id, contact_id, 3);
    rotation1.account_reference = 101; // R1
    managed
        .add_sent_contact_request(rotation1, &p)
        .expect("rotation #1 persists");
    assert_eq!(
        managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap()
            .outgoing_request
            .account_reference,
        101,
        "rotation #1 must advance the tracked outgoing reference (not freeze at R0)"
    );
    assert!(
        !managed.dashpay.rescan_triggered.contains(&contact_id),
        "a new outgoing request must make the receiving account eligible for rescan"
    );

    // Rotation #2: re-send with another bumped reference R2.
    let mut rotation2 = create_contact_request(our_id, contact_id, 4);
    rotation2.account_reference = 102; // R2
    managed
        .add_sent_contact_request(rotation2, &p)
        .expect("rotation #2 persists");
    let est = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .unwrap();
    assert_eq!(
        est.outgoing_request.account_reference, 102,
        "rotation #2 must advance to the newest reference — distinct across sends"
    );
    // User metadata survives the rotations.
    assert_eq!(est.alias, Some("Carol".to_string()));
    // Re-ingesting the SAME (newest) reference is a metadata-preserving
    // no-op (the same-reference guard).
    managed.dashpay.rescan_triggered.insert(contact_id);
    let mut resend_same = create_contact_request(our_id, contact_id, 5);
    resend_same.account_reference = 102;
    managed
        .add_sent_contact_request(resend_same, &p)
        .expect("same-reference re-ingest is a no-op");
    let est = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .unwrap();
    assert_eq!(est.outgoing_request.account_reference, 102);
    assert_eq!(est.alias, Some("Carol".to_string()));
    assert!(
        managed.dashpay.rescan_triggered.contains(&contact_id),
        "duplicate ingestion must preserve the completed-rescan guard"
    );
}

/// The identity keeps the order of a pair's sent requests itself: a
/// request older than the one tracked for its recipient is passed over,
/// whoever hands it in, while the recipient is pending and once the
/// contact is established alike. The tracked request stays, nothing is
/// written, and the answer says so. A newer one is recorded, and the one
/// tracked answers as already tracked.
#[test]
fn should_pass_over_a_sent_request_older_than_the_one_tracked() {
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();
    let request = |timestamp: u64, reference: u32| {
        let mut request = create_contact_request(our_id, contact_id, timestamp);
        request.account_reference = reference;
        request
    };

    for established in [false, true] {
        let mut managed = create_test_identity([1u8; 32]);
        if established {
            managed
                .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
                .expect("setup persists");
        }
        assert_eq!(
            managed
                .track_sent_contact_request(request(5, 101), &p)
                .expect("no store fails"),
            SentContactRequestOutcome::Recorded,
            "established: {established}"
        );

        // Older by its creation time, under the same reference version.
        assert_eq!(
            managed
                .track_sent_contact_request(request(4, 100), &p)
                .expect("no store fails"),
            SentContactRequestOutcome::Superseded,
            "established: {established}"
        );
        assert_eq!(
            managed.prior_sent_account_reference(&contact_id),
            Some(101),
            "the newer request stays tracked, established: {established}"
        );
        // The public entry point keeps the same order.
        managed
            .add_sent_contact_request(request(4, 100), &p)
            .expect("passed over");
        assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(101));

        assert_eq!(
            managed
                .track_sent_contact_request(request(5, 101), &p)
                .expect("no store fails"),
            SentContactRequestOutcome::AlreadyTracked,
            "established: {established}"
        );
        assert_eq!(
            managed
                .track_sent_contact_request(request(6, 102), &p)
                .expect("no store fails"),
            SentContactRequestOutcome::Recorded,
            "established: {established}"
        );
        assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(102));
    }
}

/// Pending-branch rotation supersede: re-sending to a recipient who
/// has NOT yet reciprocated (still in the pending sent map) with a
/// DIFFERENT outgoing `accountReference` must advance the pending
/// entry — the pending mirror of
/// [`add_sent_contact_request_rotation_supersedes_outgoing_reference`].
/// Without it the pending map (and `prior_sent_account_reference`)
/// stays frozen at the first send, so the next rotation re-derives the
/// already-broadcast reference and collides on the contract's unique
/// index. Was red against the `contains_key` no-op guard.
#[test]
fn add_sent_contact_request_rotation_supersedes_pending_reference() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // First send to a recipient with no incoming request → pending.
    let mut first_send = create_contact_request(our_id, contact_id, 1);
    first_send.account_reference = 100; // R0
    managed
        .add_sent_contact_request(first_send, &p)
        .expect("setup persists");
    assert!(managed.dashpay.established_contacts.is_empty());
    assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(100));

    // Rotation re-send while STILL pending: bumped reference R1.
    let mut rotation = create_contact_request(our_id, contact_id, 2);
    rotation.account_reference = 101; // R1
    managed
        .add_sent_contact_request(rotation, &p)
        .expect("pending rotation persists");
    assert_eq!(
        managed.prior_sent_account_reference(&contact_id),
        Some(101),
        "pending rotation must advance the tracked reference (not freeze at R0)"
    );
    // Still pending — the supersede must not fabricate an establishment.
    assert!(managed.dashpay.established_contacts.is_empty());
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

    // Same-reference re-ingest (the sweep re-reading the newest doc)
    // stays a no-op.
    let mut resend_same = create_contact_request(our_id, contact_id, 3);
    resend_same.account_reference = 101;
    managed
        .add_sent_contact_request(resend_same, &p)
        .expect("same-reference re-ingest is a no-op");
    assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(101));

    // The recipient finally reciprocates: establishment must capture
    // the NEWEST outgoing reference, not the original.
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, our_id, 4), &p)
        .expect("reciprocal persists");
    let est = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .expect("reciprocal establishes");
    assert_eq!(
        est.outgoing_request.account_reference, 101,
        "establishment must adopt the superseded (newest) outgoing reference"
    );
}

/// When a sent request auto-establishes against a pre-existing
/// incoming, but the pair was previously established and we carry
/// forward metadata — the re-establish must preserve it. (Covers the
/// case where the incoming map still holds a request because a sweep
/// re-ingested it.)
#[test]
fn test_reestablish_via_incoming_preserves_metadata() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    // Establish, then attach metadata.
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
        .expect("setup persists");
    managed
        .add_sent_contact_request(create_contact_request(our_id, contact_id, 2), &p)
        .expect("setup persists");
    let est = managed
        .dashpay
        .established_contacts
        .get_mut(&contact_id)
        .unwrap();
    est.set_alias("Bob".to_string());

    // Simulate a re-ingested incoming reciprocal landing while a sent
    // request also exists in the map (forced state).
    managed
        .dashpay
        .sent_contact_requests
        .insert(contact_id, create_contact_request(our_id, contact_id, 4));
    managed
        .add_incoming_contact_request(create_contact_request(contact_id, our_id, 5), &p)
        .expect("setup persists");

    let est = managed
        .dashpay
        .established_contacts
        .get(&contact_id)
        .unwrap();
    assert_eq!(
        est.alias,
        Some("Bob".to_string()),
        "re-establish must preserve the alias"
    );
}

/// Ignoring a sender drops the pending incoming entry and records the
/// sender in `ignored_senders` — per-sender, NOT per-accountReference.
/// A rotated request (bumped `accountReference`) from the same sender
/// is ALSO suppressed (the per-sender semantics).
#[test]
fn test_ignore_sender_suppresses_sender_per_sender() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let sender_id = Identifier::from([2u8; 32]);
    let p = noop_persister();

    let mut request = create_contact_request(sender_id, our_id, 1);
    request.account_reference = 0;
    managed
        .add_incoming_contact_request(request, &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

    let cs = managed.ignore_sender(&sender_id);

    // Incoming dropped, sender recorded as ignored.
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert!(managed.dashpay.ignored_senders.contains(&sender_id));
    assert!(cs.ignored.contains(&(our_id, sender_id)));
    // The sender is ignored regardless of accountReference — both the
    // original (0) and a rotated (1) request are suppressed.
    assert!(managed.is_sender_ignored(&sender_id));
}

/// Un-ignoring a sender removes them from `ignored_senders`, rewinds
/// the received high-water cursor to `None` (so the next sweep
/// re-fetches their requests), and emits the un-ignore changeset.
/// Un-ignoring a sender who wasn't ignored is a no-op (empty
/// changeset, cursor untouched).
#[test]
fn test_unignore_sender_clears_cursor_and_removes() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let sender_id = Identifier::from([2u8; 32]);

    managed.ignore_sender(&sender_id);
    assert!(managed.is_sender_ignored(&sender_id));
    // Simulate the sweep having advanced the cursor past the sender's
    // requests while they were ignored.
    managed.dashpay.high_water_received_ms = Some(123_456);

    let cs = managed.unignore_sender(&sender_id);

    assert!(!managed.is_sender_ignored(&sender_id));
    assert!(cs.unignored.contains(&(our_id, sender_id)));
    assert_eq!(
        managed.dashpay.high_water_received_ms, None,
        "un-ignore must rewind the receive cursor so the sender's requests re-fetch"
    );

    // Un-ignoring again (no longer ignored) is a no-op and does NOT
    // touch the cursor a second time.
    managed.dashpay.high_water_received_ms = Some(999);
    let cs2 = managed.unignore_sender(&sender_id);
    assert!(
        <ContactChangeSet as crate::changeset::Merge>::is_empty(&cs2),
        "un-ignoring a non-ignored sender must be a no-op"
    );
    assert_eq!(managed.dashpay.high_water_received_ms, Some(999));
}

#[test]
fn test_multiple_contact_requests() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let contact1_id = Identifier::from([2u8; 32]);
    let contact2_id = Identifier::from([3u8; 32]);
    let contact3_id = Identifier::from([4u8; 32]);
    let p = noop_persister();

    // Add multiple sent requests
    managed
        .add_sent_contact_request(create_contact_request(our_id, contact1_id, 1234567890), &p)
        .expect("setup persists");
    managed
        .add_sent_contact_request(create_contact_request(our_id, contact2_id, 1234567891), &p)
        .expect("setup persists");

    // Add incoming request that doesn't match sent
    managed
        .add_incoming_contact_request(create_contact_request(contact3_id, our_id, 1234567892), &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.sent_contact_requests.len(), 2);
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Add incoming from contact1 - should establish
    managed
        .add_incoming_contact_request(create_contact_request(contact1_id, our_id, 1234567893), &p)
        .expect("setup persists");

    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1); // Only contact2 left
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1); // Only contact3 left
    assert_eq!(managed.dashpay.established_contacts.len(), 1); // contact1 established
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact1_id));
}

/// A structurally-valid but cryptographically-garbage `autoAcceptProof`
/// on an attacker-published contact request must be enqueued at most once:
/// after the drain marks it verify-failed, the next sweep's enqueue gate
/// must NOT re-pick it — otherwise the "waiting to finish setup" banner is
/// permanently re-tripped. A DIFFERENT proof from the same sender is not
/// suppressed by the prior bad one.
#[test]
fn verify_failed_auto_accept_proof_is_not_re_enqueued() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = Identifier::from([1u8; 32]);
    let sender_id = Identifier::from([2u8; 32]);

    // Minimal structurally-valid proof: 70 bytes, ECDSA lead byte 0x00.
    let mk_request = |proof: Vec<u8>| {
        let mut r = create_contact_request(sender_id, our_id, 1234567890);
        r.auto_accept_proof = Some(proof);
        r
    };
    let garbage = mk_request({
        let mut p = vec![0x11u8; 70];
        p[0] = 0x00;
        p
    });

    // First sweep: structurally valid + unmarked → enqueue.
    assert!(
        managed.should_enqueue_auto_accept(&sender_id, &garbage),
        "a structurally-valid, unmarked proof must enqueue"
    );

    // The drain fails cryptographic verification and marks it.
    let proof_bytes = garbage.auto_accept_proof.clone().unwrap();
    managed.mark_auto_accept_verify_failed(&sender_id, &proof_bytes);

    // Next sweep: the same bad proof must NOT be re-enqueued.
    assert!(
        !managed.should_enqueue_auto_accept(&sender_id, &garbage),
        "a proof a prior drain rejected must not be re-enqueued"
    );

    // A DIFFERENT proof from the SAME sender still enqueues — the marker
    // is keyed by (sender, proof), not the sender alone.
    let different = mk_request({
        let mut p = vec![0x22u8; 70];
        p[0] = 0x00;
        p
    });
    assert!(
        managed.should_enqueue_auto_accept(&sender_id, &different),
        "a different proof from the same sender must still enqueue"
    );
}

/// Advancing never moves a cursor backward (guards out-of-order /
/// stale-max sweeps and restore over-shoot), and a zero-doc sweep leaves
/// it unchanged. Exercises the public methods so the pinned behavior is
/// the one callers actually get.
#[test]
fn advance_never_goes_backward_and_zero_doc_is_noop() {
    let mut managed = create_test_identity([1u8; 32]);

    // First sweep from empty: adopt the max fetched.
    managed.advance_high_water_received(None, Some(100));
    assert_eq!(managed.dashpay().high_water_received_ms(), Some(100));
    // Forward progress.
    managed.advance_high_water_received(Some(100), Some(200));
    assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));
    // A lower max (re-fetch within the overlap, or out-of-order) must NOT
    // pull the cursor backward.
    managed.advance_high_water_received(Some(200), Some(50));
    assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));
    // A zero-doc sweep leaves the cursor exactly where it was.
    managed.advance_high_water_received(Some(200), None);
    assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));

    // `0` is a real cursor value distinct from `None` (a doc at
    // `$createdAt == 0`, or a freshly-restored 0 cursor) — pin that a
    // future "treat 0 as unset" refactor would regress.
    let mut fresh = create_test_identity([2u8; 32]);
    fresh.advance_high_water_sent(None, Some(0));
    assert_eq!(fresh.dashpay().high_water_sent_ms(), Some(0));
    fresh.advance_high_water_sent(Some(0), None);
    assert_eq!(fresh.dashpay().high_water_sent_ms(), Some(0));
    // A zero-doc first sweep leaves the cursor unset.
    let mut untouched = create_test_identity([3u8; 32]);
    untouched.advance_high_water_sent(None, None);
    assert_eq!(untouched.dashpay().high_water_sent_ms(), None);
}

/// Compare-and-advance: a concurrent `unignore_sender` reset (cursor no
/// longer equals the snapshot) must NOT be clobbered by this sweep's stale
/// max — otherwise the un-ignored sender stays invisible until a restart.
#[test]
fn advance_respects_a_concurrent_reset() {
    let p = noop_persister();

    // Unchanged since snapshot -> normal advance.
    let mut managed = create_test_identity([1u8; 32]);
    managed.advance_high_water_received(None, Some(100));
    managed.advance_high_water_received(Some(100), Some(200));
    assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));

    // THE RACE: cursor was Some(100) at snapshot time; an un-ignore
    // rewound it to None mid-sweep; this sweep's max Some(200) is stale
    // (its fetch excluded the sender) -> keep the None so the next sweep
    // does a full re-fetch.
    let mut raced = create_test_identity([2u8; 32]);
    let sender_id = Identifier::from([9u8; 32]);
    raced.advance_high_water_received(None, Some(100));
    raced
        .add_incoming_contact_request(
            ContactRequest::new(
                sender_id,
                raced.id(),
                0,
                0,
                0,
                vec![0u8; 96],
                100000,
                1234567890,
            ),
            &p,
        )
        .expect("setup persists");
    let _ = raced.ignore_sender(&sender_id);
    let _ = raced.unignore_sender(&sender_id); // rewinds cursor to None
    assert_eq!(raced.dashpay().high_water_received_ms(), None);
    raced.advance_high_water_received(Some(100), Some(200));
    assert_eq!(
        raced.dashpay().high_water_received_ms(),
        None,
        "a stale sweep max must not clobber a concurrent rewind"
    );

    // Kill-the-mutant: ANY snapshot mismatch leaves the cursor untouched.
    let mut drifted = create_test_identity([3u8; 32]);
    drifted.advance_high_water_sent(None, Some(50));
    drifted.advance_high_water_sent(Some(100), Some(200));
    assert_eq!(
        drifted.dashpay().high_water_sent_ms(),
        Some(50),
        "snapshot != current must be a no-op"
    );
}

/// The `apply_*` replay family must reproduce persisted state WITHOUT
/// re-running business invariants: a reciprocal pair applied via
/// `apply_sent` + `apply_incoming` stays two pending requests (the
/// auto-establish decision was already made — or not — before persist),
/// while `apply_established_contact` drops both pending sides per the
/// changeset contract.
#[test]
fn apply_family_reproduces_state_without_re_deciding() {
    let mut managed = create_test_identity([1u8; 32]);
    let our_id = managed.id();
    let contact_id = Identifier::from([2u8; 32]);

    let sent = ContactRequest::new(our_id, contact_id, 0, 0, 0, vec![0u8; 96], 100, 1);
    let incoming = ContactRequest::new(contact_id, our_id, 0, 0, 0, vec![0u8; 96], 100, 2);

    managed.apply_sent_contact_request(sent.clone());
    managed.apply_incoming_contact_request(incoming.clone());
    assert_eq!(
        managed.dashpay().established_contacts().len(),
        0,
        "replay must NOT auto-establish a reciprocal pair"
    );
    assert!(managed
        .dashpay()
        .sent_contact_requests()
        .contains_key(&contact_id));
    assert!(managed
        .dashpay()
        .incoming_contact_requests()
        .contains_key(&contact_id));

    // Tombstone replays remove exactly the keyed entry.
    managed.apply_removed_sent(&contact_id);
    assert!(managed.dashpay().sent_contact_requests().is_empty());
    managed.apply_removed_incoming(&contact_id);
    assert!(managed.dashpay().incoming_contact_requests().is_empty());

    // An established replay drops any matching pending sides.
    managed.apply_sent_contact_request(sent.clone());
    managed.apply_incoming_contact_request(incoming.clone());
    managed.apply_established_contact(EstablishedContact::new(contact_id, sent, incoming));
    assert!(managed.dashpay().sent_contact_requests().is_empty());
    assert!(managed.dashpay().incoming_contact_requests().is_empty());
    assert!(managed
        .dashpay()
        .established_contacts()
        .contains_key(&contact_id));
}

/// Per-element `apply_ignored_sender` over a fresh identity reproduces a
/// wholesale set assign — the equivalence the replay/restore paths rely
/// on.
#[test]
fn apply_ignored_sender_loop_equals_wholesale_assign() {
    let persisted: std::collections::BTreeSet<Identifier> = [
        Identifier::from([3u8; 32]),
        Identifier::from([4u8; 32]),
        Identifier::from([5u8; 32]),
    ]
    .into();

    let mut managed = create_test_identity([1u8; 32]);
    for sender in &persisted {
        managed.apply_ignored_sender(*sender);
    }
    assert_eq!(managed.dashpay().ignored_senders(), &persisted);

    // And the un-ignore replay removes without rewinding the cursor.
    managed.advance_high_water_received(None, Some(100));
    managed.apply_unignored_sender(&Identifier::from([4u8; 32]));
    assert_eq!(managed.dashpay().ignored_senders().len(), 2);
    assert_eq!(
        managed.dashpay().high_water_received_ms(),
        Some(100),
        "replay un-ignore must not rewind the live cursor"
    );
}

/// A reservation belongs to the attempt that made it: once attempt A's
/// request is read back and settled and B reserves the recipient, A's
/// late cleanup neither releases B's reservation nor notes a commitment
/// on it.
#[test]
fn should_keep_a_later_attempts_reservation_from_an_earlier_attempts_cleanup() {
    let mut managed = create_test_identity([1u8; 32]);
    let bob = Identifier::from([2u8; 32]);

    let a = managed.reserve_private_reply(bob).expect("A reserves");
    assert_eq!(managed.reserve_private_reply(bob), None, "one at a time");
    managed.note_private_reply_commitment(bob, a, [0xA; 32]);
    managed.settle_private_reply(&bob, &[0xA; 32]);
    assert!(!managed.dashpay().private_reply_pending(&bob));

    let b = managed.reserve_private_reply(bob).expect("B reserves");
    assert_ne!(a, b);
    managed.release_private_reply(&bob, a);
    managed.note_private_reply_commitment(bob, a, [0xA; 32]);
    assert!(
        managed.dashpay().private_reply_pending(&bob),
        "A's cleanup leaves B's reservation"
    );
    managed.settle_private_reply(&bob, &[0xA; 32]);
    assert!(
        managed.dashpay().private_reply_pending(&bob),
        "A's entry does not settle B's request"
    );

    managed.note_private_reply_commitment(bob, b, [0xB; 32]);
    managed.settle_private_reply(&bob, &[0xB; 32]);
    assert!(!managed.dashpay().private_reply_pending(&bob));
}

/// A reservation restored from an unconfirmed payment takes the entry's
/// commitment; one already held keeps its attempt and gets a commitment
/// only when it has none, unless it is retargeted to the restored entry.
#[test]
fn should_restore_a_reservation_without_taking_over_a_held_one() {
    let mut managed = create_test_identity([1u8; 32]);
    let bob = Identifier::from([2u8; 32]);
    let carol = Identifier::from([3u8; 32]);

    managed.restore_private_reply(bob, [0xB; 32]);
    assert!(managed.dashpay().private_reply_pending(&bob));
    assert_eq!(managed.reserve_private_reply(bob), None);
    managed.settle_private_reply(&bob, &[0xB; 32]);
    assert!(!managed.dashpay().private_reply_pending(&bob));

    let held = managed.reserve_private_reply(carol).expect("Carol is free");
    managed.restore_private_reply(carol, [0xC; 32]);
    managed.restore_private_reply(carol, [0xD; 32]);
    managed.release_private_reply(&carol, held + 1);
    assert!(
        managed.dashpay().private_reply_pending(&carol),
        "the attempt holding it is kept"
    );
    managed.settle_private_reply(&carol, &[0xD; 32]);
    assert!(
        managed.dashpay().private_reply_pending(&carol),
        "only a missing commitment is filled in"
    );

    managed.retarget_private_reply(carol, [0xD; 32]);
    managed.settle_private_reply(&carol, &[0xC; 32]);
    assert!(managed.dashpay().private_reply_pending(&carol));
    managed.settle_private_reply(&carol, &[0xD; 32]);
    assert!(!managed.dashpay().private_reply_pending(&carol));
}
