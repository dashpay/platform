//! What the export marshals and refuses, without the network: the wallet's own tests cover what a
//! read keeps and tracks.

use std::collections::BTreeMap;
use std::ptr::{null, null_mut, NonNull};

use dpp::prelude::Identifier;
use platform_wallet::ContactRequest;

use super::*;
use crate::contact_request::{
    contact_request_came_through_key_exchange, contact_request_destroy, CONTACT_REQUEST_STORAGE,
};
use crate::key_exchange_secret_store::dash_sdk_key_exchange_secret_store_destroy;
use crate::runtime::runtime;
use crate::test_fixtures::{locked_key_exchange_store, stored_wallet, test_mnemonic_resolver};

const OWNER: [u8; 32] = [0x5a; 32];
const OTHER: [u8; 32] = [0xc7; 32];

/// Outputs as a caller that reuses them holds them: not empty.
fn used_outputs() -> (
    ContactRequestHandleArray,
    PrivateContactRequestV2SyncReportFFI,
) {
    (
        ContactRequestHandleArray {
            handles: NonNull::dangling().as_ptr(),
            count: 3,
        },
        PrivateContactRequestV2SyncReportFFI {
            entries_read: 9,
            ..Default::default()
        },
    )
}

fn assert_empty(
    requests: &ContactRequestHandleArray,
    report: &PrivateContactRequestV2SyncReportFFI,
) {
    assert!(requests.handles.is_null());
    assert_eq!(requests.count, 0);
    assert_eq!(*report, PrivateContactRequestV2SyncReportFFI::default());
}

#[test]
fn should_marshal_a_report_with_its_counts() {
    let report = PrivateContactRequestV2SyncReport {
        disposition: KeyExchangeReadDisposition::ReadAgain,
        buckets_read: vec![3, 9, 201],
        entries_read: 40,
        requests_opened: 4,
        requests_rejected: 1,
        entries_not_yet: 5,
        wrapping_key_unavailable: true,
        identities_waiting_for_exchanges: vec![Identifier::from(OWNER), Identifier::from(OTHER)],
        entries_not_served: BTreeMap::from([(3, u64::MAX), (9, 7)]),
        contact_requests: Vec::new(),
        unpersisted_identities: vec![Identifier::from(OTHER)],
        identities_replaced: vec![Identifier::from(OWNER); 3],
    };

    assert_eq!(
        PrivateContactRequestV2SyncReportFFI::from(&report),
        PrivateContactRequestV2SyncReportFFI {
            entries_read: 40,
            requests_opened: 4,
            requests_rejected: 1,
            entries_not_yet: 5,
            entries_not_served: u64::MAX,
            buckets_read_count: 3,
            identities_waiting_count: 2,
            unpersisted_identity_count: 1,
            identities_replaced_count: 3,
            wrapping_key_unavailable: true,
            disposition: KEY_EXCHANGE_READ_AGAIN,
        }
    );
    for (disposition, marshalled) in [
        (
            KeyExchangeReadDisposition::Complete,
            KEY_EXCHANGE_READ_COMPLETE,
        ),
        (
            KeyExchangeReadDisposition::Blocked,
            KEY_EXCHANGE_READ_BLOCKED,
        ),
    ] {
        let report = PrivateContactRequestV2SyncReport {
            disposition,
            ..Default::default()
        };
        assert_eq!(
            PrivateContactRequestV2SyncReportFFI::from(&report).disposition,
            marshalled
        );
    }
}

