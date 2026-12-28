//! Core snapshot restoration through SQLite reopen and real manager hydration.

use crate::common;

use std::sync::Arc;

use dashcore::{Network, OutPoint, TxOut, Txid};
#[cfg(feature = "shielded")]
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::error::Error as KeyWalletError;
#[cfg(feature = "shielded")]
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::Seed;
use key_wallet::{
    account::AccountType,
    managed_account::address_pool::{AddressPool, AddressState, KeySource},
    wallet::{initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet},
};
use platform_wallet::{
    changeset::{
        AccountAddressPoolEntry, AccountRegistrationEntry, CoreChangeSet, PersistenceCapabilities,
        PlatformWalletChangeSet, PlatformWalletPersistence, ProviderKeyAccountEntry,
        ProviderKeyExtendedPubKey, WalletMetadataEntry,
    },
    events::EventHandler,
    wallet::provider_key_at_index::{
        derive_platform_node_public_keys, populate_platform_node_pool,
    },
    PlatformEventHandler, PlatformWalletManager,
};
#[cfg(feature = "shielded")]
use platform_wallet::{
    changeset::{AssetLockChangeSet, AssetLockEntry},
    test_support::funded_wallet_manager,
    wallet::{
        asset_lock::{AssetLockFunding, AssetLockOperationContext},
        shielded::CachedOrchardProver,
    },
    AssetLockStatus, PlatformWalletError,
};
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig, WalletStorageError};

struct NoopHandler;
impl EventHandler for NoopHandler {}
impl PlatformEventHandler for NoopHandler {}

fn registration(wallet: &Wallet, info: &ManagedWalletInfo) -> PlatformWalletChangeSet {
    let mut provider = Vec::new();
    if let Some(account) = wallet
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
    {
        provider.push(ProviderKeyAccountEntry {
            account_type: AccountType::ProviderOperatorKeys,
            extended_public_key: ProviderKeyExtendedPubKey::Bls(account.bls_public_key.clone()),
        });
    }
    if let Some(account) = wallet
        .accounts
        .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
    {
        provider.push(ProviderKeyAccountEntry {
            account_type: AccountType::ProviderPlatformKeys,
            extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
                account.ed25519_public_key.clone(),
            ),
        });
    }
    let mut pools = Vec::new();
    for account in info.accounts.all_accounts() {
        let managed = account.managed_account_type();
        for pool in managed.address_pools() {
            if !pool.addresses().is_empty() {
                pools.push(AccountAddressPoolEntry {
                    account_type: managed.to_account_type(),
                    pool_type: pool.pool_type(),
                    addresses: pool.addresses().values().cloned().collect(),
                });
            }
        }
    }
    PlatformWalletChangeSet {
        wallet_metadata: Some(WalletMetadataEntry {
            network: Network::Testnet,
            wallet_group_id: [0; 32],
            birth_height: 1,
        }),
        account_registrations: wallet
            .accounts
            .all_accounts()
            .into_iter()
            .map(|account| AccountRegistrationEntry {
                account_type: account.account_type,
                account_xpub: account.account_xpub,
            })
            .collect(),
        provider_key_account_registrations: provider,
        account_address_pools: pools,
        ..Default::default()
    }
}

async fn manager(persister: SqlitePersister) -> PlatformWalletManager<SqlitePersister> {
    let manager = PlatformWalletManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        ),
        Arc::new(persister),
        Arc::new(NoopHandler),
    );
    manager
        .load_from_persistor()
        .await
        .expect("manager hydration");
    manager
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restore_funding_indices_and_reserved_addresses_before_handing_out_keys() {
    let mut wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    wallet
        .add_account(
            AccountType::IdentityTopUp {
                registration_index: ChildIndex::new_const(7),
            },
            None,
        )
        .unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let platform_keys =
        platform_wallet::wallet::provider_key_at_index::derive_platform_node_public_keys(
            &wallet,
            Network::Testnet,
            3,
        )
        .unwrap();
    platform_wallet::wallet::provider_key_at_index::populate_platform_node_pool(
        &mut info,
        &platform_keys,
        Network::Testnet,
    )
    .unwrap();
    let mut expected = Vec::new();
    for mut account in info.accounts.all_accounts_mut() {
        let account_type = account.managed_account_type().to_account_type();
        let source = wallet.key_source_for_account(account_type);
        let source = source.can_derive().then_some(&source);
        for pool in account.managed_account_type_mut().address_pools_mut() {
            let reserved_index = if let Some(source) = source {
                pool.generate_addresses(40, source).unwrap();
                for index in 0..40 {
                    assert!(mark_index_used(pool, index));
                }
                let reserved = reserve_next(pool, source, 12345);
                pool.address_index(&reserved).unwrap()
            } else {
                if pool.addresses().is_empty() {
                    continue;
                }
                assert!(mark_index_used(pool, 0));
                reserve_index(pool, 1, 12345);
                1
            };
            expected.push((
                account_type,
                pool.pool_type(),
                pool.addresses().clone(),
                reserved_index,
                pool.highest_used(),
            ));
        }
    }
    for required in [
        AccountType::IdentityRegistration,
        AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(7),
        },
        AccountType::IdentityTopUpNotBoundToIdentity,
        AccountType::IdentityInvitation,
        AccountType::AssetLockAddressTopUp,
        AccountType::AssetLockShieldedAddressTopUp,
        AccountType::ProviderPlatformKeys,
        AccountType::ProviderOperatorKeys,
    ] {
        assert!(
            expected
                .iter()
                .any(|(account, _, _, _, _)| *account == required),
            "missing required role {required:?}"
        );
    }
    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    drop(persister);
    let manager = manager(SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap()).await;
    let wm = manager.wallet_manager_arc();
    let mut wm = wm.write().await;
    let restored = wm.get_wallet_info_mut(&wallet.wallet_id).unwrap();
    for (account_type, pool_type, addresses, reserved_index, highest_used) in expected {
        let source = wallet.key_source_for_account(account_type);
        let source = source.can_derive().then_some(&source);
        let mut accounts = restored.core_wallet.accounts.all_accounts_mut();
        let account = accounts
            .iter_mut()
            .find(|account| account.managed_account_type().to_account_type() == account_type)
            .unwrap();
        let mut pools = account.managed_account_type_mut().address_pools_mut();
        let pool = pools
            .iter_mut()
            .find(|pool| pool.pool_type() == pool_type)
            .unwrap();
        for (index, expected) in addresses {
            let actual = pool
                .addresses()
                .get(&index)
                .expect("persisted beyond-gap address");
            assert_eq!(
                actual.state, expected.state,
                "{account_type:?} {pool_type:?} #{index}"
            );
            assert_eq!(actual.address, expected.address);
            assert_eq!(actual.path, expected.path);
            assert_eq!(actual.public_key, expected.public_key);
        }
        assert_eq!(
            pool.addresses()[&reserved_index].state,
            AddressState::Reserved { at: 12345 }
        );
        assert_eq!(
            pool.highest_used(),
            highest_used,
            "{account_type:?} {pool_type:?}"
        );
        if let Some(source) = source {
            let next = pool.next_unused(source).unwrap();
            assert!(
                pool.address_index(&next).unwrap() > reserved_index,
                "must not reuse funded or handed-out keys"
            );
        }
    }
    drop(wm);
    assert!(manager.shutdown().await.all_clean());
}

#[test]
fn should_advertise_full_core_wallet_restore() {
    let (persister, _tmp, _path) = common::fresh_persister();
    assert!(persister
        .persistence_capabilities()
        .contains(PersistenceCapabilities::WALLET_RESTORE));
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restore_a_drain_minimum_after_reopening_sqlite() {
    let (source, wallet_id, _, _) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (persister, _tmp, path) = common::fresh_persister();
    let snapshot = {
        let source = source.read().await;
        registration(
            source.get_wallet(&wallet_id).unwrap(),
            &source.get_wallet_info(&wallet_id).unwrap().core_wallet,
        )
    };
    persister.store(wallet_id, snapshot).unwrap();
    let transaction = dashcore::Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let out_point = OutPoint::new(transaction.txid(), 0);
    for minimum in [Some(55_972_000), None, Some(1)] {
        let entry = AssetLockEntry {
            platform_address_recipients: None,
            out_point,
            transaction: transaction.clone(),
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount_duffs: 220_112,
            status: AssetLockStatus::Built,
            proof: None,
            operation_id: Some([7; 16]),
            shielded_recipient: Some([9; 43]),
            identity_recipient: None,
            minimum_recipient_credits: minimum,
        };
        let mut locks = AssetLockChangeSet::default();
        locks.asset_locks.insert(out_point, entry);
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    asset_locks: Some(locks),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    drop(persister);
    let restored = manager(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap()).await;
    let wallet = restored.get_wallet(&wallet_id).await.unwrap();
    let locks = wallet.asset_locks().list_tracked_locks().await;
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].out_point, out_point);
    assert_eq!(locks[0].minimum_recipient_credits, Some(55_972_000));
    assert!(restored.shutdown().await.all_clean());
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_wallet_drain_without_durable_operation_evidence() {
    let (source, wallet_id, _, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (persister, tmp, _) = common::fresh_persister();
    let snapshot = {
        let source = source.read().await;
        let wallet = source.get_wallet(&wallet_id).unwrap();
        let info = &source.get_wallet_info(&wallet_id).unwrap().core_wallet;
        let mut snapshot = registration(wallet, info);
        snapshot.core = Some(CoreChangeSet {
            new_utxos: info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .values()
                .cloned()
                .collect(),
            ..Default::default()
        });
        snapshot
    };
    persister.store(wallet_id, snapshot).unwrap();
    let persister = Arc::new(persister);
    let manager = PlatformWalletManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        ),
        Arc::clone(&persister),
        Arc::new(NoopHandler),
    );
    manager.load_from_persistor().await.unwrap();
    manager
        .configure_shielded(tmp.path().join("shielded.db"))
        .await
        .unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let changes_before = persister.lock_conn_for_test().total_changes();
    let assert_missing_evidence = |error| {
        assert!(
            matches!(error, PlatformWalletError::Persistence(message) if message.contains("asset_lock_operation_ids"))
        );
    };
    assert_missing_evidence(
        wallet
            .asset_locks()
            .wallet_drain_operation_status([7; 16])
            .await
            .unwrap_err(),
    );
    assert_missing_evidence(
        wallet
            .shielded_fund_from_asset_lock(
                &coordinator,
                AssetLockFunding::DrainWalletBalance {
                    minimum_recipient_credits: None,
                    account_index: 0,
                    minimum_lock_duffs: None,
                    operation: Arc::new(AssetLockOperationContext::new([7; 16])),
                },
                Vec::new(),
                &signer,
                &CachedOrchardProver,
                None,
                0,
                None,
                None,
                None,
            )
            .await
            .unwrap_err(),
    );
    assert_eq!(
        persister.lock_conn_for_test().total_changes(),
        changes_before
    );
    assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
    assert!(manager.shutdown().await.all_clean());
}

