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
        buckets_read: vec![3, 9, 201],
        buckets_read_to: BTreeMap::from([(201, 7)]),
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
        }
    );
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
fn should_number_the_routes_as_hosts_read_them() {
    for (route, number) in [
        (ContactRequestRoute::Classical, 0),
        (ContactRequestRoute::KeyExchange, 1),
        (ContactRequestRoute::KeyExchangeKeysMissing, 2),
    ] {
        assert_eq!(ContactRequestRouteFFI::from(route) as u8, number);
    }
}

#[test]
fn should_refuse_a_route_query_it_cannot_answer_and_leave_the_output() {
    let mut route = 9u8;
    let ask = |id: *const u8, contact: *const u8, uri: *const c_char, route: *mut u8| unsafe {
        platform_wallet_get_contact_request_route(NULL_HANDLE, id, contact, uri, route).code
    };
    let query = |id: *const u8, route: *mut u8| ask(id, null(), null(), route);
    assert_eq!(
        query(OWNER.as_ptr(), null_mut()),
        PlatformWalletFFIResultCode::ErrorNullPointer
    );
    assert_ne!(
        query(null(), &mut route),
        PlatformWalletFFIResultCode::Success
    );
    assert_eq!(
        query(OWNER.as_ptr(), &mut route),
        PlatformWalletFFIResultCode::NotFound
    );
    let uri = c"dash:?du=bob&dapk=key";
    for (contact, uri, code) in [
        (
            OWNER.as_ptr(),
            null(),
            PlatformWalletFFIResultCode::NotFound,
        ),
        (null(), uri.as_ptr(), PlatformWalletFFIResultCode::NotFound),
        (
            OWNER.as_ptr(),
            uri.as_ptr(),
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
        ),
        (
            null(),
            c"\xff".as_ptr(),
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
        ),
    ] {
        assert_eq!(ask(OWNER.as_ptr(), contact, uri, &mut route), code);
    }
    assert_eq!(route, 9);
}

/// The code of a call refused before the wallet was asked to pay.
#[cfg(feature = "shielded")]
fn refused_as_not_sent(result: PlatformWalletFFIResult) -> PlatformWalletFFIResultCode {
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    result.code
}

/// Every pointer a send or an accept takes is refused when it is null, and an unknown manager
/// after them, each with a null handle in the output.
#[cfg(feature = "shielded")]
#[test]
fn should_refuse_a_send_or_an_accept_with_a_null_pointer_or_an_unknown_manager() {
    let resolver = test_mnemonic_resolver();
    let store = locked_key_exchange_store();
    let wallet = [3u8; 32];
    let uri = c"dash:?du=alice&dapk=00";
    type Refusal<'a> = Box<
        dyn Fn(
                *const u8,
                *mut MnemonicResolverHandle,
                *const KeyExchangeSecretStoreHandle,
                *mut Handle,
            ) -> PlatformWalletFFIResultCode
            + 'a,
    >;
    let calls: [Refusal<'_>; 3] = [
        Box::new(|wallet, resolver, store, out| unsafe {
            refused_as_not_sent(platform_wallet_manager_send_private_contact_request_v2(
                NULL_HANDLE,
                wallet,
                resolver,
                store,
                0,
                OWNER.as_ptr(),
                OTHER.as_ptr(),
                null(),
                out,
            ))
        }),
        Box::new(|wallet, resolver, store, out| unsafe {
            refused_as_not_sent(
                platform_wallet_manager_send_private_contact_request_v2_from_qr(
                    NULL_HANDLE,
                    wallet,
                    resolver,
                    store,
                    0,
                    OWNER.as_ptr(),
                    uri.as_ptr(),
                    out,
                ),
            )
        }),
        Box::new(|wallet, resolver, store, out| {
            let request = CONTACT_REQUEST_STORAGE.insert(ContactRequest::new(
                Identifier::from(OTHER),
                Identifier::from(OWNER),
                0,
                0,
                0,
                Vec::new(),
                0,
                1,
            ));
            let code = unsafe {
                refused_as_not_sent(platform_wallet_manager_accept_contact_request_v2(
                    NULL_HANDLE,
                    wallet,
                    resolver,
                    store,
                    0,
                    request,
                    out,
                ))
            };
            contact_request_destroy(request);
            code
        }),
    ];
    for call in calls {
        for (wallet, resolver, store) in [
            (null(), resolver, store.cast_const()),
            (wallet.as_ptr(), null_mut(), store.cast_const()),
            (wallet.as_ptr(), resolver, null()),
        ] {
            let mut out: Handle = 77;
            assert_eq!(
                call(wallet, resolver, store, &mut out),
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(out, NULL_HANDLE);
        }
        assert_eq!(
            call(wallet.as_ptr(), resolver, store, null_mut()),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        let mut out: Handle = 77;
        assert_eq!(
            call(wallet.as_ptr(), resolver, store, &mut out),
            PlatformWalletFFIResultCode::ErrorInvalidHandle
        );
        assert_eq!(out, NULL_HANDLE);
    }
    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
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
