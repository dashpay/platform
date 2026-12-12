//! Unit tests for DashPay contact request cursors, sync reports, ingest,
//! key selection, crypto provider parity, rotation stamp races, drain budgets,
//! receiving restoration, and deferred-enqueue serialization.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::DocumentQuery;
use dash_sdk::query_types::Documents;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Value};
use dpp::prelude::Identifier;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use orchard::keys::{FullViewingKey, Scope, SpendingKey};
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;
use secp256k1::{PublicKey, SecretKey};
use zeroize::Zeroizing;

use super::accept::contact_request_shielded_address;
use super::drain::{bounded, budget_spent, count_account_build_ops};
use super::send::{
    contact_request_signing_key, select_own_encryption_key, select_recipient_key_index,
};
use super::sync::{
    external_account_needs_rebuild, ingest_received_requests, ingest_sent_requests,
    ingest_sent_sweep, newest_received_per_sender, newest_sent_per_recipient, query_lower_bound,
    AccountBuildCandidate, ContactSyncReport, ExternalAccountBuild, SYNC_OVERLAP_MS,
};
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    ContactChangeSet, PendingContactCrypto, PendingContactCryptoOp, PersistenceErrorKind,
    PlatformWalletChangeSet, SentContactRequestKey,
};
use crate::error::PlatformWalletError;
use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler, StaticContractProvider};
use crate::test_support::persisters::RecordingPersister;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::contact_info::derive_contact_info_keys;
use crate::wallet::identity::crypto::provider::{ContactCryptoProvider, SeedCryptoProvider};
use crate::wallet::identity::network::contacts::receiving_scan_checkpoint;
use crate::wallet::identity::network::key_selection::tests::{bound_key, identity, key as sel_key};
use crate::wallet::identity::network::pending_crypto_tests::{fixture, remove_owner};
use crate::wallet::identity::network::signing_key::tests::KeyFilter;
use crate::wallet::identity::network::{
    identity_auth_derivation_path_for_type, DashPayView, IdentityWallet,
};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::IdentityManager;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::PlatformWalletManager;

const TEST_PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn id(b: u8) -> Identifier {
    Identifier::from([b; 32])
}

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

fn failing_persister() -> WalletPersister {
    let backend = Arc::new(RecordingPersister::new());
    for _ in 0..8 {
        backend.fail_next_store(PersistenceErrorKind::Fatal);
    }
    WalletPersister::new([0u8; 32], backend)
}

fn counting_persister() -> (WalletPersister, Arc<RecordingPersister>) {
    let backend = Arc::new(RecordingPersister::new());
    (WalletPersister::new([0u8; 32], backend.clone()), backend)
}

fn build_test_wallet() -> Wallet {
    Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).expect("test wallet")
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

fn bare_identity(b: u8) -> Identity {
    Identity::V0(IdentityV0 {
        id: id(b),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

fn test_request(sender: u8, recipient: u8, account_reference: u32) -> ContactRequest {
    test_request_at(sender, recipient, account_reference, 0)
}

fn test_request_at(
    sender: u8,
    recipient: u8,
    account_reference: u32,
    created_at: u64,
) -> ContactRequest {
    ContactRequest::new(
        id(sender),
        id(recipient),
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

fn info_with_bare_identity(our: u8) -> PlatformWalletInfo {
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    info.identity_manager
        .add_identity(bare_identity(our), 0, [0u8; 32], &noop_persister())
        .expect("add identity");
    info
}

fn info_with_established_contact(our: u8, contact: u8) -> (Wallet, PlatformWalletInfo) {
    let wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(bare_identity(our), 0, [0u8; 32], &p)
        .expect("add identity");
    let managed = info
        .identity_manager
        .managed_identity_mut(&id(our))
        .expect("managed identity");
    managed
        .add_incoming_contact_request(test_request(contact, our, 0), &p)
        .expect("setup persists");
    managed
        .add_sent_contact_request(test_request(our, contact, 0), &p)
        .expect("setup persists");
    assert_eq!(managed.dashpay().established_contacts().len(), 1);
    (wallet, info)
}

fn one_received(sender: u8, recipient: u8, reference: u32) -> BTreeMap<Identifier, ContactRequest> {
    newest_received_per_sender([test_request(sender, recipient, reference)])
}

fn sweep_ingest_sent(info: &mut PlatformWalletInfo, our: u8, docs: Vec<ContactRequest>) {
    let our_id = id(our);
    let managed = info
        .identity_manager
        .managed_identity_mut(&our_id)
        .expect("managed identity");
    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        our_id,
        docs,
        true
    ));
}

fn cr_doc(owner: Identifier, properties: BTreeMap<String, Value>) -> Document {
    Document::V0(DocumentV0 {
        id: id(9),
        owner_id: owner,
        properties,
        created_at: Some(123),
        created_at_core_block_height: Some(456),
        ..Default::default()
    })
}

fn base_cr_props() -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("senderKeyIndex".into(), Value::U32(0)),
        ("recipientKeyIndex".into(), Value::U32(0)),
        ("accountReference".into(), Value::U32(5)),
        ("encryptedPublicKey".into(), Value::Bytes(vec![1u8; 96])),
    ])
}

