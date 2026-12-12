//! Lock-ordering invariants: platform-address writers take the provider lock first and the
//! wallet-manager lock second, updating both seed and managed account under one hold.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider};
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};

use super::provider::PerAccountPlatformAddressState;
use super::test_harness::{funds_at, single_info, test_seed};
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceErrorKind, PlatformAddressBalanceEntry,
    PlatformAddressChangeSet, PlatformAddressSyncStartState, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventHandler;
use crate::test_support::doubles::NoopEventHandler;
use crate::test_support::persisters::{Gate, GatedPersister, RecordingPersister};
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

pub(super) const ACCOUNT: u32 = 0;

pub(super) type TestPersister = GatedPersister<RecordingPersister>;

/// Handle over a [`GatedPersister<RecordingPersister>`] exposing platform-address write counts,
/// reload injection, and write gating.
pub(super) struct TestStore {
    pub(super) persister: Arc<TestPersister>,
    pub(super) next_load: Arc<Mutex<Option<(WalletId, PlatformAddressSyncStartState)>>>,
}

impl TestStore {
    fn new() -> Self {
        let next_load: Arc<Mutex<Option<(WalletId, PlatformAddressSyncStartState)>>> =
            Arc::new(Mutex::new(None));
        let load_slot = Arc::clone(&next_load);
        let recording = RecordingPersister::new()
            .committing_inline()
            .attesting(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
            .loading(move || {
                let mut state = ClientStartState::default();
                if let Some((wid, stored)) = lock_unpoisoned(&load_slot).take() {
                    state.platform_addresses.insert(wid, stored);
                }
                state
            });
        Self {
            persister: Arc::new(GatedPersister::new(recording)),
            next_load,
        }
    }

    pub(super) fn address_writes(&self, wid: &WalletId) -> usize {
        self.persister
            .inner()
            .committed(wid)
            .into_iter()
            .filter(|cs| cs.platform_addresses.is_some())
            .count()
    }

    pub(super) fn last_address_write(&self, wid: &WalletId) -> Option<PlatformAddressChangeSet> {
        self.persister
            .inner()
            .committed(wid)
            .into_iter()
            .filter_map(|cs| cs.platform_addresses)
            .next_back()
    }

    pub(super) fn hand_stored_state(&self, wid: WalletId, stored: PlatformAddressSyncStartState) {
        *lock_unpoisoned(&self.next_load) = Some((wid, stored));
    }

    pub(super) fn refuse_next_address_write(&self) {
        self.persister
            .inner()
            .fail_next_store(PersistenceErrorKind::Transient);
    }

    pub(super) fn gate(&self) -> Gate {
        self.persister.gate()
    }
}

pub(super) fn manager() -> (Arc<PlatformWalletManager<TestPersister>>, TestStore) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let eh: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let store = TestStore::new();
    let mgr = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&store.persister),
        eh,
    ));
    (mgr, store)
}

pub(super) async fn register(mgr: &PlatformWalletManager<TestPersister>) -> Arc<PlatformWallet> {
    let opts = WalletAccountCreationOptions::Default;
    let w = mgr
        .create_wallet_from_seed_bytes(Network::Testnet, &test_seed(), opts, Some(0))
        .await
        .expect("wallet registers");
    let g = w.platform().provider.read().await;
    assert!(g
        .as_ref()
        .and_then(|p| p.per_wallet_state(&w.wallet_id()))
        .is_some_and(|s| s.contains_key(&ACCOUNT)));
    drop(g);
    w
}

async fn running_wallet() -> (Arc<PlatformWallet>, TestStore) {
    let (mgr, store) = manager();
    (register(&mgr).await, store)
}

pub(super) async fn address_at(w: &PlatformWallet, idx: u32) -> PlatformP2PKHAddress {
    let wm = w.platform().wallet_manager.read().await;
    let info = wm.get_wallet_info(&w.wallet_id()).expect("info");
    let a = info
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("acct");
    PlatformP2PKHAddress::from_address(&a.addresses.addresses()[&idx].address).expect("p2pkh")
}

