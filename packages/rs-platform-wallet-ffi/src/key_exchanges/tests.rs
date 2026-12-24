//! What the key exchange exports marshal and refuse, without the network: the wallet's own
//! tests cover what a sync keeps and what a send refuses.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::{
    seed_for_mnemonic, PlatformWalletManager, WrappedKeyExchangeSecret,
    WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};

use super::*;
use crate::key_exchange_secret_store::{
    dash_sdk_key_exchange_secret_store_create, dash_sdk_key_exchange_secret_store_destroy,
    KeyExchangeSecretStoreVTable, KEY_EXCHANGE_SECRET_STORE_LOCKED,
};
use crate::persistence::FFIPersister;
use crate::runtime::runtime;
use crate::test_fixtures::{message, mock_manager, test_mnemonic_resolver};

const OWNER: [u8; 32] = [0x5a; 32];
const OTHER: [u8; 32] = [0xc7; 32];

/// A store that answers locked to both callbacks: it is never to be asked by these tests'
/// calls, which stop before any exchange is wrapped.
fn locked_store() -> *mut KeyExchangeSecretStoreHandle {
    unsafe extern "C" fn read(_: *mut c_void, _: *const u8, _: *mut u8) -> u8 {
        KEY_EXCHANGE_SECRET_STORE_LOCKED
    }
    unsafe extern "C" fn write(_: *mut c_void, _: *const u8, _: *const u8) -> u8 {
        KEY_EXCHANGE_SECRET_STORE_LOCKED
    }
    unsafe {
        dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
            context: null_mut(),
            read_wrapping_key: Some(read),
            write_wrapping_key: Some(write),
            release: None,
        })
    }
}

/// A wallet of the test resolver's mnemonic on a mock SDK, in the handle storage, holding
/// the identity [`OWNER`] when `with_owner`. The manager keeps the wallet alive.
fn wallet(with_owner: bool) -> (PlatformWalletManager<FFIPersister>, Handle) {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
    let manager = mock_manager();
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("a wallet");
    if with_owner {
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from(OWNER),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
        });
    }
    (manager, PLATFORM_WALLET_STORAGE.insert(wallet))
}

fn stored(initiator: [u8; 32], recipient: [u8; 32]) -> StoredKeyExchange {
    StoredKeyExchange {
        exchange_id: [0xee; 32],
        initiator_id: Identifier::from(initiator),
        recipient_id: Identifier::from(recipient),
        initiator_key_id: 3,
        recipient_key_id: 6,
        bucket: 201,
        position: 17,
        block_height: 4_321,
        block_time_ms: 1_800_000_000_123,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes(
            [0xab; WRAPPED_KEY_EXCHANGE_SECRET_LEN],
        ),
    }
}

#[test]
fn should_marshal_a_sync_report_with_its_counts() {
    let report = KeyExchangeSyncReport {
        buckets_read: vec![3, 9, 201],
        entries_read: 40,
        exchanges_opened: 2,
        deferred_entries: 5,
        wrapping_key_unavailable: true,
        entries_not_served: BTreeMap::from([(3, 4), (9, 7)]),
        identities_replaced: vec![Identifier::from(OTHER)],
    };

    assert_eq!(
        KeyExchangeSyncReportFFI::from(&report),
        KeyExchangeSyncReportFFI {
            entries_read: 40,
            exchanges_opened: 2,
            deferred_entries: 5,
            entries_not_served: 11,
            buckets_read_count: 3,
            identities_replaced_count: 1,
            wrapping_key_unavailable: true,
        }
    );
    assert_eq!(
        KeyExchangeSyncReportFFI::from(&KeyExchangeSyncReport::default()),
        KeyExchangeSyncReportFFI::default()
    );
}

#[test]
fn should_saturate_the_entries_not_served_instead_of_wrapping() {
    let report = KeyExchangeSyncReport {
        entries_not_served: BTreeMap::from([(1, u64::MAX), (2, 9)]),
        ..Default::default()
    };

    assert_eq!(
        KeyExchangeSyncReportFFI::from(&report).entries_not_served,
        u64::MAX
    );
}

