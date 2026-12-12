//! Tests for sending, accepting, unconfirmed-public holds, stale-handle
//! generation fences, channel mutual exclusion, pre-v15 gating, rotation
//! exhaustion, and signing-key fallback.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::ContextProvider;
use dash_sdk::query_types::Documents;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::document::Document;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::bip32::DerivationPath;
use platform_encryption::{
    account_reference_version, decrypt_account_label, decrypt_extended_public_key,
    ACCOUNT_REFERENCE_VERSION_SHIFT,
};
use tokio::sync::Notify;

use super::harness::*;
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::util::lock_unpoisoned;
use crate::wallet::identity::crypto::provider::{ContactCryptoProvider, SeedCryptoProvider};
use crate::wallet::identity::network::contact_info::contact_info_docs_query;
use crate::wallet::identity::network::contact_shielded_address::test_hooks::give_every_contact;
use crate::wallet::identity::network::{dashpay_contract, identity_auth_derivation_path_for_type};
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::PaymentDelivery;

// ---------------------------------------------------------------------------
// Core private send / sync / accept / in-kind reply lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_send_read_and_accept_a_private_contact_request() {
    let alice = Party::alice();
    let bob = Party::bob();
    let shielded_address = [0x55; 43];
    let (_am, alice_wallet) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let given = give_every_contact(shielded_address);
    let sent = send_private(
        &alice_wallet,
        &alice.identity,
        &bob.identity,
        Some("Alice".to_string()),
        &alice.signer,
        &alice.crypto,
        append_entry(&alice_wallet, 0, vec![], &kept),
    )
    .await
    .expect("Alice sends");
    drop(given);

    let entry = lock_unpoisoned(&kept).remove(0);
    assert_eq!(entry.len(), 589);
    assert_eq!(sent.sender_key_index, ENCRYPTION_KEY_ID);
    assert_eq!(sent.recipient_key_index, DECRYPTION_KEY_ID);
    assert_eq!(sent.created_at, BLOCK_TIME_MS);
    assert!(sent.came_privately());
    managed(&alice_wallet, ALICE, |m| {
        assert_eq!(
            m.dashpay().sent_contact_requests().get(&bob.id()),
            Some(&sent)
        );
        assert!(
            m.dashpay()
                .private_contact(&bob.id())
                .unwrap()
                .sent_privately
        );
    })
    .await;

    // A later public send to the same pair is refused.
    assert!(matches!(
        send_public(&alice_wallet, &alice.identity, &bob.identity, &alice.signer, &alice.crypto).await,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(r)) if r == bob.id()
    ));

    // Bob syncs, reads Alice's request + shielded address + decryptable xpub & label.
    let (_bm, bob_wallet) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.to_vec()],
    )
    .await;
    let bob_view = bob_wallet.identity().dashpay();
    let report = bob_view
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .expect("Bob reads store");
    assert_eq!(report.pages_read, 1);
    assert!(report.complete);
    assert_eq!(report.next_position, 1);
    assert!(report.rejected.is_empty());

    let received = managed(&bob_wallet, BOB, |m| {
        assert_eq!(m.dashpay().private_contact_requests_position(), 1);
        let priv_c = m.dashpay().private_contact(&alice.id()).unwrap();
        assert!(priv_c.received_privately);
        assert_eq!(priv_c.shielded_address, Some(shielded_address));
        m.dashpay().incoming_contact_requests()[&alice.id()].clone()
    })
    .await;
    assert_eq!(received.account_reference, sent.account_reference);
    assert!(received.came_privately());

    // Verify Bob's ECDH shared secret opens both xpub and label.
    let bob_dec_path = identity_auth_derivation_path_for_type(
        key_wallet::Network::Testnet,
        key_wallet::bip32::KeyDerivationType::ECDSA,
        0,
        DECRYPTION_KEY_ID,
    )
    .unwrap();
    let alice_enc_pk = secp256k1::PublicKey::from_secret_key(&identity_secret_key(
        ALICE_PHRASE,
        ENCRYPTION_KEY_ID,
    ));
    let shared = bob
        .crypto
        .ecdh_shared_secret(&bob_dec_path, &alice_enc_pk)
        .await
        .unwrap();
    assert!(decrypt_extended_public_key(&shared, &received.encrypted_public_key).is_ok());
    assert_eq!(
        decrypt_account_label(&shared, received.encrypted_account_label.as_ref().unwrap()).unwrap(),
        "Alice"
    );

    // Public accept is refused; in-kind accept replies privately and establishes contact.
    assert!(matches!(
        bob_view
            .accept_contact_request_with_external_signer(&received, &bob.signer, &bob.crypto)
            .await,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(s)) if s == alice.id()
    ));
    let bob_kept = Arc::new(Mutex::new(Vec::new()));
    let established = accept_in_kind(
        &bob_wallet,
        &received,
        &bob.signer,
        &bob.crypto,
        append_entry(&bob_wallet, 0, vec![entry.to_vec()], &bob_kept),
    )
    .await
    .expect("Bob accepts privately");
    assert_eq!(established.contact_identity_id, alice.id());
    assert!(established.outgoing_request.came_privately());
    assert_eq!(lock_unpoisoned(&bob_kept).len(), 1);
}

