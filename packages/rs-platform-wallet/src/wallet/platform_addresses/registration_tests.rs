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

/// A sync pass keeps its wallet's handle across its network requests. The wallet is removed
/// meanwhile and registered again under the same id, and the wallet registered now learns
/// of a spend. When the old pass comes back, nothing of it reaches the wallet registered
/// now or the store: its callbacks write no managed account, its end stores nothing, and a
/// proof, a replay and a load made through the old handle are refused.
#[tokio::test]
async fn should_write_nothing_for_a_wallet_registered_again_while_its_pass_ran() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&old, address, funded).await;

    // The pass in flight on the old handle.
    let mut pass = old.platform().provider.write().await;
    let provider = pass.as_mut().expect("provider");
    let before = before_a_pass(provider);

    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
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
    assert!(
        matches!(ended, Err(PlatformWalletError::WalletNotFound(_))),
        "{ended:?}"
    );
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
    assert!(!persisted, "a refused reconciliation is not persisted");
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
    assert_eq!(
        store.address_writes(),
        writes,
        "nothing of the removed wallet reached the store"
    );
}

/// A wallet that was removed and not registered again is refused the same way.
#[tokio::test]
async fn should_write_nothing_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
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

/// A handle whose provider holds nothing of its wallet finds nothing to reconcile, which is
/// reported as done (`persisted = true`). That must not be the answer for a wallet that was
/// removed: a handle rebuilt after the removal has such a provider, and a funding that got
/// `true` would mark its asset lock consumed over a proof nobody recorded.
#[tokio::test]
async fn should_not_report_a_proof_as_recorded_for_a_removed_wallet_whose_provider_is_empty() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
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

/// A removal of the wallet waits for a payment that holds the wallet's lifecycle gate, and
/// may never happen: the wait can be given up. While it waits the wallet is registered, and
/// nothing is refused: a proof is recorded and stored, a sync pass ends and stores, a reset
/// resets. Once the removal has happened, the same handle is refused everything.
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
    assert!(!removal.is_finished(), "the removal waits for the payment");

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
            .expect("the pass ends");
    }
    assert_eq!(account_balance(&wallet, &address).await, 55);
    assert_eq!(
        store.address_writes(),
        writes + 2,
        "the pass stored its row and its cursor"
    );

    // A reset.
    platform.reset_sync_state().await.expect("the reset");
    assert_eq!(account_balance(&wallet, &address).await, 0);

    // The payment ends, and the removal happens.
    drop(gate);
    removal
        .await
        .expect("the removal task")
        .expect("the wallet is removed");
    let (_, persisted) = platform
        .reconcile_address_infos_with_persistence(
            &proof_of(address, funds_at(5, 3, 80)),
            80,
            "test",
        )
        .await;
    assert!(!persisted);
    assert!(matches!(
        platform.reset_sync_state().await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
}

/// What storing under the wallet-manager lock costs, and that it does not deadlock.
///
/// A writer checks the registration under the wallet-manager lock and keeps the lock, on its
/// read side, until its store has returned. Here the store is slow: it stays in the write
/// until the test lets it go.
///
/// * A reader of the wallet manager that arrives while only the store runs is not held up.
/// * A removal that arrives waits for the store: it needs the write side.
/// * A reader that arrives after the removal waits too, for as long as the store runs. The lock
///   lets no new reader past a writer that is waiting. This is the stall the lock choice costs.
/// * When the store returns, all three finish: the writer's row is the one in the store, and
///   the wallet is removed.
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
                .expect("a runtime")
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
    entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the writer reaches its store");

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
    assert!(!removal.is_finished(), "the removal waits for the store");

    // A reader that arrives now waits behind the removal.
    let late_reader = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.platform().total_credits().await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !late_reader.is_finished(),
        "a reader behind a waiting removal waits for the store"
    );
    assert!(!removal.is_finished());

    // The store returns.
    release.send(()).expect("the store is waiting");
    let (_, persisted) = writer.join().expect("the writer's thread");
    assert!(persisted, "the writer's store was made");
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("the removal goes on once the store has returned")
        .expect("the removal task")
        .expect("the wallet is removed");
    tokio::time::timeout(Duration::from_secs(5), late_reader)
        .await
        .expect("the reader goes on")
        .expect("the reader task");

    assert_eq!(store.address_writes(), writes + 1);
    let stored = store
        .last_address_write()
        .expect("the writer's platform address state");
    assert_eq!(stored.addresses.len(), 1);
    assert_eq!(stored.addresses[0].address, address);
    assert_eq!(stored.addresses[0].funds, funds_at(100, 0, 50));
}