fn orchard_address(seed: u8) -> [u8; 43] {
    let spending_key = SpendingKey::from_bytes([seed; 32]).expect("valid spending key");
    FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

fn pub_key(
    id: u32,
    key_type: KeyType,
    purpose: Purpose,
    disabled_at: Option<u64>,
) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![0x02; 33]),
        disabled_at,
    })
}

fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
    Identity::V0(IdentityV0 {
        id: id(0xBB),
        public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
        balance: 0,
        revision: 0,
    })
}

// ---------------------------------------------------------------------------
// Cursors & ContactSyncReport
// ---------------------------------------------------------------------------

#[test]
fn cursor_lower_bound_handles_none_overlap_and_saturation() {
    const { assert!(SYNC_OVERLAP_MS > 0, "overlap must be > 0 for correctness") };
    assert_eq!(query_lower_bound(None), None);
    assert_eq!(
        query_lower_bound(Some(20 * 60_000)),
        Some(20 * 60_000 - SYNC_OVERLAP_MS)
    );
    assert_eq!(query_lower_bound(Some(5 * 60_000)), Some(0));
    assert_eq!(query_lower_bound(Some(0)), Some(0));
}

#[test]
fn contact_sync_report_completeness_and_degradation_matrix() {
    let cases = [
        (
            "answered empty",
            ContactSyncReport {
                identities_attempted: 2,
                ..Default::default()
            },
            true,
            false,
        ),
        ("no identities", ContactSyncReport::default(), true, false),
        (
            "all failed",
            ContactSyncReport {
                identities_attempted: 2,
                failed_identities: vec![id(1), id(2)],
                ..Default::default()
            },
            false,
            true,
        ),
        (
            "partial failure",
            ContactSyncReport {
                identities_attempted: 3,
                failed_identities: vec![id(1)],
                ..Default::default()
            },
            false,
            false,
        ),
        (
            "sent-side degraded",
            ContactSyncReport {
                identities_attempted: 1,
                degraded_identities: vec![id(1)],
                ..Default::default()
            },
            false,
            false,
        ),
        (
            "single local persist failure",
            ContactSyncReport {
                identities_attempted: 2,
                unpersisted_identities: vec![id(1)],
                ..Default::default()
            },
            false,
            false,
        ),
        (
            "all local persist failures are not an outage",
            ContactSyncReport {
                identities_attempted: 2,
                unpersisted_identities: vec![id(1), id(2)],
                ..Default::default()
            },
            false,
            false,
        ),
    ];
    for (name, report, complete, fully_degraded) in cases {
        assert_eq!(report.is_complete(), complete, "{name}: is_complete");
        assert_eq!(
            report.is_fully_degraded(),
            fully_degraded,
            "{name}: is_fully_degraded"
        );
    }
}

// ---------------------------------------------------------------------------
// Sweep ingest, collapse, rotation, checkpoints, and parsing
// ---------------------------------------------------------------------------

#[test]
fn a_received_ingest_that_persists_reports_success() {
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let mut all_requests = Vec::new();
    let ok = ingest_received_requests(
        managed,
        &noop_persister(),
        id(1),
        one_received(2, 1, 0),
        &mut Vec::new(),
        &mut all_requests,
    );
    assert!(ok);
    assert_eq!(all_requests.len(), 1);
    assert_eq!(managed.dashpay().incoming_contact_requests().len(), 1);
}

#[test]
fn older_requests_do_not_supersede_and_sweep_collapses_version_first() {
    let at = |sender: u8, recipient: u8, version: u32, account: u32, created_at: u64| {
        test_request_at(
            sender,
            recipient,
            (version << ACCOUNT_REFERENCE_VERSION_SHIFT) | account,
            created_at,
        )
    };
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let rotated = at(2, 1, 1, 5, 100);
    for candidate in [rotated.clone(), at(2, 1, 0, 4, 200), at(2, 1, 1, 6, 50)] {
        assert!(ingest_received_requests(
            managed,
            &noop_persister(),
            id(1),
            newest_received_per_sender([candidate]),
            &mut Vec::new(),
            &mut Vec::new(),
        ));
        assert_eq!(
            managed
                .dashpay()
                .incoming_request(&id(2))
                .map(|r| r.account_reference),
            Some(rotated.account_reference)
        );
    }
    let newer = at(2, 1, 2, 7, 300);
    assert!(ingest_received_requests(
        managed,
        &noop_persister(),
        id(1),
        newest_received_per_sender([newer.clone()]),
        &mut Vec::new(),
        &mut Vec::new(),
    ));
    assert_eq!(
        managed
            .dashpay()
            .incoming_request(&id(2))
            .map(|r| r.account_reference),
        Some(newer.account_reference)
    );

    let sent = at(1, 2, 1, 5, 100);
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        id(1),
        newest_sent_per_recipient([sent.clone()]),
        &mut Vec::new(),
    ));
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        id(1),
        newest_sent_per_recipient([at(1, 2, 0, 4, 200)]),
        &mut Vec::new(),
    ));
    assert_eq!(
        managed
            .dashpay()
            .outgoing_request(&id(2))
            .map(|r| r.account_reference),
        Some(sent.account_reference)
    );

    // Collapse version before timestamp on both directions.
    let rot_in = at(2, 1, 1, 5, 200);
    let rep_in = at(2, 1, 0, 4, 300);
    assert_eq!(
        newest_received_per_sender([rot_in.clone(), rep_in])
            .get(&id(2))
            .map(|r| r.account_reference),
        Some(rot_in.account_reference)
    );
    let rot_out = at(1, 2, 1, 5, 200);
    let rep_out = at(1, 2, 0, 4, 300);
    assert_eq!(
        newest_sent_per_recipient([rep_out, rot_out.clone()])
            .get(&id(2))
            .map(|r| r.account_reference),
        Some(rot_out.account_reference)
    );
}

