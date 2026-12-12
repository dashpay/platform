//! Registration-generation invariants: handles belonging to a removed (or removed-and-re-registered)
//! wallet never write to memory or persistence, and all persistence routes through `store_registered`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider, AddressSyncResult};
use dpp::identity::KeyType;

use key_wallet::PlatformP2PKHAddress;

use super::lock_order_tests::{
    account_balance, address_at, changeset, entry, let_others_run, manager, proof_of, prove,
    register, seed_of, stored_state, ACCOUNT,
};
use super::provider::PlatformPaymentAddressProvider;
use super::test_harness::{funds_at, single_info, test_seed};
use super::PlatformAddressTag;
use crate::error::PlatformWalletError;
use crate::wallet::PlatformWallet;

fn tag(wallet: &PlatformWallet, index: u32) -> PlatformAddressTag {
    (wallet.wallet_id(), ACCOUNT, index)
}

fn before_a_pass(
    provider: &PlatformPaymentAddressProvider,
) -> BTreeMap<PlatformAddressTag, AddressFunds> {
    provider
        .current_balances()
        .map(|(t, _, f)| (t, f))
        .collect()
}

async fn reconcile_ok(w: &PlatformWallet, addr: PlatformP2PKHAddress, f: AddressFunds) -> bool {
    let proof = proof_of(addr, f);
    w.platform()
        .reconcile_address_infos_with_persistence(&proof, f.as_of_height, "test")
        .await
        .1
}

#[tokio::test]
async fn should_write_nothing_for_a_wallet_registered_again_while_its_pass_ran() {
    let (mgr, store) = manager();
    let old = register(&mgr).await;
    let wid = old.wallet_id();
    let address = address_at(&old, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&old, address, funded).await;

    let mut pass = old.platform().provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before = before_a_pass(provider);

    mgr.remove_wallet(&wid).await.expect("remove");
    let current = register(&mgr).await;
    assert_eq!(current.wallet_id(), wid);
    let after_spend = funds_at(40, 1, 60);
    prove(&current, address, after_spend).await;
    let writes = store.address_writes(&wid);

    provider
        .on_address_found(tag(&old, 0), &address, funded)
        .await;
    assert_eq!(account_balance(&current, &address).await, 40);
    provider.on_address_absent(tag(&old, 0), &address).await;
    assert_eq!(account_balance(&current, &address).await, 40);

    let mut result = AddressSyncResult::new();
    result
        .found
        .insert((tag(&old, 0), address), funds_at(70, 0, 55));
    result.new_sync_height = 56;
    let res = old
        .platform()
        .finish_pass(provider, &before, &result, &Default::default())
        .await;
    assert!(matches!(res, Err(PlatformWalletError::WalletNotFound(_))));
    drop(pass);

    let f70 = funds_at(5, 2, 70);
    assert!(!reconcile_ok(&old, address, f70).await);
    assert!(old
        .apply(changeset(vec![entry(&old, 0, address, f70)], Some(71)))
        .await
        .is_err());
    let stored = stored_state(&current, &[(0, address, f70)], 71).await;
    assert!(old
        .platform()
        .initialize_from_persisted(stored)
        .await
        .is_err());
    let stored = stored_state(&current, &[(0, address, f70)], 71).await;
    store.hand_stored_state(wid, stored);
    assert!(old.load_and_apply_persisted().await.is_err());

    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(after_spend));
    assert_eq!(store.address_writes(&wid), writes);
}

#[tokio::test]
async fn should_write_nothing_and_not_report_persisted_for_removed_wallet() {
    let (mgr, store) = manager();
    let old = register(&mgr).await;
    let wid = old.wallet_id();
    let address = address_at(&old, 0).await;
    mgr.remove_wallet(&wid).await.expect("remove");
    let writes = store.address_writes(&wid);
    let f70 = funds_at(5, 2, 70);

    assert!(!reconcile_ok(&old, address, f70).await);
    assert_eq!(store.address_writes(&wid), writes);
    assert!(old
        .platform()
        .try_reconcile_address_infos(&proof_of(address, f70), 70, "t", &[])
        .await
        .is_err());

    old.platform().initialize().await;
    let current = register(&mgr).await;
    let writes = store.address_writes(&wid);
    assert!(!reconcile_ok(&old, address, f70).await);
    assert_eq!(store.address_writes(&wid), writes);
    assert_eq!(account_balance(&current, &address).await, 0);

    *old.platform().provider.write().await = None;
    assert!(!reconcile_ok(&old, address, f70).await);
}

