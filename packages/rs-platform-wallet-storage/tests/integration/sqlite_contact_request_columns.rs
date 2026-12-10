//! A contact request is stored one column per field (V024). The migration
//! moves the bincode records older databases hold into those columns, and a
//! request written afterwards round-trips every field, including the
//! `encrypted_shielded_address` no record had.

use std::collections::BTreeMap;

use dpp::prelude::Identifier;
use platform_wallet::changeset::{
    ContactChangeSet, ContactRequestEntry, ReceivedContactRequestKey, SentContactRequestKey,
};
use platform_wallet::wallet::identity::{ContactRequest, EstablishedContact};
use platform_wallet_storage::sqlite::migrations::{self, encode_legacy_contact_request};
use platform_wallet_storage::sqlite::schema::blob::BLOB_SIZE_LIMIT_BYTES;
use platform_wallet_storage::sqlite::schema::contacts::{self, ContactsRecords};
use platform_wallet_storage::{LoadCtx, WalletStorageError};
use rusqlite::{params, Connection};

const WALLET_ID: [u8; 32] = [0x63; 32];

fn owner() -> Identifier {
    Identifier::from([1; 32])
}

fn contact() -> Identifier {
    Identifier::from([2; 32])
}

fn sent_key() -> SentContactRequestKey {
    SentContactRequestKey {
        owner_id: owner(),
        recipient_id: contact(),
    }
}

fn received_key() -> ReceivedContactRequestKey {
    ReceivedContactRequestKey {
        owner_id: owner(),
        sender_id: contact(),
    }
}

/// A request whose every field holds a distinct value, so a column bound or
/// read in the wrong place misreads at least one of them.
fn request(sender: Identifier, recipient: Identifier) -> ContactRequest {
    ContactRequest {
        sender_id: sender,
        recipient_id: recipient,
        sender_key_index: 3,
        recipient_key_index: 4,
        account_reference: 5,
        encrypted_account_label: Some(vec![0x2a; 48]),
        encrypted_public_key: vec![0x07; 96],
        auto_accept_proof: Some(vec![0x09; 38]),
        core_height_created_at: 200,
        created_at: 1_700_000_000_000,
        encrypted_shielded_address: None,
        kem_ciphertext: None,
        sender_recovery: None,
    }
}

fn with_address(mut request: ContactRequest, fill: u8) -> ContactRequest {
    request.encrypted_shielded_address = Some(vec![fill; 64]);
    request
}

/// `request` as a hybrid contact request, a `contactRequestV2` document: with the
/// ciphertext its key comes from and the secret sealed to its sender, at their sizes.
fn hybrid(mut request: ContactRequest, fill: u8) -> ContactRequest {
    request.kem_ciphertext = Some(vec![fill; 1137]);
    request.sender_recovery = Some(vec![fill.wrapping_add(1); 60]);
    request
}

fn insert_wallet(conn: &Connection) {
    conn.execute(
        "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
        params![WALLET_ID.as_slice()],
    )
    .unwrap();
}

fn migrated_database() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    migrations::run(&mut conn).unwrap();
    insert_wallet(&conn);
    conn
}

/// A database at the schema before V024, holding one established contact
/// whose two requests are the bincode records a writer of that schema stored.
fn pre_v024_database(outgoing: Vec<u8>, incoming: Vec<u8>) -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(23))
        .run(&mut conn)
        .unwrap();
    insert_wallet(&conn);
    conn.execute(
        "INSERT INTO contacts \
             (wallet_id, owner_id, contact_id, state, outgoing_request, incoming_request) \
         VALUES (?1, ?2, ?3, 'established', ?4, ?5)",
        params![
            WALLET_ID.as_slice(),
            owner().as_slice(),
            contact().as_slice(),
            outgoing,
            incoming,
        ],
    )
    .unwrap();
    conn
}

fn apply(conn: &mut Connection, changeset: &ContactChangeSet) {
    let tx = conn.transaction().unwrap();
    contacts::apply(&tx, &WALLET_ID, changeset).unwrap();
    tx.commit().unwrap();
}

fn load(conn: &Connection) -> ContactsRecords {
    contacts::load_state_for_test(conn, &WALLET_ID, &LoadCtx::strict()).unwrap()
}

fn established(outgoing: ContactRequest, incoming: ContactRequest) -> EstablishedContact {
    EstablishedContact {
        contact_identity_id: contact(),
        outgoing_request: outgoing,
        incoming_request: incoming,
        alias: None,
        note: None,
        is_hidden: false,
        accepted_accounts: Vec::new(),
        payment_channel_broken: false,
        contact_account_label: None,
        external_account_reference: None,
        contact_shielded_address: None,
    }
}