#[test]
fn persist_failures_hold_state_and_retry_cleanly_across_all_ingest_branches() {
    // Branch 1: received ingest fail -> retry succeeds and stores once.
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let mut all_requests = Vec::new();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        id(1),
        one_received(2, 1, 0),
        &mut Vec::new(),
        &mut all_requests,
    ));
    assert!(all_requests.is_empty());
    assert!(managed.dashpay().incoming_contact_requests().is_empty());

    let (persister, backend) = counting_persister();
    assert!(ingest_received_requests(
        managed,
        &persister,
        id(1),
        one_received(2, 1, 0),
        &mut Vec::new(),
        &mut all_requests,
    ));
    assert_eq!(backend.stored().len(), 1);
    assert_eq!(all_requests.len(), 1);
    assert_eq!(managed.dashpay().incoming_contact_requests().len(), 1);

    // Branch 2: rotation persist fail -> retry re-stores and reports rotation.
    let (_wallet, mut info) = info_with_established_contact(1, 2);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let mut rotated = Vec::new();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        id(1),
        one_received(2, 1, 7),
        &mut rotated,
        &mut Vec::new(),
    ));
    assert!(rotated.is_empty());
    assert_eq!(
        managed.dashpay().established_contacts()[&id(2)]
            .incoming_request
            .account_reference,
        0
    );

    let (persister, backend) = counting_persister();
    assert!(ingest_received_requests(
        managed,
        &persister,
        id(1),
        one_received(2, 1, 7),
        &mut rotated,
        &mut Vec::new(),
    ));
    assert_eq!(backend.stored().len(), 1);
    assert_eq!(rotated, vec![id(2)]);
    assert_eq!(
        managed.dashpay().established_contacts()[&id(2)]
            .incoming_request
            .account_reference,
        7
    );

    // Branch 3: sent ingest fail -> retry succeeds, and only newly recorded requests are reported.
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let req = test_request(1, 2, 0);
    let mut recorded = Vec::new();
    assert!(!ingest_sent_requests(
        managed,
        &failing_persister(),
        id(1),
        newest_sent_per_recipient([req.clone()]),
        &mut recorded,
    ));
    assert!(recorded.is_empty());
    assert!(managed.dashpay().sent_contact_requests().is_empty());

    let (persister, backend) = counting_persister();
    assert!(ingest_sent_requests(
        managed,
        &persister,
        id(1),
        newest_sent_per_recipient([req.clone()]),
        &mut recorded,
    ));
    assert_eq!(backend.stored().len(), 1);
    assert_eq!(recorded, vec![req.clone()]);

    let mut again = Vec::new();
    assert!(ingest_sent_requests(
        managed,
        &noop_persister(),
        id(1),
        newest_sent_per_recipient([req]),
        &mut again,
    ));
    assert!(again.is_empty());

    // Branch 4: failed auto-establish leaves pending sent intact for retry.
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    managed
        .add_sent_contact_request(test_request(1, 2, 0), &noop_persister())
        .unwrap();
    assert!(!ingest_received_requests(
        managed,
        &failing_persister(),
        id(1),
        one_received(2, 1, 0),
        &mut Vec::new(),
        &mut Vec::new(),
    ));
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);
    assert!(managed.dashpay().established_contacts().is_empty());

    let (persister, backend) = counting_persister();
    assert!(ingest_received_requests(
        managed,
        &persister,
        id(1),
        one_received(2, 1, 0),
        &mut Vec::new(),
        &mut Vec::new(),
    ));
    assert_eq!(backend.stored().len(), 1);
    assert!(managed
        .dashpay()
        .established_contacts()
        .contains_key(&id(2)));
    assert!(managed.dashpay().sent_contact_requests().is_empty());
}

#[test]
fn account_build_candidates_broken_channel_and_stale_rebuild_predicates() {
    let (_wallet, mut info) = info_with_established_contact(1, 2);
    let candidates = DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &id(1));
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].contact_id, id(2));
    let ext = candidates[0].external.as_ref().expect("reciprocal request");
    assert_eq!(ext.encrypted_public_key, vec![7u8; 96]);
    assert_eq!(ext.contact_encryption_key_index, 1);
    assert_eq!(ext.our_decryption_key_index, 2);

    // Broken outbound channel still recovers receiving, skips external.
    info.identity_manager
        .managed_identity_mut(&id(1))
        .unwrap()
        .established_contact_mut(&id(2))
        .unwrap()
        .payment_channel_broken = true;
    let candidates = DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &id(1));
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].external.is_none());

    // external_account_needs_rebuild matrix.
    let mut incoming = test_request(2, 1, 200);
    incoming.account_reference = 200;
    let mut contact = EstablishedContact::new(id(2), test_request(1, 2, 0), incoming);
    contact.external_account_reference = Some(100);
    assert!(external_account_needs_rebuild(&contact, true));
    contact.external_account_reference = None;
    assert!(external_account_needs_rebuild(&contact, true));
    assert!(!external_account_needs_rebuild(&contact, false));
    contact.external_account_reference = Some(200);
    assert!(!external_account_needs_rebuild(&contact, true));
    contact.external_account_reference = Some(100);
    contact.payment_channel_broken = true;
    assert!(!external_account_needs_rebuild(&contact, true));
}