/// A wallet is loaded inside its own read transaction, so a writer on
/// another connection cannot change the rows that load sees mid-load.
///
/// Timing is deterministic, not slept for: SQLite calls the authorizer while
/// it compiles a statement, so the write is made from inside the load's own
/// `core_utxos` read, after the transaction has already read other rows.
#[test]
fn should_load_a_wallet_from_one_snapshot_while_another_connection_writes() {
    use rusqlite::hooks::{AuthAction, Authorization};
    use std::sync::Mutex;

    const CONCURRENT_WRITE: &str = "UPDATE core_sync_state SET synced_height = 200";

    let (persister, _tmp, path) = common::fresh_persister();
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let mut cs = registration(&wallet, &info);
    cs.core = Some(CoreChangeSet {
        synced_height: Some(100),
        ..Default::default()
    });
    persister.store(wallet.wallet_id, cs).unwrap();
    let synced_height = |persister: &SqlitePersister| {
        persister.load().unwrap().wallets[&wallet.wallet_id]
            .wallet_info
            .metadata
            .synced_height
    };

    let writer = rusqlite::Connection::open(&path).unwrap();
    // Fail at once instead of waiting out the default busy handler.
    writer.busy_timeout(std::time::Duration::ZERO).unwrap();
    // The authorizer swallows panics, so the outcome is asserted outside it.
    let attempt: Arc<Mutex<Option<rusqlite::Result<usize>>>> = Arc::new(Mutex::new(None));
    let attempt_callback = Arc::clone(&attempt);
    persister
        .lock_conn_for_test()
        .authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Read {
                    table_name: "core_utxos",
                    ..
                }
            ) {
                let mut attempt = attempt_callback.lock().unwrap();
                if attempt.is_none() {
                    *attempt = Some(writer.execute(CONCURRENT_WRITE, []));
                }
            }
            Authorization::Allow
        }))
        .unwrap();

    assert_eq!(
        synced_height(&persister),
        100,
        "one wallet load must see one snapshot"
    );
    {
        // Scoped: the authorizer takes this lock again on the next load.
        let attempt = attempt.lock().unwrap();
        let attempt = attempt
            .as_ref()
            .expect("the load must read core_utxos, which triggers the write");
        assert!(
            matches!(attempt, Ok(1)),
            "a write on another connection must land during a read-only load, got {attempt:?}"
        );
    }

    // Control: the next load reads the write, so the value above was the
    // load's snapshot, not an inert statement.
    assert_eq!(synced_height(&persister), 200);
}

/// A failure while rebuilding a wallet reaches the caller as the storage
/// error that caused it: Strict returns it typed, and Recovery names it as
/// the dropped wallet's cause rather than an anonymous `backend`.
/// A store whose only wallet has platform-node pool rows carrying a
/// well-formed BLS key, on the account that only ever holds EdDSA keys.
fn store_with_wrong_curve_platform_node_keys() -> (tempfile::TempDir, std::path::PathBuf, [u8; 32])
{
    let (persister, tmp, path) = common::fresh_persister();
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let platform_keys =
        platform_wallet::wallet::provider_key_at_index::derive_platform_node_public_keys(
            &wallet,
            Network::Testnet,
            3,
        )
        .unwrap();
    platform_wallet::wallet::provider_key_at_index::populate_platform_node_pool(
        &mut info,
        &platform_keys,
        Network::Testnet,
    )
    .unwrap();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    let rewritten = persister
        .lock_conn_for_test()
        .execute(
            "UPDATE core_address_pool SET key_type = 2, public_key = zeroblob(48) \
             WHERE account_type = 'provider_platform'",
            [],
        )
        .unwrap();
    assert_eq!(rewritten, platform_keys.len());
    (tmp, path, wallet.wallet_id)
}

/// A typed cause rarely names its wallet, and under Strict the load returns
/// that cause as it is: the log is where the wallet is named.
#[test]
#[tracing_test::traced_test]
fn should_log_which_wallet_a_strict_load_could_not_rebuild() {
    let (_tmp, path, wallet_id) = store_with_wrong_curve_platform_node_keys();
    let wallet = hex::encode(wallet_id);
    assert!(!logs_contain(&wallet), "the fixture must not name it first");

    let error = SqlitePersister::open(SqlitePersisterConfig::new(&path))
        .unwrap()
        .load()
        .expect_err("a wrong-curve key must fail");
    assert!(
        !error.to_string().contains(&wallet),
        "the error itself does not name the wallet: {error}"
    );
    for field in [wallet.as_str(), "error_kind=\"blob_decode\""] {
        assert!(logs_contain(field), "missing from the log: {field}");
    }
}

#[test]
fn should_attribute_a_platform_node_pool_failure_to_its_typed_cause() {
    use platform_wallet::changeset::PersistenceError;
    use platform_wallet_storage::{LoadPolicy, WalletStorageError};

    let (_tmp, path, wallet_id) = store_with_wrong_curve_platform_node_keys();

    let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    let error = strict.load().expect_err("a wrong-curve key must fail");
    let PersistenceError::Backend { source, .. } = error else {
        panic!("expected a backend error, got {error:?}")
    };
    assert!(
        matches!(
            source.downcast_ref::<WalletStorageError>(),
            Some(WalletStorageError::BlobDecode { reason })
                if *reason == "provider platform pool row does not carry an EdDSA public key"
        ),
        "the platform-node pool reader's own error must survive: {source:?}"
    );
    drop(strict);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .unwrap();
    let state = recovery.load().expect("recovery isolates the wallet");
    assert!(!state.wallets.contains_key(&wallet_id));
    assert_eq!(
        recovery
            .last_load_degradation()
            .wallets_degraded
            .get(&wallet_id)
            .copied(),
        Some("blob_decode")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_reject_malformed_pool_keys_with_typed_source_before_manager_hydration() {
    use platform_wallet::changeset::PersistenceError;
    use platform_wallet_storage::WalletStorageError;

    let (persister, _tmp, path) = common::fresh_persister();
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let info = ManagedWalletInfo::from_wallet(&wallet, 1);
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    persister.lock_conn_for_test().execute(
        "UPDATE core_address_pool SET public_key = X'00' WHERE account_type = 'identity_invitation'",
        [],
    ).unwrap();
    drop(persister);
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let error = persister
        .load()
        .expect_err("invalid key must fail the full snapshot");
    let PersistenceError::Backend { source, .. } = error else {
        panic!("typed backend error")
    };
    assert!(source.downcast_ref::<WalletStorageError>().is_some());
    let manager = PlatformWalletManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap(),
        ),
        Arc::new(persister),
        Arc::new(NoopHandler),
    );
    assert!(manager.load_from_persistor().await.is_err());
    assert!(manager
        .wallet_manager_arc()
        .read()
        .await
        .get_wallet_info(&wallet.wallet_id)
        .is_none());
    assert!(manager.shutdown().await.all_clean());
}

fn with_pool<R>(
    info: &mut ManagedWalletInfo,
    account_type: AccountType,
    pool_type: key_wallet::managed_account::address_pool::AddressPoolType,
    edit: impl FnOnce(&mut key_wallet::managed_account::address_pool::AddressPool) -> R,
) -> R {
    let mut accounts = info.accounts.all_accounts_mut();
    let account = accounts
        .iter_mut()
        .find(|account| account.managed_account_type().to_account_type() == account_type)
        .expect("account");
    let mut pools = account.managed_account_type_mut().address_pools_mut();
    let pool = pools
        .iter_mut()
        .find(|pool| pool.pool_type() == pool_type)
        .expect("pool");
    edit(pool)
}

fn account_key_source(wallet: &Wallet, account_type: AccountType) -> KeySource {
    let source = wallet.key_source_for_account(account_type);
    assert!(source.can_derive(), "account keys");
    source
}

/// Hand out the next unused address of `pool`, reserved at `at`.
fn reserve_next(pool: &mut AddressPool, source: &KeySource, at: u64) -> dashcore::Address {
    let address = pool.next_unused(source).unwrap();
    assert!(pool.reserve(&address, at));
    address
}

/// Reserve the already derived address at `index`.
fn reserve_index(pool: &mut AddressPool, index: u32, at: u64) {
    let address = pool.address_at_index(index).expect("a derived index");
    assert!(pool.reserve(&address, at));
}

/// Mark the already derived address at `index` used; whether it flipped.
fn mark_index_used(pool: &mut AddressPool, index: u32) -> bool {
    let address = pool.address_at_index(index).expect("a derived index");
    pool.mark_used(&address)
}

/// Persists a wallet shaped by `prepare` next to a healthy sibling, runs the
/// statement `prepare` returns against the first wallet's rows (`?1` is its
/// id), and asserts the load's verdict: Strict returns the typed storage
/// error, Recovery drops that wallet alone and names the cause.
fn assert_pool_corruption_is_typed_and_isolated(
    prepare: impl FnOnce(&Wallet, &mut ManagedWalletInfo) -> String,
    reason: &str,
) {
    use platform_wallet_storage::WalletStorageError;

    assert_wallet_corruption_is_isolated(
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap(),
        prepare,
        |error| matches!(error, WalletStorageError::BlobDecode { reason: actual } if *actual == reason),
        "blob_decode",
        reason,
    );
}

