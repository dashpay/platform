use super::*;

fn create_test_outgoing_request() -> ContactRequest {
    ContactRequest::new(
        Identifier::from([1u8; 32]), // sender (us)
        Identifier::from([2u8; 32]), // recipient (them)
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567890,
    )
}

fn create_test_incoming_request() -> ContactRequest {
    ContactRequest::new(
        Identifier::from([2u8; 32]), // sender (them)
        Identifier::from([1u8; 32]), // recipient (us)
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567891,
    )
}

#[test]
fn test_established_contact_creation() {
    let contact = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );

    assert_eq!(contact.contact_identity_id, Identifier::from([2u8; 32]));
    assert_eq!(contact.alias, None);
    assert_eq!(contact.note, None);
    assert_eq!(contact.is_hidden, false);
    assert_eq!(contact.accepted_accounts.len(), 0);
    // A freshly established contact is never broken.
    assert_eq!(contact.payment_channel_broken, false);
}

/// `reestablish_preserving_metadata` must carry alias/note/is_hidden/
/// accepted_accounts forward from the prior contact — the sweep
/// re-establishes on every pass, and `EstablishedContact::new` would
/// wipe the user's metadata each time. This pins that the
/// metadata-preserving path does NOT reset it.
#[test]
fn test_reestablish_preserves_user_metadata() {
    let mut existing = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );
    existing.set_alias("Best Friend".to_string());
    existing.set_note("Met at conference".to_string());
    existing.hide();
    existing.add_accepted_account(7);
    existing.payment_channel_broken = true;
    existing.contact_account_label = Some("Stale label".to_string());
    existing.contact_shielded_address = Some([7u8; 43]);

    // Re-establish with fresh request docs (newer timestamps).
    let mut newer_outgoing = create_test_outgoing_request();
    newer_outgoing.created_at = 2_000_000_000;
    let mut newer_incoming = create_test_incoming_request();
    newer_incoming.created_at = 2_000_000_001;

    let reestablished = EstablishedContact::reestablish_preserving_metadata(
        &existing,
        newer_outgoing.clone(),
        newer_incoming.clone(),
    );

    // Metadata survives.
    assert_eq!(reestablished.alias, Some("Best Friend".to_string()));
    assert_eq!(reestablished.note, Some("Met at conference".to_string()));
    assert_eq!(reestablished.is_hidden, true);
    assert_eq!(reestablished.accepted_accounts, vec![7]);
    // Fresh requests are adopted.
    assert_eq!(reestablished.outgoing_request.created_at, 2_000_000_000);
    assert_eq!(reestablished.incoming_request.created_at, 2_000_000_001);
    // A superseding request clears the broken flag so the sweep retries.
    assert_eq!(reestablished.payment_channel_broken, false);
    // The label is re-derived from the fresh incoming request, not
    // carried over (it is a property of the request, not user metadata).
    assert_eq!(reestablished.contact_account_label, None);
    // So is the contact's shielded address.
    assert_eq!(reestablished.contact_shielded_address, None);
}

#[test]
fn test_alias_management() {
    let mut contact = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );

    contact.set_alias("Best Friend".to_string());
    assert_eq!(contact.alias, Some("Best Friend".to_string()));

    contact.clear_alias();
    assert_eq!(contact.alias, None);
}

#[test]
fn test_note_management() {
    let mut contact = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );

    contact.set_note("Met at conference".to_string());
    assert_eq!(contact.note, Some("Met at conference".to_string()));

    contact.clear_note();
    assert_eq!(contact.note, None);
}

#[test]
fn test_hide_unhide() {
    let mut contact = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );

    assert_eq!(contact.is_hidden, false);

    contact.hide();
    assert_eq!(contact.is_hidden, true);

    contact.unhide();
    assert_eq!(contact.is_hidden, false);
}

#[test]
fn test_accepted_accounts() {
    let mut contact = EstablishedContact::new(
        Identifier::from([2u8; 32]),
        create_test_outgoing_request(),
        create_test_incoming_request(),
    );

    // Add accounts
    contact.add_accepted_account(1);
    contact.add_accepted_account(2);
    assert_eq!(contact.accepted_accounts.len(), 2);
    assert!(contact.accepted_accounts.contains(&1));
    assert!(contact.accepted_accounts.contains(&2));

    // Adding duplicate should not increase count
    contact.add_accepted_account(1);
    assert_eq!(contact.accepted_accounts.len(), 2);

    // Remove account
    contact.remove_accepted_account(1);
    assert_eq!(contact.accepted_accounts.len(), 1);
    assert!(!contact.accepted_accounts.contains(&1));
    assert!(contact.accepted_accounts.contains(&2));
}