#[test]
fn broken_channel_and_ignored_sender_round_trip_and_suppress_rotations() {
    let (mut wallet, mut info) = info_with_established_contact(1, 2);
    let mut contact = info
        .identity_manager
        .managed_identity(&id(1))
        .unwrap()
        .dashpay()
        .established_contacts()[&id(2)]
        .clone();
    contact.payment_channel_broken = true;
    let mut cs = ContactChangeSet::default();
    cs.established.insert(
        SentContactRequestKey {
            owner_id: id(1),
            recipient_id: id(2),
        },
        contact,
    );
    info.apply_changeset(
        &mut wallet,
        PlatformWalletChangeSet {
            contacts: Some(cs),
            ..Default::default()
        },
    )
    .expect("apply");
    assert!(
        info.identity_manager
            .managed_identity(&id(1))
            .unwrap()
            .dashpay()
            .established_contacts()[&id(2)]
            .payment_channel_broken
    );

    // Ignored sender round-trips through apply and suppresses both original and rotated requests.
    let mut wallet = build_test_wallet();
    let mut info = empty_info(&wallet);
    let p = noop_persister();
    info.identity_manager
        .add_identity(bare_identity(1), 0, [0u8; 32], &p)
        .unwrap();
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    managed
        .add_incoming_contact_request(test_request(9, 1, 0), &p)
        .unwrap();
    let cs = managed.ignore_sender(&id(9));
    managed.apply_unignored_sender(&id(9));
    info.apply_changeset(
        &mut wallet,
        PlatformWalletChangeSet {
            contacts: Some(cs),
            ..Default::default()
        },
    )
    .expect("apply");
    let managed = info.identity_manager.managed_identity(&id(1)).unwrap();
    assert!(managed.is_sender_ignored(&id(9)));
    let collapsed =
        newest_received_per_sender([test_request_at(9, 1, 0, 100), test_request_at(9, 1, 7, 200)]);
    assert_eq!(collapsed[&id(9)].account_reference, 7);
    assert!(managed.is_sender_ignored(&id(9)));
}

#[test]
fn receiving_checkpoints_sent_sweep_completion_and_rescan_rearm() {
    // Earliest sent doc bounds receiving checkpoint even when collapse keeps newest.
    let mut info = info_with_bare_identity(1);
    sweep_ingest_sent(
        &mut info,
        1,
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 2, 101, 200, 500),
        ],
    );
    assert_eq!(
        info.identity_manager
            .managed_identity(&id(1))
            .unwrap()
            .dashpay()
            .sent_contact_requests()[&id(2)]
            .core_height_created_at,
        500
    );
    assert_eq!(receiving_scan_checkpoint(&info, &id(1), &id(2)), 100);

    // Rotated relationship uses earliest known height, else falls back to birth - 1.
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
    assert_eq!(receiving_scan_checkpoint(&info, &id(1), &id(2)), 300);

    let mut info = info_with_bare_identity(1);
    info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
    info.identity_manager
        .managed_identity_mut(&id(1))
        .unwrap()
        .apply_sent_contact_request(sent_at_core_height(
            1,
            2,
            (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7,
            200,
            900,
        ));
    assert_eq!(receiving_scan_checkpoint(&info, &id(1), &id(2)), 49);

    // Persist failure records heights without completing sweep; fetch failure does not complete sweep.
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    let docs = || {
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 3, 100, 200, 200),
        ]
    };
    assert!(!ingest_sent_sweep(
        managed,
        &failing_persister(),
        id(1),
        docs(),
        true
    ));
    assert_eq!(
        managed.dashpay().earliest_sent_core_height(&id(2)),
        Some(100)
    );
    assert_eq!(
        managed.dashpay().earliest_sent_core_height(&id(3)),
        Some(200)
    );
    assert!(managed.dashpay().sent_contact_requests().is_empty());
    assert!(!managed.dashpay().sent_sweep_completed());
    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        id(1),
        docs(),
        true
    ));
    assert_eq!(managed.dashpay().sent_contact_requests().len(), 2);
    assert!(managed.dashpay().sent_sweep_completed());

    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    assert!(ingest_sent_sweep(
        managed,
        &noop_persister(),
        id(1),
        Vec::new(),
        false
    ));
    assert!(!managed.dashpay().sent_sweep_completed());

    // Re-arms rescan only when sweep learns an older publication.
    let mut info = info_with_bare_identity(1);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    managed.apply_sent_contact_request(sent_at_core_height(1, 2, 101, 200, 500));
    managed.dashpay_rescan_triggered_mut().insert(id(2));
    sweep_ingest_sent(&mut info, 1, vec![sent_at_core_height(1, 2, 101, 200, 500)]);
    assert!(info
        .identity_manager
        .managed_identity(&id(1))
        .unwrap()
        .dashpay()
        .rescan_triggered
        .contains(&id(2)));
    sweep_ingest_sent(
        &mut info,
        1,
        vec![
            sent_at_core_height(1, 2, 100, 100, 100),
            sent_at_core_height(1, 2, 101, 200, 500),
        ],
    );
    assert!(!info
        .identity_manager
        .managed_identity(&id(1))
        .unwrap()
        .dashpay()
        .rescan_triggered
        .contains(&id(2)));
}