#[tokio::test]
async fn should_accept_a_public_request_replying_in_kind() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_bm, bob_wallet) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let incoming = public_request(&alice.identity, &bob.identity, 0);

    // Unknown request is refused without paying.
    assert!(matches!(
        accept_in_kind(&bob_wallet, &incoming, &bob.signer, &bob.crypto, no_payment).await,
        Err(PlatformWalletError::ContactRequestNotFound(s)) if s == alice.id()
    ));

    // Tracked public request attempts public reply (no payment) and adopts if already sent.
    track_incoming(&bob_wallet, &incoming).await;
    let res = accept_in_kind(&bob_wallet, &incoming, &bob.signer, &bob.crypto, no_payment).await;
    assert!(
        !matches!(
            res,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                _
            ))
        ),
        "{res:?}"
    );
}

#[tokio::test]
async fn should_recover_sent_private_request_and_report_only_newly_recorded() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_am, alice_wallet) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = send_private(
        &alice_wallet,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        append_entry(&alice_wallet, 0, vec![], &kept),
    )
    .await
    .expect("sent");
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();

    // Fresh restored Alice wallet recovers the sent request from the store alone.
    let (_rm, restored) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    let r1 = restored
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .expect("sync 1");
    assert_eq!(r1.requests.len(), 1);
    assert_eq!(r1.requests[0].account_reference, sent.account_reference);

    // Re-reading from position 0 reports nothing new (already tracked).
    managed(&restored, ALICE, |_| ()).await;
    {
        let iw = restored.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&restored.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .rewind_private_store_read_to(0);
    }
    let r2 = restored
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .expect("sync 2");
    assert!(r2.requests.is_empty());
}

