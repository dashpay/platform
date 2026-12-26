//! What the export hands on of a read, over a network that answers for some of the wallet's
//! identities. The wallet's own tests cover what a read keeps.

use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::Arc;

use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::{Document, DocumentQuery};
use dash_sdk::query_types::Documents;
use dash_sdk::Sdk;
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::PlatformWalletManager;

use super::*;
use crate::contact_request::{contact_request_destroy, contact_request_get_sender_id};
use crate::dashpay::{
    platform_wallet_contact_request_handle_array_free, platform_wallet_sync_contact_requests,
};
use crate::persistence::FFIPersister;
use crate::runtime::runtime;
use crate::test_fixtures::{mock_manager_over, noop_persister, DashpayProvider};

/// Both of its reads are answered, with one request from `SENDER`.
const READ: [u8; 32] = [0x11; 32];
/// Its received requests are answered, with none, and its sent ones are not.
const HALF_READ: [u8; 32] = [0x22; 32];
/// Neither is answered.
const UNREAD: [u8; 32] = [0x33; 32];
const SENDER: [u8; 32] = [0x44; 32];

/// The query for the contact requests whose `field` is `identity`.
fn requests_with(contract: &Arc<DataContract>, field: &str, identity: [u8; 32]) -> DocumentQuery {
    let mut query = DocumentQuery::new(Arc::clone(contract), "contactRequest").expect("a query");
    query.where_clauses = vec![WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(identity),
    }];
    query.order_by_clauses = vec![OrderClause {
        field: "$createdAt".into(),
        ascending: true,
    }];
    query.limit = 100;
    query
}

fn request_from_sender() -> Documents {
    let id = Identifier::from([0x55; 32]);
    let request = Document::V0(DocumentV0 {
        id,
        owner_id: Identifier::from(SENDER),
        properties: BTreeMap::from([
            ("toUserId".into(), Value::Identifier(READ)),
            ("senderKeyIndex".into(), Value::U32(0)),
            ("recipientKeyIndex".into(), Value::U32(0)),
            ("accountReference".into(), Value::U32(0)),
            ("encryptedPublicKey".into(), Value::Bytes(vec![1; 96])),
        ]),
        created_at: Some(100),
        created_at_core_block_height: Some(200),
        ..Default::default()
    });
    Documents::from_iter([(id, Some(request))])
}

fn answering_sdk() -> Sdk {
    let contract = Arc::new(
        load_system_data_contract(
            dpp::data_contracts::SystemDataContract::Dashpay,
            PlatformVersion::latest(),
        )
        .expect("bundled DashPay"),
    );
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(DashpayProvider(Arc::clone(&contract)))
        .build()
        .expect("mock sdk");
    runtime().block_on(async {
        for (field, identity, answer) in [
            ("toUserId", READ, request_from_sender()),
            ("$ownerId", READ, Documents::new()),
            ("toUserId", HALF_READ, Documents::new()),
        ] {
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(
                    requests_with(&contract, field, identity),
                    Some(answer),
                )
                .await
                .expect("the expectation is taken");
        }
    });
    sdk
}