/// `prepare` edits the sick wallet before it is stored and returns the SQL
/// that damages exactly one of its rows (`?1` is the wallet id). Strict must
/// then fail with an error `strict` accepts; Recovery must drop that wallet
/// alone, as `degraded_as`, and keep the healthy one beside it.
fn assert_wallet_corruption_is_isolated(
    sick: Wallet,
    prepare: impl FnOnce(&Wallet, &mut ManagedWalletInfo) -> String,
    strict: impl Fn(&platform_wallet_storage::WalletStorageError) -> bool,
    degraded_as: &str,
    expectation: &str,
) {
    use platform_wallet::changeset::PersistenceError;
    use platform_wallet_storage::{LoadPolicy, WalletStorageError};

    let (persister, _tmp, path) = common::fresh_persister();
    let mut sick_info = ManagedWalletInfo::from_wallet(&sick, 1);
    let corruption = prepare(&sick, &mut sick_info);
    persister
        .store(sick.wallet_id, registration(&sick, &sick_info))
        .unwrap();
    let healthy =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    persister
        .store(
            healthy.wallet_id,
            registration(&healthy, &ManagedWalletInfo::from_wallet(&healthy, 1)),
        )
        .unwrap();
    let rewritten = persister
        .lock_conn_for_test()
        .execute(&corruption, [sick.wallet_id.as_slice()])
        .unwrap();
    assert_eq!(
        rewritten, 1,
        "{expectation}: the fixture must rewrite exactly one row"
    );
    drop(persister);

    let opened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    let error = match opened.load() {
        Ok(_) => panic!("Strict must refuse the row: {expectation}"),
        Err(error) => error,
    };
    let PersistenceError::Backend { source, .. } = error else {
        panic!("expected a backend error, got {error:?}")
    };
    assert!(
        source
            .downcast_ref::<WalletStorageError>()
            .is_some_and(&strict),
        "expected `{expectation}`, got {source:?}"
    );
    drop(opened);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .unwrap();
    let state = recovery.load().expect("recovery isolates the wallet");
    assert!(state.wallets.contains_key(&healthy.wallet_id));
    assert!(
        !state.wallets.contains_key(&sick.wallet_id),
        "Recovery must not return the wallet: {expectation}"
    );
    let degradation = recovery.last_load_degradation();
    assert_eq!(degradation.wallets_degraded.len(), 1);
    assert_eq!(
        degradation.wallets_degraded.get(&sick.wallet_id).copied(),
        Some(degraded_as),
        "{expectation}"
    );
}

/// Past the freshly derived window there is no derived entry to compare a
/// persisted row with, yet the row's address is what the wallet would hand
/// out. It has to match the account's own derivation there too.
#[test]
fn should_reject_a_pool_row_beyond_the_derived_window_that_its_account_cannot_derive() {
    use key_wallet::managed_account::address_pool::AddressPoolType;

    assert_pool_corruption_is_typed_and_isolated(
        |wallet, info| {
            let account_type = AccountType::IdentityInvitation;
            let source = account_key_source(wallet, account_type);
            let deep = with_pool(info, account_type, AddressPoolType::Absent, |pool| {
                pool.generate_addresses(40, &source).unwrap();
                pool.highest_generated().unwrap()
            });
            // A well-formed P2PKH script and a correctly sized key that are
            // not this account's child at that index.
            format!(
                "UPDATE core_address_pool \
                 SET script = X'76a914{}88ac', public_key = X'02{}' \
                 WHERE wallet_id = ?1 AND account_type = 'identity_invitation' \
                   AND address_index = {deep}",
                "42".repeat(20),
                "11".repeat(32),
            )
        },
        "core pool row conflicts with its derived address or key",
    );
}

/// Pool snapshots are not rewritten when an address is funded, so a row can
/// say "available" while `core_utxos` holds a coin on it. Past the freshly
/// derived window nothing anchors that address until the persisted pool is
/// restored, and the reuse guard has to reach it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_hand_out_a_funded_address_restored_beyond_the_derived_window() {
    use key_wallet::account::StandardAccountType;
    use key_wallet::managed_account::address_pool::AddressPoolType;

    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let source = account_key_source(&wallet, account_type);
    let (funded, funded_index) =
        with_pool(&mut info, account_type, AddressPoolType::External, |pool| {
            // Hand out, without funding, more addresses than one gap window.
            for _ in 0..pool.gap_limit() + 10 {
                reserve_next(pool, &source, 12345);
            }
            let funded = pool.next_unused(&source).unwrap();
            let index = pool.address_index(&funded).unwrap();
            assert_eq!(index, pool.gap_limit() + 10);
            (funded, index)
        });
    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    // A coin with no transaction record: history replay cannot mark it.
    persister
        .store(
            wallet.wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    new_utxos: vec![key_wallet::Utxo::new(
                        OutPoint::new(Txid::from_byte_array([9; 32]), 0),
                        TxOut {
                            value: 50_000,
                            script_pubkey: funded.script_pubkey(),
                        },
                        funded.clone(),
                        100,
                        false,
                    )],
                    synced_height: Some(100),
                    last_processed_height: Some(100),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let manager = manager(SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap()).await;
    let wm = manager.wallet_manager_arc();
    let mut wm = wm.write().await;
    let restored = &mut wm
        .get_wallet_info_mut(&wallet.wallet_id)
        .unwrap()
        .core_wallet;
    with_pool(restored, account_type, AddressPoolType::External, |pool| {
        assert_eq!(
            pool.addresses()[&funded_index].state,
            AddressState::Used,
            "a funded address must come back used"
        );
        assert_ne!(
            pool.next_unused(&source).unwrap(),
            funded,
            "a funded address must not be handed out again"
        );
    });
    drop(wm);
    assert!(manager.shutdown().await.all_clean());
}

/// A row filed under a pool its account does not have is read by no pool, so
/// the reservation it carries would vanish from a load that reports success.
#[test]
fn should_reject_a_pool_row_filed_under_a_pool_its_account_does_not_have() {
    use key_wallet::managed_account::address_pool::AddressPoolType;

    assert_pool_corruption_is_typed_and_isolated(
        |wallet, info| {
            let account_type = AccountType::IdentityInvitation;
            let source = account_key_source(wallet, account_type);
            with_pool(info, account_type, AddressPoolType::Absent, |pool| {
                reserve_next(pool, &source, 12345);
            });
            "UPDATE core_address_pool SET pool_type = 0 \
             WHERE wallet_id = ?1 AND account_type = 'identity_invitation' \
               AND reserved_at IS NOT NULL"
                .to_string()
        },
        "core pool row names a pool its account does not have",
    );
}

/// Two contacts share an account label, index and key class; only the
/// identity pair tells their stored pools apart. They are given different
/// states at the same indices, so a row read under the wrong contact shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restore_each_dashpay_contact_pool_under_its_own_identity_pair() {
    use key_wallet::managed_account::address_pool::AddressPoolType;

    let contact = |friend: u8| AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: [0x21; 32],
        friend_identity_id: [friend; 32],
    };
    let mut wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    for friend in [0x31, 0x32] {
        wallet.add_account(contact(friend), None).unwrap();
    }
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let mut expected = Vec::new();
    for (friend, funded, reserved_at) in [(0x31, true, 111), (0x32, false, 222)] {
        let account_type = contact(friend);
        let source = account_key_source(&wallet, account_type);
        let addresses = with_pool(&mut info, account_type, AddressPoolType::Absent, |pool| {
            if funded {
                let first = pool.next_unused(&source).unwrap();
                assert!(pool.mark_used(&first));
            }
            reserve_next(pool, &source, reserved_at);
            pool.addresses().clone()
        });
        expected.push((account_type, addresses));
    }
    let state_at = |contact: usize, index: u32| expected[contact].1[&index].state;
    assert_eq!(state_at(0, 0), AddressState::Used);
    assert_eq!(state_at(0, 1), AddressState::Reserved { at: 111 });
    assert_eq!(state_at(1, 0), AddressState::Reserved { at: 222 });
    assert_eq!(state_at(1, 1), AddressState::Available);
    assert_ne!(expected[0].1[&0].address, expected[1].1[&0].address);

    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    drop(persister);
    let manager = manager(SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap()).await;
    let wm = manager.wallet_manager_arc();
    let mut wm = wm.write().await;
    let restored = &mut wm
        .get_wallet_info_mut(&wallet.wallet_id)
        .unwrap()
        .core_wallet;
    for (account_type, addresses) in expected {
        with_pool(restored, account_type, AddressPoolType::Absent, |pool| {
            for (index, expected) in &addresses {
                let actual = pool.addresses().get(index).expect("stored contact address");
                assert_eq!(actual.state, expected.state, "{account_type:?} #{index}");
                assert_eq!(
                    actual.address, expected.address,
                    "{account_type:?} #{index}"
                );
                assert_eq!(actual.path, expected.path, "{account_type:?} #{index}");
                assert_eq!(actual.public_key, expected.public_key);
            }
        });
    }
    drop(wm);
    assert!(manager.shutdown().await.all_clean());
}

#[test]
fn should_restore_used_and_reserved_dashpay_external_pool_without_degradation() {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet_storage::LoadPolicy;

    let account_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [0x21; 32],
        friend_identity_id: [0x31; 32],
    };
    let mut wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    wallet.add_account(account_type, None).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let source = account_key_source(&wallet, account_type);
    let expected = with_pool(&mut info, account_type, AddressPoolType::Absent, |pool| {
        let used = pool.next_unused(&source).unwrap();
        assert!(pool.mark_used(&used));
        reserve_next(pool, &source, 12345);
        pool.addresses().clone()
    });
    assert_eq!(expected[&0].state, AddressState::Used);
    assert_eq!(expected[&1].state, AddressState::Reserved { at: 12345 });

    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    drop(persister);
    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .unwrap();
        let mut state = persister.load().unwrap();
        let restored = &mut state
            .wallets
            .get_mut(&wallet.wallet_id)
            .unwrap()
            .wallet_info;
        with_pool(restored, account_type, AddressPoolType::Absent, |pool| {
            for (index, expected) in &expected {
                let actual = pool.addresses().get(index).expect("stored contact address");
                assert_eq!(actual.state, expected.state);
                assert_eq!(actual.address, expected.address);
                assert_eq!(actual.path, expected.path);
                assert_eq!(actual.public_key, expected.public_key);
            }
        });
        let degradation = persister.last_load_degradation();
        assert!(!degradation.degraded, "{policy:?}: {degradation:?}");
    }
}

/// A stored key of another curve than its account's.
#[test]
fn should_reject_a_pool_row_whose_key_type_is_not_its_accounts() {
    assert_pool_corruption_is_typed_and_isolated(
        |_, _| {
            "UPDATE core_address_pool SET key_type = 2, public_key = zeroblob(48) \
             WHERE wallet_id = ?1 AND account_type = 'identity_invitation' AND address_index = 0"
                .to_string()
        },
        "core pool key type does not match its account",
    );
}

/// A stored address the account derives differently at that index.
#[test]
fn should_reject_a_pool_row_whose_address_is_not_the_derived_one() {
    assert_pool_corruption_is_typed_and_isolated(
        |_, _| {
            format!(
                "UPDATE core_address_pool SET script = X'76a914{}88ac' \
                 WHERE wallet_id = ?1 AND account_type = 'identity_invitation' \
                   AND address_index = 0",
                "42".repeat(20),
            )
        },
        "core pool row conflicts with its derived address or key",
    );
}