// ---------------------------------------------------------------------------
// Single-in-flight / unconfirmed private & public sends + drop cancellation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_keep_unconfirmed_private_request_pending_and_release_dropped_before_pay() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_am, alice_wallet) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;

    // 1. Send dropped while stalled before paying releases its reservation.
    let (stalled, asked) = TestSigner::stalled(ALICE_PHRASE, &alice.identity);
    let dropped_send = tokio::spawn({
        let w = Arc::clone(&alice_wallet);
        let a = alice.identity.clone();
        let b = bob.identity.clone();
        let c = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), key_wallet::Network::Testnet);
        async move { send_private(&w, &a, &b, None, &stalled, &c, no_payment).await }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !asked.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("signer reached");
    assert!(pending_to(&alice_wallet, ALICE, &bob.identity).await);
    dropped_send.abort();
    let _ = dropped_send.await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while pending_to(&alice_wallet, ALICE, &bob.identity).await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reservation released on drop");

    // 2. Paid request not yet read back stays pending, blocking both private and public sends.
    let kept = Arc::new(Mutex::new(Vec::new()));
    let res = send_private(
        &alice_wallet,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        keep_entry(&kept),
    )
    .await;
    assert!(matches!(
        source_of(&res),
        Err(PlatformWalletError::PrivateContactRequestPending(r)) if *r == bob.id()
    ));
    assert!(pending_to(&alice_wallet, ALICE, &bob.identity).await);
    assert!(matches!(
        send_private(
            &alice_wallet,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            no_payment
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));
    assert!(matches!(
        send_public(
            &alice_wallet,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    ));

    // Once entry appears and sync reads it back, pending clears.
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();
    publish(&alice_wallet, 0, vec![entry]).await;
    alice_wallet
        .identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .expect("sync settles");
    assert!(!pending_to(&alice_wallet, ALICE, &bob.identity).await);
}

#[tokio::test]
async fn should_hold_and_settle_unconfirmed_public_requests_with_exact_rebroadcast_rules() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (counting, signed) = TestSigner::counting(ALICE_PHRASE, &alice.identity);

    // Case 1: unconfirmed public accept held -> retry refused without signing -> proved doc settles & returns it.
    let (m, w, transition, reference) =
        unconfirmed_public_request(&alice.identity, &bob.identity, &counting, &alice.crypto).await;
    assert!(w
        .identity()
        .dashpay()
        .public_contact_request_unconfirmed(&alice.id(), &bob.id())
        .await
        .unwrap());
    assert_eq!(signed.load(Ordering::SeqCst), 1);

    // Private send and identity removal are refused while unconfirmed public request stands.
    let priv_err = send_private(
        &w,
        &alice.identity,
        &bob.identity,
        None,
        &counting,
        &alice.crypto,
        no_payment,
    )
    .await;
    assert!(matches!(
        source_of(&priv_err),
        Err(PlatformWalletError::PublicContactRequestUnconfirmed(r)) if *r == bob.id()
    ));
    assert!(m.remove_identity_from_device(&alice.id()).await.is_err());

    // Proved doc on Platform: retry returns it without re-signing or rebroadcasting.
    let doc = sent_request_document(&alice.identity, &bob.identity, reference);
    expect_sent_request(&w, &alice.identity, &bob.identity, reference, Some(doc)).await;
    let retried = send_public(&w, &alice.identity, &bob.identity, &counting, &alice.crypto)
        .await
        .expect("settles from Platform");
    assert_eq!(retried.account_reference, reference);
    assert_eq!(signed.load(Ordering::SeqCst), 1);
    assert!(unconfirmed_to(&w, ALICE, &bob.identity).await.is_none());

    // Case 2: rebroadcasts exact saved bytes when pair is clear, and does not rebroadcast if pair went private or read rewound.
    let (_m2, w2, tx2, ref2) =
        unconfirmed_public_request(&alice.identity, &bob.identity, &alice.signer, &alice.crypto)
            .await;
    let before = broadcasts_of(&w2, &tx2).await;
    expect_sent_request(&w2, &alice.identity, &bob.identity, ref2, None).await;
    // Rewind private read (via unignore, which rewinds even at position 0) -> settle must not rebroadcast.
    {
        let iw = w2.identity();
        let mut wm = iw.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&w2.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap();
        let carol = Identifier::from([9; 32]);
        managed.ignore_sender(&carol);
        managed.unignore_sender(&carol);
        assert!(managed.dashpay().private_store_read_rewound());
    }
    let _ = w2
        .identity()
        .dashpay()
        .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
        .await;
    assert_eq!(broadcasts_of(&w2, &tx2).await, before);

    // Re-read store to end -> rebroadcasts exact saved bytes.
    w2.identity()
        .dashpay()
        .sync_private_contact_requests(&alice.crypto, 4)
        .await
        .unwrap();
    let _ = w2
        .identity()
        .dashpay()
        .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
        .await;
    assert!(broadcasts_of(&w2, &tx2).await > before);

    // Nonce advanced with no doc on Platform releases the hold.
    expect_dashpay_nonce(&w2, &alice.identity, 5).await;
    assert_eq!(
        w2.identity()
            .dashpay()
            .settle_unconfirmed_public_request(&alice.id(), &bob.id(), false)
            .await
            .unwrap(),
        None
    );
    assert!(unconfirmed_to(&w2, ALICE, &bob.identity).await.is_none());
    let _ = transition;
}