pub(super) async fn account_balance(w: &PlatformWallet, addr: &PlatformP2PKHAddress) -> u64 {
    let wm = w.platform().wallet_manager.read().await;
    wm.get_wallet_info(&w.wallet_id())
        .expect("info")
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
        .expect("acct")
        .address_credit_balance(addr)
}

pub(super) async fn seed_of(
    w: &PlatformWallet,
    addr: &PlatformP2PKHAddress,
) -> Option<AddressFunds> {
    let g = w.platform().provider.read().await;
    let found = g
        .as_ref()
        .expect("provider")
        .current_balances()
        .find(|(_, h, _)| h == addr)
        .map(|(_, _, f)| f);
    found
}

pub(super) async fn cursor(w: &PlatformWallet) -> (u64, Option<u64>, u64) {
    let g = w.platform().provider.read().await;
    let p = g.as_ref().expect("provider");
    (
        p.last_sync_height(),
        p.last_sync_timestamp(),
        p.last_known_recent_block(),
    )
}

pub(super) fn entry(
    w: &PlatformWallet,
    address_index: u32,
    address: PlatformP2PKHAddress,
    funds: AddressFunds,
) -> PlatformAddressBalanceEntry {
    PlatformAddressBalanceEntry {
        wallet_id: w.wallet_id(),
        account_index: ACCOUNT,
        address_index,
        address,
        funds,
    }
}

pub(super) fn proof_of(addr: PlatformP2PKHAddress, funds: AddressFunds) -> AddressInfos {
    single_info(
        PlatformAddress::P2pkh(addr.to_bytes()),
        funds.balance,
        funds.nonce,
    )
}

pub(super) async fn prove(w: &PlatformWallet, addr: PlatformP2PKHAddress, f: AddressFunds) {
    let proof = proof_of(addr, f);
    w.platform()
        .reconcile_address_infos_with_persistence(&proof, f.as_of_height, "test")
        .await;
}

pub(super) fn changeset(
    addresses: Vec<PlatformAddressBalanceEntry>,
    sync_height: Option<u64>,
) -> PlatformWalletChangeSet {
    PlatformAddressChangeSet {
        addresses,
        sync_height,
        ..Default::default()
    }
    .into()
}

pub(super) async fn stored_state(
    w: &PlatformWallet,
    rows: &[(u32, PlatformP2PKHAddress, AddressFunds)],
    sync_height: u64,
) -> PlatformAddressSyncStartState {
    let xpub = {
        let g = w.platform().provider.read().await;
        *g.as_ref()
            .expect("p")
            .per_wallet_state(&w.wallet_id())
            .expect("s")[&ACCOUNT]
            .extended_public_key()
    };
    let mut acct = PerAccountPlatformAddressState::from_persisted(
        xpub,
        Default::default(),
        Default::default(),
    );
    for &(index, address, funds) in rows {
        acct.insert_persisted_entry(index, address, funds);
    }
    PlatformAddressSyncStartState {
        per_account: BTreeMap::from([(ACCOUNT, acct)]),
        sync_height,
        ..Default::default()
    }
}

pub(super) async fn let_others_run() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn should_write_nothing_when_a_proof_is_dropped_while_it_waits_for_the_wallet_manager() {
    let (wallet, store) = running_wallet().await;
    let wid = wallet.wallet_id();
    let address = address_at(&wallet, 0).await;
    let stored_before = store.address_writes(&wid);
    let funds = funds_at(100, 0, 50);

    let reader = wallet.platform().wallet_manager.read().await;
    let w = Arc::clone(&wallet);
    let proof = tokio::spawn(async move { prove(&w, address, funds).await });
    let_others_run().await;
    assert!(!proof.is_finished(), "proof waits for wallet manager");
    proof.abort();
    assert!(proof.await.expect_err("aborted").is_cancelled());
    drop(reader);

    assert_eq!(seed_of(&wallet, &address).await, None);
    assert_eq!(account_balance(&wallet, &address).await, 0);
    assert_eq!(store.address_writes(&wid), stored_before);

    prove(&wallet, address, funds).await;
    assert_eq!(seed_of(&wallet, &address).await, Some(funds));
    assert_eq!(account_balance(&wallet, &address).await, 100);
    assert_eq!(store.address_writes(&wid), stored_before + 1);
}