/// The row names the other party from the side of the identity that keeps the exchange, and
/// carries where the entry is. The exchange's id and its wrapped secret have no field to go in.
#[test]
fn should_give_a_kept_exchange_from_its_owners_side() {
    let owner = Identifier::from(OWNER);
    let written = KeyExchangeFFI::of(&stored(OWNER, OTHER), &owner);
    let received = KeyExchangeFFI::of(&stored(OTHER, OWNER), &owner);

    assert_eq!(
        written,
        KeyExchangeFFI {
            counterparty_id: OTHER,
            position: 17,
            block_height: 4_321,
            block_time_ms: 1_800_000_000_123,
            initiator_key_id: 3,
            recipient_key_id: 6,
            bucket: 201,
            initiated_by_owner: true,
        }
    );
    assert_eq!(
        received,
        KeyExchangeFFI {
            initiated_by_owner: false,
            ..written
        }
    );
}

#[test]
fn should_free_an_array_of_exchanges_once() {
    let owner = Identifier::from(OWNER);
    let row = KeyExchangeFFI::of(&stored(OWNER, OTHER), &owner);
    let mut array = KeyExchangeArrayFFI::from_rows(vec![row, row]);
    assert_eq!(array.count, 2);
    assert_eq!(
        unsafe { std::slice::from_raw_parts(array.items, 2) },
        [row, row]
    );

    unsafe {
        platform_wallet_key_exchange_array_free(&mut array);
        assert!(array.items.is_null());
        assert_eq!(array.count, 0);
        platform_wallet_key_exchange_array_free(&mut array);
        platform_wallet_key_exchange_array_free(null_mut());
    }
    let empty = KeyExchangeArrayFFI::from_rows(Vec::new());
    assert!(empty.items.is_null());
    assert_eq!(empty.count, 0);
}

#[test]
fn should_list_no_exchange_for_an_identity_that_keeps_none() {
    let (_manager, handle) = wallet(true);
    let mut array = KeyExchangeArrayFFI::empty();

    let result = unsafe { platform_wallet_get_key_exchanges(handle, OWNER.as_ptr(), &mut array) };

    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::Success,
        "{}",
        message(&result)
    );
    assert!(array.items.is_null());
    assert_eq!(array.count, 0);
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_refuse_to_list_for_an_identity_the_wallet_does_not_hold() {
    let (_manager, handle) = wallet(false);
    let mut array = KeyExchangeArrayFFI::empty();

    let result = unsafe { platform_wallet_get_key_exchanges(handle, OWNER.as_ptr(), &mut array) };

    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorIdentityNotFound
    );
    assert!(array.items.is_null());
    PLATFORM_WALLET_STORAGE.remove(handle);
}