#[tokio::test]
async fn should_refuse_concurrent_public_and_cross_channel_sends_and_protect_newer_tracked() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (m, w) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let view = w.identity().dashpay();

    // Active public claim blocks both a second public send and a private send.
    let claim = view
        .claim_public_pair(&alice.id(), &bob.id(), false, false)
        .await
        .unwrap()
        .unwrap();
    let second_pub = send_public(
        &w,
        &alice.identity,
        &bob.identity,
        &alice.signer,
        &alice.crypto,
    )
    .await;
    assert!(matches!(
        source_of(&second_pub),
        Err(PlatformWalletError::PublicContactRequestUnconfirmed(_))
    ));
    claim.release().await;

    // Cross-channel: a public send paused during preparation (call 2, after
    // verify_seed_binds and claim_public_pair) blocks removal and concurrent sends.
    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut hooked = HookedCrypto::new(ALICE_PHRASE);
    hooked.before_receiving_xpub =
        Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
    let pub_task = tokio::spawn({
        let w = Arc::clone(&w);
        let a = alice.identity.clone();
        let b = bob.identity.clone();
        let s = signer(ALICE_PHRASE, &a);
        async move { send_public(&w, &a, &b, &s, &hooked).await }
    });
    reached.notified().await;
    assert!(m.remove_identity_from_device(&alice.id()).await.is_err());
    release.notify_one();
    let _ = pub_task.await;

    // Recording an older sent request never overwrites a newer tracked version.
    let xpub = alice
        .crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    let older = 7u32;
    let newer = older + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    let newest = older + (2 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    {
        let iw = w.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&w.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(
                public_request(&alice.identity, &bob.identity, newer),
                &iw.persister,
            )
            .unwrap();
    }
    let ans = view
        .record_sent_contact_request(
            &alice.id(),
            &bob.id(),
            public_request(&alice.identity, &bob.identity, older),
            0,
            xpub,
        )
        .await
        .unwrap();
    assert_eq!(ans.account_reference, newer);
    let ans2 = view
        .record_sent_contact_request(
            &alice.id(),
            &bob.id(),
            public_request(&alice.identity, &bob.identity, newest),
            0,
            xpub,
        )
        .await
        .unwrap();
    assert_eq!(ans2.account_reference, newest);
}

