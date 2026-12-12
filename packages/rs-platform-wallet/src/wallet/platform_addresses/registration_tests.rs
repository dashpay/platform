//! A handle to a wallet's platform addresses can outlive the wallet: a sync pass keeps one
//! across its network requests, and the wallet can be removed, and registered again under the
//! same id, meanwhile. Every write of platform address state is made for the registration the
//! handle was built for, and for no other. These tests remove a wallet, register it again,
//! and run each writer through the old handle.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider, AddressSyncResult};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use key_wallet::mnemonic::Mnemonic;

use super::lock_order_tests::{
    account_balance, address_at, changeset, entry, funds_at, let_others_run, manager, proof_of,
    prove, register, seed_of, stored_state, ACCOUNT, MNEMONIC,
};
use super::provider::PlatformPaymentAddressProvider;
use super::PlatformAddressTag;
use crate::error::PlatformWalletError;
use crate::wallet::PlatformWallet;

fn tag(wallet: &PlatformWallet, index: u32) -> PlatformAddressTag {
    (wallet.wallet_id(), ACCOUNT, index)
}

/// The balances a pass is compared with: what the provider holds before it.
fn before_a_pass(
    provider: &PlatformPaymentAddressProvider,
) -> BTreeMap<PlatformAddressTag, AddressFunds> {
    provider
        .current_balances()
        .map(|(tag, _, funds)| (tag, funds))
        .collect()
}

#[tokio::test]
async fn should_write_nothing_for_a_wallet_registered_again_while_its_pass_ran() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&old, address, funded).await;

    // The pass in flight on the old handle.
    let mut pass = old.platform().provider.write().await;
    let provider = pass.as_mut().unwrap();
    let before = before_a_pass(provider);

    manager.remove_wallet(&old.wallet_id()).await.unwrap();
    let current = register(&manager).await;
    assert_eq!(current.wallet_id(), old.wallet_id());
    let after_spend = funds_at(40, 1, 60);
    prove(&current, address, after_spend).await;
    let writes = store.address_writes();

    // The old pass's scan calls back with what it saw before the spend.
    provider
        .on_address_found(tag(&old, 0), &address, funded)
        .await;
    assert_eq!(account_balance(&current, &address).await, 40);
    provider.on_address_absent(tag(&old, 0), &address).await;
    assert_eq!(account_balance(&current, &address).await, 40);

    // The old pass ends.
    let mut result = AddressSyncResult::new();
    result
        .found
        .insert((tag(&old, 0), address), funds_at(70, 0, 55));
    result.new_sync_height = 56;
    let ended = old
        .platform()
        .finish_pass(provider, &before, &result, &Default::default())
        .await;
    std::assert_matches!(ended, Err(PlatformWalletError::WalletNotFound(_)));
    drop(pass);

    // So do a proof, a replay and a load through the old handle.
    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;
    assert!(!persisted);
    assert!(old
        .apply(changeset(
            vec![entry(&old, 0, address, funds_at(5, 2, 70))],
            Some(71)
        ))
        .await
        .is_err());
    let stored = stored_state(&current, &[(0, address, funds_at(5, 2, 70))], 71).await;
    assert!(old
        .platform()
        .initialize_from_persisted(stored)
        .await
        .is_err());
    // And so is the host's reload, which reads the store under the lock it loads under.
    let stored = stored_state(&current, &[(0, address, funds_at(5, 2, 70))], 71).await;
    store.hand_stored_state(old.wallet_id(), stored);
    assert!(old.load_and_apply_persisted().await.is_err());

    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(after_spend));
    assert_eq!(store.address_writes(), writes);
}

#[tokio::test]
async fn should_write_nothing_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager.remove_wallet(&old.wallet_id()).await.unwrap();
    let writes = store.address_writes();

    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;

    assert!(!persisted);
    assert_eq!(store.address_writes(), writes);
}

#[tokio::test]
async fn should_not_report_a_proof_as_recorded_for_a_removed_wallet_whose_provider_is_empty() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager.remove_wallet(&old.wallet_id()).await.unwrap();
    // Rebuilt with its wallet gone: a provider that tracks nothing.
    old.platform().initialize().await;
    let current = register(&manager).await;
    let writes = store.address_writes();

    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;
    assert!(!persisted);
    assert_eq!(store.address_writes(), writes);
    assert_eq!(account_balance(&current, &address).await, 0);

    // And with no provider at all.
    *old.platform().provider.write().await = None;
    let (_, persisted) = old
        .platform()
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 2, 70)),
            70,
            "test",
        )
        .await;
    assert!(!persisted);
}

#[tokio::test]
async fn should_refuse_nothing_while_a_removal_only_waits_and_everything_once_it_happened() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let platform = wallet.platform();
    let address = address_at(&wallet, 0).await;
    prove(&wallet, address, funds_at(100, 0, 50)).await;

    // A payment in flight holds the gate, and a removal waits behind it.
    let gate = wallet.generation().payment_guard().await;
    let removal = {
        let manager = Arc::clone(&manager);
        let wallet_id = wallet.wallet_id();
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await })
    };
    let_others_run().await;
    assert!(!removal.is_finished());

    // A proof.
    let writes = store.address_writes();
    let (_, persisted) = platform
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(60, 1, 60)),
            60,
            "test",
        )
        .await;
    assert!(persisted);
    assert_eq!(account_balance(&wallet, &address).await, 60);
    assert_eq!(store.address_writes(), writes + 1);

    // A sync pass.
    {
        let mut pass = platform.provider.write().await;
        let provider = pass.as_mut().unwrap();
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
            .unwrap();
    }
    assert_eq!(account_balance(&wallet, &address).await, 55);
    assert_eq!(store.address_writes(), writes + 2);

    // A reset.
    platform.reset_sync_state().await.unwrap();
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // The payment ends, and the removal happens.
    drop(gate);
    removal.await.unwrap().unwrap();
    let (_, persisted) = platform
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 3, 80)),
            80,
            "test",
        )
        .await;
    assert!(!persisted);
    std::assert_matches!(
        platform.reset_sync_state().await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
}

