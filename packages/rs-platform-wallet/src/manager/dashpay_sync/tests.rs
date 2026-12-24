use super::*;
use crate::test_support::prelude::*;
use crate::test_support::NoopTestPersister;

use crate::events::EventHandler;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

fn make_manager() -> Arc<PlatformWalletManager<NoopTestPersister>> {
    let sdk = fixtures::mock_sdk();
    let persister = Arc::new(NoopTestPersister);
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
}

async fn register_test_wallet(manager: &Arc<PlatformWalletManager<NoopTestPersister>>) -> WalletId {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let wallet = manager.seeded_wallet(Network::Testnet, &seed_bytes).await;
    wallet.wallet_id()
}

#[tokio::test]
async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
    let manager = make_manager();
    let wallet_id = register_test_wallet(&manager).await;

    assert_eq!(manager.identity_sync().try_queue_depth().unwrap_or(0), 0);

    let summary = manager.dashpay_sync().sync_now().await;

    assert!(summary.wallet_results.contains_key(&wallet_id));
    assert_eq!(summary.success_count(), 1);
    assert_eq!(summary.error_count(), 0);
    assert!(manager.dashpay_sync().last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn sync_now_is_reentrant_safe() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());

    let summary = mgr.sync_now().await;
    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.is_syncing());

    mgr.release_sync_slot_for_test();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    assert!(futures::poll!(quiesce_fut.as_mut()).is_pending());
    assert!(mgr.sync_admission_closed());
    assert!(mgr.is_syncing());

    mgr.release_sync_slot_for_test();
    let drained = tokio::time::timeout(Duration::from_secs(2), quiesce_fut)
        .await
        .unwrap();
    assert!(drained);
    assert!(!mgr.sync_admission_closed());
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());

    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        mgr.quiesce_within(Duration::from_millis(100)),
    )
    .await
    .expect("bounded quiesce must return at its deadline");
    assert!(!drained);
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    assert!(mgr.quiesce().await);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let manager = make_manager();
    let _wallet_id = register_test_wallet(&manager).await;
    let mgr = manager.dashpay_sync_arc();

    let gate_hold = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_then_quick_start_keeps_new_loop_cancellable() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = manager.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}

#[tokio::test]
async fn interval_round_trip() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert_eq!(
        mgr.interval(),
        Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
    );

    mgr.set_interval(Duration::from_secs(0));
    assert_eq!(mgr.interval(), Duration::from_secs(1));

    mgr.set_interval(Duration::from_secs(120));
    assert_eq!(mgr.interval(), Duration::from_secs(120));
}

async fn wait_for_a_pass(stamped: impl Fn() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !stamped() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn should_bar_passes_until_the_quiesce_guard_drops() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let outer = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();
    let inner = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    drop(inner);
    assert!(mgr.sync_admission_closed());

    drop(outer);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn should_never_reopen_admission_after_a_sealed_quiesce() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now().await.is_empty());
    assert!(mgr.sync_admission_closed());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_admission_closed());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(mgr.sync_admission_closed());
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    mgr.release_sync_slot_for_test();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "loop never resumed passes after the wedged pass drained",
    )
    .await;
    assert!(!mgr.sync_admission_closed());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_reopen_a_latched_gate_on_start_when_the_wedged_pass_is_gone() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_admission_closed());

    Arc::clone(&mgr).start();
    assert!(!mgr.sync_admission_closed());

    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "loop never ran a pass after start cleared the latch",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test]
async fn should_reopen_a_drained_latch_on_sync_now() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "the loop never ran its first pass",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    let _guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    let summary = mgr.sync_now().await;

    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let summary = mgr.sync_now().await;

    assert_ne!(summary.sync_unix_seconds, 0);
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_ignore_start_when_loop_is_running() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = manager.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
    assert_eq!(report.detached, 0);
}

// ---- Reads of an identity: on a match, and on the timer ----

mod identity_reads {
    use super::*;
    use crate::changeset::{IdentityKeyDerivationIndices, Merge};
    use crate::test_support::scenario::WalletScenario;
    use crate::test_support::signing::CapturingStore;
    use dash_sdk::query_types::IdentityBalanceAndRevision;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

    const OWNER: u8 = 0x71;