/// A stored key the account derives differently at that index, under the
/// right address.
#[test]
fn should_reject_a_pool_row_whose_key_is_not_the_derived_one() {
    assert_pool_corruption_is_typed_and_isolated(
        |_, _| {
            format!(
                "UPDATE core_address_pool SET public_key = X'02{}' \
                 WHERE wallet_id = ?1 AND account_type = 'identity_invitation' \
                   AND address_index = 0",
                "11".repeat(32),
            )
        },
        "core pool row conflicts with its derived address or key",
    );
}

/// The platform-node pool is hardened, so its rows cannot be re-derived and
/// are trusted as stored. One address filed at two indices is the
/// contradiction that can still be caught there: the pool refuses it.
#[test]
#[tracing_test::traced_test]
fn should_reject_a_platform_node_address_stored_at_two_indices() {
    use key_wallet::error::Error as KeyWalletError;
    use platform_wallet_storage::WalletStorageError;

    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let wallet_id = hex::encode(wallet.wallet_id);
    assert_wallet_corruption_is_isolated(
        wallet,
        |wallet, info| {
            let keys =
                platform_wallet::wallet::provider_key_at_index::derive_platform_node_public_keys(
                    wallet,
                    Network::Testnet,
                    3,
                )
                .unwrap();
            platform_wallet::wallet::provider_key_at_index::populate_platform_node_pool(
                info,
                &keys,
                Network::Testnet,
            )
            .unwrap();
            "UPDATE core_address_pool SET script = ( \
                 SELECT script FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'provider_platform' \
                   AND address_index = 0) \
             WHERE wallet_id = ?1 AND account_type = 'provider_platform' AND address_index = 1"
                .to_string()
        },
        |error| {
            matches!(
                error,
                WalletStorageError::AccountRecordInvalid {
                    e: KeyWalletError::InvalidParameter(reason)
                } if reason.ends_with("is already stored at another index")
            )
        },
        "account_record_invalid",
        "one platform-node address at two indices",
    );
    logs_assert(|lines| {
        let coordinates = [
            format!("wallet_id={wallet_id}"),
            "account_type=ProviderPlatformKeys".to_string(),
            "pool_type=AbsentHardened".to_string(),
            "address_index=1".to_string(),
        ];
        let reported = lines
            .iter()
            .filter(|line| {
                line.contains("provider platform pool row refused")
                    && coordinates
                        .iter()
                        .all(|coordinate| line.contains(coordinate))
            })
            .count();
        if reported == 2 {
            Ok(())
        } else {
            Err(format!(
                "expected row coordinates under Strict and Recovery; got {reported}"
            ))
        }
    });
}

/// The pool restore must reject a keyless row whose address is already
/// stored with a key at another hardened index, in either index order.
#[test]
fn should_reject_a_keyless_pool_address_stored_at_two_derivation_indices() {
    // Typed at index 0, keyless at index 1.
    assert_pool_corruption_is_typed_and_isolated(
        |wallet, info| {
            let keys = derive_platform_node_public_keys(wallet, Network::Testnet, 1).unwrap();
            populate_platform_node_pool(info, &keys, Network::Testnet).unwrap();
            "INSERT INTO core_address_pool \
                 (wallet_id, account_type, account_index, key_class, user_identity_id, \
                  friend_identity_id, pool_type, address_index, script, used, public_key, key_type) \
             SELECT wallet_id, account_type, account_index, key_class, user_identity_id, \
                    friend_identity_id, pool_type, 1, script, 0, NULL, NULL \
             FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_type = 'provider_platform' AND address_index = 0"
                .to_string()
        },
        "core pool address has multiple derivation indices",
    );

    // Keyless at index 0, typed at index 1.
    assert_pool_corruption_is_typed_and_isolated(
        |wallet, info| {
            let keys = derive_platform_node_public_keys(wallet, Network::Testnet, 2).unwrap();
            populate_platform_node_pool(info, &keys, Network::Testnet).unwrap();
            "UPDATE core_address_pool \
             SET script = ( \
                     SELECT script FROM core_address_pool \
                     WHERE wallet_id = ?1 AND account_type = 'provider_platform' \
                       AND address_index = 1), \
                 public_key = NULL, \
                 key_type = NULL \
             WHERE wallet_id = ?1 AND account_type = 'provider_platform' AND address_index = 0"
                .to_string()
        },
        "core pool address has multiple derivation indices",
    );
}

/// An invalid hardened child index (`1 << 31`) on a typed platform-node row
/// must be rejected through the shared insert and log its row coordinates,
/// even when the row also carries a negative or non-integer reservation
/// timestamp.
#[test]
#[tracing_test::traced_test]
fn should_report_row_coordinates_for_invalid_hardened_platform_node_index() {
    const INVALID_INDEX: u32 = 1 << 31;

    for reserved_at_sql in ["NULL", "-1", "'not-a-timestamp'"] {
        let wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let wallet_id = hex::encode(wallet.wallet_id);
        assert_wallet_corruption_is_isolated(
            wallet,
            |wallet, info| {
                let keys = derive_platform_node_public_keys(wallet, Network::Testnet, 1).unwrap();
                populate_platform_node_pool(info, &keys, Network::Testnet).unwrap();
                format!(
                    "UPDATE core_address_pool \
                     SET address_index = {INVALID_INDEX}, reserved_at = {reserved_at_sql} \
                     WHERE wallet_id = ?1 AND account_type = 'provider_platform' \
                       AND address_index = 0"
                )
            },
            |error| {
                matches!(
                    error,
                    WalletStorageError::AccountRecordInvalid {
                        e: KeyWalletError::Bip32(_)
                    }
                )
            },
            "account_record_invalid",
            &format!(
                "invalid hardened child index on typed platform-node row (reserved_at={reserved_at_sql})"
            ),
        );
        logs_assert(|lines| {
            let coordinates = [
                format!("wallet_id={wallet_id}"),
                "account_type=ProviderPlatformKeys".to_string(),
                "pool_type=AbsentHardened".to_string(),
                format!("address_index={INVALID_INDEX}"),
            ];
            let reported = lines
                .iter()
                .filter(|line| {
                    line.contains("provider platform pool row refused")
                        && coordinates
                            .iter()
                            .all(|coordinate| line.contains(coordinate))
                })
                .count();
            if reported == 2 {
                Ok(())
            } else {
                Err(format!(
                    "reserved_at={reserved_at_sql}: expected row coordinates under Strict and Recovery; got {reported}"
                ))
            }
        });
    }
}

/// A platform-node row filed under other account coordinates belongs to no
/// account this wallet rebuilds. Importing it into the platform-node pool
/// would bring its key back without its reservation, so it is left out and
/// the reservation is reported as not taken back.
#[test]
fn should_not_import_a_platform_node_row_filed_under_another_account() {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet_storage::{LoadPolicy, LoadSite};

    const RESERVED: u32 = 1;
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let keys = platform_wallet::wallet::provider_key_at_index::derive_platform_node_public_keys(
        &wallet,
        Network::Testnet,
        3,
    )
    .unwrap();
    platform_wallet::wallet::provider_key_at_index::populate_platform_node_pool(
        &mut info,
        &keys,
        Network::Testnet,
    )
    .unwrap();
    with_pool(
        &mut info,
        AccountType::ProviderPlatformKeys,
        AddressPoolType::AbsentHardened,
        |pool| {
            reserve_index(pool, RESERVED, 12345);
        },
    );
    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    let moved = persister
        .lock_conn_for_test()
        .execute(
            "UPDATE core_address_pool SET account_index = 1 \
             WHERE wallet_id = ?1 AND account_type = 'provider_platform' \
               AND address_index = ?2",
            rusqlite::params![wallet.wallet_id.as_slice(), RESERVED],
        )
        .unwrap();
    assert_eq!(moved, 1);
    drop(persister);

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .unwrap();
        let mut state = persister
            .load()
            .unwrap_or_else(|e| panic!("{policy:?}: the wallet still loads: {e:?}"));
        assert_eq!(
            persister
                .last_load_degradation()
                .by_site
                .get(&LoadSite::UnrestoredPoolReservation),
            Some(&1),
            "{policy:?}: the reservation left behind is reported"
        );
        let restored = &mut state
            .wallets
            .get_mut(&wallet.wallet_id)
            .expect("wallet")
            .wallet_info;
        with_pool(
            restored,
            AccountType::ProviderPlatformKeys,
            AddressPoolType::AbsentHardened,
            |pool| {
                assert!(
                    !pool.addresses().contains_key(&RESERVED),
                    "{policy:?}: the foreign row must not become an available key"
                );
                assert_eq!(pool.addresses().len(), keys.len() - 1, "{policy:?}");
            },
        );
    }
}

/// A pool the wallet has really grown past the discovery ceiling is stored
/// row for row by the writer, and has to load again.
#[test]
fn should_restore_a_correctly_derived_pool_deeper_than_the_discovery_ceiling() {
    use key_wallet::managed_account::address_pool::AddressPoolType;

    const DEEPEST: u32 = 10_001;
    let account_type = AccountType::IdentityInvitation;
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let source = account_key_source(&wallet, account_type);
    let reserved = with_pool(&mut info, account_type, AddressPoolType::Absent, |pool| {
        let derived = pool.highest_generated().map_or(0, |highest| highest + 1);
        pool.generate_addresses(DEEPEST + 1 - derived, &source)
            .unwrap();
        assert_eq!(pool.highest_generated(), Some(DEEPEST));
        reserve_index(pool, DEEPEST, 12345);
        pool.addresses()[&DEEPEST].clone()
    });
    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    drop(persister);

    let mut state = SqlitePersister::open(SqlitePersisterConfig::new(path))
        .unwrap()
        .load()
        .expect("a pool the writer accepted must load");
    let restored = &mut state
        .wallets
        .get_mut(&wallet.wallet_id)
        .expect("wallet")
        .wallet_info;
    with_pool(restored, account_type, AddressPoolType::Absent, |pool| {
        let actual = &pool.addresses()[&DEEPEST];
        assert_eq!(actual.state, AddressState::Reserved { at: 12345 });
        assert_eq!(actual.address, reserved.address);
        assert_eq!(actual.path, reserved.path);
    });
}