#[tokio::test]
async fn should_refuse_a_reload_at_once_while_a_pass_runs_and_take_it_afterwards() {
    let (wallet, store) = running_wallet().await;
    let credited = address_at(&wallet, 0).await;
    let credit = funds_at(70, 0, 80);
    let stored = stored_state(&wallet, &[(0, credited, credit)], 81).await;
    store.hand_stored_state(wallet.wallet_id(), stored);

    let pass = wallet.platform().provider.write().await;
    let refused = tokio::time::timeout(Duration::from_secs(5), wallet.load_and_apply_persisted())
        .await
        .expect("reload does not wait")
        .expect_err("state is busy");
    assert!(
        lock_unpoisoned(&store.next_load).is_some(),
        "refused reload did not read store"
    );
    let refused = refused
        .downcast::<PlatformWalletError>()
        .expect("wallet error");
    assert!(
        matches!(*refused, PlatformWalletError::PlatformAddressStateBusy) && refused.is_retryable()
    );
    drop(pass);
    assert_eq!(account_balance(&wallet, &credited).await, 0);
    assert_eq!(seed_of(&wallet, &credited).await, None);

    wallet
        .load_and_apply_persisted()
        .await
        .expect("reload succeeds");
    assert_eq!(account_balance(&wallet, &credited).await, 70);
    assert_eq!(seed_of(&wallet, &credited).await, Some(credit));
    assert_eq!(cursor(&wallet).await, (81, None, 0));
}

#[tokio::test]
async fn should_leave_the_load_that_waits_as_it_was() {
    let (wallet, _) = running_wallet().await;
    let address = address_at(&wallet, 0).await;
    let funds = funds_at(60, 0, 40);
    let stored = stored_state(&wallet, &[(0, address, funds)], 81).await;

    let pass = wallet.platform().provider.write().await;
    let w = Arc::clone(&wallet);
    let load = tokio::spawn(async move { w.platform().initialize_from_persisted(stored).await });
    let_others_run().await;
    assert!(!load.is_finished(), "waits to replace provider");
    assert_eq!(account_balance(&wallet, &address).await, 60);

    drop(pass);
    load.await.expect("task").expect("load");
    assert_eq!(seed_of(&wallet, &address).await, Some(funds));
    assert_eq!(cursor(&wallet).await, (81, None, 0));
}

/// Pins the exact set of source files allowed to touch the provider lock (verified to never hold
/// the wallet-manager lock while acquiring it).
#[test]
fn should_take_the_provider_lock_only_in_the_files_read_for_the_lock_order() {
    fn visit(dir: &Path, files: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).expect("source dir") {
            let p = e.expect("dir entry").path();
            if p.is_dir() {
                visit(&p, files);
            } else if p.extension().is_some_and(|ext| ext == "rs") {
                files.push(p);
            }
        }
    }
    let ways = [
        ".provider.write()",
        ".provider.read()",
        ".provider.try_write()",
        ".provider.try_read()",
        ".provider.blocking_write()",
        ".provider.blocking_read()",
        ".try_lock_for_reload()",
        ".provider_for_diagnostics()",
    ];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    visit(&src, &mut files);
    let taking: BTreeSet<String> = files
        .into_iter()
        .filter(|p| {
            let t: String = fs::read_to_string(p)
                .expect("src")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            ways.iter().any(|w| t.contains(w))
        })
        .map(|p| {
            p.strip_prefix(&src)
                .expect("src")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let expected: BTreeSet<String> = [
        "manager/accessors.rs",
        "wallet/platform_addresses/cursor_tests.rs",
        "wallet/platform_addresses/scan_model_tests.rs",
        "wallet/platform_addresses/lock_order_tests.rs",
        "wallet/platform_addresses/p2pqkh/wallet_tests.rs",
        "wallet/platform_addresses/provider.rs",
        "wallet/platform_addresses/registration_tests.rs",
        "wallet/platform_addresses/sync.rs",
        "wallet/platform_addresses/wallet.rs",
        "wallet/platform_wallet.rs",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(taking, expected);
}
