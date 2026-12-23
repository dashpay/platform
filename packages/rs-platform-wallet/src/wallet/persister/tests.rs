use super::*;
use crate::{
    changeset::{ContactChangeSet, SentContactRequestKey},
    test_support::{prelude::*, RecordingPersister},
    wallet::identity::types::dashpay::{ContactRequest, EstablishedContact},
};

#[test]
fn durability_attestation_defaults_to_fail_closed() {
    struct BareMinimum;
    impl PlatformWalletPersistence for BareMinimum {
        noop_persistence!(store, load);
    }
    assert!(!BareMinimum.persists_durably());
    assert!(!NoPlatformPersistence.persists_durably());
}

#[test]
fn should_store_a_contact_without_a_marker_the_backend_cannot_keep() {
    let backend = Arc::new(RecordingPersister::new());
    let persister = fixtures::writer([0; 32], &backend);
    let (owner, contact) = (identifier(1), identifier(2));
    let request = |sender, recipient| {
        ContactRequest::new(sender, recipient, 1, 2, 7, vec![7u8; 96], 100_000, 0)
    };
    let mut established =
        EstablishedContact::new(contact, request(owner, contact), request(contact, owner));
    established.external_account_reference = Some(7);
    let mut contacts = ContactChangeSet::default();
    contacts.established.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: contact,
        },
        established,
    );

    assert!(!persister.persists_outbound_account_markers());
    persister.store(contacts.clone().into()).unwrap();
    persister.store_or_owe(contacts.into()).unwrap();

    let stored = backend.committed(&[0; 32]);
    assert_eq!(stored.len(), 2);
    for changeset in stored {
        let contacts = changeset.contacts.expect("the contact is stored");
        assert!(contacts
            .established
            .values()
            .all(|contact| contact.external_account_reference.is_none()));
    }
}

#[test]
fn should_note_a_marker_only_once_its_record_is_stored() {
    let backend = Arc::new(RecordingPersister::new());
    let persister = fixtures::writer([0; 32], &backend);
    let owner = identifier(1);
    let store = |marker| {
        persister.store_private_marker_record(owner, marker, PlatformWalletChangeSet::default())
    };

    store(true).unwrap();
    assert_eq!(persister.private_marker_stored(&owner), Some(true));

    backend.fail_next_store(PersistenceErrorKind::Transient);
    assert!(store(false).is_err());
    assert_eq!(persister.private_marker_stored(&owner), None);
}

#[test]
fn should_store_nothing_once_its_registration_is_retired() {
    let backend = Arc::new(RecordingPersister::new());
    let registration = Arc::new(WalletGeneration::new());
    let persister = WalletPersister::for_registration(
        [7; 32],
        Arc::new(CommitQueue::new(
            Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>
        )),
        Arc::clone(&registration),
    );
    persister
        .store(PlatformWalletChangeSet::default())
        .expect("a live registration stores");
    persister
        .store_or_owe(PlatformWalletChangeSet::default())
        .expect("a live registration stores");
    assert_eq!(backend.stored().len(), 2);

    registration.retire();

    for refused in [
        persister.store(PlatformWalletChangeSet::default()),
        persister.store_or_owe(PlatformWalletChangeSet::default()),
        persister.settle(),
    ] {
        assert!(refused.is_err_and(|error| !error.is_transient()));
    }
    assert_eq!(backend.stored().len(), 2);
}

#[test]
fn should_never_refuse_a_handle_made_without_a_registration() {
    let backend = Arc::new(RecordingPersister::new());
    let persister = WalletPersister::new(
        [7; 32],
        Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>,
    );

    persister
        .store(PlatformWalletChangeSet::default())
        .expect("a handle a host makes stores");

    assert_eq!(backend.stored().len(), 1);
}