#[test]
fn should_refuse_a_null_pointer_or_an_unknown_wallet() {
    let resolver = test_mnemonic_resolver();
    let store = locked_key_exchange_store();
    let (mut requests, mut report) = used_outputs();
    let sync = |resolver, store, requests, report| unsafe {
        platform_wallet_sync_private_contact_requests_v2(
            NULL_HANDLE,
            resolver,
            store,
            requests,
            report,
        )
        .code
    };

    // A null output cannot be written, and the other one is left as the caller set it
    for refused in [
        sync(resolver, store, null_mut(), &mut report),
        sync(resolver, store, &mut requests, null_mut()),
    ] {
        assert_eq!(refused, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    assert_eq!((requests.count, report.entries_read), (3, 9));

    for (resolver, store) in [(null_mut(), store.cast_const()), (resolver, null())] {
        (requests, report) = used_outputs();
        assert_eq!(
            sync(resolver, store, &mut requests, &mut report),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        assert_empty(&requests, &report);
    }

    (requests, report) = used_outputs();
    assert_eq!(
        sync(resolver, store, &mut requests, &mut report),
        PlatformWalletFFIResultCode::NotFound
    );
    assert_empty(&requests, &report);

    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

/// A read asks the network for the key exchanges first. A wallet with no identity has nothing to
/// ask for and succeeds; one with an identity gets the error of a network that does not answer,
/// with both outputs empty.
#[test]
fn should_read_the_key_exchanges_first_and_leave_the_outputs_empty_when_that_fails() {
    let resolver = test_mnemonic_resolver();
    let store = locked_key_exchange_store();

    for (owner, succeeds) in [(None, true), (Some(OWNER), false)] {
        let (_manager, handle) = stored_wallet(owner);
        let (mut requests, mut report) = used_outputs();
        let result = unsafe {
            platform_wallet_sync_private_contact_requests_v2(
                handle,
                resolver,
                store,
                &mut requests,
                &mut report,
            )
        };
        assert_eq!(
            result.code == PlatformWalletFFIResultCode::Success,
            succeeds,
            "{owner:?}: {:?}",
            result.code
        );
        // Nothing to read is a complete read, and a failed one says nothing
        let expected = if succeeds {
            KEY_EXCHANGE_READ_COMPLETE
        } else {
            0
        };
        assert_eq!(std::mem::take(&mut report.disposition), expected);
        assert_empty(&requests, &report);
        PLATFORM_WALLET_STORAGE.remove(handle);
    }
    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

/// A wallet callback runs inside the runtime, where an export that blocks on it would panic (an
/// abort on iOS): it is refused before it blocks, with its outputs empty.
#[test]
fn should_refuse_a_call_inside_the_runtime() {
    let (_manager, handle) = stored_wallet(Some(OWNER));
    let resolver = test_mnemonic_resolver() as usize;
    let store = locked_key_exchange_store() as usize;

    let code = runtime().block_on(async move {
        tokio::task::spawn_blocking(move || {
            let (mut requests, mut report) = used_outputs();
            let result = unsafe {
                platform_wallet_sync_private_contact_requests_v2(
                    handle,
                    resolver as *mut MnemonicResolverHandle,
                    store as *const KeyExchangeSecretStoreHandle,
                    &mut requests,
                    &mut report,
                )
            };
            assert_empty(&requests, &report);
            result.code
        })
        .await
        .expect("the blocking task")
    });

    assert_eq!(code, PlatformWalletFFIResultCode::ErrorWalletOperation);
    PLATFORM_WALLET_STORAGE.remove(handle);
    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store as *mut KeyExchangeSecretStoreHandle);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver as *mut MnemonicResolverHandle);
    }
}

#[test]
fn should_tell_a_request_through_a_key_exchange_from_the_older_types() {
    let request = |encrypted_public_key: Vec<u8>, core_height| {
        CONTACT_REQUEST_STORAGE.insert(ContactRequest::new(
            Identifier::from(OTHER),
            Identifier::from(OWNER),
            0,
            0,
            7,
            encrypted_public_key,
            core_height,
            1_800_000_000_000,
        ))
    };
    for (handle, expected) in [
        (request(Vec::new(), 0), true),
        (request(vec![1; 96], 0), false),
        (request(vec![1; 96], 900), false),
    ] {
        let mut through = !expected;
        let result = unsafe { contact_request_came_through_key_exchange(handle, &mut through) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(through, expected);
        contact_request_destroy(handle);
        through = true;
        let gone = unsafe { contact_request_came_through_key_exchange(handle, &mut through) };
        assert_eq!(gone.code, PlatformWalletFFIResultCode::NotFound);
        assert!(!through, "false on an error");
    }
}