/// A reserved row whose account coordinates match no account of the wallet
/// is read by no pool. Outside the one-time funding accounts the row cannot
/// say whether it is damaged or belongs to an account the wallet no longer
/// rebuilds, so the load keeps the wallet and reports the reservation it
/// could not take back.
#[test]
fn should_report_a_reservation_that_no_restored_pool_takes_back() {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet_storage::{LoadPolicy, LoadSite};

    let (persister, _tmp, path) = common::fresh_persister();
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let mut reserved = Vec::new();
    for account_type in [
        AccountType::ProviderOwnerKeys,
        AccountType::ProviderVotingKeys,
    ] {
        let source = account_key_source(&wallet, account_type);
        reserved.push(with_pool(
            &mut info,
            account_type,
            AddressPoolType::Absent,
            |pool| {
                let address = reserve_next(pool, &source, 12345);
                pool.address_index(&address).unwrap()
            },
        ));
    }
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    persister.load().unwrap();
    assert_eq!(
        persister
            .last_load_degradation()
            .by_site
            .get(&LoadSite::UnrestoredPoolReservation),
        None,
        "every reservation of an intact store is taken back"
    );
    // A provider key account's key class is always zero.
    let rewritten = persister
        .lock_conn_for_test()
        .execute(
            "UPDATE core_address_pool SET key_class = 1 \
             WHERE wallet_id = ?1 AND account_type = 'provider_owner' \
               AND reserved_at IS NOT NULL",
            [wallet.wallet_id.as_slice()],
        )
        .unwrap();
    assert_eq!(rewritten, 1);
    drop(persister);

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .unwrap();
        let mut state = persister
            .load()
            .expect("an unmatched reservation must not fail the wallet");
        assert_eq!(
            persister
                .last_load_degradation()
                .by_site
                .get(&LoadSite::UnrestoredPoolReservation),
            Some(&1),
            "{policy:?}: the lost reservation is counted, the restored one is not"
        );
        let restored = &mut state
            .wallets
            .get_mut(&wallet.wallet_id)
            .expect("the wallet still loads")
            .wallet_info;
        let state_of = |restored: &mut ManagedWalletInfo, account_type, index| {
            with_pool(restored, account_type, AddressPoolType::Absent, |pool| {
                pool.addresses()[&index].state
            })
        };
        assert_eq!(
            state_of(restored, AccountType::ProviderOwnerKeys, reserved[0]),
            AddressState::Available,
            "{policy:?}: this is the loss the counter reports"
        );
        assert_eq!(
            state_of(restored, AccountType::ProviderVotingKeys, reserved[1]),
            AddressState::Reserved { at: 12345 },
        );
    }
}

/// The saved pool's own `Used` rows have to drive the gap refill the load
/// runs for used addresses: a coin past the saved window, with no transaction
/// record and no pool row, is only derived by that refill.
#[test]
fn should_refill_the_gap_window_past_a_used_address_restored_from_its_pool_row() {
    use key_wallet::account::StandardAccountType;
    use key_wallet::managed_account::address_pool::AddressPoolType;

    const USED: u32 = 20;
    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let source = account_key_source(&wallet, account_type);
    let (funded, funded_index, gap) =
        with_pool(&mut info, account_type, AddressPoolType::External, |pool| {
            let gap = pool.gap_limit();
            assert_eq!(pool.highest_generated(), Some(gap - 1));
            assert!(USED < gap);
            // Past the saved window and past the discovery horizon, but inside
            // the gap window of the used address.
            let funded_index = gap + 15;
            assert!(funded_index <= USED + gap);
            let mut deeper = pool.clone();
            deeper
                .generate_addresses(funded_index + 1 - gap, &source)
                .unwrap();
            let funded = deeper.addresses()[&funded_index].address.clone();
            // Saved as used, through the initial window only.
            assert!(mark_index_used(pool, USED));
            (funded, funded_index, gap)
        });
    let (persister, _tmp, path) = common::fresh_persister();
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    // A coin with no transaction record: history replay cannot mark it.
    persister
        .store(
            wallet.wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    new_utxos: vec![key_wallet::Utxo::new(
                        OutPoint::new(Txid::from_byte_array([9; 32]), 0),
                        TxOut {
                            value: 50_000,
                            script_pubkey: funded.script_pubkey(),
                        },
                        funded.clone(),
                        100,
                        false,
                    )],
                    synced_height: Some(100),
                    last_processed_height: Some(100),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let mut state = SqlitePersister::open(SqlitePersisterConfig::new(path))
        .unwrap()
        .load()
        .unwrap();
    let restored = &mut state
        .wallets
        .get_mut(&wallet.wallet_id)
        .expect("wallet")
        .wallet_info;
    assert_eq!(restored.balance.total(), 50_000);
    with_pool(restored, account_type, AddressPoolType::External, |pool| {
        assert!(
            pool.highest_generated() >= Some(USED + gap),
            "the window past the used address must be derived, got {:?}",
            pool.highest_generated()
        );
        assert_eq!(
            pool.addresses()[&funded_index].state,
            AddressState::Used,
            "a funded address must come back used"
        );
        assert_ne!(
            pool.next_unused(&source).unwrap(),
            funded,
            "a funded address must not be handed out again"
        );
    });
}

/// The accounts whose keys fund one asset lock each, with the label their
/// pool rows are stored under. The top-up account is the one with an account
/// index of its own.
fn one_time_funding_accounts() -> [(AccountType, &'static str); 6] {
    [
        (AccountType::IdentityRegistration, "identity_registration"),
        (
            AccountType::IdentityTopUp {
                registration_index: ChildIndex::new_const(3),
            },
            "identity_topup",
        ),
        (
            AccountType::IdentityTopUpNotBoundToIdentity,
            "identity_topup_unbound",
        ),
        (AccountType::IdentityInvitation, "identity_invitation"),
        (
            AccountType::AssetLockAddressTopUp,
            "asset_lock_address_topup",
        ),
        (
            AccountType::AssetLockShieldedAddressTopUp,
            "asset_lock_shielded_topup",
        ),
    ]
}

/// A wallet holding `account_type`, which a default wallet lacks only for the
/// on-demand top-up account.
fn wallet_with_funding_account(account_type: AccountType) -> Wallet {
    let mut wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    if matches!(account_type, AccountType::IdentityTopUp { .. }) {
        wallet.add_account(account_type, None).unwrap();
    }
    wallet
}

/// Burn the first two one-time keys of `account_type` the way the asset-lock
/// builder does, or burn the first and only reserve the second.
fn burn_two_funding_keys(info: &mut ManagedWalletInfo, account_type: AccountType, reserve: bool) {
    use key_wallet::managed_account::address_pool::AddressPoolType;

    with_pool(info, account_type, AddressPoolType::Absent, |pool| {
        assert!(mark_index_used(pool, 0));
        if reserve {
            reserve_index(pool, 1, 12345);
        } else {
            assert!(mark_index_used(pool, 1));
        }
    });
}

/// The index the asset-lock builder would fund its next credit output from.
fn next_funding_index(info: &mut ManagedWalletInfo, account_type: AccountType) -> u32 {
    let mut accounts = info.accounts.all_accounts_mut();
    let account = accounts
        .iter_mut()
        .find(|account| account.managed_account_type().to_account_type() == account_type)
        .expect("funding account");
    let pool = account
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .next()
        .expect("funding pool");
    pool.addresses()
        .values()
        .find(|info| info.is_available())
        .expect("an unused funding key")
        .index
}

/// Damage the row of a burned (or only reserved) one-time funding key with
/// `damage`, for every such account, and expect the wallet not to load.
fn assert_damaged_one_time_funding_row_fails_the_wallet(
    damage: &str,
    reserve: bool,
    only: impl Fn(&AccountType) -> bool,
    strict: impl Fn(&platform_wallet_storage::WalletStorageError) -> bool + Copy,
) {
    for (account_type, label) in one_time_funding_accounts() {
        if !only(&account_type) {
            continue;
        }
        assert_wallet_corruption_is_isolated(
            wallet_with_funding_account(account_type),
            |_, info| {
                burn_two_funding_keys(info, account_type, reserve);
                format!(
                    "UPDATE core_address_pool SET {damage} \
                     WHERE wallet_id = ?1 AND account_type = '{label}' AND address_index = 1"
                )
            },
            strict,
            "blob_decode",
            &format!("{label}: {damage} (reserved: {reserve})"),
        );
    }
}

fn is_blob_decode(
    expected: &'static str,
) -> impl Fn(&platform_wallet_storage::WalletStorageError) -> bool + Copy {
    move |error| {
        matches!(
            error,
            platform_wallet_storage::WalletStorageError::BlobDecode { reason } if *reason == expected
        )
    }
}

/// A one-time funding key is handed to someone else: an invitation exports
/// it. Its pool row is the only record that it is gone, so a wallet that
/// cannot take such a row back must not load, or the same key funds the next
/// asset lock too. Here the row's account coordinates match no account.
#[test]
fn should_refuse_a_wallet_whose_one_time_funding_key_row_matches_no_account() {
    let unmatched = is_blob_decode("one-time funding key row matches no restored account");
    for reserve in [false, true] {
        assert_damaged_one_time_funding_row_fails_the_wallet(
            "key_class = 1",
            reserve,
            |_| true,
            unmatched,
        );
    }
    // The top-up account is the one whose account index tells accounts apart.
    assert_damaged_one_time_funding_row_fails_the_wallet(
        "account_index = account_index + 1",
        false,
        |account| matches!(account, AccountType::IdentityTopUp { .. }),
        unmatched,
    );
}

/// The row sits under the right account, but above the derivation budget of
/// its pool.
#[test]
fn should_refuse_a_wallet_whose_one_time_funding_key_row_lies_beyond_the_derivation_budget() {
    assert_damaged_one_time_funding_row_fails_the_wallet(
        "address_index = 2147483647",
        false,
        |_| true,
        is_blob_decode("one-time funding key row could not be restored"),
    );
}

/// The row's script is not an address. On a used row that already fails
/// Strict in the used-address reader; Recovery tolerates it there, and must
/// still not return the wallet.
#[test]
fn should_refuse_a_wallet_whose_one_time_funding_key_row_has_an_unreadable_script() {
    assert_damaged_one_time_funding_row_fails_the_wallet(
        "script = X'6a'",
        false,
        |_| true,
        |error| {
            matches!(
                error,
                platform_wallet_storage::WalletStorageError::AddressDecode { .. }
            )
        },
    );
    // A reserved row is not read by the used-address reader at all.
    assert_damaged_one_time_funding_row_fails_the_wallet(
        "script = X'6a'",
        true,
        |_| true,
        is_blob_decode("one-time funding key row could not be restored"),
    );
}

/// The control for the refusals above: burned and reserved one-time keys of
/// an intact store come back as they were, and the next key is a new one.
#[test]
fn should_load_intact_one_time_funding_key_rows_and_hand_out_the_next_key() {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet_storage::LoadPolicy;

    for (account_type, label) in one_time_funding_accounts() {
        for reserve in [false, true] {
            let (persister, _tmp, path) = common::fresh_persister();
            let wallet = wallet_with_funding_account(account_type);
            let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
            burn_two_funding_keys(&mut info, account_type, reserve);
            persister
                .store(wallet.wallet_id, registration(&wallet, &info))
                .unwrap();
            drop(persister);

            for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
                let mut state = SqlitePersister::open(
                    SqlitePersisterConfig::new(&path).with_load_policy(policy),
                )
                .unwrap()
                .load()
                .unwrap_or_else(|error| panic!("{label}, {policy:?}: {error}"));
                let restored = &mut state
                    .wallets
                    .get_mut(&wallet.wallet_id)
                    .unwrap_or_else(|| panic!("{label}, {policy:?}: wallet dropped"))
                    .wallet_info;
                let second = if reserve {
                    AddressState::Reserved { at: 12345 }
                } else {
                    AddressState::Used
                };
                with_pool(restored, account_type, AddressPoolType::Absent, |pool| {
                    assert_eq!(pool.addresses()[&0].state, AddressState::Used, "{label}");
                    assert_eq!(pool.addresses()[&1].state, second, "{label}");
                });
                assert_eq!(next_funding_index(restored, account_type), 2, "{label}");
            }
        }
    }
}

/// A burned one-time key is restored on its own pool, so an intact store
/// loads clean: its used address is not also routed to a funds account it
/// does not belong to, where it would be counted as an orphaned owner and an
/// address that account's key cannot derive.
#[test]
fn should_load_burned_one_time_funding_keys_without_reporting_degradation() {
    use platform_wallet_storage::LoadPolicy;

    for (account_type, label) in one_time_funding_accounts() {
        let (persister, _tmp, path) = common::fresh_persister();
        let wallet = wallet_with_funding_account(account_type);
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
        burn_two_funding_keys(&mut info, account_type, false);
        persister
            .store(wallet.wallet_id, registration(&wallet, &info))
            .unwrap();
        drop(persister);

        for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
            let persister =
                SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                    .unwrap();
            persister
                .load()
                .unwrap_or_else(|error| panic!("{label}, {policy:?}: {error}"));
            let degradation = persister.last_load_degradation();
            assert!(
                !degradation.degraded,
                "{label}, {policy:?}: an intact store reported {:?}",
                degradation.by_site
            );
        }
    }
}

