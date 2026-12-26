//! Every callback that names an account names it alike. A host finds the
//! stored row by the whole name, so a second spelling of one account gives it
//! a second row, and the values sent under that name miss the real one.

use super::*;
use crate::wallet_restore_types::AccountTypeTagFFI as Tag;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::WalletCoreBalance;
use platform_wallet::changeset::{CoreChangeSet, HighestUsedIndexes};

const WALLET: WalletId = [7; 32];
const NONE: [u8; 32] = [0; 32];
const USER: [u8; 32] = [0xAA; 32];
const FRIEND: [u8; 32] = [0xBB; 32];

/// The fields a host keys an account row by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Name {
    type_tag: u8,
    standard_tag: u8,
    index: u32,
    registration_index: u32,
    key_class: u32,
    identities: [[u8; 32]; 2],
}

impl From<&AccountSpecFFI> for Name {
    fn from(spec: &AccountSpecFFI) -> Self {
        Self {
            type_tag: spec.type_tag,
            standard_tag: spec.standard_tag,
            index: spec.index,
            registration_index: spec.registration_index,
            key_class: spec.key_class,
            identities: [spec.user_identity_id, spec.friend_identity_id],
        }
    }
}

/// What one round told the host, by callback. The callbacks only record: a
/// panic in an `extern "C"` function aborts the whole test process.
#[derive(Default)]
struct Host {
    names: Mutex<Vec<(&'static str, Name)>>,
    /// The accounts a load would read back from the registered names.
    read_back: Mutex<Vec<Result<AccountType, String>>>,
    /// `None` when the changeset carries no highest used address.
    external_highest_used: Mutex<Vec<Option<i32>>>,
}

unsafe fn host<'a>(context: *mut c_void) -> &'a Host {
    &*(context as *const Host)
}

unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
    0
}

unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
    0
}

unsafe extern "C" fn registrations(
    context: *mut c_void,
    _: *const u8,
    specs: *const AccountSpecFFI,
    count: usize,
) -> i32 {
    for spec in slice::from_raw_parts(specs, count) {
        host(context)
            .names
            .lock()
            .push(("registration", spec.into()));
        host(context)
            .read_back
            .lock()
            .push(account_type_from_spec(spec).map_err(|e| e.to_string()));
    }
    0
}

unsafe extern "C" fn reset_pools(
    context: *mut c_void,
    _: *const u8,
    specs: *const AccountSpecFFI,
    count: usize,
) -> i32 {
    for spec in slice::from_raw_parts(specs, count) {
        host(context).names.lock().push(("pool reset", spec.into()));
    }
    0
}

unsafe extern "C" fn address_pools(
    context: *mut c_void,
    _: *const u8,
    pools: *const AccountAddressPoolFFI,
    count: usize,
) -> i32 {
    for pool in slice::from_raw_parts(pools, count) {
        let name = Name::from(&pool.account);
        host(context).names.lock().push(("address pool", name));
    }
    0
}

unsafe extern "C" fn changeset(
    context: *mut c_void,
    _: *const u8,
    changeset: *const WalletChangeSetFFI,
) -> i32 {
    let changeset = &*changeset;
    for account in slice::from_raw_parts(changeset.accounts, changeset.accounts_count) {
        let name = Name {
            type_tag: account.type_tag as u8,
            standard_tag: account.standard_tag as u8,
            index: account.account_index,
            registration_index: account.registration_index,
            key_class: account.key_class,
            identities: [account.user_identity_id, account.friend_identity_id],
        };
        host(context).names.lock().push(("changeset", name));
        host(context).external_highest_used.lock().push(
            account
                .has_external_highest_used
                .then_some(account.external_highest_used),
        );
    }
    0
}

unsafe extern "C" fn balances(
    context: *mut c_void,
    _: *const u8,
    rows: *const AccountBalanceChangeFFI,
    count: usize,
) -> i32 {
    for row in slice::from_raw_parts(rows, count) {
        let name = Name {
            type_tag: row.type_tag as u8,
            standard_tag: row.standard_tag as u8,
            index: row.index,
            registration_index: row.registration_index,
            key_class: row.key_class,
            identities: [row.user_identity_id, row.friend_identity_id],
        };
        host(context).names.lock().push(("balance", name));
    }
    0
}