#[test]
fn collapse_dedup_prior_reference_and_rotation_idempotency() {
    let in_collapsed = newest_received_per_sender([
        test_request_at(2, 1, 0, 100),
        test_request_at(3, 1, 0, 150),
        test_request_at(2, 1, 7, 200),
    ]);
    assert_eq!(in_collapsed.len(), 2);
    assert_eq!(in_collapsed[&id(2)].account_reference, 7);
    assert_eq!(in_collapsed[&id(3)].account_reference, 0);
    assert_eq!(
        newest_received_per_sender(in_collapsed.values().cloned())[&id(2)].account_reference,
        7
    );

    let out_collapsed = newest_sent_per_recipient([
        test_request_at(1, 2, 100, 100),
        test_request_at(1, 3, 100, 150),
        test_request_at(1, 2, 101, 200),
    ]);
    assert_eq!(out_collapsed.len(), 2);
    assert_eq!(out_collapsed[&id(2)].account_reference, 101);
    assert_eq!(out_collapsed[&id(3)].account_reference, 100);
    assert_eq!(
        newest_sent_per_recipient(out_collapsed.values().cloned())[&id(2)].account_reference,
        101
    );

    // Prior sent account reference falls back to established outgoing request.
    let (_wallet, mut info) = info_with_established_contact(1, 2);
    let managed = info.identity_manager.managed_identity_mut(&id(1)).unwrap();
    assert!(!managed
        .dashpay()
        .sent_contact_requests()
        .contains_key(&id(2)));
    assert_eq!(managed.prior_sent_account_reference(&id(2)), Some(0));
    managed
        .add_sent_contact_request(test_request(1, 9, 4), &noop_persister())
        .unwrap();
    assert_eq!(managed.prior_sent_account_reference(&id(9)), Some(4));
    assert_eq!(managed.prior_sent_account_reference(&id(42)), None);

    // apply_rotated_incoming_request is idempotent.
    let rotated = test_request(2, 1, 7);
    assert!(managed
        .apply_rotated_incoming_request(rotated.clone(), &noop_persister())
        .unwrap());
    assert!(!managed
        .apply_rotated_incoming_request(rotated, &noop_persister())
        .unwrap());
    assert_eq!(
        managed.dashpay().established_contacts()[&id(2)]
            .incoming_request
            .account_reference,
        7
    );
}

#[test]
fn parse_contact_request_doc_carries_optional_fields_and_alternate_byte_encodings() {
    let label_ct = vec![0x2au8; 48];
    let shielded_ct = vec![0x3cu8; 64];
    let mut props = base_cr_props();
    props.insert(
        "encryptedAccountLabel".into(),
        Value::Bytes(label_ct.clone()),
    );
    props.insert(
        "encryptedShieldedAddress".into(),
        Value::Bytes(shielded_ct.clone()),
    );
    let parsed = DashPayView::<SpvBroadcaster>::parse_contact_request_doc(
        &cr_doc(id(2), props),
        id(2),
        id(1),
    )
    .expect("parses");
    assert_eq!(parsed.encrypted_account_label, Some(label_ct.clone()));
    assert_eq!(parsed.encrypted_shielded_address, Some(shielded_ct));

    let without_shielded = DashPayView::<SpvBroadcaster>::parse_contact_request_doc(
        &cr_doc(id(2), base_cr_props()),
        id(2),
        id(1),
    )
    .expect("parses");
    assert_eq!(without_shielded.encrypted_shielded_address, None);

    // Array<U8> and base64 Text encodings on own sent doc.
    let as_u8_array = |bytes: &[u8]| Value::Array(bytes.iter().map(|b| Value::U8(*b)).collect());
    let pk_ct = vec![1u8; 96];
    let mut sent_props = base_cr_props();
    sent_props.insert("toUserId".into(), Value::Identifier([1u8; 32]));
    sent_props.insert("encryptedPublicKey".into(), as_u8_array(&pk_ct));
    sent_props.insert("encryptedAccountLabel".into(), as_u8_array(&label_ct));
    sent_props.insert("autoAcceptProof".into(), Value::Text("AwMD".into()));
    let parsed = DashPayView::<SpvBroadcaster>::parse_own_sent_contact_request_doc(&cr_doc(
        id(2),
        sent_props,
    ))
    .expect("parses non-Value::Bytes encodings");
    assert_eq!(parsed.sender_id, id(2));
    assert_eq!(parsed.recipient_id, id(1));
    assert_eq!(parsed.encrypted_public_key, pk_ct);
    assert_eq!(parsed.encrypted_account_label, Some(label_ct));
    assert_eq!(parsed.auto_accept_proof, Some(vec![3, 3, 3]));
    assert_eq!(parsed.created_at, 123);
    assert_eq!(parsed.core_height_created_at, 456);
}

#[test]
fn contact_request_shielded_address_validation_rules() {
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
    // Rejects unknown lengths, wrong key, non-Orchard 43 bytes, and sender's own profile address.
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
    assert_eq!(
        contact_request_shielded_address(&[0x56; 32], &field, None),
        None
    );
    let bad = [0xffu8; 43];
    assert_eq!(validated_shielded_address(&bad), None);
    let bad_field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &bad);
    assert_eq!(
        contact_request_shielded_address(&shared, &bad_field, None),
        None
    );
    assert_eq!(
        contact_request_shielded_address(&shared, &field, Some(&address)),
        None
    );
}