#[test]
fn should_move_contact_requests_stored_before_v024_into_columns() {
    let mut conn = pre_v024_database(
        encode_legacy_contact_request(&request(owner(), contact())).unwrap(),
        encode_legacy_contact_request(&request(contact(), owner())).unwrap(),
    );

    migrations::run(&mut conn).unwrap();

    let state = load(&conn);
    let stored = &state.established[&sent_key()];
    assert_eq!(stored.outgoing_request, request(owner(), contact()));
    assert_eq!(stored.incoming_request, request(contact(), owner()));
}

#[test]
fn should_empty_a_request_record_once_it_is_moved_into_columns() {
    let mut conn = pre_v024_database(
        encode_legacy_contact_request(&request(owner(), contact())).unwrap(),
        encode_legacy_contact_request(&request(contact(), owner())).unwrap(),
    );

    migrations::run(&mut conn).unwrap();

    let records: (Option<Vec<u8>>, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT outgoing_request, incoming_request FROM contacts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(records, (None, None));
}

#[test]
fn should_refuse_to_migrate_a_contact_request_record_it_cannot_read() {
    let mut conn = pre_v024_database(
        vec![0x00],
        encode_legacy_contact_request(&request(contact(), owner())).unwrap(),
    );

    migrations::run(&mut conn).unwrap_err();

    let version: i64 = conn
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, 23, "the failed migration is rolled back");
}

/// The outgoing record is moved before the incoming one fails, so this is
/// the case that shows the failed migration undoes what it already wrote.
#[test]
fn should_undo_the_requests_it_moved_when_a_later_record_cannot_be_read() {
    let outgoing = encode_legacy_contact_request(&request(owner(), contact())).unwrap();
    let mut conn = pre_v024_database(outgoing.clone(), vec![0x00]);

    migrations::run(&mut conn).unwrap_err();

    let records: (Option<Vec<u8>>, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT outgoing_request, incoming_request FROM contacts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(records, (Some(outgoing), Some(vec![0x00])));
    let request_columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('contacts') \
             WHERE (name LIKE 'outgoing\\_%' ESCAPE '\\' OR name LIKE 'incoming\\_%' ESCAPE '\\') \
               AND name NOT IN ('outgoing_request', 'incoming_request')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(request_columns, 0, "V024 left no column behind");
}

#[test]
fn should_refuse_to_store_a_contact_request_field_over_the_blob_cap() {
    let mut oversized = request(contact(), owner());
    oversized.encrypted_shielded_address = Some(vec![0; BLOB_SIZE_LIMIT_BYTES + 1]);

    let mut conn = migrated_database();
    let tx = conn.transaction().unwrap();
    let error = contacts::apply(
        &tx,
        &WALLET_ID,
        &ContactChangeSet {
            incoming_requests: BTreeMap::from([(
                received_key(),
                ContactRequestEntry { request: oversized },
            )]),
            ..Default::default()
        },
    )
    .unwrap_err();

    assert!(
        matches!(error, WalletStorageError::BlobTooLarge { .. }),
        "{error:?}"
    );
}

#[test]
fn should_refuse_to_load_a_contact_request_field_over_the_blob_cap() {
    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            incoming_requests: BTreeMap::from([(
                received_key(),
                ContactRequestEntry {
                    request: request(contact(), owner()),
                },
            )]),
            ..Default::default()
        },
    );
    conn.execute(
        "UPDATE contacts SET incoming_encrypted_shielded_address = zeroblob(?1)",
        params![(BLOB_SIZE_LIMIT_BYTES + 1) as i64],
    )
    .unwrap();

    let error = contacts::load_state_for_test(&conn, &WALLET_ID, &LoadCtx::strict()).unwrap_err();

    assert!(
        matches!(error, WalletStorageError::BlobTooLarge { .. }),
        "{error:?}"
    );
}

#[test]
fn should_keep_every_field_of_a_stored_contact_request() {
    let outgoing = with_address(request(owner(), contact()), 0x3c);
    let incoming = with_address(request(contact(), owner()), 0x4d);

    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            sent_requests: BTreeMap::from([(
                sent_key(),
                ContactRequestEntry {
                    request: outgoing.clone(),
                },
            )]),
            ..Default::default()
        },
    );
    assert_eq!(load(&conn).sent_requests[&sent_key()].request, outgoing);

    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            incoming_requests: BTreeMap::from([(
                received_key(),
                ContactRequestEntry {
                    request: incoming.clone(),
                },
            )]),
            ..Default::default()
        },
    );
    assert_eq!(
        load(&conn).incoming_requests[&received_key()].request,
        incoming
    );

    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            established: BTreeMap::from([(
                sent_key(),
                established(outgoing.clone(), incoming.clone()),
            )]),
            ..Default::default()
        },
    );
    let state = load(&conn);
    let stored = &state.established[&sent_key()];
    assert_eq!(stored.outgoing_request, outgoing);
    assert_eq!(stored.incoming_request, incoming);
}