/// The limit of that guarantee. The row is the only record that a key was
/// burned: once the row itself is gone nothing in the store says so, the
/// wallet loads, and the key is handed out again.
#[test]
fn should_hand_out_again_a_one_time_funding_key_whose_row_was_deleted() {
    let account_type = AccountType::IdentityInvitation;
    let (persister, _tmp, path) = common::fresh_persister();
    let wallet = wallet_with_funding_account(account_type);
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    burn_two_funding_keys(&mut info, account_type, false);
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    let deleted = persister
        .lock_conn_for_test()
        .execute(
            "DELETE FROM core_address_pool \
             WHERE account_type = 'identity_invitation' AND address_index = 1",
            [],
        )
        .unwrap();
    assert_eq!(deleted, 1);
    drop(persister);

    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let mut state = persister
        .load()
        .expect("nothing left in the store contradicts the wallet");
    let restored = &mut state
        .wallets
        .get_mut(&wallet.wallet_id)
        .unwrap()
        .wallet_info;
    assert_eq!(next_funding_index(restored, account_type), 1);
}

/// `v4.2` registered both Standard variants under the label `standard`. That
/// label lives in the account registration; the pool rows of such a store
/// carry the split label, so the account gets its pools back.
#[test]
fn should_restore_pools_of_a_standard_account_registered_under_the_legacy_label() {
    use key_wallet::account::StandardAccountType;
    use key_wallet::managed_account::address_pool::AddressPoolType;

    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let (persister, _tmp, path) = common::fresh_persister();
    let wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let source = account_key_source(&wallet, account_type);
    let reserved = with_pool(&mut info, account_type, AddressPoolType::External, |pool| {
        reserve_next(pool, &source, 12345)
    });
    persister
        .store(wallet.wallet_id, registration(&wallet, &info))
        .unwrap();
    {
        let conn = persister.lock_conn_for_test();
        let relabelled = conn
            .execute(
                "UPDATE account_registrations SET account_type = 'standard' \
                 WHERE account_type = 'standard_bip44'",
                [],
            )
            .unwrap();
        assert_eq!(relabelled, 1);
        let legacy_pool_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM core_address_pool WHERE account_type = 'standard'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(legacy_pool_rows, 0, "no writer files a pool row under it");
    }
    drop(persister);

    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let mut state = persister.load().expect("a v4.2-labelled account loads");
    assert!(!persister.last_load_degradation().degraded);
    let restored = &mut state
        .wallets
        .get_mut(&wallet.wallet_id)
        .unwrap()
        .wallet_info;
    with_pool(restored, account_type, AddressPoolType::External, |pool| {
        assert_eq!(
            pool.addresses()[&pool.address_index(&reserved).unwrap()].state,
            AddressState::Reserved { at: 12345 }
        );
    });
}

#[test]
fn should_refuse_a_standard_reservation_under_a_nonzero_key_class() {
    use key_wallet::account::StandardAccountType;
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet_storage::WalletStorageError;

    const REASON: &str = "standard reservation has a nonzero key class";
    for (standard_account_type, label) in [
        (StandardAccountType::BIP32Account, "standard_bip32"),
        (StandardAccountType::BIP44Account, "standard_bip44"),
    ] {
        let account = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type,
        };
        for pool_type in [AddressPoolType::External, AddressPoolType::Internal] {
            let mut sick =
                Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default)
                    .unwrap();
            if sick.accounts.account_of_type(account).is_none() {
                sick.add_account(account, None).unwrap();
            }
            assert_wallet_corruption_is_isolated(
                sick,
                |wallet, info| {
                    with_pool(info, account, pool_type, |pool| {
                        reserve_next(pool, &account_key_source(wallet, account), 1000)
                    });
                    format!(
                        "UPDATE core_address_pool SET key_class = 1
                         WHERE wallet_id = ?1 AND account_type = '{label}' AND key_class = 0
                           AND used = 0 AND reserved_at = 1000"
                    )
                },
                |error| matches!(error, WalletStorageError::BlobDecode { reason } if *reason == REASON),
                "blob_decode",
                REASON,
            );
        }
    }
}

const EXTERNAL_CONTACT: AccountType = AccountType::DashpayExternalAccount {
    index: ChildIndex::ZERO,
    user_identity_id: [1; 32],
    friend_identity_id: [2; 32],
};

fn contact_wallet(seed: u8, options: WalletAccountCreationOptions) -> Wallet {
    let mut wallet = Wallet::from_seed(Seed::new([seed; 64]), Network::Testnet, options).unwrap();
    wallet.add_account(EXTERNAL_CONTACT, None).unwrap();
    wallet
}

fn contact_coin(address: &dashcore::Address) -> key_wallet::Utxo {
    key_wallet::Utxo::new(
        OutPoint::new(Txid::from_byte_array([9; 32]), 0),
        TxOut {
            value: 50_000,
            script_pubkey: address.script_pubkey(),
        },
        address.clone(),
        100,
        false,
    )
}

fn reopen_rotated_contact(policy: platform_wallet_storage::LoadPolicy) {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

    let pair = EXTERNAL_CONTACT;
    let old = contact_wallet(1, WalletAccountCreationOptions::None);
    let mut info = ManagedWalletInfo::from_wallet(&old, 1);
    let stale = with_pool(&mut info, pair, AddressPoolType::Absent, |pool| {
        pool.generate_addresses(1, &account_key_source(&old, pair))
            .unwrap();
        assert!(mark_index_used(pool, 10));
        pool.address_at_index(10).unwrap()
    });
    let mut snapshot = registration(&old, &info);
    for row in &mut snapshot.account_address_pools[0].addresses {
        row.public_key = None;
    }
    let coin = contact_coin(&stale);
    let outpoint = coin.outpoint;
    snapshot.core = Some(CoreChangeSet {
        new_utxos: vec![coin],
        ..Default::default()
    });

    let current = contact_wallet(2, WalletAccountCreationOptions::Default);
    let source = account_key_source(&current, pair);
    let mut info = ManagedWalletInfo::from_wallet(&current, 1);
    with_pool(&mut info, pair, AddressPoolType::Absent, |pool| {
        for index in 0..10 {
            reserve_index(pool, index, 1000);
        }
    });
    let (db, _dir, path) = common::fresh_persister();
    db.store(current.wallet_id, snapshot).unwrap();
    db.store(current.wallet_id, registration(&current, &info))
        .unwrap();
    let tail_row = |db: &SqlitePersister| {
        db.lock_conn_for_test()
            .query_row(
                "SELECT * FROM core_address_pool WHERE wallet_id = ?1
                 AND account_type = 'dashpay_external' AND address_index = 10",
                [current.wallet_id.as_slice()],
                |row| {
                    (0..row.as_ref().column_count())
                        .map(|column| row.get::<_, rusqlite::types::Value>(column))
                        .collect::<rusqlite::Result<Vec<_>>>()
                },
            )
            .unwrap()
    };
    let before = tail_row(&db);
    drop(db);

    let db =
        SqlitePersister::open(SqlitePersisterConfig::new(path).with_load_policy(policy)).unwrap();
    let mut state = db.load().expect("a rotated external contact must load");
    let restored = &mut state
        .wallets
        .get_mut(&current.wallet_id)
        .expect("recovery must retain the wallet")
        .wallet_info;
    assert_eq!(tail_row(&db), before);
    with_pool(restored, pair, AddressPoolType::Absent, |pool| {
        assert_eq!(pool.address_index(&stale), None);
        let issued = reserve_next(pool, &source, 2000);
        assert_eq!(pool.address_index(&issued), Some(10));
        assert_ne!(issued, stale);
    });
    for account in restored
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|a| a.as_funds())
    {
        assert!(!account.utxos.contains_key(&outpoint));
        assert!(account.address_derivation_path(&stale).is_none());
    }
    let report = db.last_load_degradation();
    assert!(report.wallets_degraded.is_empty());
    assert_eq!(report.total, 2);
    let counts: std::collections::BTreeMap<_, _> = report
        .by_site
        .into_iter()
        .map(|(site, count)| (site.as_str(), count))
        .collect();
    assert_eq!(counts["stale_contact_pool_row"], 1);
    assert_eq!(counts["stale_contact_utxo"], 1);
}