// ---------------------------------------------------------------------------
// Recipient, own-encryption, and contact-request signing key selection
// ---------------------------------------------------------------------------

#[test]
fn recipient_and_own_key_selection_rules() {
    let k = |idx, ty, purpose| pub_key(idx, ty, purpose, None);
    let dis = |idx, ty, purpose| pub_key(idx, ty, purpose, Some(1_700_000_000_000));

    // Falls back to ENCRYPTION when no DECRYPTION key exists.
    assert_eq!(
        select_recipient_key_index(&identity_with_keys(vec![
            k(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            k(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]))
        .unwrap(),
        2
    );
    // Prefers DECRYPTION over ENCRYPTION.
    assert_eq!(
        select_recipient_key_index(&identity_with_keys(vec![
            k(4, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
            k(5, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
        ]))
        .unwrap(),
        5
    );
    // Skips non-ECDSA DECRYPTION and disabled DECRYPTION.
    assert_eq!(
        select_recipient_key_index(&identity_with_keys(vec![
            k(0, KeyType::BLS12_381, Purpose::DECRYPTION),
            k(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]))
        .unwrap(),
        1
    );
    assert_eq!(
        select_recipient_key_index(&identity_with_keys(vec![
            dis(0, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
            k(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]))
        .unwrap(),
        1
    );
    // Errors on auth-only or disabled-only.
    assert!(matches!(
        select_recipient_key_index(&identity_with_keys(vec![k(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION
        )])),
        Err(PlatformWalletError::InvalidIdentityData(_))
    ));
    assert!(matches!(
        select_recipient_key_index(&identity_with_keys(vec![dis(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION
        )])),
        Err(PlatformWalletError::InvalidIdentityData(_))
    ));

    // Own encryption key skips disabled key and errors when sole key is disabled.
    assert_eq!(
        select_own_encryption_key(&identity_with_keys(vec![
            k(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            dis(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
            k(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]))
        .unwrap()
        .id(),
        2
    );
    assert!(matches!(
        select_own_encryption_key(&identity_with_keys(vec![
            k(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            dis(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ])),
        Err(PlatformWalletError::InvalidIdentityData(_))
    ));
}

#[test]
fn should_sign_a_contact_request_with_a_key_bound_to_contact_requests_or_unbound() {
    let dashpay = SystemDataContract::Dashpay.id();
    let bound_to = |key_id, document_type_name: &str| {
        bound_key(
            key_id,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay,
                document_type_name: document_type_name.to_string(),
            }),
        )
    };
    let contract =
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
            .expect("bundled DashPay contract");
    let contact_request = contract
        .document_type_for_name("contactRequest")
        .expect("contactRequest type");
    let pick = |ident: &Identity| {
        contact_request_signing_key(
            ident,
            &KeyFilter(|_| true),
            contact_request,
            &StoppedKeyTypes::none(),
        )
        .unwrap()
        .map(|k| k.id())
    };
    assert_eq!(
        pick(&identity(vec![
            bound_to(1, "contactInfo"),
            sel_key(2, SecurityLevel::HIGH)
        ])),
        Some(2)
    );
    assert_eq!(
        pick(&identity(vec![bound_to(1, "contactRequest")])),
        Some(1)
    );
}

// ---------------------------------------------------------------------------
// Crypto provider parity & account-build op counting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provider_contact_info_and_ecdh_match_resident_derivation() {
    let seed = Mnemonic::from_phrase(TEST_PHRASE).unwrap().to_seed("");
    let network = Network::Testnet;
    let root_path =
        identity_auth_derivation_path_for_type(network, KeyDerivationType::ECDSA, 0, 2).unwrap();
    let provider = SeedCryptoProvider::from_seed(*seed, network);
    let wallet =
        Wallet::from_seed_bytes(*seed, network, WalletAccountCreationOptions::None).unwrap();

    // contactInfo seal/open parity
    let contact_id = [0x33u8; 32];
    let plaintext = b"hello private data".to_vec();
    let iv = [0x11u8; 16];
    let sealed = provider
        .contact_info_seal(&root_path, 0, &contact_id, &plaintext, &iv)
        .await
        .unwrap();
    let keys = derive_contact_info_keys(&wallet, network, 0, 2, 0).unwrap();
    assert_eq!(
        sealed.enc_to_user_id,
        platform_encryption::encrypt_enc_to_user_id(&keys.enc_to_user_id_key, &contact_id)
    );
    assert_eq!(
        sealed.private_data,
        platform_encryption::encrypt_private_data(&keys.private_data_key, &iv, &plaintext)
    );
    let opened = provider
        .contact_info_open(&root_path, 0, &sealed.enc_to_user_id, &sealed.private_data)
        .await
        .unwrap();
    assert_eq!(opened.contact_id, contact_id);
    assert_eq!(opened.private_data, plaintext);

    // Zeroizing ECDH parity
    let peer = PublicKey::from_secret_key(&SecretKey::from_secret_bytes([0x42u8; 32]).unwrap());
    let shared: Zeroizing<[u8; 32]> = provider
        .ecdh_shared_secret(&root_path, &peer)
        .await
        .unwrap();
    let xprv = wallet.derive_extended_private_key(&root_path).unwrap();
    let expected = platform_encryption::derive_shared_key_ecdh(
        &SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).unwrap(),
        &peer,
    );
    assert_eq!(*shared, expected);
}

#[test]
fn account_build_count_excludes_contact_info_decrypt() {
    let mk = |contact: u8, op| PendingContactCrypto {
        owner_identity_id: id(1),
        contact_id: id(contact),
        op,
        enqueued_at_ms: 0,
    };
    let queue = vec![
        mk(2, PendingContactCryptoOp::RegisterReceiving),
        mk(
            2,
            PendingContactCryptoOp::RegisterExternal {
                encrypted_public_key: vec![0u8; 96],
                our_decryption_key_index: 0,
                contact_encryption_key_index: 0,
            },
        ),
        mk(3, PendingContactCryptoOp::ContactInfoDecrypt),
        mk(5, PendingContactCryptoOp::AutoAccept),
    ];
    assert_eq!(count_account_build_ops(&queue), 3);
    assert_eq!(
        count_account_build_ops(&[mk(4, PendingContactCryptoOp::ContactInfoDecrypt)]),
        0
    );
    assert_eq!(
        count_account_build_ops(&[mk(6, PendingContactCryptoOp::AutoAccept)]),
        1
    );
    assert_eq!(count_account_build_ops(&[]), 0);
}

// ---------------------------------------------------------------------------
// Stamp race & drain budget
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stamp_skips_when_registration_raced_a_rotation() {
    let persister = Arc::new(NoPlatformPersistence);
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet_sdk()),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler),
    ));
    let seed = Mnemonic::from_phrase(TEST_PHRASE).unwrap().to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    let owner = id(0xAA);
    let contact = id(0xBB);
    let fresh_cipher = vec![7u8; 96];
    let stale_cipher = vec![9u8; 96];
    {
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(0xAA), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 7, fresh_cipher.clone(), 100, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }

    let marker = |iw: &IdentityWallet<SpvBroadcaster>| {
        let iw = iw.clone();
        async move {
            iw.wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(&owner))
                .and_then(|m| m.dashpay().established_contacts().get(&contact).cloned())
                .unwrap()
                .external_account_reference
        }
    };

    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &stale_cipher)
        .await;
    assert_eq!(marker(iw).await, None);
    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &fresh_cipher)
        .await;
    assert_eq!(marker(iw).await, Some(7));
}

#[tokio::test]
async fn drain_budget_handles_none_past_and_live_deadlines() {
    assert!(!budget_spent(None));
    assert_eq!(bounded(None, async { 7 }).await, Some(7));

    let past = Instant::now() - Duration::from_secs(1);
    assert!(budget_spent(Some(past)));
    let mut polled = false;
    assert_eq!(
        bounded(Some(past), async {
            polled = true;
            7
        })
        .await,
        None
    );
    assert!(!polled);

    let future = Instant::now() + Duration::from_secs(30);
    assert!(!budget_spent(Some(future)));
    assert_eq!(bounded(Some(future), async { 7 }).await, Some(7));
}

#[tokio::test(start_paused = true)]
async fn a_deadline_that_passes_mid_await_abandons_the_step() {
    let deadline = Instant::now() + Duration::from_millis(50);
    let result = bounded(Some(deadline), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        7
    })
    .await;
    assert_eq!(result, None);
}