#[tokio::test]
async fn should_hold_a_removal_and_later_readers_only_while_a_store_runs_and_not_deadlock() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let address = address_at(&wallet, 0).await;
    let writes = store.address_writes();

    // A proof's reconciliation on a thread of its own, since its store stays in the write.
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    store.hold_next_address_write(entered_tx, release_rx);
    let writer = {
        let wallet = Arc::clone(&wallet);
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async move {
                    wallet
                        .platform()
                        .reconcile_address_infos_with_persistence(
                            &proof_of(address, funds_at(100, 0, 50)),
                            50,
                            "test",
                        )
                        .await
                })
        })
    };
    entered.recv_timeout(Duration::from_secs(10)).unwrap();

    // Only the store runs: a reader is not held up, and sees what the writer wrote in memory.
    let read = tokio::time::timeout(Duration::from_secs(5), wallet.platform().total_credits())
        .await
        .expect("a reader gets through while only a store runs");
    assert_eq!(read, 100);

    // A removal arrives, and waits for the store.
    let removal = {
        let manager = Arc::clone(&manager);
        let wallet_id = wallet.wallet_id();
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await })
    };
    let wallet_manager = Arc::clone(&wallet.platform().wallet_manager);
    tokio::time::timeout(Duration::from_secs(5), async {
        // A lock with a writer waiting turns a reader away.
        while wallet_manager.try_read().is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the removal reaches the wallet-manager lock");
    assert!(!removal.is_finished());

    // A reader that arrives now waits behind the removal.
    let late_reader = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.platform().total_credits().await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!late_reader.is_finished());
    assert!(!removal.is_finished());

    // The store returns.
    release.send(()).unwrap();
    let (_, persisted) = writer.join().unwrap();
    assert!(persisted);
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("the removal goes on once the store has returned")
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), late_reader)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(store.address_writes(), writes + 1);
    let stored = store
        .last_address_write()
        .expect("the writer's platform address state");
    assert_eq!(stored.addresses.len(), 1);
    assert_eq!(stored.addresses[0].address, address);
    assert_eq!(stored.addresses[0].funds, funds_at(100, 0, 50));
}

#[tokio::test]
async fn should_reset_nothing_for_a_wallet_registered_again() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager.remove_wallet(&old.wallet_id()).await.unwrap();
    let current = register(&manager).await;
    let held = funds_at(40, 1, 60);
    prove(&current, address, held).await;

    let reset = old.platform().reset_sync_state().await;
    std::assert_matches!(reset, Err(PlatformWalletError::WalletNotFound(_)));
    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(held));

    // The manager's reset skips a wallet that is gone and resets the one registered.
    manager.reset_platform_address_sync_state().await.unwrap();
    assert_eq!(account_balance(&current, &address).await, 0);
}

#[tokio::test]
async fn should_store_no_derived_address_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let seed = Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("");
    manager.remove_wallet(&old.wallet_id()).await.unwrap();
    let current = register(&manager).await;
    let writes = store.address_writes();

    // A branch the wallet has not derived yet, so there is something to store.
    let derived = old
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await;
    std::assert_matches!(derived, Err(PlatformWalletError::WalletNotFound(_)));
    assert_eq!(store.address_writes(), writes);

    // The wallet registered now derives and stores them.
    let derived = current
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await
        .unwrap();
    assert!(!derived.is_empty());
    assert!(store.address_writes() > writes);
}

#[tokio::test]
async fn should_rewrite_a_refreshed_row_only_for_a_registered_wallet() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let platform = wallet.platform();
    let record = platform.p2pqkh_addresses()[0];
    let proof = |balance| {
        let address = record.address();
        let mut infos = AddressInfos::new();
        infos.insert(
            address,
            Some(AddressInfo {
                address,
                nonce: 0,
                balance,
            }),
        );
        infos
    };
    platform
        .reconcile_address_infos_with_persistence(&proof(25), 9, "a transfer")
        .await;
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    // The same state again, asked to be rewritten.
    let writes = store.address_writes();
    let (rewritten, persisted) = platform
        .try_reconcile_address_infos(&proof(25), 9, "a refresh", &[record.hash])
        .await
        .unwrap();
    assert!(persisted);
    assert_eq!(rewritten.p2pqkh_addresses.len(), 1);
    assert_eq!(store.address_writes(), writes + 1);
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
    let refused = platform
        .try_reconcile_address_infos(&proof(30), 10, "a refresh", &[record.hash])
        .await;
    assert!(refused.is_err());
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
    assert_eq!(store.address_writes(), writes + 1);
}

#[tokio::test]
async fn should_tell_a_removed_wallet_from_a_failed_store() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager.remove_wallet(&old.wallet_id()).await.unwrap();

    let refused = old
        .platform()
        .try_reconcile_address_infos(&proof_of(address, funds_at(5, 2, 70)), 70, "test", &[])
        .await;
    assert!(refused.is_err(), "{refused:?}");
}

#[test]
fn should_reach_the_store_only_through_the_registration_check() {
    let module =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wallet/platform_addresses");
    let mut callers = BTreeMap::new();
    let mut pending = vec![module.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&module)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text: String = std::fs::read_to_string(&path)
                .unwrap()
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
                    "{name} writes to the store past the registration check: {direct}"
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
            ("p2pqkh/wallet.rs".to_string(), 1),
            ("sync.rs".to_string(), 1),
            ("wallet.rs".to_string(), 2),
        ])
    );
}
