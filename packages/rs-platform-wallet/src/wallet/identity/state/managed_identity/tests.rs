use super::*;
use crate::wallet::identity::ContactRequest;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use dpp::identity::v0::IdentityV0;
use dpp::prelude::Identifier;
use std::collections::BTreeMap;
use std::sync::Arc;

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

fn create_test_identity() -> Identity {
    let identity_v0 = IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 1000,
        revision: 1,
    };
    Identity::V0(identity_v0)
}

#[test]
fn test_managed_identity_creation() {
    let identity = create_test_identity();
    let managed = ManagedIdentity::new(identity, 0);

    assert_eq!(managed.id(), Identifier::from([1u8; 32]));
    assert_eq!(managed.balance(), 1000);
    assert_eq!(managed.revision(), 1);
    assert_eq!(managed.last_updated_balance_block_time, None);
    assert_eq!(managed.last_synced_keys_block_time, None);
}

#[test]
fn test_balance_block_time() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    let block_time = BlockTime::new(100000, 900000, 1234567890);
    managed.update_balance_block_time(block_time, &p);

    assert_eq!(managed.last_updated_balance_block_time, Some(block_time));
    assert_eq!(
        managed.last_updated_balance_block_time.unwrap().height,
        100000
    );
    assert_eq!(
        managed.last_updated_balance_block_time.unwrap().core_height,
        900000
    );
    assert_eq!(
        managed.last_updated_balance_block_time.unwrap().timestamp,
        1234567890
    );
}

#[test]
fn test_keys_sync_block_time() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    let block_time = BlockTime::new(50000, 450000, 9876543210);
    managed.update_keys_sync_block_time(block_time, &p);

    assert_eq!(managed.last_synced_keys_block_time, Some(block_time));
    assert_eq!(managed.last_synced_keys_block_time.unwrap().height, 50000);
    assert_eq!(
        managed.last_synced_keys_block_time.unwrap().core_height,
        450000
    );
    assert_eq!(
        managed.last_synced_keys_block_time.unwrap().timestamp,
        9876543210
    );
}

#[test]
fn test_needs_balance_update() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    // Never updated - needs update
    assert_eq!(managed.needs_balance_update(1000, 100), true);

    // Just updated
    let block_time = BlockTime::new(100, 900, 1000);
    managed.update_balance_block_time(block_time, &p);
    assert_eq!(managed.needs_balance_update(1050, 100), false);

    // Old update - needs update
    assert_eq!(managed.needs_balance_update(1200, 100), true);
}

#[test]
fn test_needs_keys_sync() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    // Never synced - needs sync
    assert_eq!(managed.needs_keys_sync(1000, 100), true);

    // Just synced
    let block_time = BlockTime::new(100, 900, 1000);
    managed.update_keys_sync_block_time(block_time, &p);
    assert_eq!(managed.needs_keys_sync(1050, 100), false);

    // Old sync - needs sync
    assert_eq!(managed.needs_keys_sync(1200, 100), true);
}

#[test]
fn test_auto_establish_on_sent_request() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    let contact_id = Identifier::from([2u8; 32]);
    let our_id = Identifier::from([1u8; 32]);

    // First, add an incoming request from the contact
    let incoming_request = ContactRequest::new(
        contact_id,
        our_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567890,
    );
    managed
        .add_incoming_contact_request(incoming_request, &p)
        .expect("setup persists");

    // Verify it's in incoming requests
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Now add a sent request to the same contact - should auto-establish
    let outgoing_request = ContactRequest::new(
        our_id,
        contact_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567891,
    );
    managed
        .add_sent_contact_request(outgoing_request, &p)
        .expect("setup persists");

    // Verify contact was established
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact_id));
}

#[test]
fn test_auto_establish_on_incoming_request() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    let contact_id = Identifier::from([2u8; 32]);
    let our_id = Identifier::from([1u8; 32]);

    // First, add a sent request to the contact
    let outgoing_request = ContactRequest::new(
        our_id,
        contact_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567890,
    );
    managed
        .add_sent_contact_request(outgoing_request, &p)
        .expect("setup persists");

    // Verify it's in sent requests
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Now add an incoming request from the same contact - should auto-establish
    let incoming_request = ContactRequest::new(
        contact_id,
        our_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567891,
    );
    managed
        .add_incoming_contact_request(incoming_request, &p)
        .expect("setup persists");

    // Verify contact was established
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    assert_eq!(managed.dashpay.established_contacts.len(), 1);
    assert!(managed
        .dashpay
        .established_contacts
        .contains_key(&contact_id));
}

#[test]
fn test_no_auto_establish_without_reciprocal() {
    let identity = create_test_identity();
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    let contact_id = Identifier::from([2u8; 32]);
    let our_id = Identifier::from([1u8; 32]);

    // Add a sent request without a reciprocal incoming request
    let outgoing_request = ContactRequest::new(
        our_id,
        contact_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567890,
    );
    managed
        .add_sent_contact_request(outgoing_request, &p)
        .expect("setup persists");

    // Verify it stays in sent requests
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);

    // Add an incoming request from a different contact
    let other_contact_id = Identifier::from([3u8; 32]);
    let incoming_request = ContactRequest::new(
        other_contact_id,
        our_id,
        0,
        0,
        0,
        vec![0u8; 96],
        100000,
        1234567891,
    );
    managed
        .add_incoming_contact_request(incoming_request, &p)
        .expect("setup persists");

    // Verify both requests stay separate
    assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
    assert_eq!(managed.dashpay.established_contacts.len(), 0);
}

#[test]
fn test_disable_keys_stamps_disabled_at() {
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    let make_key = |id: u32| {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![0x02; 33]),
            disabled_at: None,
        })
    };

    let mut identity = create_test_identity();
    let mut keys = BTreeMap::new();
    keys.insert(0, make_key(0));
    keys.insert(1, make_key(1));
    identity.set_public_keys(keys);

    let mut managed = ManagedIdentity::new(identity, 0);
    let p = noop_persister();

    // Disable key 1 plus a non-existent key 9 (must be skipped).
    managed.disable_keys(&[1, 9], 1_700_000_000, &p);

    let pk0 = managed.identity.get_public_key_by_id(0).unwrap();
    let pk1 = managed.identity.get_public_key_by_id(1).unwrap();
    assert_eq!(pk0.disabled_at(), None, "untouched key must stay enabled");
    assert_eq!(
        pk1.disabled_at(),
        Some(1_700_000_000),
        "targeted key must be stamped disabled"
    );
    // The skipped key id must not have materialized a phantom row.
    assert!(
        managed.identity.get_public_key_by_id(9).is_none(),
        "non-existent key id must not be created"
    );
}