#[tokio::test]
async fn should_class_failed_dashpay_contract_read_as_not_sent() {
    struct FailsAfterStoreRead {
        dashpay: Arc<DataContract>,
        answered: AtomicBool,
    }
    impl ContextProvider for FailsAfterStoreRead {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _v: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            if self.answered.swap(true, Ordering::SeqCst) {
                Err(ContextProviderError::Generic(
                    "contract store offline".into(),
                ))
            } else {
                Ok(Some(Arc::clone(&self.dashpay)))
            }
        }
        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }
        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config("no quorum keys".into()))
        }
        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    let alice = Party::alice();
    let bob = Party::bob();
    let (counting, signed) = TestSigner::counting(ALICE_PHRASE, &alice.identity);
    let (_m, w) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    w.identity()
        .sdk
        .set_context_provider(FailsAfterStoreRead {
            dashpay: dashpay_contract().unwrap(),
            answered: AtomicBool::new(false),
        })
        .unwrap();

    let err = send_public(&w, &alice.identity, &bob.identity, &counting, &alice.crypto)
        .await
        .unwrap_err();
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(signed.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// Stale-handle generation fences & wallet removal / re-creation races
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_fence_stale_handles_across_wallet_removal_and_recreation() {
    let alice = Party::alice();
    let bob = Party::bob();
    let persistence = PrivateTestPersister::inline();
    let (manager, old_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let old_claim = old_wallet
        .identity()
        .dashpay()
        .claim_public_pair(&alice.id(), &bob.id(), false, false)
        .await
        .unwrap()
        .unwrap();
    let xpub = alice
        .crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();

    // Remove and re-create wallet under the same id.
    manager
        .remove_wallet(&old_wallet.wallet_id())
        .await
        .unwrap();
    let new_wallet = create_holding(&manager, ALICE_PHRASE, &alice.identity).await;
    #[cfg(feature = "shielded")]
    new_wallet.persister().private_payments_restored();
    assert_eq!(new_wallet.wallet_id(), old_wallet.wallet_id());

    // New wallet takes its own claim; dropping old claim leaves new claim intact.
    let new_claim = new_wallet
        .identity()
        .dashpay()
        .claim_public_pair(&alice.id(), &bob.id(), false, false)
        .await
        .unwrap()
        .unwrap();
    drop(old_claim);
    assert!(
        managed(&new_wallet, ALICE, |m| {
            m.dashpay().public_contact_request_claimed(&bob.id())
        })
        .await
    );
    drop(new_claim);
    assert!(
        !managed(&new_wallet, ALICE, |m| {
            m.dashpay().public_contact_request_claimed(&bob.id())
        })
        .await
    );

    // Stale handle cannot register accounts, mark channel broken, stamp markers, or send.
    assert!(old_wallet
        .identity()
        .dashpay()
        .register_contact_account(&alice.id(), &bob.id(), 0, xpub)
        .await
        .is_err());
    old_wallet
        .identity()
        .dashpay()
        .mark_contact_channel_broken(&alice.id(), &bob.id())
        .await;
    old_wallet
        .identity()
        .dashpay()
        .note_external_account_registered(&alice.id(), &bob.id(), &[0; 96])
        .await;
    assert!(matches!(
        old_wallet
            .identity()
            .dashpay()
            .with_managed(&alice.id(), |m| m.reserve_private_reply(bob.id()))
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert!(matches!(
        old_wallet
            .identity()
            .dashpay()
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    ));
    assert!(matches!(
        send_private(
            &old_wallet,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            no_payment
        )
        .await,
        Err(PlatformWalletError::WalletNotFound(_)
            | PlatformWalletError::WalletRemovedBeforeSend(_))
    ));
    assert!(matches!(
        send_public(
            &old_wallet,
            &alice.identity,
            &bob.identity,
            &alice.signer,
            &alice.crypto
        )
        .await,
        Err(PlatformWalletError::WalletNotFound(_)
            | PlatformWalletError::WalletRemovedBeforeSend(_))
    ));

    // Removal is not blocked while a public request is paused during signing; once removed, send returns WalletRemovedBeforeSend.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let parked = TestSigner::parked(
        ALICE_PHRASE,
        &alice.identity,
        Arc::clone(&entered),
        Arc::clone(&release),
    );
    expect_dashpay_nonce(&new_wallet, &alice.identity, 3).await;
    let send_task = tokio::spawn({
        let w = Arc::clone(&new_wallet);
        let a = alice.identity.clone();
        let b = bob.identity.clone();
        let c = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), key_wallet::Network::Testnet);
        async move { send_public(&w, &a, &b, &parked, &c).await }
    });
    entered.notified().await;
    manager
        .remove_wallet(&new_wallet.wallet_id())
        .await
        .unwrap();
    release.notify_one();
    let res = send_task.await.unwrap();
    assert!(
        matches!(res, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
        "{res:?}"
    );
}

// ---------------------------------------------------------------------------
// Pre-v15 protocol version gating, rotation exhaustion, reply adoption
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_gate_public_sends_by_protocol_version_15_evidence() {
    let alice = Party::alice();
    let bob = Party::bob();
    let v14 = PlatformVersion::get(14).expect("protocol version 14");

    // Verified network below 15 proceeds to public transition without reading private store.
    let (_m, w) = wallet_at(
        PrivateTestPersister::inline(),
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![],
        v14,
        Some(14),
    )
    .await;
    let sent = send_public(&w, &bob.identity, &alice.identity, &bob.signer, &bob.crypto).await;
    assert!(
        matches!(&sent, Err(PlatformWalletError::Sdk(e)) if e.to_string().contains("GetIdentityContractNonceRequest")),
        "{sent:?}"
    );
    assert!(!store_read(&w, BOB).await);

    // Verified network at 15 or unverified refuses with ProtocolVersionNotActive.
    for verified in [Some(15), None] {
        let (_m, w) = wallet_at(
            PrivateTestPersister::inline(),
            BOB_PHRASE,
            &bob.identity,
            &[&alice.identity, &bob.identity],
            vec![],
            v14,
            verified,
        )
        .await;
        let sent = send_public(&w, &bob.identity, &alice.identity, &bob.signer, &bob.crypto).await;
        assert!(
            matches!(
                &sent,
                Err(PlatformWalletError::Sdk(
                    dash_sdk::Error::ProtocolVersionNotActive { .. }
                ))
            ),
            "verified={verified:?}: {sent:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_request_once_every_rotation_version_is_used() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_m, w) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = send_private(
        &w,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        append_entry(&w, 0, vec![], &kept),
    )
    .await
    .unwrap();
    assert_eq!(account_reference_version(sent.account_reference), 0);

    let mut exhausted = sent.clone();
    exhausted.account_reference = (sent.account_reference & 0x0FFF_FFFF) | (15 << 28);
    {
        let iw = w.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&w.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(exhausted, &iw.persister)
            .unwrap();
    }
    let res = send_private(
        &w,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        no_payment,
    )
    .await;
    assert!(
        matches!(&res, Err(PlatformWalletError::InvalidParameter(msg)) if msg.contains("no account reference version is left")),
        "{res:?}"
    );
    assert!(!pending_to(&w, ALICE, &bob.identity).await);
}

#[tokio::test]
async fn should_adopt_private_reply_recorded_in_between() {
    let alice = Party::alice();
    let bob = Party::bob();
    let (entry, incoming) = alice_to_bob([0x55; 43]).await;
    let (_bm, bob_wallet) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    bob_wallet
        .identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();

    // First accept sends Bob's reply; second accept adopts it without paying.
    let kept = Arc::new(Mutex::new(Vec::new()));
    bob_wallet
        .identity()
        .dashpay()
        .accept_private_contact_request(
            &incoming,
            &bob.signer,
            &bob.crypto,
            append_entry(&bob_wallet, 0, vec![entry], &kept),
        )
        .await
        .unwrap();
    let adopted = bob_wallet
        .identity()
        .dashpay()
        .accept_private_contact_request(&incoming, &bob.signer, &bob.crypto, no_payment)
        .await
        .unwrap();
    assert_eq!(adopted.contact_identity_id, alice.id());
}

// ---------------------------------------------------------------------------
// Signing-key fallback when first key is unavailable (#6588)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn should_fallback_to_next_signing_key_across_public_private_and_contact_info() {
    let alice_id = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
    let bob = Party::bob();
    let carol = Party::carol();
    let alice_crypto =
        SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), key_wallet::Network::Testnet);

    // 1. Public contact request
    let (_m, w) = wallet(ALICE_PHRASE, &alice_id, &[&alice_id, &bob.identity], vec![]).await;
    expect_dashpay_nonce(&w, &alice_id, 3).await;
    let (s, asked) = TestSigner::first_key_unavailable(ALICE_PHRASE, &alice_id, None, None);
    let sent = send_public(&w, &alice_id, &bob.identity, &s, &alice_crypto).await;
    assert!(
        matches!(&sent, Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed())
    );
    assert_eq!(
        *lock_unpoisoned(&asked),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID]
    );
    let (tx, _) = unconfirmed_to(&w, ALICE, &bob.identity)
        .await
        .expect("held");
    assert_eq!(tx.signature_public_key_id(), Some(SECOND_SIGNING_KEY_ID));

    // 2. Private contact request
    let (_m, w) = wallet(ALICE_PHRASE, &alice_id, &[&alice_id, &bob.identity], vec![]).await;
    let (s, asked) = TestSigner::first_key_unavailable(ALICE_PHRASE, &alice_id, None, None);
    let kept = Arc::new(Mutex::new(Vec::new()));
    send_private(
        &w,
        &alice_id,
        &bob.identity,
        None,
        &s,
        &alice_crypto,
        append_entry(&w, 0, vec![], &kept),
    )
    .await
    .expect("private send with second key");
    assert_eq!(
        *lock_unpoisoned(&asked),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID]
    );
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();
    let (_bm, bw) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice_id, &bob.identity],
        vec![entry],
    )
    .await;
    bw.identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .unwrap();
    assert!(
        managed(&bw, BOB, |m| m
            .dashpay()
            .incoming_request(&alice_id.id())
            .is_some())
        .await
    );

    // 3. contactInfo publish
    let (_m, w) = wallet(
        ALICE_PHRASE,
        &alice_id,
        &[&alice_id, &bob.identity, &carol.identity],
        vec![],
    )
    .await;
    {
        let iw = w.identity();
        let mut wm = iw.wallet_manager.write().await;
        let m = wm
            .get_wallet_info_mut(&w.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice_id.id())
            .unwrap();
        for c in [&bob.identity, &carol.identity] {
            m.add_established_contact(EstablishedContact::new(
                c.id(),
                public_request(&alice_id, c, 0),
                public_request(c, &alice_id, 0),
            ));
        }
    }
    let mut sdk = (*w.identity().sdk).clone();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            contact_info_docs_query(&alice_id.id(), None).unwrap(),
            Some(Documents::new()),
        )
        .await
        .unwrap();
    expect_dashpay_nonce(&w, &alice_id, 3).await;
    let (s, asked) = TestSigner::first_key_unavailable(ALICE_PHRASE, &alice_id, None, None);
    let published = w
        .identity()
        .dashpay()
        .set_contact_info_with_external_signer(
            &alice_id.id(),
            &bob.id(),
            Some("Bob".to_string()),
            None,
            false,
            &s,
            &alice_crypto,
        )
        .await;
    assert_eq!(
        *lock_unpoisoned(&asked),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID]
    );
    assert!(format!("{published:?}").contains("BroadcastStateTransitionRequest"));

    // 4. Key disabled or wallet replaced mid-retry stops immediately without trying second key.
    for replace_wallet in [false, true] {
        let (_m, w) = wallet(ALICE_PHRASE, &alice_id, &[&alice_id, &bob.identity], vec![]).await;
        expect_dashpay_nonce(&w, &alice_id, 3).await;
        let (s, asked) = if replace_wallet {
            TestSigner::first_key_unavailable(ALICE_PHRASE, &alice_id, None, Some(Arc::clone(&w)))
        } else {
            TestSigner::first_key_unavailable(
                ALICE_PHRASE,
                &alice_id,
                Some((Arc::clone(&w), alice_id.id(), SECOND_SIGNING_KEY_ID)),
                None,
            )
        };
        let pub_res = send_public(&w, &alice_id, &bob.identity, &s, &alice_crypto).await;
        assert!(pub_res.is_err());
        if !replace_wallet {
            assert!(format!("{pub_res:?}").contains(SIGNER_KEY_UNAVAILABLE_PREFIX));
        }
        assert_eq!(*lock_unpoisoned(&asked), vec![SIGNING_KEY_ID]);
        assert!(unconfirmed_to(&w, ALICE, &bob.identity).await.is_none());

        let (_m, w) = wallet(ALICE_PHRASE, &alice_id, &[&alice_id, &bob.identity], vec![]).await;
        let (s, asked) = if replace_wallet {
            TestSigner::first_key_unavailable(ALICE_PHRASE, &alice_id, None, Some(Arc::clone(&w)))
        } else {
            TestSigner::first_key_unavailable(
                ALICE_PHRASE,
                &alice_id,
                Some((Arc::clone(&w), alice_id.id(), SECOND_SIGNING_KEY_ID)),
                None,
            )
        };
        let kept = Arc::new(Mutex::new(Vec::new()));
        let priv_res = send_private(
            &w,
            &alice_id,
            &bob.identity,
            None,
            &s,
            &alice_crypto,
            append_entry(&w, 0, vec![], &kept),
        )
        .await;
        assert!(priv_res.is_err());
        assert_eq!(*lock_unpoisoned(&asked), vec![SIGNING_KEY_ID]);
        assert!(lock_unpoisoned(&kept).is_empty());
    }
}