    fn key(id: u32) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: if id == 0 {
                SecurityLevel::MASTER
            } else {
                SecurityLevel::HIGH
            },
            key_type: KeyType::ECDSA_SECP256K1,
            data: vec![id as u8 + 1; KeyType::ECDSA_SECP256K1.default_size()].into(),
            ..Default::default()
        }
        .into()
    }

    /// The identity as the wallet holds it: revision 1, keys 0 and 1, a balance of 1,000.
    fn held() -> Identity {
        let mut identity = Identity::V0(IdentityV0 {
            id: identifier(OWNER),
            public_keys: Default::default(),
            balance: 1_000,
            revision: 1,
        });
        identity.add_public_key(key(0));
        identity.add_public_key(key(1));
        identity
    }

    /// The identity after another device disabled key 1 and added key 2: revision 2.
    fn updated_elsewhere() -> Identity {
        let mut identity = held();
        let mut disabled = key(1);
        disabled.set_disabled_at(1_700_000_000_000);
        identity.add_public_key(disabled);
        identity.add_public_key(key(2));
        identity.set_revision(2);
        identity.set_balance(900);
        identity
    }

    /// A manager whose wallet owns [`held`], on a mock SDK that answers a read of its balance
    /// and revision with `state`, and a read of the identity with `chain` when given, both
    /// proved at `height`.
    async fn fixture(
        state: IdentityBalanceAndRevision,
        chain: Option<Identity>,
        height: u64,
    ) -> (
        Arc<PlatformWalletManager<CapturingStore>>,
        Arc<PlatformWallet>,
        Arc<CapturingStore>,
        dash_sdk::Sdk,
    ) {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        {
            let mut mock = sdk.mock();
            mock.set_response_height(height);
            mock.expect_fetch(identifier(OWNER), Some(state))
                .await
                .unwrap();
            if let Some(chain) = chain {
                mock.expect_fetch(identifier(OWNER), Some(chain))
                    .await
                    .unwrap();
            }
        }
        let store = Arc::new(CapturingStore::default());
        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .persisting_to(store.clone())
            .managing(held())
            .build()
            .await;
        (manager, wallet, store, sdk)
    }

    async fn balance_proved_at(wallet: &PlatformWallet) -> (u64, Option<u64>) {
        let wallets = wallet.wallet_manager().read().await;
        let managed = wallets
            .info(&wallet.wallet_id())
            .managed(&identifier(OWNER));
        (
            managed.identity.balance(),
            managed
                .last_updated_balance_block_time
                .map(|proved_at| proved_at.height),
        )
    }

    /// A read a match asked for stores the balance it proves. Proved below the block of the
    /// match it has not seen what the match reported, so the read stays owed; proved at that
    /// block it settles it.
    #[tokio::test]
    async fn should_keep_an_identity_due_until_a_read_is_proved_at_the_block_of_the_match() {
        let (manager, wallet, _, mut sdk) = fixture((900, 1), None, 99).await;
        let dashpay = manager.dashpay_sync();
        let me = identifier(OWNER);

        dashpay.mark_identity_due(me, false, 100);
        dashpay.mark_identity_due(me, false, 98);
        dashpay.read_due_now().await;
        assert_eq!(balance_proved_at(&wallet).await, (900, Some(99)));
        assert_eq!(
            dashpay.identities_marked_due(),
            BTreeMap::from([(
                me,
                IdentityRead {
                    keys: false,
                    changed_at: 100
                }
            )]),
            "a node one block behind the match answered"
        );
        assert_eq!(dashpay.last_sync_unix_seconds(), None, "no whole pass ran");

        sdk.mock().set_response_height(100);
        dashpay.read_due_now().await;
        assert_eq!(balance_proved_at(&wallet).await, (900, Some(100)));
        assert!(dashpay.identities_marked_due().is_empty());
    }

    /// A balance the wallet already holds, proved at the block of the match or above, is not
    /// read again: its own send stored it. One proved below is read.
    #[tokio::test]
    async fn should_not_read_a_balance_the_wallet_holds_for_the_block_of_the_match() {
        let (manager, wallet, _, _) = fixture((900, 1), None, 120).await;
        let dashpay = manager.dashpay_sync();
        let me = identifier(OWNER);
        {
            let mut wallets = wallet.wallet_manager().write().await;
            wallets
                .info_mut(&wallet.wallet_id())
                .managed_mut(&me)
                .last_updated_balance_block_time = Some(crate::BlockTime::new(100, 0, 0));
        }

        dashpay.mark_identity_due(me, false, 100);
        dashpay.read_due_now().await;
        assert_eq!(
            balance_proved_at(&wallet).await,
            (1_000, Some(100)),
            "nothing was read"
        );
        assert!(dashpay.identities_marked_due().is_empty());

        dashpay.mark_identity_due(me, false, 101);
        dashpay.read_due_now().await;
        assert_eq!(balance_proved_at(&wallet).await, (900, Some(120)));
    }

    /// An identity update made on another device: the key it added is stored without a
    /// derivation breadcrumb, since nothing here checked that this wallet derives it, and the
    /// key the wallet already held keeps the breadcrumb it has.
    #[tokio::test]
    async fn should_store_a_key_added_elsewhere_without_a_breadcrumb_and_keep_a_held_one() {
        let chain = updated_elsewhere();
        let (manager, wallet, store, _) = fixture((900, 2), Some(chain.clone()), 100).await;
        let me = identifier(OWNER);
        let wallet_id = wallet.wallet_id();
        {
            let mut wallets = wallet.wallet_manager().write().await;
            wallets
                .info_mut(&wallet_id)
                .managed_mut(&me)
                .add_key(key(1), Some((wallet_id, 0, 1)), wallet.persister())
                .unwrap();
        }
        let slot = |key_index| {
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index,
            })
        };
        assert_eq!(
            store.stored_key(me, 1).unwrap().derivation_indices,
            slot(1),
            "the wallet derived key 1 itself"
        );

        let dashpay = manager.dashpay_sync();
        dashpay.mark_identity_due(me, true, 100);
        dashpay.read_due_now().await;
        assert!(dashpay.identities_marked_due().is_empty());

        let added = store.stored_key(me, 2).expect("the added key is stored");
        assert_eq!(added.public_key, chain.public_keys()[&2]);
        assert_eq!(added.derivation_indices, None);
        assert_eq!(added.wallet_id, None);

        let mut stored = PlatformWalletChangeSet::default();
        for write in store.take() {
            stored.merge(write);
        }
        let keys = stored.identity_keys.unwrap().upserts;
        assert_eq!(keys[&(me, 1)].public_key, chain.public_keys()[&1]);
        assert_eq!(keys[&(me, 1)].derivation_indices, slot(1));
        assert_eq!(keys[&(me, 1)].wallet_id, Some(wallet_id));
        assert_eq!(keys[&(me, 2)].derivation_indices, None);
        assert_eq!(stored.identities.unwrap().identities[&me].revision, 2);
    }

    /// A read that asked only for the balance still reads the keys when Platform holds a
    /// later revision than the wallet: an identity update the stream did not show.
    #[tokio::test]
    async fn should_read_the_keys_when_the_revision_moved() {
        let (manager, wallet, _, _) = fixture((900, 2), Some(updated_elsewhere()), 100).await;
        let dashpay = manager.dashpay_sync();
        dashpay.mark_identity_due(identifier(OWNER), false, 100);
        dashpay.read_due_now().await;
        let wallets = wallet.wallet_manager().read().await;
        let identity = &wallets
            .info(&wallet.wallet_id())
            .managed(&identifier(OWNER))
            .identity;
        assert_eq!(identity.revision(), 2);
        assert!(identity.public_keys().contains_key(&2));
    }

    /// The balance of a moved revision is stored before the keys are read. When that read fails,
    /// the keys stay owed, though the balance alone would now settle the match.
    #[tokio::test]
    async fn should_keep_the_keys_due_when_only_the_balance_of_a_moved_revision_was_read() {
        let (manager, wallet, _, mut sdk) = fixture((900, 2), None, 100).await;
        let dashpay = manager.dashpay_sync();
        let me = identifier(OWNER);
        dashpay.mark_identity_due(me, false, 100);
        dashpay.read_due_now().await;
        assert_eq!(balance_proved_at(&wallet).await, (900, Some(100)));
        assert_eq!(
            dashpay.identities_marked_due(),
            BTreeMap::from([(
                me,
                IdentityRead {
                    keys: true,
                    changed_at: 100
                }
            )])
        );

        sdk.mock()
            .expect_fetch(me, Some(updated_elsewhere()))
            .await
            .unwrap();
        dashpay.read_due_now().await;
        assert!(dashpay.identities_marked_due().is_empty());
        let wallets = wallet.wallet_manager().read().await;
        let identity = &wallets.info(&wallet.wallet_id()).managed(&me).identity;
        assert_eq!(identity.revision(), 2);
    }

    /// A caller may drop a pass while it waits: the reads it did not make stay owed.
    #[tokio::test]
    async fn should_keep_the_reads_of_a_dropped_pass_due() {
        let (manager, wallet, _, _) = fixture((900, 1), None, 100).await;
        let dashpay = manager.dashpay_sync();
        dashpay.mark_identity_due(identifier(OWNER), true, 100);
        let marked = dashpay.identities_marked_due();
        {
            let _held = wallet.wallet_manager().write().await;
            let mut pass = Box::pin(dashpay.read_due_identities());
            assert!(futures::poll!(pass.as_mut()).is_pending());
        }
        assert_eq!(dashpay.identities_marked_due(), marked);
    }

    /// While a stream reports what the identities do, every identity the wallets own is read
    /// once per [`IDENTITY_READ_INTERVAL`] by the timed pass, whatever the pace of the pass:
    /// the read that shows what no match reports. Without a stream nothing is read on a timer.
    #[tokio::test(start_paused = true)]
    async fn should_read_every_identity_once_per_interval_while_they_are_streamed() {
        let (manager, wallet, _, mut sdk) = fixture((900, 1), None, 10).await;
        let dashpay = manager.dashpay_sync();

        dashpay.sync_now().await;
        assert_eq!(
            balance_proved_at(&wallet).await,
            (1_000, None),
            "no stream: as before, nothing reads the identity on a timer"
        );

        dashpay.set_own_identities_streamed(true);
        dashpay.sync_now().await;
        assert_eq!(balance_proved_at(&wallet).await, (900, Some(10)));

        sdk.mock().set_response_height(11);
        tokio::time::sleep(IDENTITY_READ_INTERVAL - Duration::from_secs(1)).await;
        dashpay.sync_now().await;
        assert_eq!(
            balance_proved_at(&wallet).await.1,
            Some(10),
            "not read again within the interval"
        );

        tokio::time::sleep(Duration::from_secs(1)).await;
        dashpay.sync_now().await;
        assert_eq!(balance_proved_at(&wallet).await.1, Some(11));
    }
}
