//! What the export marshals and refuses, without the network: the wallet's own tests cover what a
//! read keeps and tracks.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::ptr::{null, null_mut, NonNull};

use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::{ContactRequest, PlatformWalletManager};

use super::*;
use crate::contact_request::{
    contact_request_came_through_key_exchange, contact_request_destroy,
    contact_request_has_contact_code_proof, managed_identity_get_incoming_contact_request,
    managed_identity_get_sent_contact_request, CONTACT_REQUEST_STORAGE,
};
use crate::established_contact::managed_identity_get_established_contact;
use crate::key_exchange_secret_store::dash_sdk_key_exchange_secret_store_destroy;
use crate::persistence::FFIPersister;
use crate::platform_wallet_get_managed_identity;
use crate::runtime::runtime;
use crate::test_fixtures::{
    locked_key_exchange_store, mock_manager_over, noop_persister, stored_wallet,
    test_mnemonic_resolver,
};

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

/// In every build, and for a wallet of a manager without a shielded store: the exports answer, and
/// refuse what they cannot read.
#[test]
fn should_answer_for_the_latest_requests_without_a_shielded_store() {
    use PlatformWalletFFIResultCode as Code;
    let manager = mock_manager_over(dash_sdk::Sdk::new_mock(), noop_persister());
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &[7; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("a wallet");
    let wallet_id = wallet.wallet_id();
    runtime().block_on(async {
        let mut wm = wallet.wallet_manager().write().await;
        let identities = &mut wm
            .get_wallet_info_mut(&wallet_id)
            .expect("the wallet's info")
            .identity_manager;
        let owner = dpp::identity::Identity::create_basic_identity(
            Identifier::from(OWNER),
            PlatformVersion::latest(),
        );
        identities
            .add_identity(
                owner.expect("an identity"),
                0,
                wallet_id,
                wallet.persister(),
            )
            .expect("added");
    });
    let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(manager);
    let contacts = [OTHER; 2];
    let ask = |contacts: *const [u8; 32], out: *mut LatestContactRequestsFFI| unsafe {
        platform_wallet_manager_get_latest_contact_requests_with(
            handle,
            wallet_id.as_ptr(),
            OWNER.as_ptr(),
            contacts,
            2,
            out,
        )
        .code
    };
    let mut latest = [LatestContactRequestsFFI::default(); 2];
    assert_eq!(ask(contacts.as_ptr(), latest.as_mut_ptr()), Code::Success);
    let mut one = LatestContactRequestsFFI::default();
    let alone = unsafe {
        platform_wallet_manager_get_latest_contact_requests(
            handle,
            wallet_id.as_ptr(),
            OWNER.as_ptr(),
            OTHER.as_ptr(),
            &mut one,
        )
    };
    assert_eq!(alone.code, Code::Success);
    assert_eq!(latest, [one; 2]);
    assert_eq!(one.sent, LATEST_CONTACT_REQUEST_NONE);
    assert_eq!(one.rotation, KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW);

    assert_eq!(ask(null(), latest.as_mut_ptr()), Code::ErrorNullPointer);
    assert_eq!(latest, [LatestContactRequestsFFI::default(); 2]);
    assert_eq!(ask(contacts.as_ptr(), null_mut()), Code::ErrorNullPointer);
    PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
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

/// Hosts compare against these numbers, and a build against an older header keeps them.
#[test]
fn should_number_the_routes_the_intents_and_the_outcomes_as_hosts_read_them() {
    for (route, number) in [
        (ContactRequestRoute::Classical, 0),
        (ContactRequestRoute::KeyExchange, 1),
        (ContactRequestRoute::KeyExchangeKeysMissing, 2),
        (ContactRequestRoute::ClassicalKeysMissing, 3),
    ] {
        assert_eq!(route_number(route), number, "{route:?}");
    }
    assert_eq!(KEY_EXCHANGE_REQUEST_INTENT_FIRST, 0);
    assert_eq!(KEY_EXCHANGE_REQUEST_INTENT_ROTATION, 1);
    assert_eq!(KEY_EXCHANGE_REQUEST_OUTCOME_SENT, 0);
    assert_eq!(KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT, 1);
}

#[test]
fn should_refuse_a_route_query_it_cannot_ask_and_leave_the_output() {
    let mut route = 9u8;
    let ask = |identity: *const u8, contact: *const u8, route: *mut u8| unsafe {
        platform_wallet_get_contact_request_route(NULL_HANDLE, identity, contact, route).code
    };
    assert_eq!(
        ask(OWNER.as_ptr(), OTHER.as_ptr(), null_mut()),
        PlatformWalletFFIResultCode::ErrorNullPointer
    );
    assert_ne!(
        ask(null(), OTHER.as_ptr(), &mut route),
        PlatformWalletFFIResultCode::Success
    );
    for contact in [null(), OTHER.as_ptr()] {
        assert_eq!(
            ask(OWNER.as_ptr(), contact, &mut route),
            PlatformWalletFFIResultCode::NotFound
        );
    }
    assert_eq!(route, 9);
}

/// A wallet that holds no identity, on a network proved to run protocol `version`. The manager
/// keeps it alive.
fn wallet_on(version: u32) -> (PlatformWalletManager<FFIPersister>, Handle) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::get(version).expect("a known version"))
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(version)
        .expect("a mock SDK takes a verified version");
    let manager = mock_manager_over(sdk, noop_persister());
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &[7; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("a wallet");
    (manager, PLATFORM_WALLET_STORAGE.insert(wallet))
}

/// Before protocol version 16 there are only the older request types, whoever asks. From there
/// the wallet reads the identity first, and its refusal keeps the class it gave it.
#[test]
fn should_give_the_route_the_wallet_answers_or_its_refusal() {
    let ask = |version, contact: *const u8| {
        let (_manager, handle) = wallet_on(version);
        let mut route = 9u8;
        let result = unsafe {
            platform_wallet_get_contact_request_route(handle, OWNER.as_ptr(), contact, &mut route)
        };
        PLATFORM_WALLET_STORAGE.remove(handle);
        (result, route)
    };
    for contact in [null(), OTHER.as_ptr()] {
        let (answered, route) = ask(15, contact);
        assert_eq!(answered.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(route, CONTACT_REQUEST_ROUTE_CLASSICAL);

        let (refused, route) = ask(16, contact);
        assert_ne!(refused.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(route, 9);
    }
}

/// An identity of `OWNER`'s id in the handle storage, as `platform_wallet_get_managed_identity`
/// leaves one.
fn stored_identity() -> Handle {
    let (_manager, wallet) = stored_wallet(Some(OWNER));
    let mut identity = NULL_HANDLE;
    let result =
        unsafe { platform_wallet_get_managed_identity(wallet, OWNER.as_ptr(), &mut identity) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    PLATFORM_WALLET_STORAGE.remove(wallet);
    identity
}

#[test]
fn should_refuse_a_pending_read_it_cannot_make_and_reset_the_output() {
    let identity = stored_identity();
    let read = |identity, contact: *const u8, pending: *mut bool| unsafe {
        managed_identity_is_key_exchange_request_pending(identity, contact, pending).code
    };

    let mut pending = true;
    assert_eq!(
        read(identity, OTHER.as_ptr(), &mut pending),
        PlatformWalletFFIResultCode::Success
    );
    assert!(!pending, "nothing is being paid for");

    pending = true;
    assert_ne!(
        read(identity, null(), &mut pending),
        PlatformWalletFFIResultCode::Success
    );
    assert!(!pending);

    pending = true;
    assert_eq!(
        read(NULL_HANDLE, OTHER.as_ptr(), &mut pending),
        PlatformWalletFFIResultCode::NotFound
    );
    assert!(!pending);
    assert_eq!(
        read(identity, OTHER.as_ptr(), null_mut()),
        PlatformWalletFFIResultCode::ErrorNullPointer
    );
    MANAGED_IDENTITY_STORAGE.remove(identity);
}

/// A host reads `NotFound` as "there is none" and shows no contact. A snapshot that is gone is
/// another thing: the lookup never looked.
#[test]
fn should_tell_a_lookup_without_an_identity_from_one_that_finds_nothing() {
    let lookups = [
        managed_identity_get_sent_contact_request,
        managed_identity_get_incoming_contact_request,
        managed_identity_get_established_contact,
    ];
    let identity = stored_identity();
    for lookup in lookups {
        let mut found: Handle = 77;
        let nothing = unsafe { lookup(identity, OTHER.as_ptr(), &mut found) };
        assert_eq!(nothing.code, PlatformWalletFFIResultCode::NotFound);
    }

    MANAGED_IDENTITY_STORAGE.remove(identity);
    for lookup in lookups {
        for gone in [identity, NULL_HANDLE] {
            let mut found: Handle = 77;
            let refused = unsafe { lookup(gone, OTHER.as_ptr(), &mut found) };
            assert_eq!(
                refused.code,
                PlatformWalletFFIResultCode::ErrorInvalidHandle
            );
        }
    }
}

mod address_roots {
    use dash_sdk::platform::dashpay::PrivateContactRequestV2;
    use platform_wallet::wallet::identity::{
        KeyExchangeDocumentsRestore, PrivateContactRequestV2Contents, StoredPrivateContactRequestV2,
    };
    use platform_wallet::{
        StoredKeyExchange, WrappedKeyExchangeSecret, WRAPPED_KEY_EXCHANGE_SECRET_LEN,
    };

    use super::*;
    use crate::identity_manager::ffi_noop_persister;

    /// A contact whose request the identity tracks and has not read itself, as after a start.
    const UNREAD: [u8; 32] = [0x21; 32];
    /// A contact with a request of an older type in each direction.
    const OLDER: [u8; 32] = [0x32; 32];
    const NOBODY: [u8; 32] = [0x43; 32];

    /// 512 bytes, no two of a root or of two roots at the same place alike.
    fn address_bytes(seed: u8) -> Vec<u8> {
        (0..512u32)
            .map(|at| (at % 251) as u8 ^ (at / 32) as u8 ^ seed)
            .collect()
    }

    fn request(sender: [u8; 32], recipient: [u8; 32], reference: u32, time: u64) -> ContactRequest {
        let (sender, recipient) = (Identifier::from(sender), Identifier::from(recipient));
        ContactRequest::new(sender, recipient, 0, 0, reference, Vec::new(), 0, time)
    }

    /// The entry of `request` as the identity's book keeps it once it has read it.
    fn read(
        request: &ContactRequest,
        position: u64,
        roots: &[u8],
    ) -> StoredPrivateContactRequestV2 {
        let mut address_roots = [[0u8; 32]; 16];
        address_roots.as_flattened_mut().copy_from_slice(roots);
        StoredPrivateContactRequestV2 {
            bucket: 201,
            position,
            initiator_id: Identifier::from(OWNER),
            exchange_id: [0xee; 32],
            writer_id: request.sender_id,
            counter: 0,
            block_height: 9,
            block_time_ms: request.created_at,
            contents: PrivateContactRequestV2Contents::Request(PrivateContactRequestV2 {
                account_reference: request.account_reference,
                address_roots,
                account_label: None,
                auto_accept_proof: None,
                shielded_address: None,
            }),
            entry_hash: [position as u8; 32],
            entry_salt: [0; 16],
            payload_hash: [0; 32],
        }
    }

    /// An identity with a contact made through a key exchange, `OTHER`, each side's request read,
    /// and the contacts above.
    fn identity_with_contacts() -> Handle {
        let sent = request(OWNER, OTHER, 1 << 28, 1_800_000_000_100);
        let received = request(OTHER, OWNER, 0, 1_800_000_000_200);
        let mut older = [request(OWNER, OLDER, 7, 300), request(OLDER, OWNER, 8, 400)];
        for request in &mut older {
            request.encrypted_public_key = vec![1; 96];
            request.core_height_created_at = 900;
        }
        let [older_sent, older_received] = older;
        let handle = stored_identity();
        MANAGED_IDENTITY_STORAGE
            .with_item_mut(handle, |identity| {
                let book = identity.key_exchanges_mut();
                book.restore(
                    BTreeMap::new(),
                    [StoredKeyExchange {
                        exchange_id: [0xee; 32],
                        initiator_id: Identifier::from(OWNER),
                        recipient_id: Identifier::from(OTHER),
                        initiator_key_id: 3,
                        recipient_key_id: 6,
                        bucket: 201,
                        position: 17,
                        block_height: 8,
                        block_time_ms: 1_800_000_000_000,
                        wrapped_secret: WrappedKeyExchangeSecret::from_bytes(
                            [0xab; WRAPPED_KEY_EXCHANGE_SECRET_LEN],
                        ),
                    }],
                );
                book.restore_exchange_documents(KeyExchangeDocumentsRestore {
                    private_contact_requests_v2: vec![
                        read(&sent, 1, &address_bytes(0x5a)),
                        read(&received, 2, &address_bytes(0xc7)),
                    ],
                    ..Default::default()
                });
                let persister = ffi_noop_persister();
                for request in [sent, older_sent, request(OWNER, UNREAD, 0, 500)] {
                    identity
                        .add_sent_contact_request(request, &persister)
                        .expect("tracked");
                }
                for request in [received, older_received] {
                    identity
                        .add_incoming_contact_request(request, &persister)
                        .expect("tracked");
                }
            })
            .expect("the identity");
        handle
    }

    /// What the export writes into used outputs: the bytes, when it says there are some.
    fn roots_of(identity: Handle, contact: [u8; 32], outgoing: bool) -> Option<Vec<u8>> {
        let (mut roots, mut found) = (vec![0x99; 514], true);
        let result = unsafe {
            managed_identity_get_contact_request_address_roots(
                identity,
                contact.as_ptr(),
                outgoing,
                roots[1..].as_mut_ptr(),
                &mut found,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!((roots[0], roots[513]), (0x99, 0x99), "512 bytes, no more");
        let written = roots[1..513].to_vec();
        if !found {
            assert_eq!(written, [0x99; 512], "untouched");
        }
        found.then_some(written)
    }

    /// The bytes are those of the request in the direction asked for, as the wallet gives them.
    #[test]
    fn should_give_the_addresses_of_a_sent_and_of_a_received_request() {
        let identity = identity_with_contacts();

        for (outgoing, seed) in [(true, 0x5a), (false, 0xc7)] {
            let given = roots_of(identity, OTHER, outgoing).expect("found");
            assert_eq!(given, address_bytes(seed));
            let wallets = MANAGED_IDENTITY_STORAGE
                .with_item(identity, |identity| {
                    let dashpay = identity.dashpay();
                    let contact = Identifier::from(OTHER);
                    let request = if outgoing {
                        dashpay.outgoing_request(&contact)
                    } else {
                        dashpay.incoming_request(&contact)
                    };
                    identity.contact_request_address_roots(request.expect("tracked"))
                })
                .flatten()
                .expect("the wallet has them");
            assert_eq!(given, wallets.as_flattened());
        }
        MANAGED_IDENTITY_STORAGE.remove(identity);
    }

    #[test]
    fn should_find_none_for_an_older_request_an_unread_one_and_no_request() {
        let identity = identity_with_contacts();

        for (contact, outgoing) in [
            (OLDER, true),
            (OLDER, false),
            (UNREAD, true),
            (UNREAD, false),
            (NOBODY, true),
            (NOBODY, false),
        ] {
            assert_eq!(
                roots_of(identity, contact, outgoing),
                None,
                "{contact:?} {outgoing}"
            );
        }
        MANAGED_IDENTITY_STORAGE.remove(identity);
    }

    #[test]
    fn should_refuse_a_read_with_a_null_pointer_or_an_unknown_identity() {
        let identity = identity_with_contacts();
        let mut roots = [0x99u8; 512];
        let read = |identity, contact: *const u8, roots: *mut u8, found: *mut bool| unsafe {
            managed_identity_get_contact_request_address_roots(
                identity, contact, true, roots, found,
            )
            .code
        };

        assert_eq!(
            read(identity, OTHER.as_ptr(), roots.as_mut_ptr(), null_mut()),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        let mut found = true;
        assert_eq!(
            read(identity, OTHER.as_ptr(), null_mut(), &mut found),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        assert!(!found);
        found = true;
        assert_ne!(
            read(identity, null(), roots.as_mut_ptr(), &mut found),
            PlatformWalletFFIResultCode::Success
        );
        assert!(!found);
        found = true;
        assert_eq!(
            read(NULL_HANDLE, OTHER.as_ptr(), roots.as_mut_ptr(), &mut found),
            PlatformWalletFFIResultCode::NotFound
        );
        assert!(!found);
        assert_eq!(roots, [0x99; 512]);
        MANAGED_IDENTITY_STORAGE.remove(identity);
    }
}

#[cfg(feature = "shielded")]
mod paid {
    use dash_sdk::platform::Document;
    use dash_sdk::query_types::Documents;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use platform_wallet::test_support::hold_for_key_exchange_request;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::{
        seed_for_mnemonic, signing_material_failure_payment_class, PlatformWalletError,
    };

    use super::*;
    use crate::contact_request::contact_request_get_account_reference;
    use crate::established_contact::{
        established_contact_destroy, established_contact_get_contact_id,
        established_contact_get_incoming_request, established_contact_get_outgoing_request,
    };
    use crate::test_fixtures::{
        contact_requests_with, message, mock_sdk, mock_sdk_with_dashpay, mock_sdk_with_name,
        CountingResolver,
    };

    #[test]
    fn should_say_which_contact_a_request_is_being_paid_for() {
        let identity = stored_identity();
        MANAGED_IDENTITY_STORAGE
            .with_item_mut(identity, |identity| {
                hold_for_key_exchange_request(identity, Identifier::from(OTHER))
            })
            .expect("the identity");

        for (contact, expected) in [(OTHER, true), ([0x11; 32], false)] {
            let mut pending = !expected;
            let result = unsafe {
                managed_identity_is_key_exchange_request_pending(
                    identity,
                    contact.as_ptr(),
                    &mut pending,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(pending, expected);
        }
        MANAGED_IDENTITY_STORAGE.remove(identity);
    }

    fn request() -> ContactRequest {
        ContactRequest::new(
            Identifier::from(OTHER),
            Identifier::from(OWNER),
            0,
            0,
            7,
            Vec::new(),
            0,
            1,
        )
    }

    #[test]
    fn should_tell_a_request_just_paid_for_from_one_already_sent() {
        assert_eq!(
            outcome_number(&KeyExchangeRequestOutcome::Sent(request())),
            KEY_EXCHANGE_REQUEST_OUTCOME_SENT
        );
        assert_eq!(
            outcome_number(&KeyExchangeRequestOutcome::AlreadySent(request())),
            KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT
        );
    }

    #[test]
    fn should_take_the_two_intents_and_no_other_number() {
        for (number, intent) in [
            (
                KEY_EXCHANGE_REQUEST_INTENT_FIRST,
                KeyExchangeRequestIntent::First,
            ),
            (
                KEY_EXCHANGE_REQUEST_INTENT_ROTATION,
                KeyExchangeRequestIntent::Rotation,
            ),
        ] {
            assert_eq!(read_intent(number).ok(), Some(intent));
        }
        for unknown in [2, 7, u8::MAX] {
            let refused = read_intent(unknown).expect_err("no intent");
            assert_eq!(
                refused.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
        }
    }

    /// What a send is called with. Each test changes what it is about.
    #[derive(Clone, Copy)]
    struct Send {
        manager: Handle,
        wallet_id: *const u8,
        resolver: *mut MnemonicResolverHandle,
        store: *const KeyExchangeSecretStoreHandle,
        sender: *const u8,
        recipient: *const u8,
        intent: u8,
        label: *const c_char,
    }

    impl Send {
        /// Calls the export with used outputs, checks that a failure leaves the handle null and
        /// the outcome as it was, and returns the result.
        fn call(self) -> PlatformWalletFFIResult {
            let (mut request, mut outcome): (Handle, u8) = (77, 9);
            let result = unsafe {
                platform_wallet_manager_send_private_contact_request_v2(
                    self.manager,
                    self.wallet_id,
                    self.resolver,
                    self.store,
                    0,
                    self.sender,
                    self.recipient,
                    self.intent,
                    self.label,
                    &mut request,
                    &mut outcome,
                )
            };
            assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!((request, outcome), (NULL_HANDLE, 9));
            result
        }
    }

    const WALLET: [u8; 32] = [3; 32];

    /// Runs `test` with a send that only an unknown manager refuses.
    fn with_send(test: impl FnOnce(Send)) {
        let resolver = test_mnemonic_resolver();
        let store = locked_key_exchange_store();
        test(Send {
            manager: NULL_HANDLE,
            wallet_id: WALLET.as_ptr(),
            resolver,
            store,
            sender: OWNER.as_ptr(),
            recipient: OTHER.as_ptr(),
            intent: KEY_EXCHANGE_REQUEST_INTENT_FIRST,
            label: null(),
        });
        unsafe {
            dash_sdk_key_exchange_secret_store_destroy(store);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }

    /// The code of a call that ended before the wallet was asked to pay.
    fn refused_as_not_sent(result: PlatformWalletFFIResult) -> PlatformWalletFFIResultCode {
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        result.code
    }

    #[test]
    fn should_refuse_a_send_with_a_bad_argument_as_not_sent() {
        use PlatformWalletFFIResultCode as Code;
        with_send(|send| {
            for bad in [
                Send {
                    wallet_id: null(),
                    ..send
                },
                Send {
                    resolver: null_mut(),
                    ..send
                },
                Send {
                    store: null(),
                    ..send
                },
            ] {
                assert_eq!(refused_as_not_sent(bad.call()), Code::ErrorNullPointer);
            }
            for bad in [
                Send {
                    sender: null(),
                    ..send
                },
                Send {
                    recipient: null(),
                    ..send
                },
            ] {
                refused_as_not_sent(bad.call());
            }
            for (bad, code) in [
                (Send { intent: 2, ..send }, Code::ErrorInvalidParameter),
                (
                    Send {
                        label: c"\xff".as_ptr(),
                        ..send
                    },
                    Code::ErrorUtf8Conversion,
                ),
                (
                    Send {
                        label: c"savings".as_ptr(),
                        ..send
                    },
                    Code::ErrorInvalidHandle,
                ),
                (send, Code::ErrorInvalidHandle),
            ] {
                assert_eq!(refused_as_not_sent(bad.call()), code);
            }

            let (mut request, mut outcome): (Handle, u8) = (77, 9);
            for (out_request, out_outcome) in [
                (null_mut(), &mut outcome as *mut u8),
                (&mut request as *mut Handle, null_mut()),
            ] {
                let result = unsafe {
                    platform_wallet_manager_send_private_contact_request_v2(
                        NULL_HANDLE,
                        send.wallet_id,
                        send.resolver,
                        send.store,
                        0,
                        send.sender,
                        send.recipient,
                        send.intent,
                        null(),
                        out_request,
                        out_outcome,
                    )
                };
                assert_eq!(refused_as_not_sent(result), Code::ErrorNullPointer);
            }
            assert_eq!((request, outcome), (NULL_HANDLE, 9));
        });
    }

    /// Sends from the scanned `code`, with used outputs, and checks that a failure leaves the
    /// handle null and the outcome as it was.
    fn send_from_code(send: Send, code: *const c_char) -> PlatformWalletFFIResult {
        let (mut request, mut outcome): (Handle, u8) = (77, 9);
        let result = unsafe {
            platform_wallet_manager_send_private_contact_request_v2_from_code(
                send.manager,
                send.wallet_id,
                send.resolver,
                send.store,
                0,
                send.sender,
                send.recipient,
                code,
                &mut request,
                &mut outcome,
            )
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!((request, outcome), (NULL_HANDLE, 9));
        result
    }

    #[test]
    fn should_refuse_a_send_from_a_code_with_a_bad_argument_as_not_sent() {
        use PlatformWalletFFIResultCode as Code;
        let code = c"dash:?du=bob&dapk=x".as_ptr();
        with_send(|send| {
            for (bad, code, refusal) in [
                (
                    Send {
                        wallet_id: null(),
                        ..send
                    },
                    code,
                    Code::ErrorNullPointer,
                ),
                (
                    Send {
                        resolver: null_mut(),
                        ..send
                    },
                    code,
                    Code::ErrorNullPointer,
                ),
                (
                    Send {
                        store: null(),
                        ..send
                    },
                    code,
                    Code::ErrorNullPointer,
                ),
                (
                    Send {
                        recipient: null(),
                        ..send
                    },
                    code,
                    Code::ErrorInvalidIdentifier,
                ),
                (send, null(), Code::ErrorNullPointer),
                (send, c"\xff".as_ptr(), Code::ErrorUtf8Conversion),
                (send, code, Code::ErrorInvalidHandle),
            ] {
                assert_eq!(refused_as_not_sent(send_from_code(bad, code)), refusal);
            }
        });
        // What the wallet refuses: a text that is no contact code
        with_wallet(mock_sdk(), |send, _| {
            let refused = send_from_code(send, c"https://example.org".as_ptr());
            assert!(message(&refused).contains("not a dash: URI"));
            refused_as_not_sent(refused);
        });
    }

    /// The code's username belongs to another identity than the one the host's user agreed to: the
    /// send says so by a code of its own, and names both. To the one it belongs to it goes on, here
    /// until the network does not answer.
    #[test]
    fn should_refuse_a_send_from_a_code_whose_name_belongs_to_another_identity() {
        let owner = [0x11; 32];
        let key = [&[0x80, 0xFF, 0xFF, 0xFF, 0xFF, 0x20][..], &[1; 32]].concat();
        let code = format!("dash:?du=bob&dapk={}", bs58::encode(key).into_string());
        let code = CString::new(code).expect("a code");
        let sdk = runtime().block_on(mock_sdk_with_name("bob", owner));
        with_wallet(sdk, |send, _| {
            let refused = send_from_code(send, code.as_ptr());
            for identity in [OTHER, owner] {
                let identity = format!("{}", Identifier::from(identity));
                assert!(
                    message(&refused).contains(&identity),
                    "{}",
                    message(&refused)
                );
            }
            assert_eq!(
                refused_as_not_sent(refused),
                PlatformWalletFFIResultCode::ErrorShieldedTipRecipientMismatch
            );

            let to_the_owner = Send {
                recipient: owner.as_ptr(),
                ..send
            };
            let result = send_from_code(to_the_owner, code.as_ptr());
            assert_ne!(
                result.code,
                PlatformWalletFFIResultCode::ErrorShieldedTipRecipientMismatch
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
        });
    }

    #[test]
    fn should_say_whether_a_request_carries_the_proof_of_a_code() {
        let asked = |request: Handle| {
            let mut has_proof = true;
            let result = unsafe { contact_request_has_contact_code_proof(request, &mut has_proof) };
            (result.code, has_proof)
        };
        let mut proved = request();
        proved.auto_accept_proof =
            Some([&[0x80, 0xFF, 0xFF, 0xFF, 0xFF, 0x20][..], &[1; 32]].concat());
        for (request, expected) in [(request(), false), (proved, true)] {
            let handle = CONTACT_REQUEST_STORAGE.insert(request);
            assert_eq!(
                asked(handle),
                (PlatformWalletFFIResultCode::Success, expected)
            );
            contact_request_destroy(handle);
        }
        assert_eq!(
            asked(NULL_HANDLE),
            (PlatformWalletFFIResultCode::NotFound, false)
        );
        let no_output = unsafe { contact_request_has_contact_code_proof(NULL_HANDLE, null_mut()) };
        assert_eq!(
            no_output.code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
    }

    #[test]
    fn should_refuse_an_accept_with_a_bad_argument_as_not_sent() {
        use PlatformWalletFFIResultCode as Code;
        let known = CONTACT_REQUEST_STORAGE.insert(request());
        with_send(|send| {
            for (wallet_id, resolver, store, request, code) in [
                (
                    null(),
                    send.resolver,
                    send.store,
                    known,
                    Code::ErrorNullPointer,
                ),
                (
                    send.wallet_id,
                    null_mut(),
                    send.store,
                    known,
                    Code::ErrorNullPointer,
                ),
                (
                    send.wallet_id,
                    send.resolver,
                    null(),
                    known,
                    Code::ErrorNullPointer,
                ),
                (
                    send.wallet_id,
                    send.resolver,
                    send.store,
                    NULL_HANDLE,
                    Code::NotFound,
                ),
                (
                    send.wallet_id,
                    send.resolver,
                    send.store,
                    known,
                    Code::ErrorInvalidHandle,
                ),
            ] {
                let mut established: Handle = 77;
                let result = unsafe {
                    platform_wallet_manager_accept_contact_request_v2(
                        NULL_HANDLE,
                        wallet_id,
                        resolver,
                        store,
                        0,
                        request,
                        &mut established,
                    )
                };
                assert_eq!(refused_as_not_sent(result), code);
                assert_eq!(established, NULL_HANDLE);
            }
            let no_output = unsafe {
                platform_wallet_manager_accept_contact_request_v2(
                    NULL_HANDLE,
                    send.wallet_id,
                    send.resolver,
                    send.store,
                    0,
                    known,
                    null_mut(),
                )
            };
            assert_eq!(refused_as_not_sent(no_output), Code::ErrorNullPointer);
        });
        contact_request_destroy(known);
    }

    /// Runs `test` with a send from a manager over `sdk` that has a shielded store and the wallet
    /// of the test mnemonic, which it is given too.
    fn with_wallet(sdk: dash_sdk::Sdk, test: impl FnOnce(Send, Arc<PlatformWallet>)) {
        let manager = mock_manager_over(sdk, noop_persister());
        let store_path = std::env::temp_dir().join(format!(
            "ffi-contact-request-v2-{}-{}.sqlite",
            std::process::id(),
            next_handle()
        ));
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let wallet = runtime().block_on(async {
            let wallet = manager
                .create_wallet_from_seed_bytes(
                    dashcore::Network::Testnet,
                    &seed,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("a wallet");
            manager
                .configure_shielded(&store_path)
                .await
                .expect("a shielded store");
            wallet
        });
        let wallet_id = wallet.wallet_id();
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(manager);

        with_send(|send| {
            let send = Send {
                manager: handle,
                wallet_id: wallet_id.as_ptr(),
                ..send
            };
            test(send, wallet);
        });

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
        let _ = std::fs::remove_file(store_path);
    }

    /// Past the boundary's own checks: a mnemonic that cannot be read now may be asked for again,
    /// and what the wallet refuses keeps the class the wallet gave it.
    #[test]
    fn should_keep_whether_a_refusal_may_be_tried_again() {
        with_wallet(mock_sdk(), |send, _| {
            // None is stored, or it could not be read; or what is stored is no mnemonic
            for (phrase, failure) in [
                (None, SigningMaterialFailure::UnavailableNow),
                (
                    Some("no phrase of any word list"),
                    SigningMaterialFailure::PermanentlyInvalid,
                ),
            ] {
                let host = CountingResolver::new(phrase);
                let resolver = host.handle();
                let send = Send { resolver, ..send };
                let sent = send.call();
                let known = CONTACT_REQUEST_STORAGE.insert(request());
                let mut contact: Handle = 77;
                let accepted = unsafe {
                    platform_wallet_manager_accept_contact_request_v2(
                        send.manager,
                        send.wallet_id,
                        resolver,
                        send.store,
                        0,
                        known,
                        &mut contact,
                    )
                };
                contact_request_destroy(known);
                unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
                assert_eq!(host.asked(), 2);
                let (delivery, retryable) = signing_material_failure_payment_class(failure);
                for refused in [sent, accepted] {
                    assert_eq!(refused.payment_delivery, delivery.into(), "{failure:?}");
                    assert_eq!(refused.retryable, retryable, "{failure:?}");
                }
            }

            // The wallet holds no identity to send from
            let refused = send.call();
            let text = message(&refused);
            assert_eq!(
                refused_as_not_sent(refused),
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                "{text}"
            );
            assert!(
                text.contains(&format!("{}", Identifier::from(OWNER))),
                "the wallet's own refusal: {text}"
            );
        });
    }

    /// A key by which an identity can be in a key exchange. Its bytes are not looked at.
    fn key_exchange_key() -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_P384,
            read_only: false,
            data: BinaryData::new(vec![2; 49]),
            disabled_at: None,
        }
        .into()
    }

    /// What the wallet tracks between `OWNER` and `OTHER`, through the export: nothing, then an older
    /// request from `OTHER`, then one through a key exchange to them. Nothing was read in this
    /// process, so the wallet does not say yet whether another one can follow.
    #[test]
    fn should_give_the_latest_requests_between_an_identity_and_a_contact() {
        with_wallet(mock_sdk(), |send, wallet| {
            let read = |identity: [u8; 32]| {
                let mut latest = LatestContactRequestsFFI {
                    sent: 9,
                    received: 9,
                    rotation: 9,
                };
                let result = unsafe {
                    platform_wallet_manager_get_latest_contact_requests(
                        send.manager,
                        send.wallet_id,
                        identity.as_ptr(),
                        OTHER.as_ptr(),
                        &mut latest,
                    )
                };
                (result.code, latest)
            };
            let (unknown, latest) = read(OWNER);
            assert_eq!(unknown, PlatformWalletFFIResultCode::ErrorIdentityNotFound);
            assert_eq!(latest, LatestContactRequestsFFI::default());

            let track = |sent: Option<ContactRequest>, received: Option<ContactRequest>| {
                runtime().block_on(async {
                    let mut wm = wallet.wallet_manager().write().await;
                    let identities = &mut wm
                        .get_wallet_info_mut(&wallet.wallet_id())
                        .expect("the wallet's info")
                        .identity_manager;
                    if identities
                        .managed_identity(&Identifier::from(OWNER))
                        .is_none()
                    {
                        let owner = Identity::V0(IdentityV0 {
                            id: Identifier::from(OWNER),
                            public_keys: BTreeMap::from([(0, key_exchange_key())]),
                            balance: 0,
                            revision: 0,
                        });
                        identities
                            .add_identity(owner, 0, wallet.wallet_id(), wallet.persister())
                            .expect("the identity");
                    }
                    let identity = identities
                        .managed_identity_mut(&Identifier::from(OWNER))
                        .expect("the identity");
                    if let Some(sent) = sent {
                        identity
                            .add_sent_contact_request(sent, wallet.persister())
                            .expect("tracked");
                    }
                    if let Some(received) = received {
                        identity
                            .add_incoming_contact_request(received, wallet.persister())
                            .expect("tracked");
                    }
                });
            };
            let older = |sender, recipient| {
                let (sender, recipient) = (Identifier::from(sender), Identifier::from(recipient));
                ContactRequest::new(sender, recipient, 0, 0, 0, vec![1; 96], 900, 1)
            };
            let through_exchange = |sender, recipient| {
                let (sender, recipient) = (Identifier::from(sender), Identifier::from(recipient));
                ContactRequest::new(sender, recipient, 0, 0, 0, Vec::new(), 0, 2)
            };
            for (sent, received, expected) in [
                (
                    None,
                    None,
                    LatestContactRequestsFFI {
                        sent: LATEST_CONTACT_REQUEST_NONE,
                        received: LATEST_CONTACT_REQUEST_NONE,
                        rotation: KEY_EXCHANGE_ROTATION_NOT_READ_YET,
                    },
                ),
                (
                    None,
                    Some(older(OTHER, OWNER)),
                    LatestContactRequestsFFI {
                        sent: LATEST_CONTACT_REQUEST_NONE,
                        received: LATEST_CONTACT_REQUEST_OLDER_TYPE,
                        rotation: KEY_EXCHANGE_ROTATION_NOT_READ_YET,
                    },
                ),
                (
                    Some(through_exchange(OWNER, OTHER)),
                    None,
                    LatestContactRequestsFFI {
                        sent: LATEST_CONTACT_REQUEST_KEY_EXCHANGE,
                        received: LATEST_CONTACT_REQUEST_OLDER_TYPE,
                        rotation: KEY_EXCHANGE_ROTATION_NOT_READ_YET,
                    },
                ),
            ] {
                track(sent, received);
                assert_eq!(
                    read(OWNER),
                    (PlatformWalletFFIResultCode::Success, expected)
                );
            }
        });
    }

    /// Before anything was read in this process: a request that is being paid for is what a host is
    /// told of first, and an identity without a key for key exchanges, in none, has nothing to read.
    #[test]
    fn should_say_that_an_earlier_request_is_unsettled_before_that_nothing_is_read() {
        const WITHOUT_KEY: [u8; 32] = [0x5b; 32];
        with_wallet(mock_sdk(), |send, wallet| {
            let rotation_of = |identity: [u8; 32]| {
                let mut latest = LatestContactRequestsFFI::default();
                let result = unsafe {
                    platform_wallet_manager_get_latest_contact_requests(
                        send.manager,
                        send.wallet_id,
                        identity.as_ptr(),
                        OTHER.as_ptr(),
                        &mut latest,
                    )
                };
                assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
                latest.rotation
            };
            runtime().block_on(async {
                let mut wm = wallet.wallet_manager().write().await;
                let identities = &mut wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager;
                for (index, (id, public_keys)) in [
                    (OWNER, BTreeMap::from([(0, key_exchange_key())])),
                    (WITHOUT_KEY, BTreeMap::new()),
                ]
                .into_iter()
                .enumerate()
                {
                    let identity = Identity::V0(IdentityV0 {
                        id: Identifier::from(id),
                        public_keys,
                        balance: 0,
                        revision: 0,
                    });
                    identities
                        .add_identity(
                            identity,
                            index as u32,
                            wallet.wallet_id(),
                            wallet.persister(),
                        )
                        .expect("the identity");
                }
            });
            assert_eq!(rotation_of(OWNER), KEY_EXCHANGE_ROTATION_NOT_READ_YET);
            assert_eq!(
                rotation_of(WITHOUT_KEY),
                KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW
            );

            runtime().block_on(async {
                let mut wm = wallet.wallet_manager().write().await;
                let identity = wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager
                    .managed_identity_mut(&Identifier::from(OWNER))
                    .expect("the identity");
                hold_for_key_exchange_request(identity, Identifier::from(OTHER));
            });
            assert_eq!(rotation_of(OWNER), KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED);
        });
    }

    /// The list form through the export: each contact's answer at its place, all of them zeros when the
    /// call fails, and nothing to read or write for no contacts.
    #[test]
    fn should_give_the_latest_requests_with_each_of_many_contacts() {
        const HELD: [u8; 32] = [0xc8; 32];
        with_wallet(mock_sdk(), |send, wallet| {
            let used = LatestContactRequestsFFI {
                sent: 9,
                received: 9,
                rotation: 9,
            };
            let read = |contacts: &[[u8; 32]]| {
                let mut latest = vec![used; contacts.len()];
                let result = unsafe {
                    platform_wallet_manager_get_latest_contact_requests_with(
                        send.manager,
                        send.wallet_id,
                        OWNER.as_ptr(),
                        contacts.as_ptr(),
                        contacts.len(),
                        latest.as_mut_ptr(),
                    )
                };
                (result.code, latest)
            };
            let (unknown, latest) = read(&[OTHER, HELD]);
            assert_eq!(unknown, PlatformWalletFFIResultCode::ErrorIdentityNotFound);
            assert_eq!(latest, [LatestContactRequestsFFI::default(); 2]);

            runtime().block_on(async {
                let mut wm = wallet.wallet_manager().write().await;
                let identities = &mut wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager;
                let owner = Identity::V0(IdentityV0 {
                    id: Identifier::from(OWNER),
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                });
                identities
                    .add_identity(owner, 0, wallet.wallet_id(), wallet.persister())
                    .expect("the identity");
                let owner = identities.managed_identity_mut(&Identifier::from(OWNER));
                hold_for_key_exchange_request(owner.expect("added"), Identifier::from(HELD));
            });
            let (read_all, latest) = read(&[OTHER, HELD, OTHER]);
            assert_eq!(read_all, PlatformWalletFFIResultCode::Success);
            assert_eq!(
                latest
                    .iter()
                    .map(|latest| latest.rotation)
                    .collect::<Vec<_>>(),
                [
                    KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW,
                    KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED,
                    KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW,
                ]
            );

            let none = unsafe {
                platform_wallet_manager_get_latest_contact_requests_with(
                    send.manager,
                    send.wallet_id,
                    OWNER.as_ptr(),
                    null(),
                    0,
                    null_mut(),
                )
            };
            assert_eq!(none.code, PlatformWalletFFIResultCode::Success);
        });
    }

    /// The numbers hosts read, and none of them the 0 of a failed call.
    #[test]
    fn should_number_the_latest_requests_and_the_rotation_as_hosts_read_them() {
        for (request, number) in [
            (LatestContactRequest::None, 1),
            (LatestContactRequest::OlderType, 2),
            (LatestContactRequest::ThroughKeyExchange, 3),
        ] {
            for (rotation, rotation_number) in [
                (RotationReadiness::Possible, 1),
                (RotationReadiness::NothingToFollow, 2),
                (RotationReadiness::EarlierUnsettled, 3),
                (RotationReadiness::ReferencesUsedUp, 4),
                (RotationReadiness::NotReadYet, 5),
            ] {
                let latest = LatestContactRequestsFFI::from(LatestContactRequests {
                    sent: request,
                    received: LatestContactRequest::None,
                    rotation,
                });
                assert_eq!(
                    (latest.sent, latest.received, latest.rotation),
                    (number, 1, rotation_number)
                );
            }
        }
    }

    #[test]
    fn should_keep_the_numbers_of_the_rotation_values() {
        assert_eq!(
            [
                KEY_EXCHANGE_ROTATION_POSSIBLE,
                KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW,
                KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED,
                KEY_EXCHANGE_ROTATION_REFERENCES_USED_UP,
                KEY_EXCHANGE_ROTATION_NOT_READ_YET,
            ],
            [1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn should_refuse_a_read_of_the_latest_requests_it_cannot_make() {
        use PlatformWalletFFIResultCode as Code;
        let call = |wallet: *const u8, identity: *const u8, contact: *const u8| {
            let mut latest = LatestContactRequestsFFI {
                sent: 9,
                received: 9,
                rotation: 9,
            };
            let result = unsafe {
                platform_wallet_manager_get_latest_contact_requests(
                    NULL_HANDLE,
                    wallet,
                    identity,
                    contact,
                    &mut latest,
                )
            };
            assert_eq!(latest, LatestContactRequestsFFI::default());
            result.code
        };
        let (wallet, owner, other) = (WALLET.as_ptr(), OWNER.as_ptr(), OTHER.as_ptr());
        assert_eq!(call(wallet, owner, other), Code::ErrorInvalidHandle);
        for refused in [
            call(null(), owner, other),
            call(wallet, null(), other),
            call(wallet, owner, null()),
        ] {
            assert_ne!(refused, Code::Success);
            assert_ne!(refused, Code::ErrorInvalidHandle);
        }
        let no_output = unsafe {
            platform_wallet_manager_get_latest_contact_requests(
                NULL_HANDLE,
                wallet,
                owner,
                other,
                null_mut(),
            )
        };
        assert_eq!(no_output.code, Code::ErrorNullPointer);
    }

    /// An accept that succeeds, through the export: the wallet sent the contact a request before,
    /// so it adopts that one as the reply and pays for nothing. The handle it gives is the
    /// contact's, with both requests, until the host releases it.
    #[test]
    fn should_give_the_established_contact_of_an_accept_that_adopts_an_earlier_request() {
        let owner = Identity::V0(IdentityV0 {
            id: Identifier::from(OWNER),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        // Without the private stores there is no request in them to read first. The public ones are
        // read, and the wallet has none to find.
        let (mut sdk, contract) = mock_sdk_with_dashpay();
        sdk.mock_verified_protocol_version(14)
            .expect("a mock SDK takes a verified version");
        runtime().block_on(async {
            sdk.mock()
                .expect_fetch::<Identity, _>(owner.id(), Some(owner.clone()))
                .await
                .expect("the expectation is taken");
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(
                    contact_requests_with(&contract, "$ownerId", OWNER),
                    Some(Documents::new()),
                )
                .await
                .expect("the expectation is taken");
        });
        with_wallet(sdk, |send, wallet| {
            let theirs = request();
            let ours = ContactRequest::new(
                theirs.recipient_id,
                theirs.sender_id,
                0,
                0,
                9,
                Vec::new(),
                0,
                2,
            );
            runtime().block_on(async {
                let mut wm = wallet.wallet_manager().write().await;
                let identities = &mut wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager;
                identities
                    .add_identity(owner, 0, wallet.wallet_id(), wallet.persister())
                    .expect("the identity");
                identities
                    .managed_identity_mut(&Identifier::from(OWNER))
                    .expect("the identity")
                    .add_sent_contact_request(ours, wallet.persister())
                    .expect("tracked");
            });

            let incoming = CONTACT_REQUEST_STORAGE.insert(theirs);
            let mut contact: Handle = NULL_HANDLE;
            let accepted = unsafe {
                platform_wallet_manager_accept_contact_request_v2(
                    send.manager,
                    send.wallet_id,
                    send.resolver,
                    send.store,
                    0,
                    incoming,
                    &mut contact,
                )
            };
            assert_eq!(
                accepted.code,
                PlatformWalletFFIResultCode::Success,
                "{}",
                message(&accepted)
            );
            assert_eq!(
                accepted.payment_delivery,
                PlatformWalletFFIPaymentDelivery::None
            );
            contact_request_destroy(incoming);

            let mut id = [0u8; 32];
            let named = unsafe { established_contact_get_contact_id(contact, id.as_mut_ptr()) };
            assert_eq!(named.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(id, OTHER);
            for (read, reference) in [
                (
                    established_contact_get_outgoing_request
                        as unsafe extern "C" fn(Handle, *mut Handle) -> PlatformWalletFFIResult,
                    9,
                ),
                (established_contact_get_incoming_request, 7),
            ] {
                let mut request: Handle = NULL_HANDLE;
                let result = unsafe { read(contact, &mut request) };
                assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
                assert_eq!(account_reference_of(request), reference);
                contact_request_destroy(request);
            }
            unsafe { established_contact_destroy(contact) };
            let released = unsafe { established_contact_get_contact_id(contact, id.as_mut_ptr()) };
            assert_eq!(released.code, PlatformWalletFFIResultCode::NotFound);
        });
    }

    /// The rest of a send that succeeds. Its own way there takes a payment, or proved reads of the
    /// key exchange buckets, which the wallet's tests cover.
    #[test]
    fn should_give_the_request_of_a_send_and_whether_it_was_paid_for() {
        for (outcome, number) in [
            (
                KeyExchangeRequestOutcome::Sent(request()),
                KEY_EXCHANGE_REQUEST_OUTCOME_SENT,
            ),
            (
                KeyExchangeRequestOutcome::AlreadySent(request()),
                KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT,
            ),
        ] {
            let (mut given, mut said): (Handle, u8) = (NULL_HANDLE, 9);
            unsafe { give_request(&outcome, &mut given, &mut said) };
            assert_eq!(said, number);
            assert_eq!(account_reference_of(given), 7);
            contact_request_destroy(given);
            let mut reference = 0;
            let released = unsafe { contact_request_get_account_reference(given, &mut reference) };
            assert_eq!(released.code, PlatformWalletFFIResultCode::NotFound);
        }
    }

    /// What the wallet answers when it was asked to pay reaches the host the same way from every
    /// export that pays: the value, or the result of the error with the wallet's own class.
    #[test]
    fn should_give_what_the_wallet_answered_to_a_payment() {
        with_wallet(mock_sdk(), |send, _| {
            let pay = |answer: Result<u8, PlatformWalletError>| {
                let payer = unsafe {
                    ContactRequestPayer::resolve(
                        send.manager,
                        send.wallet_id,
                        send.resolver,
                        send.store,
                    )
                };
                let asked_to_pay = Cell::new(false);
                let paid = payer
                    .map_err(|refused| message(&refused))
                    .expect("a payer")
                    .pay(
                        send.manager,
                        "test",
                        &asked_to_pay,
                        |_payer, _prover| async move { answer },
                    );
                assert!(asked_to_pay.get());
                paid
            };
            assert_eq!(pay(Ok(5)).ok(), Some(5));
            for (error, code, delivery) in [
                (
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "test",
                        reason: "no answer".to_string(),
                        refusal: None,
                    },
                    PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                    PlatformWalletFFIPaymentDelivery::MaybeSent,
                ),
                (
                    PlatformWalletError::KeyExchangeRequestsUsedUp {
                        sender: Identifier::from(OWNER),
                        recipient: Identifier::from(OTHER),
                    },
                    PlatformWalletFFIResultCode::ErrorKeyExchangeRequestsUsedUp,
                    PlatformWalletFFIPaymentDelivery::NotSent,
                ),
            ] {
                let refused = pay(Err(error)).expect_err("the wallet's error");
                assert_eq!((refused.code, refused.payment_delivery), (code, delivery));
            }
        });
    }

    /// The account reference of the request behind `handle`, as a host reads it.
    fn account_reference_of(handle: Handle) -> u32 {
        let mut reference = 0;
        let result = unsafe { contact_request_get_account_reference(handle, &mut reference) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        reference
    }

    /// [`paying_for`] as an export runs it: under the guard both of its forms share.
    fn paying_for_under_the_guard(
        call: impl FnOnce(&Cell<bool>) -> PlatformWalletFFIResult,
    ) -> PlatformWalletFFIResult {
        unsafe { guarded_write("test", spend_panic(), ptr::null_mut(), |_| paying_for(call)) }
    }

    /// Only a failure before the wallet is asked to pay is the boundary's to call not sent. After
    /// that the class is the wallet's, and a panic is never read as a refusal.
    #[test]
    fn should_call_a_failure_not_sent_only_before_the_wallet_is_asked_to_pay() {
        let failure =
            || PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorWalletOperation, "");
        let before = paying_for_under_the_guard(|_| failure());
        assert_eq!(
            before.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );

        let after = paying_for_under_the_guard(|asked_to_pay| {
            asked_to_pay.set(true);
            failure()
        });
        assert_eq!(
            after.payment_delivery,
            PlatformWalletFFIPaymentDelivery::Unknown
        );

        let paid_and_pending = paying_for_under_the_guard(|asked_to_pay| {
            asked_to_pay.set(true);
            map_spend_result(
                Err(PlatformWalletError::PaymentAlreadyDispatched {
                    held_lock: None,
                    source: Box::new(PlatformWalletError::PrivateContactRequestPending(
                        Identifier::from(OTHER),
                    )),
                }),
                "test",
            )
        });
        assert_eq!(
            (paid_and_pending.code, paid_and_pending.payment_delivery),
            (
                PlatformWalletFFIResultCode::ErrorPrivateContactRequestPending,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            )
        );

        let panicked = paying_for_under_the_guard(|_| panic!("the proof panicked"));
        assert_eq!(
            (panicked.code, panicked.payment_delivery),
            (
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            )
        );
        assert!(!panicked.retryable);

        let done = paying_for_under_the_guard(|_| PlatformWalletFFIResult::ok());
        assert_eq!(
            done.payment_delivery,
            PlatformWalletFFIPaymentDelivery::None
        );
    }

    /// A send called inside the runtime is refused before it blocks: a plain refusal, never the
    /// spend guard's "may have been sent".
    #[test]
    fn should_refuse_a_send_and_an_accept_inside_the_runtime_as_not_sent() {
        let resolver = test_mnemonic_resolver() as usize;
        let store = locked_key_exchange_store() as usize;
        let known = CONTACT_REQUEST_STORAGE.insert(request());

        runtime().block_on(async move {
            tokio::task::spawn_blocking(move || {
                let send = Send {
                    manager: NULL_HANDLE,
                    wallet_id: WALLET.as_ptr(),
                    resolver: resolver as *mut MnemonicResolverHandle,
                    store: store as *const KeyExchangeSecretStoreHandle,
                    sender: OWNER.as_ptr(),
                    recipient: OTHER.as_ptr(),
                    intent: KEY_EXCHANGE_REQUEST_INTENT_ROTATION,
                    label: null(),
                };
                let mut established: Handle = 77;
                let accepted = unsafe {
                    platform_wallet_manager_accept_contact_request_v2(
                        NULL_HANDLE,
                        send.wallet_id,
                        send.resolver,
                        send.store,
                        0,
                        known,
                        &mut established,
                    )
                };
                for refused in [send.call(), accepted] {
                    assert_eq!(
                        refused_as_not_sent(refused),
                        PlatformWalletFFIResultCode::ErrorWalletOperation
                    );
                }
                assert_eq!(established, NULL_HANDLE);
            })
            .await
            .expect("the blocking task")
        });

        contact_request_destroy(known);
        unsafe {
            dash_sdk_key_exchange_secret_store_destroy(store as *mut KeyExchangeSecretStoreHandle);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver as *mut MnemonicResolverHandle);
        }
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