#[test]
fn should_reopen_rotated_external_contact_under_strict() {
    reopen_rotated_contact(platform_wallet_storage::LoadPolicy::Strict);
}

#[test]
fn should_reopen_rotated_external_contact_under_recovery() {
    reopen_rotated_contact(platform_wallet_storage::LoadPolicy::Recovery);
}

#[test]
fn should_restore_a_reciprocal_receivers_coin_after_contact_key_rotation() {
    restore_reciprocal_receivers_coin(true);
}

/// The receiver's saved window ends at index 9; bounded discovery still reaches index 10.
#[test]
fn should_restore_a_reciprocal_receivers_coin_just_beyond_its_saved_window() {
    restore_reciprocal_receivers_coin(false);
}

fn restore_reciprocal_receivers_coin(receiver_covers_shared: bool) {
    use key_wallet::account::derivation::AccountDerivation;
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;
    use platform_wallet_storage::{LoadPolicy, LoadSite};

    let receiver = AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: [2; 32],
        friend_identity_id: [1; 32],
    };
    let mut wallet = contact_wallet(1, WalletAccountCreationOptions::None);
    wallet.add_account(receiver, None).unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let (shared, spent_address) = with_pool(&mut info, EXTERNAL_CONTACT, Absent, |pool| {
        pool.generate_addresses(3, &account_key_source(&wallet, EXTERNAL_CONTACT))
            .unwrap();
        assert!(mark_index_used(pool, 11)); // Only the stale pool records this use.
        (
            pool.address_at_index(10).unwrap(),
            pool.address_at_index(12).unwrap(),
        )
    });
    assert_eq!(
        wallet
            .accounts
            .account_of_type(receiver)
            .unwrap()
            .derive_address_at(Absent, 10, None)
            .unwrap(),
        shared
    );
    with_pool(&mut info, receiver, Absent, |pool| {
        if receiver_covers_shared {
            pool.generate_addresses(3, &account_key_source(&wallet, receiver))
                .unwrap();
        }
        assert_eq!(pool.address_at_index(10).is_some(), receiver_covers_shared);
    });
    let coin = contact_coin(&shared);
    let mut spent = contact_coin(&spent_address);
    spent.outpoint.vout = 1;
    let mut snapshot = registration(&wallet, &info);
    // Persist just the tail of the old contact pool alongside the receiver's full window.
    snapshot
        .account_address_pools
        .iter_mut()
        .find(|p| p.account_type == EXTERNAL_CONTACT)
        .unwrap()
        .addresses
        .retain(|row| row.index >= 10);
    snapshot.core = Some(CoreChangeSet {
        new_utxos: vec![coin.clone(), spent.clone()],
        synced_height: Some(100),
        last_processed_height: Some(100),
        ..Default::default()
    });
    let (db, _dir, path) = common::fresh_persister();
    db.store(wallet.wallet_id, snapshot).unwrap();
    let rotated = contact_wallet(2, WalletAccountCreationOptions::None);
    let mut rotation = registration(&rotated, &ManagedWalletInfo::from_wallet(&rotated, 1));
    rotation.core = Some(CoreChangeSet {
        spent_utxos: vec![spent],
        ..Default::default()
    });
    db.store(wallet.wallet_id, rotation).unwrap();
    drop(db);

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let db = SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
            .unwrap();
        let mut state = db.load().unwrap();
        let restored = &mut state
            .wallets
            .get_mut(&wallet.wallet_id)
            .unwrap()
            .wallet_info;
        assert_eq!(restored.balance.total(), coin.value());
        let receiving = restored
            .accounts
            .dashpay_receival_accounts
            .values()
            .next()
            .unwrap();
        assert!(receiving.utxos.contains_key(&coin.outpoint));
        with_pool(restored, receiver, Absent, |pool| {
            for index in [10, 11, 12] {
                assert_eq!(pool.addresses()[&index].state, AddressState::Used);
            }
        });
        let report = db.last_load_degradation();
        assert_eq!(report.by_site.get(&LoadSite::StaleContactPoolRow), Some(&3));
        assert_eq!(report.total, 3, "{:?}", report.by_site);
    }
}

/// The round that registers the outbound account of `wallet`'s contact, as the
/// wallet stores it: the account, its pool with `used` marked, and the reset.
fn contact_registration(wallet: &Wallet, used: &[u32]) -> PlatformWalletChangeSet {
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    let mut info = ManagedWalletInfo::from_wallet(wallet, 1);
    with_pool(&mut info, EXTERNAL_CONTACT, Absent, |pool| {
        for index in used {
            assert!(mark_index_used(pool, *index));
        }
    });
    let mut round = registration(wallet, &info);
    round
        .account_registrations
        .retain(|entry| entry.account_type == EXTERNAL_CONTACT);
    round
        .account_address_pools
        .retain(|pool| pool.account_type == EXTERNAL_CONTACT);
    round.provider_key_account_registrations.clear();
    round.account_pool_resets = vec![EXTERNAL_CONTACT];
    round
}

fn contact_address(wallet: &Wallet, index: u32) -> dashcore::Address {
    use key_wallet::account::derivation::AccountDerivation;
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    wallet
        .accounts
        .account_of_type(EXTERNAL_CONTACT)
        .unwrap()
        .derive_address_at(Absent, index, None)
        .unwrap()
}

/// `(script, used)` of every row of `table`, a table of contact pool rows.
fn contact_rows(db: &SqlitePersister, table: &str) -> std::collections::BTreeMap<Vec<u8>, bool> {
    db.lock_conn_for_test()
        .prepare(&format!(
            "SELECT script, used FROM {table} WHERE account_type = 'dashpay_external'"
        ))
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The rows a contact pool of `wallet` holds with `used` marked.
fn expected_rows(wallet: &Wallet, used: &[u32]) -> std::collections::BTreeMap<Vec<u8>, bool> {
    contact_registration(wallet, used).account_address_pools[0]
        .addresses
        .iter()
        .map(|info| (info.address.script_pubkey().to_bytes(), info.is_used()))
        .collect()
}

/// Without the reset the new pool was refused: its indices held the old key's rows.
#[test]
fn should_pay_a_contact_at_the_key_that_replaced_the_stored_one() {
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    let [first, second, third] =
        [1, 2, 3].map(|seed| contact_wallet(seed, WalletAccountCreationOptions::None));
    let (db, _dir, path) = common::fresh_persister();
    let wallet_id = first.wallet_id;
    db.store(
        wallet_id,
        registration(&first, &ManagedWalletInfo::from_wallet(&first, 1)),
    )
    .unwrap();
    db.store(wallet_id, contact_registration(&first, &[0, 2]))
        .unwrap();

    db.store(wallet_id, contact_registration(&second, &[1]))
        .unwrap();
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&second, &[1])
    );
    assert_eq!(
        contact_rows(&db, "core_address_pool_retired"),
        expected_rows(&first, &[0, 2])
    );

    db.store(wallet_id, contact_registration(&third, &[]))
        .unwrap();
    let mut both = expected_rows(&first, &[0, 2]);
    both.extend(expected_rows(&second, &[1]));
    assert_eq!(contact_rows(&db, "core_address_pool_retired"), both);
    drop(db);

    let db = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let mut state = db.load().unwrap();
    let restored = state.wallets.get_mut(&wallet_id).unwrap();
    assert_eq!(
        restored
            .wallet
            .accounts
            .account_of_type(EXTERNAL_CONTACT)
            .unwrap()
            .account_xpub
            .public_key,
        third
            .accounts
            .account_of_type(EXTERNAL_CONTACT)
            .unwrap()
            .account_xpub
            .public_key
    );
    with_pool(
        &mut restored.wallet_info,
        EXTERNAL_CONTACT,
        Absent,
        |pool| {
            assert_eq!(pool.address_at_index(0), Some(contact_address(&third, 0)));
            assert!(pool.addresses().values().all(|info| !info.is_used()));
        },
    );
    assert!(!db.last_load_degradation().degraded);
}

#[test]
fn should_keep_the_used_marks_of_a_contact_registered_again_under_the_same_key() {
    let wallet = contact_wallet(1, WalletAccountCreationOptions::None);
    let (db, _dir, _path) = common::fresh_persister();
    db.store(
        wallet.wallet_id,
        registration(&wallet, &ManagedWalletInfo::from_wallet(&wallet, 1)),
    )
    .unwrap();
    db.store(wallet.wallet_id, contact_registration(&wallet, &[1]))
        .unwrap();
    db.store(wallet.wallet_id, contact_registration(&wallet, &[]))
        .unwrap();
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&wallet, &[1])
    );
    assert!(contact_rows(&db, "core_address_pool_retired").is_empty());
}

#[test]
fn should_give_a_contact_that_returns_to_an_earlier_key_its_used_marks_back() {
    let [first, second] =
        [1, 2].map(|seed| contact_wallet(seed, WalletAccountCreationOptions::None));
    let (db, _dir, _path) = common::fresh_persister();
    let wallet_id = first.wallet_id;
    db.store(
        wallet_id,
        registration(&first, &ManagedWalletInfo::from_wallet(&first, 1)),
    )
    .unwrap();
    for round in [
        contact_registration(&first, &[1]),
        contact_registration(&second, &[0]),
        contact_registration(&first, &[]),
    ] {
        db.store(wallet_id, round).unwrap();
    }
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&first, &[1])
    );
    assert_eq!(
        contact_rows(&db, "core_address_pool_retired"),
        expected_rows(&second, &[0])
    );
}

/// The same key in the other form a contact can send it: derivation reads the key and
/// the chain code only.
fn in_another_form(mut round: PlatformWalletChangeSet) -> PlatformWalletChangeSet {
    let xpub = &mut round.account_registrations[0].account_xpub;
    let before = xpub.encode();
    xpub.depth = xpub.depth.wrapping_add(1);
    assert_ne!(xpub.encode(), before);
    round
}

#[test]
fn should_know_a_contact_key_again_in_another_form() {
    let [first, second] =
        [1, 2].map(|seed| contact_wallet(seed, WalletAccountCreationOptions::None));
    let (db, _dir, _path) = common::fresh_persister();
    let wallet_id = first.wallet_id;
    db.store(
        wallet_id,
        registration(&first, &ManagedWalletInfo::from_wallet(&first, 1)),
    )
    .unwrap();
    db.store(wallet_id, contact_registration(&first, &[1]))
        .unwrap();

    // Registered again: nothing is retired
    db.store(
        wallet_id,
        in_another_form(contact_registration(&first, &[])),
    )
    .unwrap();
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&first, &[1])
    );
    assert!(contact_rows(&db, "core_address_pool_retired").is_empty());

    // Returned to: retired in one form and found in the other
    db.store(wallet_id, contact_registration(&second, &[]))
        .unwrap();
    db.store(wallet_id, contact_registration(&first, &[]))
        .unwrap();
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&first, &[1])
    );
    assert_eq!(
        contact_rows(&db, "core_address_pool_retired"),
        expected_rows(&second, &[])
    );
}