#[test]
fn should_refuse_a_list_with_a_null_pointer_or_an_unknown_wallet() {
    let mut array = KeyExchangeArrayFFI::empty();

    let no_out =
        unsafe { platform_wallet_get_key_exchanges(NULL_HANDLE, OWNER.as_ptr(), null_mut()) };
    let no_owner = unsafe { platform_wallet_get_key_exchanges(NULL_HANDLE, null(), &mut array) };
    let no_wallet =
        unsafe { platform_wallet_get_key_exchanges(NULL_HANDLE, OWNER.as_ptr(), &mut array) };

    assert_eq!(no_out.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    assert_ne!(no_owner.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(no_wallet.code, PlatformWalletFFIResultCode::NotFound);
    assert!(array.items.is_null());
}

#[test]
fn should_refuse_a_sync_with_a_null_pointer_or_an_unknown_wallet() {
    let resolver = test_mnemonic_resolver();
    let store = locked_store();
    let mut report = KeyExchangeSyncReportFFI {
        entries_read: 9,
        ..Default::default()
    };

    let no_resolver =
        unsafe { platform_wallet_sync_key_exchanges(NULL_HANDLE, null_mut(), store, &mut report) };
    let no_store =
        unsafe { platform_wallet_sync_key_exchanges(NULL_HANDLE, resolver, null(), &mut report) };
    let no_out =
        unsafe { platform_wallet_sync_key_exchanges(NULL_HANDLE, resolver, store, null_mut()) };
    assert_eq!(
        no_resolver.code,
        PlatformWalletFFIResultCode::ErrorNullPointer
    );
    assert_eq!(no_store.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    assert_eq!(no_out.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    // A refusal before the out-parameter is checked leaves it as the caller set it.
    assert_eq!(report.entries_read, 9);

    let no_wallet =
        unsafe { platform_wallet_sync_key_exchanges(NULL_HANDLE, resolver, store, &mut report) };
    assert_eq!(no_wallet.code, PlatformWalletFFIResultCode::NotFound);
    assert_eq!(report, KeyExchangeSyncReportFFI::default());

    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

#[test]
fn should_forget_the_wrapping_key_of_a_wallet_it_holds_only() {
    let (_manager, handle) = wallet(false);

    let held = platform_wallet_forget_key_exchange_wrapping_key(handle);
    // Nothing held is nothing to drop: a host locks whether or not a sync ran.
    let again = platform_wallet_forget_key_exchange_wrapping_key(handle);
    PLATFORM_WALLET_STORAGE.remove(handle);
    let gone = platform_wallet_forget_key_exchange_wrapping_key(handle);

    assert_eq!(held.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(again.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(gone.code, PlatformWalletFFIResultCode::NotFound);
}

/// A wallet callback runs inside the runtime, where an export that blocks on it would panic
/// (an abort on iOS): each is refused before it blocks, with its output in its empty form.
#[test]
fn should_refuse_a_sync_or_a_list_called_inside_the_runtime() {
    let (_manager, handle) = wallet(true);
    let resolver = test_mnemonic_resolver() as usize;
    let store = locked_store() as usize;

    let (synced, listed) = runtime().block_on(async move {
        tokio::task::spawn_blocking(move || {
            let mut report = KeyExchangeSyncReportFFI::default();
            let mut array = KeyExchangeArrayFFI::empty();
            let synced = unsafe {
                platform_wallet_sync_key_exchanges(
                    handle,
                    resolver as *mut MnemonicResolverHandle,
                    store as *const KeyExchangeSecretStoreHandle,
                    &mut report,
                )
            };
            let listed =
                unsafe { platform_wallet_get_key_exchanges(handle, OWNER.as_ptr(), &mut array) };
            assert!(array.items.is_null());
            (synced.code, listed.code)
        })
        .await
        .expect("the blocking task")
    });

    assert_eq!(synced, PlatformWalletFFIResultCode::ErrorWalletOperation);
    assert_eq!(listed, PlatformWalletFFIResultCode::ErrorWalletOperation);
    PLATFORM_WALLET_STORAGE.remove(handle);
    unsafe {
        dash_sdk_key_exchange_secret_store_destroy(store as *mut KeyExchangeSecretStoreHandle);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver as *mut MnemonicResolverHandle);
    }
}

#[cfg(feature = "shielded")]
mod send {
    use platform_wallet::{KeyExchangeSent, PlatformWalletError};

    use super::*;
    use crate::shielded_send::map_spend_result;

    fn sent() -> KeyExchangeSent {
        KeyExchangeSent {
            exchange_id: [0xee; 32],
            bucket: 201,
            initiator_key_id: 3,
            recipient_key_id: 6,
        }
    }

    #[test]
    fn should_say_whether_a_sent_exchange_is_proved() {
        let proved = KeyExchangeSentFFI::from(&KeyExchangeSendOutcome::Proved(sent()));
        let not_yet = KeyExchangeSentFFI::from(&KeyExchangeSendOutcome::NotYetProved(sent()));

        assert_eq!(
            proved,
            KeyExchangeSentFFI {
                initiator_key_id: 3,
                recipient_key_id: 6,
                bucket: 201,
                proved: true,
            }
        );
        assert_eq!(
            not_yet,
            KeyExchangeSentFFI {
                proved: false,
                ..proved
            }
        );
    }

    #[test]
    fn should_refuse_a_send_with_a_null_pointer_or_an_unknown_manager() {
        let resolver = test_mnemonic_resolver();
        let store = locked_store();
        let wallet_id = [7u8; 32];
        let mut out = KeyExchangeSentFFI {
            bucket: 9,
            ..Default::default()
        };
        let send = |wallet_id: *const u8,
                    resolver: *mut MnemonicResolverHandle,
                    store: *const KeyExchangeSecretStoreHandle,
                    recipient: *const u8,
                    out: *mut KeyExchangeSentFFI| unsafe {
            platform_wallet_manager_send_key_exchange(
                NULL_HANDLE,
                wallet_id,
                resolver,
                store,
                0,
                OWNER.as_ptr(),
                recipient,
                out,
            )
        };

        for refused in [
            send(null(), resolver, store, OTHER.as_ptr(), &mut out),
            send(
                wallet_id.as_ptr(),
                null_mut(),
                store,
                OTHER.as_ptr(),
                &mut out,
            ),
            send(
                wallet_id.as_ptr(),
                resolver,
                null(),
                OTHER.as_ptr(),
                &mut out,
            ),
            send(
                wallet_id.as_ptr(),
                resolver,
                store,
                OTHER.as_ptr(),
                null_mut(),
            ),
        ] {
            assert_eq!(refused.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(out.bucket, 9);

        let no_recipient = send(wallet_id.as_ptr(), resolver, store, null(), &mut out);
        assert_ne!(no_recipient.code, PlatformWalletFFIResultCode::Success);
        let no_manager = send(
            wallet_id.as_ptr(),
            resolver,
            store,
            OTHER.as_ptr(),
            &mut out,
        );
        assert_eq!(
            no_manager.code,
            PlatformWalletFFIResultCode::ErrorInvalidHandle
        );
        assert_eq!(out, KeyExchangeSentFFI::default());

        unsafe {
            dash_sdk_key_exchange_secret_store_destroy(store);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }

    /// A send called inside the runtime is refused before it blocks: a plain refusal, never the
    /// spend guard's "may have been sent".
    #[test]
    fn should_refuse_a_send_called_inside_the_runtime() {
        let resolver = test_mnemonic_resolver() as usize;
        let store = locked_store() as usize;

        let result = runtime().block_on(async move {
            tokio::task::spawn_blocking(move || {
                let wallet_id = [7u8; 32];
                let mut out = KeyExchangeSentFFI::default();
                let result = unsafe {
                    platform_wallet_manager_send_key_exchange(
                        NULL_HANDLE,
                        wallet_id.as_ptr(),
                        resolver as *mut MnemonicResolverHandle,
                        store as *const KeyExchangeSecretStoreHandle,
                        0,
                        OWNER.as_ptr(),
                        OTHER.as_ptr(),
                        &mut out,
                    )
                };
                (result.code, result.payment_delivery)
            })
            .await
            .expect("the blocking task")
        });

        assert_eq!(result.0, PlatformWalletFFIResultCode::ErrorWalletOperation);
        assert_ne!(result.1, PlatformWalletFFIPaymentDelivery::MaybeSent);
        unsafe {
            dash_sdk_key_exchange_secret_store_destroy(store as *mut KeyExchangeSecretStoreHandle);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver as *mut MnemonicResolverHandle);
        }
    }

    /// A refusal the wallet made before it paid keeps the code and the class the blanket
    /// conversion gives it through the send's result mapping, which otherwise folds an error it
    /// does not name into `ErrorWalletOperation`.
    #[test]
    fn should_keep_a_key_exchange_refusal_its_own_code_and_class() {
        // Every refusal the send's mapping names: one it dropped would fold into
        // `ErrorWalletOperation` without failing to compile.
        let refusals: [fn() -> PlatformWalletError; 18] = [
            || PlatformWalletError::IdentityLookupFailed {
                identity_id: Identifier::from(OWNER),
                source: dash_sdk::Error::Generic("the node did not answer".to_string()),
            },
            || PlatformWalletError::KeyExchangeNoShieldedFunds { account: 0 },
            || PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account: 0 },
            || PlatformWalletError::KeyExchangeSigningKeyMissing {
                identity: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeSigningKeyNotHeld {
                identity: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeRecipientKeyMissing {
                recipient: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeRecipientNotFound {
                recipient: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeRecipientKeysUnsettled {
                recipient: Identifier::from(OTHER),
                keys_read: 4,
                more_keys: false,
            },
            || PlatformWalletError::KeyExchangeProofStale {
                identity: Identifier::from(OTHER),
                proved_at_height: 9,
            },
            || PlatformWalletError::KeyExchangeSameIdentity,
            || PlatformWalletError::KeyExchangePending {
                recipient: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeAlreadyEstablished {
                counterparty: Identifier::from(OTHER),
            },
            || PlatformWalletError::KeyExchangeScanBehind { entries_left: 4 },
            || PlatformWalletError::KeyExchangeNotSealed("no".to_string()),
            || PlatformWalletError::KeyExchangeKeyNoLongerInForce {
                identity: Identifier::from(OTHER),
                key_id: 6,
            },
            || PlatformWalletError::KeyExchangeSigningTurnedOff { off_since_ms: 5 },
            || PlatformWalletError::KeyExchangeSigningCutOffStale {
                proved_at_height: 9,
                needed_height: 10,
            },
            || PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed {
                source: dash_sdk::Error::Generic("switch transport failed".into()),
            },
        ];
        for refusal in refusals {
            let display = refusal().to_string();
            let retryable = refusal().is_retryable();
            let expected = PlatformWalletFFIResult::from(refusal());

            let result = map_spend_result(Err(refusal()), "key exchange");

            assert_eq!(result.code, expected.code, "{display}");
            assert_eq!(message(&result), display);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{display}"
            );
            assert_eq!(result.retryable, retryable, "{display}");
        }
    }
}