/// A wallet that holds `identities`. The manager keeps it alive.
fn wallet_with(identities: &[[u8; 32]]) -> (PlatformWalletManager<FFIPersister>, Handle) {
    let manager = mock_manager_over(answering_sdk(), noop_persister());
    let wallet = runtime().block_on(async {
        let wallet = manager
            .create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("a wallet");
        let mut wm = wallet.wallet_manager().write().await;
        let held = &mut wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("the wallet's info")
            .identity_manager;
        for (index, id) in (0..).zip(identities) {
            let identity = Identity::V0(IdentityV0 {
                id: Identifier::from(*id),
                public_keys: BTreeMap::new(),
                balance: 0,
                revision: 0,
            });
            held.add_identity(identity, index, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
        }
        drop(wm);
        wallet
    });
    (manager, PLATFORM_WALLET_STORAGE.insert(wallet))
}

fn ids(array: &IdentifierArray) -> Vec<[u8; 32]> {
    if array.items.is_null() {
        assert_eq!(array.count, 0);
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(array.items, array.count) }.to_vec()
}

/// Outputs as a caller that reuses them holds them: not empty.
fn used_outputs() -> (ContactRequestHandleArray, ContactSyncReportFFI) {
    let requests = ContactRequestHandleArray {
        handles: null_mut(),
        count: 7,
    };
    let report = ContactSyncReportFFI {
        identities_attempted: 9,
        is_complete: true,
        reached_none: true,
        ..ContactSyncReportFFI::empty()
    };
    (requests, report)
}

#[test]
fn should_name_the_identities_a_read_did_not_cover() {
    let (_manager, wallet) = wallet_with(&[READ, HALF_READ, UNREAD]);
    let (mut requests, mut report) = used_outputs();
    let result = unsafe {
        platform_wallet_sync_contact_requests_reporting(wallet, &mut requests, &mut report)
    };
    PLATFORM_WALLET_STORAGE.remove(wallet);

    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(ids(&report.failed_identities), [UNREAD]);
    assert_eq!(ids(&report.degraded_identities), [HALF_READ]);
    assert!(ids(&report.unpersisted_identities).is_empty());
    assert_eq!(report.identities_attempted, 3);
    assert!(!report.is_complete);
    assert!(!report.reached_none);

    // What was found is given whatever else failed
    let handles = unsafe { std::slice::from_raw_parts(requests.handles, requests.count) }.to_vec();
    let [request] = handles[..] else {
        panic!("one new request: {handles:?}");
    };
    let mut sender = [0u8; 32];
    let named = unsafe { contact_request_get_sender_id(request, sender.as_mut_ptr()) };
    assert_eq!(named.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(sender, SENDER);

    contact_request_destroy(request);
    unsafe {
        platform_wallet_contact_request_handle_array_free(&mut requests);
        platform_wallet_contact_sync_report_free(&mut report);
        assert!(ids(&report.failed_identities).is_empty());
        platform_wallet_contact_sync_report_free(&mut report);
        platform_wallet_contact_sync_report_free(null_mut());
    }
}

#[test]
fn should_call_a_read_of_every_identity_complete() {
    for (identities, attempted) in [(&[READ][..], 1), (&[], 0)] {
        let (_manager, wallet) = wallet_with(identities);
        let (mut requests, mut report) = used_outputs();
        let result = unsafe {
            platform_wallet_sync_contact_requests_reporting(wallet, &mut requests, &mut report)
        };
        PLATFORM_WALLET_STORAGE.remove(wallet);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(report.is_complete);
        assert!(!report.reached_none);
        assert_eq!(report.identities_attempted, attempted);
        assert_eq!(requests.count, identities.len());
        for index in 0..requests.count {
            contact_request_destroy(unsafe { *requests.handles.add(index) });
        }
        unsafe { platform_wallet_contact_request_handle_array_free(&mut requests) };
    }
}

/// The other export can only fail then. This one still says for whom.
#[test]
fn should_report_a_read_that_reached_no_identity() {
    let (_manager, wallet) = wallet_with(&[UNREAD]);
    let (mut requests, mut report) = used_outputs();
    let result = unsafe {
        platform_wallet_sync_contact_requests_reporting(wallet, &mut requests, &mut report)
    };
    let mut plain = ContactRequestHandleArray::empty();
    let refused = unsafe { platform_wallet_sync_contact_requests(wallet, &mut plain) };
    PLATFORM_WALLET_STORAGE.remove(wallet);

    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(report.reached_none);
    assert!(!report.is_complete);
    assert_eq!(ids(&report.failed_identities), [UNREAD]);
    assert_eq!(requests.count, 0);
    assert_ne!(refused.code, PlatformWalletFFIResultCode::Success);
    unsafe { platform_wallet_contact_sync_report_free(&mut report) };
}

/// A store that refused what was read is no outage: Platform answered.
#[test]
fn should_keep_the_three_kinds_of_a_miss_apart() {
    let id = |byte| Identifier::from([byte; 32]);
    let mut report = ContactSyncReportFFI::new(&ContactSyncReport {
        identities_attempted: 3,
        degraded_identities: vec![id(1)],
        unpersisted_identities: vec![id(1), id(2), id(3)],
        ..Default::default()
    });
    assert!(ids(&report.failed_identities).is_empty());
    assert_eq!(ids(&report.degraded_identities), [[1; 32]]);
    assert_eq!(
        ids(&report.unpersisted_identities),
        [[1; 32], [2; 32], [3; 32]]
    );
    assert!(!report.is_complete);
    assert!(!report.reached_none);
    unsafe { platform_wallet_contact_sync_report_free(&mut report) };
}

#[test]
fn should_refuse_a_read_it_cannot_run_and_reset_the_outputs() {
    let call = |wallet, no_requests: bool, no_report: bool| {
        let (mut requests, mut report) = used_outputs();
        let result = unsafe {
            platform_wallet_sync_contact_requests_reporting(
                wallet,
                if no_requests {
                    null_mut()
                } else {
                    &mut requests
                },
                if no_report { null_mut() } else { &mut report },
            )
        };
        let reset = requests.count == 0
            && report.identities_attempted == 0
            && !report.is_complete
            && !report.reached_none;
        (result.code, reset)
    };
    use PlatformWalletFFIResultCode as Code;
    assert_eq!(call(NULL_HANDLE, true, false).0, Code::ErrorNullPointer);
    assert_eq!(call(NULL_HANDLE, false, true).0, Code::ErrorNullPointer);
    assert_eq!(call(NULL_HANDLE, false, false), (Code::NotFound, true));

    let inside_the_runtime = runtime().block_on(async move {
        tokio::task::spawn_blocking(move || call(NULL_HANDLE, false, false))
            .await
            .expect("the blocking task")
    });
    assert_eq!(inside_the_runtime, (Code::ErrorWalletOperation, true));
}