/// A reset names the store's rows and the managed accounts by wallet id. Made through the
/// handle of a wallet that was removed and registered again, it resets nothing: the rows and
/// the accounts under the id are another registration's.
#[tokio::test]
async fn should_reset_nothing_for_a_wallet_registered_again() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let current = register(&manager).await;
    let held = funds_at(40, 1, 60);
    prove(&current, address, held).await;

    let reset = old.platform().reset_sync_state().await;
    assert!(
        matches!(reset, Err(PlatformWalletError::WalletNotFound(_))),
        "{reset:?}"
    );
    assert_eq!(account_balance(&current, &address).await, 40);
    assert_eq!(seed_of(&current, &address).await, Some(held));

    // The manager's reset skips a wallet that is gone and resets the one registered.
    manager
        .reset_platform_address_sync_state()
        .await
        .expect("the reset");
    assert_eq!(account_balance(&current, &address).await, 0);
}

/// Deriving addresses stores them. Through the handle of a wallet that was removed it stores
/// nothing: the rows would land under an id that is no longer this wallet's.
#[tokio::test]
async fn should_store_no_derived_address_for_a_wallet_that_was_removed() {
    let (manager, store) = manager();
    let old = register(&manager).await;
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");
    let current = register(&manager).await;
    let writes = store.address_writes();

    // A branch the wallet has not derived yet, so there is something to store.
    let derived = old
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await;
    assert!(
        matches!(derived, Err(PlatformWalletError::WalletNotFound(_))),
        "{derived:?}"
    );
    assert_eq!(store.address_writes(), writes);

    // The wallet registered now derives and stores them.
    let derived = current
        .platform()
        .derive_p2pqkh_addresses(&seed, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
        .await
        .expect("the registered wallet derives");
    assert!(!derived.is_empty());
    assert!(store.address_writes() > writes);
}

/// A refresh asks for the rows of the addresses it looked up to be written whatever the
/// proof changes. On a registered wallet the row is written, also when the proof says what
/// the wallet already holds and has stored. On a wallet that was removed nothing is written,
/// and no address is left reported as awaiting storage: nothing was recorded for it.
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
        .expect("the wallet is registered");
    assert!(persisted);
    assert_eq!(rewritten.p2pqkh_addresses.len(), 1);
    assert_eq!(store.address_writes(), writes + 1);
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("the wallet is removed");
    let refused = platform
        .try_reconcile_address_infos(&proof(30), 10, "a refresh", &[record.hash])
        .await;
    assert!(refused.is_err());
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
    assert_eq!(store.address_writes(), writes + 1);
}

/// A refresh whose wallet was removed by the time the answer arrives says so. It is not a
/// store that failed: nothing of the answer was recorded.
#[tokio::test]
async fn should_tell_a_removed_wallet_from_a_failed_store() {
    let (manager, _store) = manager();
    let old = register(&manager).await;
    let address = address_at(&old, 0).await;
    manager
        .remove_wallet(&old.wallet_id())
        .await
        .expect("the wallet is removed");

    let refused = old
        .platform()
        .try_reconcile_address_infos(&proof_of(address, funds_at(5, 2, 70)), 70, "test", &[])
        .await;
    assert!(refused.is_err(), "{refused:?}");
}

/// Every write of platform address state reaches the store through
/// `PlatformAddressWallet::store_registered`, which checks the registration under the
/// wallet-manager lock the caller holds. So nothing in this module names a write method of the
/// persister on the handle itself, and the callers of `store_registered` are the four that
/// were read: the end of a sync pass, the reconciliation of a proof, the reset, and the
/// derivation of `P2pqkh` addresses. A new writer has to come through it, and to be added
/// here.
#[test]
fn should_reach_the_store_only_through_the_registration_check() {
    let module =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wallet/platform_addresses");
    let mut callers = BTreeMap::new();
    let mut pending = vec![module.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&module)
                .expect("under the module")
                .to_string_lossy()
                .replace('\\', "/");
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text: String = std::fs::read_to_string(&path)
                .expect("a source file")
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