// ---------------------------------------------------------------------------
// Receiving-account recovery across restore states
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum RestoreState {
    SentOnly,
    Established {
        has_external: bool,
        payment_channel_broken: bool,
    },
}

#[tokio::test]
async fn should_recover_receiving_account_across_all_restore_states() {
    for state in [
        RestoreState::SentOnly,
        RestoreState::Established {
            has_external: true,
            payment_channel_broken: false,
        },
        RestoreState::Established {
            has_external: false,
            payment_channel_broken: true,
        },
        RestoreState::Established {
            has_external: true,
            payment_channel_broken: true,
        },
    ] {
        assert_receiving_recovery(state).await;
    }
}

async fn assert_receiving_recovery(state: RestoreState) {
    let owner = id(0xAA);
    let contact = id(0xBB);
    let document_id = id(0xCC);
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
            .expect("bundled DashPay contract"),
    );
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(StaticContractProvider::new().with_contract(Arc::clone(&contract)))
        .build()
        .expect("mock sdk");
    let document = Document::V0(DocumentV0 {
        id: document_id,
        owner_id: owner,
        properties: BTreeMap::from([
            ("toUserId".into(), Value::Identifier(contact.to_buffer())),
            ("senderKeyIndex".into(), Value::U32(0)),
            ("recipientKeyIndex".into(), Value::U32(0)),
            ("accountReference".into(), Value::U32(0)),
            ("encryptedPublicKey".into(), Value::Bytes(vec![1; 96])),
        ]),
        created_at: Some(100),
        created_at_core_block_height: Some(200),
        ..Default::default()
    });
    for field in ["toUserId", "$ownerId"] {
        let mut query = DocumentQuery::new(Arc::clone(&contract), "contactRequest").unwrap();
        query.where_clauses = vec![WhereClause {
            field: field.into(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(owner.to_buffer()),
        }];
        query.order_by_clauses = vec![OrderClause {
            field: "$createdAt".into(),
            ascending: true,
        }];
        query.limit = 100;
        let mut documents = Documents::new();
        if field == "$ownerId" {
            documents.insert(document_id, Some(document.clone()));
        }
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
            .await
            .unwrap();
    }

    let persister = Arc::new(RecordingPersister::new());
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler),
    );
    let seed = Mnemonic::from_phrase(TEST_PHRASE).unwrap().to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    let iw = wallet.identity();
    let has_external = matches!(
        state,
        RestoreState::Established {
            has_external: true,
            ..
        }
    );
    let channel_broken = matches!(
        state,
        RestoreState::Established {
            payment_channel_broken: true,
            ..
        }
    );
    {
        let mut wm = iw.wallet_manager.write().await;
        let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(0xAA), 0, wallet_id, &iw.persister)
            .unwrap();
        if let RestoreState::Established { .. } = state {
            let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![1; 96], 200, 100);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![2; 96], 300, 100);
            let mut established = EstablishedContact::new(contact, outgoing, incoming);
            established.payment_channel_broken = channel_broken;
            established.external_account_reference = has_external.then_some(0);
            managed.apply_established_contact(established);
        }
        if has_external {
            let account_type = AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let account_xpub = ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(Network::Testnet, &*seed).unwrap(),
            );
            core_wallet
                .add_account(account_type, Some(account_xpub))
                .unwrap();
            let account = key_wallet::Account {
                parent_wallet_id: Some(wallet_id),
                account_type,
                network: Network::Testnet,
                account_xpub,
                is_watch_only: true,
            };
            info.core_wallet
                .accounts
                .insert_funds_bearing_account(
                    ManagedCoreFundsAccount::from_account(&account).unwrap(),
                )
                .unwrap();
        }
        info.core_wallet.update_synced_height(1000);
    }

    let report = iw
        .dashpay()
        .sync_contact_requests_reporting()
        .await
        .unwrap();
    assert!(report.is_complete(), "{report:?}");
    {
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
        assert_eq!(
            managed.dashpay().established_contacts().len(),
            usize::from(!matches!(state, RestoreState::SentOnly))
        );
        assert_eq!(
            managed.dashpay().sent_contact_requests().len(),
            usize::from(matches!(state, RestoreState::SentOnly))
        );
        let queue = &managed.dashpay().pending_contact_crypto;
        assert_eq!(queue.len(), 1);
        assert!(matches!(
            queue[0].op,
            PendingContactCryptoOp::RegisterReceiving
        ));
        assert!(info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .is_empty());
    }
    let queued_count = persister
        .stored()
        .iter()
        .flat_map(|(_, cs)| &cs.pending_contact_crypto_added)
        .filter(|e| matches!(e.op, PendingContactCryptoOp::RegisterReceiving))
        .count();
    assert_eq!(queued_count, 1);

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    assert_eq!(
        iw.dashpay()
            .drain_pending_contact_crypto_verified(&provider, None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(200)
    );

    let wm = iw.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.core_wallet.synced_height(), 200);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        }));
    assert_eq!(
        info.core_wallet.accounts.dashpay_external_accounts.len(),
        usize::from(has_external)
    );
    let managed = info.identity_manager.managed_identity(&owner).unwrap();
    assert!(managed.dashpay().pending_contact_crypto.is_empty());
    if let Some(c) = managed.dashpay().established_contacts().get(&contact) {
        assert_eq!(c.payment_channel_broken, channel_broken);
    }
    assert_eq!(
        persister
            .stored()
            .iter()
            .flat_map(|(_, cs)| &cs.pending_contact_crypto_cleared)
            .count(),
        1
    );
    assert!(
        DashPayView::<SpvBroadcaster>::collect_account_build_candidates(info, &owner).is_empty()
    );
}

