use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::REMOVE_WALLET_MIDPOINT_HOOK;
use crate::test_support::test_platform_wallet_manager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::PlatformWallet;
use dpp::identity::Identity;
use dpp::prelude::Identifier;

/// The identity id the scenario threads through both generations: G1 owns
/// it (so the removal's id-keyed unregister names it), and the midpoint
/// recreation re-registers it as G2's — the row the old ordering deleted.
const SHARED_IDENTITY_ID: [u8; 32] = [0x1D; 32];

/// The mnemonic `test_platform_wallet_manager` builds its wallet from, so
/// re-registering from the same seed collides on the same network-scoped
/// `wallet_id` — which is the whole point of the scenario.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

/// Clears [`REMOVE_WALLET_MIDPOINT_HOOK`] on drop, including on panic, so a
/// failing assertion can never leave the hook armed for another test in the
/// same binary.
struct MidpointHookGuard;

impl Drop for MidpointHookGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = REMOVE_WALLET_MIDPOINT_HOOK.lock() {
            *slot = None;
        }
    }
}

/// Requirement: a wallet generation registered while a removal is in flight
/// must survive that removal — in BOTH maps — and the removal must return
/// and tear down the generation it actually validated.
///
/// Deterministic by construction: the re-registration runs from a rendezvous
/// fired inside the removal, in the exact window between the inner-manager
/// removal and the public-map removal, so there is no completion order to
/// race and no sleep. The registration itself is the real
/// `create_wallet_from_seed_bytes` → `register_wallet` path, publishing into
/// the inner `WalletManager` and then `self.wallets` in the production
/// order.
///
/// Why that window is reachable in production: the removal frees the id in
/// the inner manager and only then acquires `self.wallets` — two separately
/// locked stages with no happens-before edge to a concurrent registration,
/// which takes no lifecycle gate at all (it mints its own generation). A
/// remover descheduled in that gap resumes into a map that already names the
/// new generation.
///
/// Before the fix the removal took the public-map entry by KEY: it evicted
/// the freshly registered generation — leaving it registered in the inner
/// manager but invisible and unremovable through `self.wallets` — returned
/// it to the caller, and handed it to `tear_down`, which sweeps that
/// generation's registry tokens and V2 finalized-transaction handles while
/// holding only the OLD generation's gate. The new generation's in-flight
/// payment operations were therefore not excluded, which is the one property
/// the gate exists to provide.
#[tokio::test]
async fn removal_leaves_a_generation_registered_during_it_intact() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let original = manager
        .get_wallet(&wallet_id)
        .await
        .expect("fixture wallet is registered");

    // Give G1 an owned identity + its identity-sync row, so the removal's
    // id-keyed unregister has a real target — the state class a same-seed
    // recreation re-registers under the identical identity id.
    let identity_id = Identifier::new(SHARED_IDENTITY_ID);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("fixture wallet info");
        let identity = Identity::new_with_id_and_keys(
            identity_id,
            Default::default(),
            dpp::version::PlatformVersion::latest(),
        )
        .expect("bare test identity");
        info.identity_manager
            .wallet_identities
            .entry(wallet_id)
            .or_default()
            .insert(0, ManagedIdentity::new(identity, 0));
    }
    manager
        .identity_sync_manager
        .register_identity(identity_id, [])
        .await;

    // Filled by the rendezvous with the generation the re-registration
    // publishes, so the assertions can name it rather than infer it.
    let recreated: Arc<Mutex<Option<Arc<PlatformWallet>>>> = Arc::new(Mutex::new(None));

    let _hook_guard = MidpointHookGuard;
    {
        let manager_for_hook = Arc::clone(&manager);
        let recreated_slot = Arc::clone(&recreated);
        // One-shot: the re-registration must not recurse into a later
        // removal. Only the removal of this test's own generation fires
        // it: every fixture shares the wallet id, and another test's
        // removal running meanwhile passes through.
        let fired = AtomicBool::new(false);
        let target = Arc::clone(original.generation());
        *REMOVE_WALLET_MIDPOINT_HOOK
            .lock()
            .expect("midpoint hook mutex") = Some(Box::new(move |id, generation| {
            let already_fired =
                !Arc::ptr_eq(generation, &target) || fired.swap(true, Ordering::SeqCst);
            let manager = Arc::clone(&manager_for_hook);
            let recreated_slot = Arc::clone(&recreated_slot);
            let id = *id;
            Box::pin(async move {
                if already_fired {
                    return;
                }
                let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
                let seed_bytes = mnemonic.to_seed("");
                // The real registration path: inner `WalletManager` first,
                // then `self.wallets`. `Some(0)` skips the SPV-tip lookup.
                let wallet = manager
                    .create_wallet_from_seed_bytes(
                        Network::Testnet,
                        &seed_bytes,
                        WalletAccountCreationOptions::Default,
                        Some(0),
                    )
                    .await
                    .expect(
                        "the id is free in the inner manager at this point, so a same-seed \
                             re-registration must succeed",
                    );
                assert_eq!(wallet.wallet_id(), id, "the fixture seeds must collide");
                // G2 re-registers the SAME identity (same seed derives the
                // same identities) — the id-keyed sync row the old teardown
                // ordering deleted after the midpoint.
                manager
                    .identity_sync_manager
                    .register_identity(Identifier::new(SHARED_IDENTITY_ID), [])
                    .await;
                // G2 starts a reconcile run that is still in flight when
                // the removal finishes.
                assert!(
                    manager
                        .txo_reconciler()
                        .claim_without_gate(&id, 0)
                        .is_some(),
                    "the recreated wallet holds no run yet"
                );
                *recreated_slot.lock().expect("recreated slot") = Some(wallet);
            })
        }));
    }

    // Capture what teardown was actually handed.
    let torn_down: Arc<Mutex<Option<Arc<WalletGeneration>>>> = Arc::new(Mutex::new(None));
    let torn_down_slot = Arc::clone(&torn_down);

    let removed = manager
        .remove_wallet_with_teardown(&wallet_id, move |wallet| {
            *torn_down_slot.lock().expect("torn-down slot") = Some(Arc::clone(wallet.generation()));
        })
        .await
        .expect("removal of the validated generation succeeds");

    let recreated = recreated
        .lock()
        .expect("recreated slot")
        .clone()
        .expect("the rendezvous must have re-registered the wallet");
    assert!(
        !Arc::ptr_eq(original.generation(), recreated.generation()),
        "the fixture must produce two distinct generations under one wallet id"
    );

    // 1. The removal returns the generation it validated under the gate.
    assert!(
        Arc::ptr_eq(removed.generation(), original.generation()),
        "remove_wallet_with_teardown returned a generation it never validated — it took the \
             public-map entry by key and got the generation registered during the removal"
    );

    // 2. …and tears down that same generation. Sweeping the other one here
    //    would run without holding ITS gate, so its in-flight payment
    //    operations would not be excluded.
    let torn_down = torn_down
        .lock()
        .expect("torn-down slot")
        .clone()
        .expect("tear_down must have run");
    assert!(
        Arc::ptr_eq(&torn_down, original.generation()),
        "tear_down was handed a generation whose lifecycle gate this removal does not hold"
    );

    // 3. The generation registered during the removal is still published.
    let still_registered = manager
        .get_wallet(&wallet_id)
        .await
        .expect("a wallet registered during a removal must remain in the public map");
    assert!(
        Arc::ptr_eq(still_registered.generation(), recreated.generation()),
        "the public map must still name the generation the registration published"
    );

    // 4. …and both maps agree about it: `is_current_generation` compares the
    //    handle against the inner `WalletManager`, so this fails if the
    //    removal evicted it from one map only.
    assert!(
        recreated.core().is_current_generation().await,
        "the re-registered generation must be live in both the inner manager and the public \
             map — evicting it from one leaves an invisible, unremovable wallet"
    );

    // 5. The removed generation is gone.
    assert!(
        !original.core().is_current_generation().await,
        "the validated generation must be gone from the inner manager"
    );

    // 6. The id-keyed side-registry state the recreation installed
    //    survived. Every id-keyed unregister ran BEFORE the inner removal
    //    freed the wallet id, so it could only touch G1's rows — with the
    //    old ordering (unregisters after the midpoint) this row was
    //    deleted out from under the live G2.
    assert!(
        manager
            .identity_sync_manager
            .is_identity_registered(&identity_id)
            .await,
        "the removal's id-keyed unregister deleted the identity-sync row the recreated \
             generation registered mid-removal"
    );

    // 7. So did G2's reconcile run: the removal forgot G1's schedule
    //    while G1 still held the id, so G2's in-flight claim is not
    //    marked forgotten and the page it applies moves its checkpoint.
    let reconciler = manager.txo_reconciler();
    let (_, held) = match reconciler.heal_page_held(&wallet_id, 0).await {
        Some(crate::manager::txo_reconcile::TxoReconcileRead::Page(page, held)) => (page, held),
        other => panic!("G2's claim must still read a heal page, got {other:?}"),
    };
    drop(held);
    reconciler.heal_page_applied(&wallet_id);
    reconciler.finish(
        &wallet_id,
        crate::manager::txo_reconcile::TxoReconcileFinish::Ran,
    );
    let next = reconciler
        .claim_without_gate(&wallet_id, 0)
        .expect("the run finished");
    assert_ne!(
        next.start,
        crate::manager::txo_reconcile::TxoReconcileStart::Heal { resumed: false },
        "the removal forgot the recreated wallet's in-flight run, so its applied page was \
             not kept"
    );
    reconciler.finish(
        &wallet_id,
        crate::manager::txo_reconcile::TxoReconcileFinish::NotRun,
    );
}