/// The payment an address was reserved for may still go out after the contact replaced
/// the key, so a return to that key must not hand the address out again.
#[test]
fn should_not_hand_out_again_an_address_reserved_before_the_contact_key_was_replaced() {
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    let [first, second] =
        [1, 2].map(|seed| contact_wallet(seed, WalletAccountCreationOptions::None));
    let mut info = ManagedWalletInfo::from_wallet(&first, 1);
    with_pool(&mut info, EXTERNAL_CONTACT, Absent, |pool| {
        reserve_index(pool, 0, 12345)
    });
    let (db, _dir, _path) = common::fresh_persister();
    let wallet_id = first.wallet_id;
    db.store(wallet_id, registration(&first, &info)).unwrap();
    db.store(wallet_id, contact_registration(&second, &[]))
        .unwrap();
    db.store(wallet_id, contact_registration(&first, &[]))
        .unwrap();
    assert_eq!(
        contact_rows(&db, "core_address_pool"),
        expected_rows(&first, &[0])
    );
}

#[test]
fn should_refuse_to_replace_a_contact_key_whose_stored_registration_names_another_account() {
    let [first, second] =
        [1, 2].map(|seed| contact_wallet(seed, WalletAccountCreationOptions::None));
    let (db, _dir, _path) = common::fresh_persister();
    let wallet_id = first.wallet_id;
    db.store(
        wallet_id,
        registration(&first, &ManagedWalletInfo::from_wallet(&first, 1)),
    )
    .unwrap();
    // The row of this contact now holds the blob of another one
    db.lock_conn_for_test()
        .execute(
            "UPDATE account_registrations SET friend_identity_id = ?1 \
             WHERE account_type = 'dashpay_external'",
            [[3u8; 32].as_slice()],
        )
        .unwrap();
    let mut round = contact_registration(&second, &[]);
    let other = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [1; 32],
        friend_identity_id: [3; 32],
    };
    round.account_registrations[0].account_type = other;
    round.account_address_pools[0].account_type = other;
    round.account_pool_resets = vec![other];
    let error = db.store(wallet_id, round).unwrap_err().to_string();
    assert!(error.contains("account_registration"), "{error}");
    assert!(contact_rows(&db, "core_address_pool_retired").is_empty());
}

/// A payment to a contact who then replaced their key is still the contact's
/// money: it is in no balance, and that is no damage to report.
#[test]
fn should_keep_a_coin_at_a_replaced_contact_key_out_of_the_balance() {
    use platform_wallet_storage::LoadPolicy;

    let first = contact_wallet(1, WalletAccountCreationOptions::Default);
    let second = contact_wallet(2, WalletAccountCreationOptions::Default);
    let (db, _dir, path) = common::fresh_persister();
    let mut snapshot = registration(&first, &ManagedWalletInfo::from_wallet(&first, 1));
    let coin = contact_coin(&contact_address(&first, 0));
    snapshot.core = Some(CoreChangeSet {
        new_utxos: vec![coin.clone()],
        synced_height: Some(100),
        last_processed_height: Some(100),
        ..Default::default()
    });
    db.store(first.wallet_id, snapshot).unwrap();
    db.store(first.wallet_id, contact_registration(&second, &[]))
        .unwrap();
    drop(db);

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let db = SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
            .unwrap();
        let state = db.load().unwrap();
        let restored = &state.wallets[&first.wallet_id].wallet_info;
        assert_eq!(restored.balance.total(), 0);
        for account in restored.accounts.all_accounts() {
            if let Some(funds) = account.as_funds() {
                assert!(!funds.utxos.contains_key(&coin.outpoint));
            }
        }
        let report = db.last_load_degradation();
        assert!(!report.degraded, "{:?}", report.by_site);
    }
}

/// Two identities of one wallet can be each other's contact, so the receiving
/// account of one derives the addresses the other paid. Those stay the wallet's.
#[test]
fn should_keep_a_coin_its_own_receiving_account_derives_when_the_contact_key_is_replaced() {
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    let receiver = AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: [2; 32],
        friend_identity_id: [1; 32],
    };
    let mut first = contact_wallet(1, WalletAccountCreationOptions::None);
    first.add_account(receiver, None).unwrap();
    let coin = contact_coin(&contact_address(&first, 3));
    let mut snapshot = registration(&first, &ManagedWalletInfo::from_wallet(&first, 1));
    snapshot.core = Some(CoreChangeSet {
        new_utxos: vec![coin.clone()],
        synced_height: Some(100),
        last_processed_height: Some(100),
        ..Default::default()
    });
    let (db, _dir, path) = common::fresh_persister();
    db.store(first.wallet_id, snapshot).unwrap();
    // Only the contact's pool records that address 5 was used.
    db.store(first.wallet_id, contact_registration(&first, &[5]))
        .unwrap();
    let second = contact_wallet(2, WalletAccountCreationOptions::None);
    db.store(first.wallet_id, contact_registration(&second, &[]))
        .unwrap();
    drop(db);

    let db = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let mut state = db.load().unwrap();
    let restored = &mut state.wallets.get_mut(&first.wallet_id).unwrap().wallet_info;
    assert_eq!(restored.balance.total(), coin.value());
    with_pool(restored, receiver, Absent, |pool| {
        for index in [3, 5] {
            assert_eq!(pool.addresses()[&index].state, AddressState::Used);
        }
    });
    assert!(!db.last_load_degradation().degraded);
}

#[test]
fn should_classify_sparse_contact_rows_beyond_the_derivation_budget() {
    use key_wallet::account::derivation::AccountDerivation;
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;
    use platform_wallet_storage::LoadSite;

    let old = contact_wallet(1, WalletAccountCreationOptions::None);
    let current = contact_wallet(2, WalletAccountCreationOptions::Default);
    let info = ManagedWalletInfo::from_wallet(&current, 1);
    let mut snapshot = registration(&current, &info);
    let rows = &mut snapshot
        .account_address_pools
        .iter_mut()
        .find(|pool| pool.account_type == EXTERNAL_CONTACT)
        .unwrap()
        .addresses;
    let mut sparse = rows[0].clone();
    sparse.public_key = None;
    for (wallet, index, state) in [
        (&current, 50_000, AddressState::Available),
        (&old, 50_001, AddressState::Reserved { at: 12345 }),
    ] {
        sparse.index = index;
        sparse.address = wallet
            .accounts
            .account_of_type(EXTERNAL_CONTACT)
            .unwrap()
            .derive_address_at(Absent, index, None)
            .unwrap();
        sparse.state = state;
        rows.push(sparse.clone());
    }
    let coin = contact_coin(&sparse.address);
    snapshot.core = Some(CoreChangeSet {
        new_utxos: vec![coin.clone()],
        ..Default::default()
    });
    let (db, _dir, path) = common::fresh_persister();
    db.store(current.wallet_id, snapshot).unwrap();
    drop(db);

    let db = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let state = db.load().unwrap();
    let restored = &state.wallets[&current.wallet_id].wallet_info;
    assert_eq!(restored.balance.total(), 0);
    assert!(restored
        .accounts
        .all_funding_accounts()
        .iter()
        .all(|a| !a.utxos.contains_key(&coin.outpoint)));
    let report = db.last_load_degradation();
    assert_eq!(
        report.by_site.get(&LoadSite::PoolRowBeyondDerivationBudget),
        Some(&1)
    );
    assert_eq!(report.by_site.get(&LoadSite::StaleContactPoolRow), Some(&1));
    assert_eq!(report.by_site.get(&LoadSite::StaleContactUtxo), Some(&1));
    assert_eq!(report.total, 3, "{:?}", report.by_site);
}

#[test]
#[tracing_test::traced_test]
fn should_refuse_a_current_contact_address_stored_at_the_wrong_index() {
    for (index, reason) in [
        (
            10,
            "core pool row conflicts with its derived address or key",
        ),
        (50_000, "core pool address has multiple derivation indices"),
    ] {
        assert_wallet_corruption_is_isolated(
            contact_wallet(1, WalletAccountCreationOptions::None),
            |_, _| {
                format!("UPDATE core_address_pool SET address_index = {index}
                            WHERE wallet_id = ?1 AND account_type = 'dashpay_external' AND address_index = 1")
            },
            |error| matches!(error, WalletStorageError::BlobDecode { reason: actual } if *actual == reason),
            "blob_decode",
            reason,
        );
    }
    logs_assert(|lines| {
        let duplicate_lines: Vec<_> = lines
            .iter()
            .filter(|line| {
                line.contains("core pool row refused")
                    && line.contains("core pool address has multiple derivation indices")
            })
            .collect();
        let reported = duplicate_lines
            .iter()
            .filter(|line| line.contains("address_index=Some(50000)"))
            .count();
        if duplicate_lines.len() == 2 && reported == 2 {
            Ok(())
        } else {
            Err(format!(
                "expected duplicate refusal at address_index=Some(50000) under Strict and Recovery; got {duplicate_lines:?}"
            ))
        }
    });
}

/// A typed row is stale only when its key produces its script; a damaged script is refused.
#[test]
fn should_refuse_a_typed_contact_row_whose_script_does_not_match_its_key() {
    use key_wallet::account::derivation::AccountDerivation;
    use key_wallet::managed_account::address_pool::AddressPoolType::Absent;

    const REASON: &str = "core pool row conflicts with its derived address or key";
    let foreign = contact_wallet(3, WalletAccountCreationOptions::None)
        .accounts
        .account_of_type(EXTERNAL_CONTACT)
        .unwrap()
        .derive_address_at(Absent, 1, None)
        .unwrap();
    let script: String = foreign
        .script_pubkey()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_wallet_corruption_is_isolated(
        contact_wallet(1, WalletAccountCreationOptions::None),
        |_, _| {
            format!("UPDATE core_address_pool SET script = X'{script}'
                     WHERE wallet_id = ?1 AND account_type = 'dashpay_external' AND address_index = 1
                       AND public_key IS NOT NULL")
        },
        |error| matches!(error, platform_wallet_storage::WalletStorageError::BlobDecode { reason } if *reason == REASON),
        "blob_decode",
        REASON,
    );
}