// ---------------------------------------------------------------------------
// Deferred enqueue serialized with identity removal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_serialize_deferred_and_auto_accept_enqueues_with_identity_removal() {
    // Deferred enqueue
    let (iw, owner, backend) = fixture().await;
    let candidate = AccountBuildCandidate {
        contact_id: id(0xBB),
        external: Some(ExternalAccountBuild {
            encrypted_public_key: vec![0; 96],
            our_decryption_key_index: 0,
            contact_encryption_key_index: 1,
        }),
    };
    iw.dashpay()
        .enqueue_deferred_contact_crypto(&owner, &candidate)
        .await;
    assert_eq!(backend.writes.load(Ordering::SeqCst), 2);
    remove_owner(&iw, &owner).await;
    iw.dashpay()
        .enqueue_deferred_contact_crypto(&owner, &candidate)
        .await;
    assert_eq!(backend.writes.load(Ordering::SeqCst), 2);

    // Auto-accept enqueue
    let (iw, owner, backend) = fixture().await;
    let mut request = ContactRequest::new(id(0xBB), owner, 0, 0, 0, vec![0; 96], 100, 0);
    request.auto_accept_proof = Some(vec![0; 70]);
    {
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&iw.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .add_incoming_contact_request(request, &iw.persister)
            .unwrap();
    }
    iw.dashpay().enqueue_pending_auto_accepts(&owner).await;
    assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
    remove_owner(&iw, &owner).await;
    iw.dashpay().enqueue_pending_auto_accepts(&owner).await;
    assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
}