/// A hybrid request is stored with its two more fields on either side, in a pending
/// request and in an established contact: without them it could not be read again.
#[test]
fn should_keep_the_hybrid_fields_of_a_stored_contact_request() {
    let outgoing = hybrid(with_address(request(owner(), contact()), 0x3c), 0x51);
    let incoming = hybrid(with_address(request(contact(), owner()), 0x4d), 0x61);
    assert!(outgoing.is_hybrid() && incoming.is_hybrid());

    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            sent_requests: BTreeMap::from([(
                sent_key(),
                ContactRequestEntry {
                    request: outgoing.clone(),
                },
            )]),
            ..Default::default()
        },
    );
    assert_eq!(load(&conn).sent_requests[&sent_key()].request, outgoing);

    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            incoming_requests: BTreeMap::from([(
                received_key(),
                ContactRequestEntry {
                    request: incoming.clone(),
                },
            )]),
            ..Default::default()
        },
    );
    assert_eq!(
        load(&conn).incoming_requests[&received_key()].request,
        incoming
    );

    // An established contact of one hybrid request and one classical one: each side keeps
    // its own.
    let classical = with_address(request(contact(), owner()), 0x4d);
    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            established: BTreeMap::from([(
                sent_key(),
                established(outgoing.clone(), classical.clone()),
            )]),
            ..Default::default()
        },
    );
    let state = load(&conn);
    let stored = &state.established[&sent_key()];
    assert_eq!(stored.outgoing_request, outgoing);
    assert_eq!(stored.incoming_request, classical);
    assert!(!stored.incoming_request.is_hybrid());

    // A classical request that replaces a hybrid one leaves neither field behind.
    apply(
        &mut conn,
        &ContactChangeSet {
            established: BTreeMap::from([(
                sent_key(),
                established(request(owner(), contact()), classical.clone()),
            )]),
            ..Default::default()
        },
    );
    let state = load(&conn);
    assert_eq!(
        state.established[&sent_key()].outgoing_request,
        request(owner(), contact())
    );
}

/// A request stored before V026 added the two hybrid columns is a classical one, and loads
/// as one once the columns exist.
#[test]
fn should_load_a_contact_request_stored_before_v026_as_a_classical_one() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(25))
        .run(&mut conn)
        .unwrap();
    insert_wallet(&conn);
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('contacts') \
             WHERE name LIKE '%kem_ciphertext' OR name LIKE '%sender_recovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(columns, 0, "the schema before V026 has no hybrid column");
    conn.execute(
        "INSERT INTO contacts \
             (wallet_id, owner_id, contact_id, state, \
              incoming_sender_id, incoming_recipient_id, incoming_sender_key_index, \
              incoming_recipient_key_index, incoming_account_reference, \
              incoming_encrypted_public_key, incoming_core_height_created_at, \
              incoming_created_at) \
         VALUES (?1, ?2, ?3, 'received', ?4, ?5, 3, 4, 5, ?6, 200, 1700000000000)",
        params![
            WALLET_ID.as_slice(),
            owner().as_slice(),
            contact().as_slice(),
            contact().as_slice(),
            owner().as_slice(),
            vec![0x07u8; 96],
        ],
    )
    .unwrap();

    migrations::run(&mut conn).unwrap();

    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('contacts') \
             WHERE name LIKE '%kem_ciphertext' OR name LIKE '%sender_recovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(columns, 4, "V026 adds two columns to each side");
    let stored = &load(&conn).incoming_requests[&received_key()].request;
    assert!(!stored.is_hybrid());
    assert_eq!(stored.kem_ciphertext, None);
    assert_eq!(stored.sender_recovery, None);
    assert_eq!(stored.encrypted_public_key, vec![0x07; 96]);
}

/// A request that replaces a stored one replaces every column of its side:
/// the newer request has no optional fields, so none is left behind from the
/// older one, and the other side is not touched.
#[test]
fn should_clear_the_optional_fields_a_replacing_contact_request_does_not_have() {
    let mut conn = migrated_database();
    apply(
        &mut conn,
        &ContactChangeSet {
            established: BTreeMap::from([(
                sent_key(),
                established(
                    with_address(request(owner(), contact()), 0x3c),
                    with_address(request(contact(), owner()), 0x4d),
                ),
            )]),
            ..Default::default()
        },
    );

    let mut bare = request(contact(), owner());
    bare.encrypted_account_label = None;
    bare.auto_accept_proof = None;
    apply(
        &mut conn,
        &ContactChangeSet {
            incoming_requests: BTreeMap::from([(
                received_key(),
                ContactRequestEntry {
                    request: bare.clone(),
                },
            )]),
            ..Default::default()
        },
    );

    let state = load(&conn);
    let stored = &state.established[&sent_key()];
    assert_eq!(
        stored.outgoing_request,
        with_address(request(owner(), contact()), 0x3c)
    );
    assert_eq!(stored.incoming_request, bare);
}