/// Store one round that registers `account_type`, sends its pool, its highest
/// used address and its balance, through the callbacks a host installs.
fn store_round(account_type: AccountType, external_highest_used: u32) -> Host {
    let host = Host::default();
    let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
        PersistenceCallbacks {
            context: &host as *const Host as *mut c_void,
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            on_persist_account_registrations_fn: Some(registrations),
            on_persist_account_address_pools_fn: Some(address_pools),
            on_persist_wallet_changeset_fn: Some(changeset),
            ..Default::default()
        },
        PersistenceCapabilities::ATOMIC_CHANGESETS,
        PersistenceExtensionCallbacks {
            reset_account_address_pools: Some(reset_pools),
            wallet_changeset_account_balances: Some(balances),
            ..Default::default()
        },
    );
    let master = ExtendedPrivKey::new_master(dashcore::Network::Testnet, &[0x42; 64])
        .expect("a master key from a fixed seed");
    persister
        .store(
            WALLET,
            PlatformWalletChangeSet {
                account_registrations: vec![AccountRegistrationEntry {
                    account_type,
                    account_xpub: ExtendedPubKey::from_priv(&master),
                }],
                account_pool_resets: vec![account_type],
                account_address_pools: vec![AccountAddressPoolEntry {
                    account_type,
                    pool_type: AddressPoolType::Absent,
                    addresses: Vec::new(),
                }],
                core: Some(CoreChangeSet {
                    account_highest_used: BTreeMap::from([(
                        account_type,
                        HighestUsedIndexes {
                            external: Some(external_highest_used),
                            internal: None,
                        },
                    )]),
                    account_balances: BTreeMap::from([(
                        account_type,
                        WalletCoreBalance::new(1, 2, 3, 4),
                    )]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("the round stores");
    host
}

/// Every account type, with the name a host stores it under. Each index is
/// different, so a value in the wrong field shows.
fn accounts_and_names() -> Vec<(AccountType, Name)> {
    let index = ChildIndex::new_const;
    let name = |tag: Tag| Name {
        type_tag: tag as u8,
        standard_tag: StandardAccountTypeTagFFI::Bip44 as u8,
        index: 0,
        registration_index: 0,
        key_class: 0,
        identities: [NONE, NONE],
    };
    vec![
        (
            AccountType::Standard {
                index: index(1),
                standard_account_type: StandardAccountType::BIP44Account,
            },
            Name {
                index: 1,
                ..name(Tag::Standard)
            },
        ),
        (
            AccountType::Standard {
                index: index(2),
                standard_account_type: StandardAccountType::BIP32Account,
            },
            Name {
                standard_tag: StandardAccountTypeTagFFI::Bip32 as u8,
                index: 2,
                ..name(Tag::Standard)
            },
        ),
        (
            AccountType::CoinJoin { index: index(3) },
            Name {
                index: 3,
                ..name(Tag::CoinJoin)
            },
        ),
        (
            AccountType::IdentityRegistration,
            name(Tag::IdentityRegistration),
        ),
        (
            AccountType::IdentityTopUp {
                registration_index: index(4),
            },
            Name {
                registration_index: 4,
                ..name(Tag::IdentityTopUp)
            },
        ),
        (
            AccountType::IdentityTopUpNotBoundToIdentity,
            name(Tag::IdentityTopUpNotBoundToIdentity),
        ),
        (
            AccountType::IdentityInvitation,
            name(Tag::IdentityInvitation),
        ),
        (
            AccountType::AssetLockAddressTopUp,
            name(Tag::AssetLockAddressTopUp),
        ),
        (
            AccountType::AssetLockShieldedAddressTopUp,
            name(Tag::AssetLockShieldedAddressTopUp),
        ),
        (
            AccountType::ProviderVotingKeys,
            name(Tag::ProviderVotingKeys),
        ),
        (AccountType::ProviderOwnerKeys, name(Tag::ProviderOwnerKeys)),
        (
            AccountType::ProviderOperatorKeys,
            name(Tag::ProviderOperatorKeys),
        ),
        (
            AccountType::ProviderPlatformKeys,
            name(Tag::ProviderPlatformKeys),
        ),
        (
            AccountType::DashpayReceivingFunds {
                index: index(5),
                user_identity_id: USER,
                friend_identity_id: FRIEND,
            },
            Name {
                index: 5,
                identities: [USER, FRIEND],
                ..name(Tag::DashpayReceivingFunds)
            },
        ),
        (
            AccountType::DashpayExternalAccount {
                index: index(6),
                user_identity_id: USER,
                friend_identity_id: FRIEND,
            },
            Name {
                index: 6,
                identities: [USER, FRIEND],
                ..name(Tag::DashpayExternalAccount)
            },
        ),
        (
            AccountType::PlatformPayment {
                account: index(7),
                key_class: index(8),
            },
            Name {
                index: 7,
                key_class: 8,
                ..name(Tag::PlatformPayment)
            },
        ),
    ]
}

#[test]
fn should_name_each_account_type_alike_in_every_callback() {
    for (account_type, name) in accounts_and_names() {
        let host = store_round(account_type, 0);
        assert_eq!(
            *host.names.lock(),
            vec![
                ("registration", name),
                ("pool reset", name),
                ("address pool", name),
                ("changeset", name),
                ("balance", name),
            ],
            "{account_type:?}"
        );
        assert_eq!(*host.read_back.lock(), vec![Ok(account_type)]);
        assert_eq!(
            *host.external_highest_used.lock(),
            vec![Some(0)],
            "{account_type:?}"
        );
    }
}

/// The fixture the Swift and Kotlin account row tests replay is what a host
/// receives for the top-up account of identity slot 1: its registration, then
/// a changeset with its highest used address.
#[test]
fn should_send_the_identity_top_up_names_the_host_tests_replay() {
    let host = store_round(
        AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(1),
        },
        5,
    );
    let names = host.names.lock();
    let name = |callback: &str| {
        let (_, name) = names
            .iter()
            .find(|(sent_by, _)| *sent_by == callback)
            .expect("the callback ran");
        serde_json::json!({
            "typeTag": name.type_tag,
            "standardTag": name.standard_tag,
            "index": name.index,
            "registrationIndex": name.registration_index,
            "keyClass": name.key_class,
        })
    };
    let mut changeset = name("changeset");
    changeset["externalHighestUsed"] = host.external_highest_used.lock()[0].into();

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../swift-sdk/SwiftTests/SwiftDashSDKTests/Fixtures/AccountRows/identity_top_up_slot_1.json"
    ))
    .expect("the fixture is JSON");
    assert_eq!(
        serde_json::json!({ "registration": name("registration"), "changeset": changeset }),
        fixture
    );
}
