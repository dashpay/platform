//! Tests for reload holds, unresolved-payment marker durability, buffered/
//! overtaken flushes, retained scan states, unconfirmed entry restoration,
//! and restart reply adoption.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::platform_value::BinaryData;
use dpp::version::PlatformVersion;

use super::harness::*;
use crate::changeset::PersistenceCapabilities;
use crate::error::PlatformWalletError;
use crate::test_support::doubles::NoopEventHandler;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::private_contact_requests::PaymentStarted;
use crate::PlatformWalletManager;

#[tokio::test]
async fn should_hold_reloaded_identity_with_unresolved_marker_and_allow_cleared_marker() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Reloaded with unresolved=true holds public & private sends (no private sync releases it).
    let (_m0, before) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = scan_state_snapshot(&before, &alice.id(), true).await;
    let manager = PlatformWalletManager::new(
        Arc::new(
            dashpay_sdk(
                &[&alice.identity, &bob.identity],
                vec![],
                PlatformVersion::latest(),
                None,
            )
            .await,
        ),
        Arc::clone(&kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    let restarted = manager.get_wallet(&before.wallet_id()).await.unwrap();
    assert!(restarted.private_payments_held().await);
    let readiness = restarted
        .identity()
        .dashpay()
        .private_contact_readiness(&alice.id())
        .await
        .unwrap();
    assert!(!readiness.private_payments_restored);
    assert!(readiness.unresolved_private_payment);
    assert!(matches!(
        send_public(
            &restarted,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    ));
    // Private sync alone does not release the hold.
    restarted
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    assert!(restarted.private_payments_held().await);

    // 2. Reloaded with unresolved=false is not held (in shielded builds once store is configured).
    let cleared = scan_state_snapshot(&before, &alice.id(), false).await;
    let m2 = PlatformWalletManager::new(
        Arc::new(
            dashpay_sdk(
                &[&alice.identity, &bob.identity],
                vec![],
                PlatformVersion::latest(),
                None,
            )
            .await,
        ),
        Arc::clone(&cleared),
        Arc::new(NoopEventHandler),
    );
    m2.load_from_persistor().await.unwrap();
    #[cfg(feature = "shielded")]
    let _dir = {
        assert!(
            m2.get_wallet(&before.wallet_id())
                .await
                .unwrap()
                .private_payments_held()
                .await
        );
        let dir = tempfile::tempdir().unwrap();
        m2.configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let restarted2 = m2.get_wallet(&before.wallet_id()).await.unwrap();
    assert!(!restarted2.private_payments_held().await);
    let pub_res = send_public(
        &restarted2,
        &alice.identity,
        &bob.identity,
        &alice.signer,
        &alice.crypto,
    )
    .await;
    assert!(
        !matches!(
            pub_res,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored
                | PlatformWalletError::PrivateContactRequestPending(_))
        ),
        "{pub_res:?}"
    );
}

#[tokio::test]
async fn should_mark_private_payment_unresolved_durably_before_paying_and_clear_on_resolution() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Backend without scan-state capability refuses private payment before paying.
    let no_cap = PrivateTestPersister::attesting(PersistenceCapabilities::NONE);
    let (_m0, w0) = wallet_on(
        no_cap,
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    assert!(matches!(
        send_private(
            &w0,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            no_payment
        )
        .await,
        Err(PlatformWalletError::PrivateContactRecoveryUnsupported)
    ));

    // 2. Buffered backend: marker flushed durably BEFORE pay runs; unmarked once read back.
    let buffered = PrivateTestPersister::buffered();
    let (_m1, w1) = wallet_on(
        Arc::clone(&buffered),
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let durable_before_pay = Arc::new(AtomicBool::new(false));
    let kept = Arc::new(Mutex::new(Vec::new()));
    let pay = {
        let paying = append_entry(&w1, 0, vec![], &kept);
        let (buf, flag, aid) = (
            Arc::clone(&buffered),
            Arc::clone(&durable_before_pay),
            alice.id(),
        );
        move |entry: BinaryData, started: PaymentStarted| {
            flag.store(
                buf.last_durable_marker(&aid) == Some(true),
                Ordering::SeqCst,
            );
            paying(entry, started)
        }
    };
    send_private(
        &w1,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        pay,
    )
    .await
    .expect("paid and read back");
    assert!(durable_before_pay.load(Ordering::SeqCst));
    assert_eq!(buffered.last_marker(&alice.id()), Some(false));

    // 3. Flush failure or overtaken fatal flush refuses BEFORE pay runs.
    buffered.flush_fails.store(true, Ordering::SeqCst);
    assert!(matches!(
        send_private(
            &w1,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            no_payment
        )
        .await,
        Err(PlatformWalletError::Persistence(_))
    ));
    buffered.flush_fails.store(false, Ordering::SeqCst);

    let pers = PrivateTestPersister::attesting(
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
    );
    let (_m2, w2) = wallet_on(
        Arc::clone(&pers),
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    *lock_unpoisoned(&pers.overtaken_by) = Some(w2.persister().clone());
    assert!(matches!(
        send_private(
            &w2,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            no_payment
        )
        .await,
        Err(PlatformWalletError::Persistence(_))
    ));

    // 4. Failing payment that never started clears marker and frees pair;
    //    ShieldedSpendUnconfirmed / ShieldedBroadcastMaybeDelivered keeps pair held.
    let res_fail = send_private(
        &w2,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        |_, _| {
            std::future::ready(Err::<ResponseMetadata, _>(
                PlatformWalletError::InvalidParameter("no notes".into()),
            ))
        },
    )
    .await;
    assert!(res_fail.is_err());
    assert_eq!(pers.last_marker(&alice.id()), Some(false));
    assert!(!pending_to(&w2, ALICE, &bob.identity).await);

    let res_unconf = send_private(
        &w2,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        |_, started| {
            started.mark();
            std::future::ready(Err::<ResponseMetadata, _>(
                PlatformWalletError::ShieldedBroadcastMaybeDelivered("timeout".into()),
            ))
        },
    )
    .await;
    assert!(res_unconf.is_err());
    assert!(pending_to(&w2, ALICE, &bob.identity).await);
}

#[tokio::test]
async fn should_restore_unconfirmed_entries_and_rotations_and_fence_stale_handles() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_am, w) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let _ = send_private(
        &w,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        keep_entry(&kept),
    )
    .await;
    let entry = lock_unpoisoned(&kept).remove(0);

    // Restored fresh wallet reserves pair from unconfirmed entry -> blocks sends until sync settles.
    let (manager, restored) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let pairs = restored
        .identity()
        .dashpay()
        .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice.crypto)
        .await
        .unwrap();
    assert_eq!(pairs, vec![(alice.id(), bob.id())]);
    assert!(pending_to(&restored, ALICE, &bob.identity).await);
    assert!(matches!(
        send_public(
            &restored,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));
    assert!(restored
        .identity()
        .dashpay()
        .hold_for_restored_private_contact_request(
            std::slice::from_ref(&entry),
            &alice.crypto,
            &alice.id(),
            &bob.id(),
        )
        .await
        .unwrap());

    // Once entry is published and synced, reservation settles and restoring again returns empty.
    publish(&restored, 0, vec![entry.to_vec()]).await;
    restored
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    assert!(!pending_to(&restored, ALICE, &bob.identity).await);
    assert!(restored
        .identity()
        .dashpay()
        .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice.crypto)
        .await
        .unwrap()
        .is_empty());

    // A stale handle whose wallet was replaced cannot restore onto the replacement.
    let wid = restored.wallet_id();
    manager.remove_wallet(&wid).await.unwrap();
    let replacement = create_holding(&manager, ALICE_PHRASE, &alice.identity).await;
    assert_eq!(replacement.wallet_id(), wid);
    assert!(restored
        .identity()
        .dashpay()
        .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice.crypto)
        .await
        .is_err());
    assert!(!pending_to(&replacement, ALICE, &bob.identity).await);
}