#[tokio::test]
async fn should_refuse_nothing_while_a_removal_only_waits_and_everything_once_it_happened() {
    let (mgr, store) = manager();
    let wallet = register(&mgr).await;
    let wid = wallet.wallet_id();
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;

    let gate = wallet.generation().payment_guard().await;
    let m2 = Arc::clone(&mgr);
    let removal = tokio::spawn(async move { m2.remove_wallet(&wid).await });
    let_others_run().await;
    assert!(!removal.is_finished(), "removal waits for payment");

    let writes = store.address_writes(&wid);
    assert!(reconcile_ok(&wallet, address, funds_at(60, 1, 60)).await);
    assert_eq!(account_balance(&wallet, &address).await, 60);
    assert_eq!(store.address_writes(&wid), writes + 1);

    {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().expect("provider");
        let before = before_a_pass(provider);
        let found = funds_at(55, 2, 70);
        provider
            .on_address_found(tag(&wallet, 0), &address, found)
            .await;
        provider.sync_finished().await;
        let mut result = AddressSyncResult::new();
        result.found.insert((tag(&wallet, 0), address), found);
        result.new_sync_height = 71;
        platform
            .finish_pass(provider, &before, &result, &Default::default())
            .await
            .expect("ok");
    }
    assert_eq!(account_balance(&wallet, &address).await, 55);
    assert_eq!(store.address_writes(&wid), writes + 2);

    platform.reset_sync_state().await.expect("reset");
    assert_eq!(account_balance(&wallet, &address).await, 0);

    drop(gate);
    removal.await.expect("task").expect("removed");
    assert!(!reconcile_ok(&wallet, address, funds_at(5, 3, 80)).await);
    assert!(matches!(
        platform.reset_sync_state().await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
}

#[tokio::test]
async fn should_hold_a_removal_and_later_readers_only_while_a_store_runs_and_not_deadlock() {
    let (mgr, store) = manager();
    let wallet = register(&mgr).await;
    let wid = wallet.wallet_id();
    let address = address_at(&wallet, 0).await;
    let writes = store.address_writes(&wid);

    let gate = store.gate();
    gate.close();
    let w = Arc::clone(&wallet);
    let writer = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(async move { reconcile_ok(&w, address, funds_at(100, 0, 50)).await })
    });
    gate.wait_for_held(1);

    let read = tokio::time::timeout(Duration::from_secs(5), wallet.platform().total_credits())
        .await
        .expect("reader gets through");
    assert_eq!(read, 100);

    let m2 = Arc::clone(&mgr);
    let removal = tokio::spawn(async move { m2.remove_wallet(&wid).await });
    let wm = Arc::clone(&wallet.platform().wallet_manager);
    tokio::time::timeout(Duration::from_secs(5), async {
        while wm.try_read().is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("removal reaches wallet-manager lock");
    assert!(!removal.is_finished());

    let w2 = Arc::clone(&wallet);
    let late_reader = tokio::spawn(async move { w2.platform().total_credits().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!late_reader.is_finished() && !removal.is_finished());

    gate.open();
    assert!(writer.join().expect("writer thread"));
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("ok")
        .expect("t")
        .expect("r");
    tokio::time::timeout(Duration::from_secs(5), late_reader)
        .await
        .expect("ok")
        .expect("t");

    assert_eq!(store.address_writes(&wid), writes + 1);
    let stored = store.last_address_write(&wid).expect("stored");
    assert_eq!(stored.addresses.len(), 1);
    assert_eq!(stored.addresses[0].address, address);
    assert_eq!(stored.addresses[0].funds, funds_at(100, 0, 50));
}

#[tokio::test]
async fn should_gate_reset_derivation_and_refresh_rewrites_by_registration() {
    let (mgr, store) = manager();
    let old = register(&mgr).await;
    let wid = old.wallet_id();
    let address = address_at(&old, 0).await;
    let seed = test_seed();
    mgr.remove_wallet(&wid).await.expect("remove");

    let current = register(&mgr).await;
    let held = funds_at(40, 1, 60);
    prove(&current, address, held).await;
    let writes = store.address_writes(&wid);

    assert!(matches!(
        old.platform().reset_sync_state().await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(held));

    let slh = KeyType::SLH_DSA_SHA2_128S;
    assert!(matches!(
        old.platform().derive_p2pqkh_addresses(&seed, slh).await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert_eq!(store.address_writes(&wid), writes);
    assert!(!current
        .platform()
        .derive_p2pqkh_addresses(&seed, slh)
        .await
        .expect("d")
        .is_empty());
    assert!(store.address_writes(&wid) > writes);

    let p = current.platform();
    let rec = p.p2pqkh_addresses()[0];
    p.reconcile_address_infos_with_persistence(&single_info(rec.address(), 25, 0), 9, "tx")
        .await;
    assert!(p.p2pqkh_addresses_awaiting_storage().is_empty());

    let writes = store.address_writes(&wid);
    let info25 = single_info(rec.address(), 25, 0);
    let (rewritten, ok) = p
        .try_reconcile_address_infos(&info25, 9, "r", &[rec.hash])
        .await
        .expect("ok");
    assert!(ok && rewritten.p2pqkh_addresses.len() == 1);
    assert_eq!(store.address_writes(&wid), writes + 1);
    assert!(p.p2pqkh_addresses_awaiting_storage().is_empty());

    mgr.reset_platform_address_sync_state()
        .await
        .expect("manager reset");
    assert_eq!(account_balance(&current, &address).await, 0);

    mgr.remove_wallet(&wid).await.expect("remove");
    let info30 = single_info(rec.address(), 30, 0);
    assert!(p
        .try_reconcile_address_infos(&info30, 10, "r", &[rec.hash])
        .await
        .is_err());
    assert!(p.p2pqkh_addresses_awaiting_storage().is_empty());
}

/// Ensures every platform-address persistence write routes through `store_registered`.
#[test]
fn should_reach_the_store_only_through_the_registration_check() {
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wallet/platform_addresses");
    let mut callers = BTreeMap::new();
    let mut pending = vec![module.clone()];
    while let Some(dir) = pending.pop() {
        for e in fs::read_dir(&dir).expect("source dir") {
            let path = e.expect("dir entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&module)
                .expect("under module")
                .to_string_lossy()
                .replace('\\', "/");
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text: String = fs::read_to_string(&path)
                .expect("src")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            for direct in [
                "self.persister.store",
                "self.persister.flush",
                "self.persister.reset_platform_address_state",
            ] {
                assert!(
                    !text.contains(direct),
                    "{name} bypasses registration: {direct}"
                );
            }
            let calls = text.matches(".store_registered(").count();
            if calls > 0 {
                callers.insert(name, calls);
            }
        }
    }
    assert_eq!(
        callers,
        BTreeMap::from([
            ("p2pqkh/wallet.rs".into(), 1),
            ("sync.rs".into(), 1),
            ("wallet.rs".into(), 2),
        ])
    );
}