#[tokio::test]
async fn should_hold_identity_whose_retained_marker_outlived_wallet() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 1. Retained marked record outliving wallet removal holds freshly imported wallet.
    let wid = {
        let (_m, w) = wallet(
            ALICE_PHRASE,
            &alice.identity,
            &[&alice.identity, &bob.identity],
            vec![],
        )
        .await;
        w.wallet_id()
    };
    let retaining = PrivateTestPersister::retaining(
        wid,
        alice.id(),
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
    );
    let m = manager_on(retaining).await;
    m.load_from_persistor().await.unwrap();
    let recreated = create_holding(&m, ALICE_PHRASE, &alice.identity).await;
    assert!(matches!(
        send_public(
            &recreated,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    ));
    assert_eq!(
        managed(&recreated, ALICE, |m| m
            .dashpay()
            .private_contact_requests_position())
        .await,
        0
    );
}

#[tokio::test]
async fn should_adopt_restarted_private_contact_reply_without_repaying() {
    let alice = Party::alice();
    let bob = Party::bob();

    // 2. Restart adoption: Bob replied privately before restart (not read back); after restart
    //    accept_in_kind reads store, finds his reply, and adopts without paying again.
    let (alice_entry, incoming) = alice_to_bob([0x55; 43]).await;
    let (_bm1, bw1) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![alice_entry.clone()],
    )
    .await;
    bw1.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    let bob_kept = Arc::new(Mutex::new(Vec::new()));
    let _ = accept_in_kind(
        &bw1,
        &incoming,
        &bob.signer,
        &bob.crypto,
        keep_entry(&bob_kept),
    )
    .await;
    let bob_entry = lock_unpoisoned(&bob_kept).remove(0).to_vec();

    // Restarted Bob wallet has both entries in store, tracks Alice's incoming request -> adopts!
    let (_bm2, bw2) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![alice_entry, bob_entry],
    )
    .await;
    track_incoming(&bw2, &incoming).await;
    let established = accept_in_kind(&bw2, &incoming, &bob.signer, &bob.crypto, no_payment)
        .await
        .expect("adopts private reply from store");
    assert_eq!(established.contact_identity_id, alice.id());
    assert!(established.outgoing_request.came_privately());
}
