//! Round-trip: bind → persist → simulated restart → seedless rebind.

use crate::{shielded_identity_account_index, test_support::prelude::*};
use dpp::shielded::builder::OrchardProver;
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Mutex},
};

use grovedb_commitment_tree::Scope;

use crate::{
    changeset::ShieldedSubwalletStartState,
    test_support::funded_wallet_manager_from_seed,
    wallet::shielded::{
        keys::OrchardKeySet, store::ShieldedStore, NetworkShieldedCoordinator,
        ShieldedBalanceSource, ShieldedLocalBalanceState, ShieldedNote, SubwalletId,
    },
};

/// Persister double for both halves of the round trip:
/// - `store` captures every queued changeset (the persist half);
/// - `load` serves whatever viewing-key rows the test staged via
///   [`Self::serve_viewing_keys`] (the restart half). Load calls are
///   counted so the test can assert the seedless path actually read
///   persistence rather than short-circuiting.
#[derive(Default)]
pub(crate) struct CapturingPersistence {
    pub(super) stored: Mutex<Vec<PlatformWalletChangeSet>>,
    durability_events: Mutex<Vec<&'static str>>,
    fail_flush: std::sync::atomic::AtomicBool,
    serve: Mutex<BTreeMap<SubwalletId, Vec<u8>>>,
    serve_subwallets: Mutex<BTreeMap<SubwalletId, ShieldedSubwalletStartState>>,
    load_calls: Mutex<usize>,
    load_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    gated_load_entered: tokio::sync::Notify,
    fail_next_load: Mutex<bool>,
    /// Refuses the next round that retires activity rows.
    refuse_next_correction: std::sync::atomic::AtomicBool,
}

impl CapturingPersistence {
    fn captured_viewing_keys(&self) -> BTreeMap<SubwalletId, Vec<u8>> {
        let mut out = BTreeMap::new();
        for cs in self.stored.lock().unwrap().iter() {
            if let Some(shielded) = &cs.shielded {
                for (id, fvk) in &shielded.viewing_keys {
                    out.insert(*id, fvk.clone());
                }
            }
        }
        out
    }

    pub(super) fn serve_viewing_keys(&self, rows: BTreeMap<SubwalletId, Vec<u8>>) {
        *self.serve.lock().unwrap() = rows;
    }

    fn serve_subwallets(&self, rows: BTreeMap<SubwalletId, ShieldedSubwalletStartState>) {
        *self.serve_subwallets.lock().unwrap() = rows;
    }

    fn load_calls(&self) -> usize {
        *self.load_calls.lock().unwrap()
    }

    fn stored_count(&self) -> usize {
        self.stored.lock().unwrap().len()
    }

    /// The stored rounds that retire activity rows.
    fn corrections(&self) -> Vec<crate::changeset::ShieldedChangeSet> {
        self.stored
            .lock()
            .expect("stored lock")
            .iter()
            .filter_map(|cs| cs.shielded.clone())
            .filter(|shielded| !shielded.removed_activity_ids.is_empty())
            .collect()
    }

    fn gate_next_load(&self) -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.load_gate.lock().unwrap() = Some(rx);
        tx
    }

    async fn gated_load_entered(&self) {
        tokio::time::timeout(Duration::from_secs(60), self.gated_load_entered.notified())
            .await
            .unwrap();
    }
}

impl PlatformWalletPersistence for CapturingPersistence {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::SHIELDED_FVK_RESTART
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.durability_events.lock().unwrap().push("store");
        let correction = changeset
            .shielded
            .as_ref()
            .is_some_and(|shielded| !shielded.removed_activity_ids.is_empty());
        if correction
            && self
                .refuse_next_correction
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(PersistenceError::backend("injected correction rollback"));
        }
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.durability_events.lock().unwrap().push("flush");
        if self.fail_flush.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other(
                "injected flush failure",
            )));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if std::mem::take(&mut *self.fail_next_load.lock().unwrap()) {
            return Err(PersistenceError::backend(
                "injected local restore load failure",
            ));
        }
        let gate = self.load_gate.lock().unwrap().take();
        if let Some(rx) = gate {
            self.gated_load_entered.notify_one();
            let _ = rx.recv();
        }
        *self.load_calls.lock().unwrap() += 1;
        let mut start = ClientStartState::default();
        start.shielded.viewing_keys = self.serve.lock().unwrap().clone();
        start.shielded.per_subwallet = self.serve_subwallets.lock().unwrap().clone();
        Ok(start)
    }
}

pub(super) fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("viewing_key_bind_test_{tag}_{nanos}"))
}

pub(super) fn coordinator_at(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
    coordinator_for(dir, Network::Testnet)
}

fn coordinator_for(dir: &std::path::Path, network: Network) -> Arc<NetworkShieldedCoordinator> {
    std::fs::create_dir_all(dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(network)
        .build()
        .unwrap();
    Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(sdk),
        network,
        db_path,
        store,
    ))
}

pub(super) const BIND_SEED: [u8; 64] = [0x42; 64];

pub(super) async fn platform_wallet_with<P>(persister: Arc<P>) -> PlatformWallet
where
    P: PlatformWalletPersistence + 'static,
{
    let (wallet_manager, wallet_id, balance, _signer) =
        funded_wallet_manager_from_seed(BIND_SEED, StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(mock_testnet());
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    PlatformWallet::new(
        sdk,
        wallet_id,
        wallet_manager,
        balance,
        Arc::new(tokio::sync::Notify::new()),
        persister as Arc<dyn PlatformWalletPersistence>,
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    )
}

mod zero_amount_tests {
    use super::*;
    use crate::error::PlatformWalletError;
    use dpp::address_funds::PlatformAddress;
    use dpp::identity::IdentityPublicKey;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use futures::FutureExt;
    use grovedb_commitment_tree::ProvingKey;

    struct PanicProver;

    impl OrchardProver for PanicProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("zero-amount spends must not invoke the prover");
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Spend {
        Transfer,
        Unshield,
        Withdraw,
        IdentityTopUp,
        IdentityCreate,
    }

    #[derive(Clone, Copy, Debug)]
    enum Held {
        StoreLock,
        ShieldGuard,
        Nothing,
    }

    async fn assert_zero_amount_rejected(spend: Spend) {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
        let network = wallet.network();
        let seed = [0x42; 64];
        wallet
            .bind_shielded(&seed, &[0], &coordinator)
            .await
            .unwrap();
        let recipient = OrchardKeySet::from_seed(&[0x43; 64], network, 0)
            .unwrap()
            .default_address
            .to_raw_address_bytes();
        let platform_address = PlatformAddress::P2pkh([0x11; 20]).to_bech32m_string(network);
        let core_address = dashcore::Address::dummy(network, 1).to_string();
        let identity_id = identifier(0x11);
        let (identity_key, _) = IdentityPublicKey::random_ecdsa_master_authentication_key(
            0,
            Some(1),
            PlatformVersion::latest(),
        )
        .unwrap();
        let identity_signer = simple_signer::signer::SimpleSigner::default();

        for held in [Held::StoreLock, Held::ShieldGuard, Held::Nothing] {
            let _store_guard = match held {
                Held::StoreLock => Some(coordinator.store().write().await),
                _ => None,
            };
            let _shield_guard = match held {
                Held::ShieldGuard => Some(wallet.shielded().funding.lock().await),
                _ => None,
            };
            let result = async {
                match spend {
                    Spend::Transfer => {
                        wallet
                            .shielded_transfer_to(
                                &coordinator,
                                &seed,
                                0,
                                &recipient,
                                0,
                                [0; 36],
                                PanicProver,
                            )
                            .await
                    }
                    Spend::Unshield => {
                        wallet
                            .shielded_unshield_to(
                                &coordinator,
                                &seed,
                                0,
                                &platform_address,
                                0,
                                PanicProver,
                            )
                            .await
                    }
                    Spend::Withdraw => {
                        wallet
                            .shielded_withdraw_to(
                                &coordinator,
                                &seed,
                                0,
                                &core_address,
                                0,
                                1,
                                PanicProver,
                            )
                            .await
                    }
                    Spend::IdentityTopUp => wallet
                        .shielded_identity_top_up_from_pool(
                            &coordinator,
                            &seed,
                            0,
                            &identity_id,
                            0,
                            PanicProver,
                        )
                        .await
                        .map(|_| ()),
                    Spend::IdentityCreate => wallet
                        .shielded_identity_create_from_pool(
                            &coordinator,
                            &seed,
                            0,
                            0,
                            vec![(
                                identity_key.clone(),
                                IdentityPublicKeyInCreation::from(&identity_key),
                            )],
                            0,
                            PlatformAddress::P2pkh([0x11; 20]),
                            &identity_signer,
                            PanicProver,
                        )
                        .await
                        .map(|_| ()),
                }
            }
            .now_or_never()
            .unwrap_or_else(|| panic!("{spend:?} waited while {held:?} was held"));
            let expected = match spend {
                Spend::IdentityCreate => "denomination 0 is not a member",
                _ => "amount must be > 0",
            };
            let error = result.as_ref().unwrap_err();
            assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(message)
                    if message.starts_with(expected),
                "{spend:?} returned {result:?} while {held:?} was held");
        }
    }

    #[tokio::test]
    async fn should_reject_zero_amount_transfer_before_reserving_notes() {
        assert_zero_amount_rejected(Spend::Transfer).await;
    }

    #[tokio::test]
    async fn should_reject_zero_amount_unshield_before_reserving_notes() {
        assert_zero_amount_rejected(Spend::Unshield).await;
    }

    #[tokio::test]
    async fn should_reject_zero_amount_withdraw_before_reserving_notes() {
        assert_zero_amount_rejected(Spend::Withdraw).await;
    }

    #[tokio::test]
    async fn should_reject_zero_amount_identity_top_up_before_reserving_notes() {
        assert_zero_amount_rejected(Spend::IdentityTopUp).await;
    }

    #[tokio::test]
    async fn should_reject_zero_denomination_identity_create_before_reserving_notes() {
        assert_zero_amount_rejected(Spend::IdentityCreate).await;
    }
}

#[tokio::test]
async fn should_refuse_a_bind_with_a_seed_that_is_not_the_wallets() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("foreign_seed_bind"));
    let stored_before = persister.stored_count();

    let err = wallet
        .bind_shielded(&[0x99u8; 64], &[0], &coordinator)
        .await
        .unwrap_err();
    assert_matches!(&err, crate::PlatformWalletError::ShieldedKeyDerivation(message)
            if message.contains("does not belong to this wallet"));
    assert!(!wallet.is_shielded_bound().await);
    assert_eq!(persister.stored_count(), stored_before);
    assert!(persister.captured_viewing_keys().is_empty());
    assert!(coordinator.registered_subwallets().await.is_empty());

    wallet
        .bind_shielded(&BIND_SEED, &[0], &coordinator)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_refuse_an_account_add_with_a_seed_that_is_not_the_wallets() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("foreign_seed_add"));
    wallet
        .bind_shielded(&BIND_SEED, &[0], &coordinator)
        .await
        .unwrap();
    let stored_before = persister.stored_count();

    let err = wallet
        .shielded_add_account(&[0x99u8; 64], 1)
        .await
        .unwrap_err();
    assert_matches!(&err, crate::PlatformWalletError::ShieldedKeyDerivation(message)
            if message.contains("does not belong to this wallet"));
    assert_eq!(persister.stored_count(), stored_before);
    assert!(!wallet.shielded_account_indices().await.contains(&1));

    wallet.shielded_add_account(&BIND_SEED, 1).await.unwrap();
    assert!(wallet.shielded_account_indices().await.contains(&1));
}

#[tokio::test]
async fn bind_fails_closed_without_fvk_restart_capabilities() {
    let persister = Arc::new(NoPlatformPersistence);
    let wallet = platform_wallet_with(persister).await;
    let coordinator = coordinator_at(&temp_dir("missing_capabilities"));

    let err = wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("shielded_viewing_keys"),
        "error must name the missing feature capability: {err}"
    );
    assert!(!wallet.is_shielded_bound().await);
}

#[tokio::test]
async fn local_balance_bind_load_error_surfaces_and_retry_hydrates() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("local_load_retry"));
    *persister.fail_next_load.lock().unwrap() = true;
    let error = wallet
        .bind_shielded(&BIND_SEED, &[0], &coordinator)
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("injected local restore load failure"));
    assert_eq!(
        coordinator
            .local_balance_snapshot(wallet.wallet_id())
            .await
            .unwrap(),
        ShieldedLocalBalanceState::Unbound
    );
    assert!(!wallet.is_shielded_bound().await);

    wallet
        .bind_shielded(&BIND_SEED, &[0], &coordinator)
        .await
        .unwrap();
    let ShieldedLocalBalanceState::Ready(snapshot) = coordinator
        .local_balance_snapshot(wallet.wallet_id())
        .await
        .unwrap()
    else {
        panic!("retry must hydrate")
    };
    assert_eq!(
        snapshot.accounts[&0].source,
        ShieldedBalanceSource::NoHistory
    );
}

/// A legacy scan row folding a receipt into a send, for account 0 of
/// `wallet_id`, with the notes that split it (the send's recovery only
/// when `with_send`).
fn legacy_aggregate_rows(
    wallet_id: WalletId,
    with_send: bool,
) -> (SubwalletId, ShieldedSubwalletStartState, [u8; 32]) {
    use crate::wallet::shielded::activity::{
        compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus,
        ShieldedDirection,
    };
    use crate::wallet::shielded::ShieldedOutgoingNote;
    let receipt = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [1; 32],
        value: 7_000,
        block_height: 12,
        is_spent: false,
        note_data: vec![0; 115],
    };
    let send = ShieldedOutgoingNote {
        cmx: [2; 32],
        recipient: vec![3; 43],
        value: 500,
        memo: vec![0; 36],
        block_height: 12,
    };
    let cmxs = vec![receipt.cmx, send.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: send.value,
        fee: None,
        counterparty: Some(send.recipient.clone()),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let id = aggregate.id;
    (
        SubwalletId::new(wallet_id, 0),
        ShieldedSubwalletStartState {
            notes: vec![receipt],
            outgoing_notes: if with_send { vec![send] } else { Vec::new() },
            activity: vec![aggregate],
            has_sync_state: true,
            last_synced_index: 1,
        },
        id,
    )
}

#[tokio::test]
async fn should_retry_a_refused_restore_correction_on_the_next_identical_bind() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("refused_correction_bind"));
    let (id, rows, aggregate) = legacy_aggregate_rows(wallet.wallet_id(), true);
    persister.serve_subwallets(BTreeMap::from([(id, rows)]));
    persister
        .refuse_next_correction
        .store(true, std::sync::atomic::Ordering::SeqCst);

    for expected in [0, 1, 1] {
        wallet
            .bind_shielded(&BIND_SEED, &[0, 1], &coordinator)
            .await
            .expect("bind");
        let corrections = persister.corrections();
        assert_eq!(corrections.len(), expected);
        // Reconciling only the other account leaves account 0's work
        // outstanding.
        let mut other = crate::changeset::ShieldedSyncStartState::default();
        other.per_subwallet.insert(
            SubwalletId::new(wallet.wallet_id(), 1),
            ShieldedSubwalletStartState::default(),
        );
        coordinator
            .restore_for_wallet(wallet.wallet_id(), &other)
            .await
            .expect("restore");
    }
    let correction = &persister.corrections()[0];
    assert_eq!(
        correction.removed_activity_ids[&id],
        std::collections::BTreeSet::from([aggregate])
    );
    assert_eq!(correction.activity_entries[&id].len(), 2);
}

#[tokio::test]
async fn should_finish_a_deferred_split_when_an_identical_bind_finds_its_notes() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("deferred_split_bind"));
    let (id, partial, aggregate) = legacy_aggregate_rows(wallet.wallet_id(), false);
    persister.serve_subwallets(BTreeMap::from([(id, partial.clone())]));
    wallet
        .bind_shielded(&BIND_SEED, &[0], &coordinator)
        .await
        .expect("bind");
    assert!(persister.corrections().is_empty());

    // The same incomplete snapshot is no reason to restore again; one that
    // changed is.
    let (_, complete, _) = legacy_aggregate_rows(wallet.wallet_id(), true);
    let snapshot = |sub: &ShieldedSubwalletStartState| {
        let mut start = crate::changeset::ShieldedSyncStartState::default();
        start.per_subwallet.insert(id, sub.clone());
        start
    };
    {
        let install = coordinator.begin_install(wallet.wallet_id()).await;
        assert!(!install.restore_outstanding(&snapshot(&partial)).await);
        assert!(install.restore_outstanding(&snapshot(&complete)).await);
        let mut reordered = partial.clone();
        reordered.notes.reverse();
        reordered.activity.reverse();
        assert!(!install.restore_outstanding(&snapshot(&reordered)).await);
        // A revision of the same activity row is new evidence too.
        let mut revised = partial.clone();
        revised.activity[0].spent_nullifiers.push([9; 32]);
        assert!(install.restore_outstanding(&snapshot(&revised)).await);
    }
    persister.serve_subwallets(BTreeMap::from([(id, complete)]));
    for _ in 0..2 {
        wallet
            .bind_shielded(&BIND_SEED, &[0], &coordinator)
            .await
            .expect("bind");
        let corrections = persister.corrections();
        assert_eq!(corrections.len(), 1);
        assert_eq!(
            corrections[0].removed_activity_ids[&id],
            std::collections::BTreeSet::from([aggregate])
        );
    }
}

#[tokio::test]
async fn bind_persists_viewing_keys_and_restart_rebinds_seedlessly() {
    let seed = [0x42u8; 64];
    let accounts = [0u32, 1u32];

    let persister1 = Arc::new(CapturingPersistence::default());
    let wallet1 = platform_wallet_with(Arc::clone(&persister1)).await;
    let coordinator1 = coordinator_at(&temp_dir("session1"));
    wallet1
        .bind_shielded(&seed, &accounts, &coordinator1)
        .await
        .unwrap();

    let original_addresses = wallet1.shielded_default_addresses().await;
    assert_eq!(original_addresses.len(), 2);

    let captured = persister1.captured_viewing_keys();
    assert_eq!(captured.len(), 2);
    for &account in &accounts {
        let row = captured
            .get(&SubwalletId::new(wallet1.wallet_id(), account))
            .unwrap();
        assert_eq!(row.len(), 96);
    }

    let persister2 = Arc::new(CapturingPersistence::default());
    let wallet2 = platform_wallet_with(Arc::clone(&persister2)).await;
    let restored_rows: BTreeMap<SubwalletId, Vec<u8>> = accounts
        .iter()
        .map(|&account| {
            (
                SubwalletId::new(wallet2.wallet_id(), account),
                captured[&SubwalletId::new(wallet1.wallet_id(), account)].clone(),
            )
        })
        .collect();
    persister2.serve_viewing_keys(restored_rows);
    let session2_dir = temp_dir("session2");
    let coordinator2 = coordinator_at(&session2_dir);
    let subwallet = SubwalletId::new(wallet2.wallet_id(), 0);
    persister2.serve_subwallets(BTreeMap::from([(
        subwallet,
        ShieldedSubwalletStartState {
            notes: [100, 200]
                .into_iter()
                .enumerate()
                .map(|(index, value)| ShieldedNote {
                    position: index as u64,
                    cmx: [index as u8 + 1; 32],
                    nullifier: [index as u8 + 1; 32],
                    value,
                    block_height: 12,
                    is_spent: false,
                    note_data: vec![0; 115],
                })
                .collect(),
            has_sync_state: true,
            last_synced_index: 2,
            ..Default::default()
        },
    )]));
    coordinator2
        .store()
        .write()
        .await
        .arm_redrive(
            subwallet,
            fixtures::redrive([7; 32], [8; 32], vec![[2; 32]], vec![9; 32]),
        )
        .unwrap();
    drop(coordinator2);
    let coordinator2 = coordinator_at(&session2_dir);

    let rebound = wallet2
        .bind_shielded_from_persisted(&accounts, &coordinator2)
        .await
        .unwrap();
    assert!(rebound);
    assert!(persister2.load_calls() >= 1);
    assert!(wallet2.is_shielded_bound().await);

    let restored_addresses = wallet2.shielded_default_addresses().await;
    assert_eq!(restored_addresses.len(), 2);
    for &account in &accounts {
        assert_eq!(
            restored_addresses.get(&account),
            original_addresses.get(&account)
        );
    }

    let balances = wallet2.shielded_balances(&coordinator2).await.unwrap();
    assert_eq!(balances.get(&0), Some(&100));
    assert_eq!(balances.get(&1), Some(&0));
    let ShieldedLocalBalanceState::Ready(local) = coordinator2
        .local_balance_snapshot(wallet2.wallet_id())
        .await
        .unwrap()
    else {
        panic!("seedless bind must hydrate the local ledger")
    };
    assert_eq!(local.accounts[&0].spendable_credits, 100);
    assert_eq!(local.accounts[&0].last_scanned_index, Some(2));
    assert_eq!(local.accounts[&0].source, ShieldedBalanceSource::Restored);
    assert_eq!(local.accounts[&1].spendable_credits, 0);
    assert_eq!(local.accounts[&1].last_scanned_index, None);
    assert_eq!(local.accounts[&1].source, ShieldedBalanceSource::NoHistory);

    assert!(persister2.captured_viewing_keys().is_empty());
}

#[tokio::test]
async fn bind_rejects_a_viewing_key_change_for_an_already_persisted_account() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("rekey_refused"));

    // Durable row from an earlier bind, under a different seed. Derived
    // on the wallet's own network so the SEED is the only difference —
    // otherwise the refusal could be a network mismatch instead.
    let persisted =
        crate::wallet::shielded::OrchardKeySet::from_seed(&[0x99u8; 64], wallet.sdk().network, 0)
            .unwrap()
            .viewing_keys();
    let mut rows = BTreeMap::new();
    rows.insert(
        SubwalletId::new(wallet.wallet_id(), 0),
        persisted.to_fvk_bytes().to_vec(),
    );
    persister.serve_viewing_keys(rows);

    let err = wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("differs"),
        "error must name the key conflict: {err}"
    );

    assert!(!wallet.is_shielded_bound().await);
    assert!(persister.captured_viewing_keys().is_empty());
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test]
async fn bind_after_wallet_removal_is_refused() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("detached_bind"));

    wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(coordinator.registered_subwallets().await.len(), 1);

    wallet.mark_shielded_detached();
    coordinator.unregister_wallet(wallet.wallet_id()).await;
    let persisted_before = persister.stored_count();

    let err = wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("removed from the manager"),
        "error must name the removal: {err}"
    );
    assert!(coordinator.registered_subwallets().await.is_empty());
    assert_eq!(persister.stored_count(), persisted_before);
}

async fn finish_removal(
    wallet: &PlatformWallet,
    coordinator: &NetworkShieldedCoordinator,
    teardown: tokio::sync::OwnedRwLockWriteGuard<()>,
) {
    wallet.mark_shielded_detached();
    coordinator.unregister_wallet(wallet.wallet_id()).await;
    drop(teardown);
}

#[tokio::test]
async fn should_store_no_viewing_key_for_a_bind_admitted_behind_a_removal() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("bind_behind_removal"));
    let seed = [0x42u8; 64];

    let teardown = wallet.generation().teardown_guard().await;
    let mut bind = std::pin::pin!(wallet.bind_shielded(&seed, &[0], &coordinator));
    assert!(futures::poll!(bind.as_mut()).is_pending());
    finish_removal(&wallet, &coordinator, teardown).await;

    let err = bind.await.unwrap_err();
    assert_matches!(err, crate::PlatformWalletError::WalletNotFound(_));
    assert_eq!(persister.stored_count(), 0);
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test]
async fn should_store_no_viewing_key_for_an_account_added_behind_a_removal() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("add_account_behind_removal"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    let stored_before = persister.stored_count();

    let teardown = wallet.generation().teardown_guard().await;
    let mut add = std::pin::pin!(wallet.shielded_add_account(&seed, 1));
    assert!(futures::poll!(add.as_mut()).is_pending());
    finish_removal(&wallet, &coordinator, teardown).await;

    let err = add.await.unwrap_err();
    assert_matches!(err, crate::PlatformWalletError::WalletNotFound(_));
    assert_eq!(persister.stored_count(), stored_before);
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_hold_a_removal_until_a_bind_in_flight_returns() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("removal_behind_bind"));
    let seed = [0x42u8; 64];

    let release = persister.gate_next_load();
    let binder = {
        let (wallet, coordinator) = (wallet.clone(), Arc::clone(&coordinator));
        tokio::spawn(async move { wallet.bind_shielded(&seed, &[0], &coordinator).await })
    };
    persister.gated_load_entered().await;

    let mut removal = std::pin::pin!(wallet.generation().teardown_guard());
    assert!(futures::poll!(removal.as_mut()).is_pending());

    release.send(()).unwrap();
    binder.await.unwrap().unwrap();
    let stored = persister.stored_count();
    assert!(persister
        .captured_viewing_keys()
        .contains_key(&SubwalletId::new(wallet.wallet_id(), 0)));

    finish_removal(&wallet, &coordinator, removal.await).await;
    assert_eq!(persister.stored_count(), stored);
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test]
async fn add_account_rejects_a_viewing_key_change_for_a_persisted_account() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("add_account_rekey"));
    let seed = [0x42u8; 64];

    let network = wallet.sdk().network;
    let views0 = crate::wallet::shielded::OrchardKeySet::from_seed(&seed, network, 0)
        .unwrap()
        .viewing_keys();
    let foreign1 = crate::wallet::shielded::OrchardKeySet::from_seed(&[0x99u8; 64], network, 1)
        .unwrap()
        .viewing_keys();
    let mut rows = BTreeMap::new();
    rows.insert(
        SubwalletId::new(wallet.wallet_id(), 0),
        views0.to_fvk_bytes().to_vec(),
    );
    rows.insert(
        SubwalletId::new(wallet.wallet_id(), 1),
        foreign1.to_fvk_bytes().to_vec(),
    );
    persister.serve_viewing_keys(rows);

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    let persisted_before = persister.stored_count();

    let err = wallet.shielded_add_account(&seed, 1).await.unwrap_err();
    assert!(
        format!("{err}").contains("differs"),
        "error must name the key conflict: {err}"
    );
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);
    assert_eq!(persister.stored_count(), persisted_before);
}

#[tokio::test]
async fn should_not_restore_a_snapshot_for_a_bind_admitted_behind_a_clear() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("bind_behind_clear"));
    let id = SubwalletId::new(wallet.wallet_id(), 0);

    let mut snapshot = BTreeMap::new();
    snapshot.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![crate::wallet::shielded::ShieldedNote {
                position: 7,
                cmx: [0x2A; 32],
                nullifier: [0xE0; 32],
                block_height: 100,
                is_spent: false,
                value: 1_000,
                note_data: vec![0u8; 115],
            }],
            last_synced_index: 900_000,
            ..Default::default()
        },
    );
    persister.serve_subwallets(snapshot);

    let install = coordinator.begin_install(wallet.wallet_id()).await;
    let (cleared, bound, ()) = tokio::join!(
        coordinator.clear(),
        wallet.bind_shielded(&[0x42u8; 64], &[0], &coordinator),
        async move { drop(install) },
    );
    cleared.unwrap();
    bound.unwrap();
    assert!(persister.load_calls() > 0);

    let store = coordinator.store().read().await;
    assert!(store.get_all_notes(id).unwrap().is_empty());
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
}

async fn assert_clear_refused_while_in_flight<F>(
    persister: &CapturingPersistence,
    coordinator: &NetworkShieldedCoordinator,
    operation: F,
) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let generation = coordinator.clear_generation();
    let registered = coordinator.registered_subwallets().await;
    let release = persister.gate_next_load();
    let operation = tokio::spawn(operation);
    persister.gated_load_entered().await;

    let refused = match futures::poll!(std::pin::pin!(coordinator.clear())) {
        std::task::Poll::Ready(refused) => refused,
        std::task::Poll::Pending => {
            release.send(()).unwrap();
            panic!("the Clear waited for the operation in flight");
        }
    };
    assert_matches!(
        refused,
        Err(crate::PlatformWalletError::ShieldedOperationInProgress)
    );
    assert_eq!(coordinator.clear_generation(), generation);
    assert_eq!(coordinator.registered_subwallets().await, registered);

    release.send(()).unwrap();
    let outcome = operation.await.unwrap();
    coordinator
        .clear()
        .await
        .expect("clear succeeds once the operation has returned");
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_a_clear_while_a_bind_is_in_flight() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("clear_refused_during_bind"));

    let bind = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(&coordinator);
        async move {
            wallet
                .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
                .await
        }
    };
    assert_clear_refused_while_in_flight(&persister, &coordinator, bind)
        .await
        .unwrap();
    assert!(!persister.captured_viewing_keys().is_empty());
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_a_clear_while_a_persisted_bind_is_in_flight() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("clear_refused_during_persisted_bind"));
    wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap();
    persister.serve_viewing_keys(persister.captured_viewing_keys());

    let bind = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(&coordinator);
        async move {
            wallet
                .bind_shielded_from_persisted(&[0], &coordinator)
                .await
        }
    };
    let found = assert_clear_refused_while_in_flight(&persister, &coordinator, bind)
        .await
        .unwrap();
    assert!(found);
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_a_clear_while_an_account_add_is_in_flight() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("clear_refused_during_account_add"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();

    let add = {
        let wallet = wallet.clone();
        async move { wallet.shielded_add_account(&seed, 1).await }
    };
    assert_clear_refused_while_in_flight(&persister, &coordinator, add)
        .await
        .unwrap();
    assert!(persister
        .captured_viewing_keys()
        .contains_key(&SubwalletId::new(wallet.wallet_id(), 1)));
}

#[tokio::test]
async fn should_refuse_an_account_add_after_a_clear_until_the_wallet_is_bound_again() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("account_add_after_clear"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    let stored = persister.stored_count();

    coordinator.clear().await.unwrap();
    let refused = wallet.shielded_add_account(&seed, 1).await;
    assert_matches!(refused, Err(crate::PlatformWalletError::ShieldedNotBound));
    assert_eq!(persister.stored_count(), stored);
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    wallet.shielded_add_account(&seed, 1).await.unwrap();
    assert_eq!(wallet.shielded_account_indices().await, vec![0, 1]);
}

#[tokio::test]
async fn should_refuse_token_pool_spends_after_a_clear_until_the_wallet_is_bound_again() {
    use grovedb_commitment_tree::ProvingKey;

    struct PanicProver;
    impl OrchardProver for PanicProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("a spend refused at admission must not prove");
        }
    }

    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    let coordinator = coordinator_at(&temp_dir("token_spend_after_clear"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    coordinator.clear().await.unwrap();

    let contract = identifier(0x66);
    let recipient = dpp::address_funds::OrchardAddress::from(
        OrchardKeySet::from_seed(&[0x43; 64], wallet.network(), 0)
            .unwrap()
            .default_address,
    );
    let transfer = wallet
        .shielded_token_transfer(
            &coordinator,
            &seed,
            0,
            &contract,
            0,
            &recipient,
            5,
            PanicProver,
        )
        .await;
    assert_matches!(transfer, Err(crate::PlatformWalletError::ShieldedNotBound));
    let unshield = wallet
        .shielded_token_unshield(
            &coordinator,
            &seed,
            0,
            &contract,
            0,
            &identifier(0x11),
            5,
            PanicProver,
        )
        .await;
    assert_matches!(unshield, Err(crate::PlatformWalletError::ShieldedNotBound));
}

#[tokio::test]
async fn should_refuse_an_account_add_admitted_behind_a_clear() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("account_add_behind_clear"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    let stored = persister.stored_count();

    let install = coordinator.begin_install(wallet.wallet_id()).await;
    let (cleared, added, ()) = tokio::join!(
        coordinator.clear(),
        wallet.shielded_add_account(&seed, 1),
        async move { drop(install) },
    );
    cleared.unwrap();
    assert_matches!(added, Err(crate::PlatformWalletError::ShieldedNotBound));
    assert_eq!(persister.stored_count(), stored);
}

#[tokio::test]
async fn should_refuse_a_bind_on_a_second_coordinator_while_the_first_exists() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let first = coordinator_at(&temp_dir("bind_first_coordinator"));
    let second = coordinator_at(&temp_dir("bind_second_coordinator"));
    let seed = [0x42u8; 64];
    let account = SubwalletId::new(wallet.wallet_id(), 0);
    wallet.bind_shielded(&seed, &[0], &first).await.unwrap();
    let stored = persister.stored_count();
    let loads = persister.load_calls();

    let seeded = wallet.bind_shielded(&seed, &[0], &second).await;
    assert_matches!(seeded, Err(crate::PlatformWalletError::InvalidParameter(_)));
    let seedless = wallet.bind_shielded_from_persisted(&[0], &second).await;
    assert_matches!(
        seedless,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );
    assert!(second.registered_subwallets().await.is_empty());
    assert!(first.registered_subwallets().await.contains(&account));
    assert_eq!(persister.stored_count(), stored);
    assert_eq!(persister.load_calls(), loads);

    wallet.bind_shielded(&seed, &[0], &first).await.unwrap();
}

#[tokio::test]
async fn should_refuse_a_second_coordinator_after_a_bind_dropped_once_it_registered() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let first = coordinator_at(&temp_dir("bind_dropped_first_coordinator"));
    let second = coordinator_at(&temp_dir("bind_dropped_second_coordinator"));
    let seed = [0x42u8; 64];

    let reader = wallet.shielded().keys.read().await;
    let mut bind = Box::pin(wallet.bind_shielded(&seed, &[0], &first));
    assert!(futures::poll!(bind.as_mut()).is_pending());
    drop(bind);
    drop(reader);
    assert!(first
        .registered_subwallets()
        .await
        .contains(&SubwalletId::new(wallet.wallet_id(), 0)));

    let refused = wallet.bind_shielded(&seed, &[0], &second).await;
    assert_matches!(
        refused,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );
    assert!(second.registered_subwallets().await.is_empty());
    wallet.bind_shielded(&seed, &[0], &first).await.unwrap();
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_second_bind_cannot_commit_inside_another_binds_transaction() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("bind_interleave"));
    let wallet_id = wallet.wallet_id();

    let views = OrchardKeySet::from_seed(&[0x42; 64], wallet.network(), 0)
        .unwrap()
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, persister.clone()),
        )
        .await
        .unwrap();

    let mut snapshot = BTreeMap::new();
    snapshot.insert(
        SubwalletId::new(wallet_id, 0),
        ShieldedSubwalletStartState {
            last_synced_index: 1,
            ..Default::default()
        },
    );
    persister.serve_subwallets(snapshot);

    let store_guard = coordinator.store().write().await;
    let bind_a = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move {
            wallet
                .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
                .await
        })
    };
    for _ in 0..200 {
        if !wallet.shielded_account_indices().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(coordinator.registered_subwallets().await.len(), 1);

    let bind_b = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move {
            wallet
                .bind_shielded(&[0x42u8; 64], &[0, 1], &coordinator)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(coordinator.registered_subwallets().await.len(), 1);

    drop(store_guard);
    bind_a.await.unwrap().unwrap();
    bind_b.await.unwrap().unwrap();

    let registered: Vec<u32> = coordinator
        .registered_subwallets()
        .await
        .into_iter()
        .map(|id| id.account_index)
        .collect();
    assert_eq!(registered, wallet.shielded_account_indices().await);
    assert_eq!(registered, vec![0, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_account_does_not_hold_the_key_slot_across_host_persistence() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("add_account_slot"));
    let seed = [0x42u8; 64];

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();

    let release = persister.gate_next_load();
    let adder = {
        let wallet = wallet.clone();
        tokio::spawn(async move { wallet.shielded_add_account(&seed, 1).await })
    };
    persister.gated_load_entered().await;

    let read = tokio::time::timeout(
        Duration::from_millis(500),
        wallet.shielded_account_indices(),
    )
    .await;
    assert_eq!(
        read.expect("reading the key slot must not block on host persistence"),
        vec![0]
    );

    release.send(()).unwrap();
    adder.await.unwrap().unwrap();
    assert_eq!(wallet.shielded_account_indices().await, vec![0, 1]);
}

#[tokio::test]
async fn rebind_without_persisted_rows_reports_false_and_binds_nothing() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("no_rows"));

    let rebound = wallet
        .bind_shielded_from_persisted(&[0], &coordinator)
        .await
        .unwrap();
    assert!(!rebound);
    assert!(!wallet.is_shielded_bound().await);

    let seed = [0x42u8; 64];
    let views0 = crate::wallet::shielded::OrchardKeySet::from_seed(&seed, Network::Testnet, 0)
        .unwrap()
        .viewing_keys();
    let mut rows = BTreeMap::new();
    rows.insert(
        SubwalletId::new(wallet.wallet_id(), 0),
        views0.to_fvk_bytes().to_vec(),
    );
    persister.serve_viewing_keys(rows);

    let rebound = wallet
        .bind_shielded_from_persisted(&[0, 1], &coordinator)
        .await
        .unwrap();
    assert!(!rebound);
    assert!(!wallet.is_shielded_bound().await);

    let mut rows = BTreeMap::new();
    rows.insert(SubwalletId::new(wallet.wallet_id(), 0), vec![0u8; 5]);
    persister.serve_viewing_keys(rows);
    assert!(wallet
        .bind_shielded_from_persisted(&[0], &coordinator)
        .await
        .is_err());
}

#[tokio::test]
async fn should_keep_wallet_and_coordinator_keys_when_guarded_registration_is_rejected() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("bind_identity_guard"));
    wallet
        .bind_shielded(&[0x42; 64], &[0], &coordinator)
        .await
        .unwrap();
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, fixtures::redrive([1; 32], [2; 32], vec![], vec![3; 64]))
        .unwrap();
    wallet
        .bind_shielded(&[0x42; 64], &[1], &coordinator)
        .await
        .unwrap_err();
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);
    assert_eq!(coordinator.registered_subwallets().await, vec![id]);
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn fresh_address_and_own_check_follow_the_bound_account() {
    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;

    assert_eq!(wallet.shielded_fresh_address(0).await.unwrap(), None);
    assert_eq!(wallet.is_own_shielded_address(0, &[0u8; 43]).await, None);

    let coordinator = coordinator_at(&temp_dir("fresh_address"));
    wallet
        .bind_shielded(&[0x42u8; 64], &[0], &coordinator)
        .await
        .unwrap();

    let default = wallet.shielded_default_address(0).await.unwrap();
    let fresh = wallet.shielded_fresh_address(0).await.unwrap().unwrap();
    assert_ne!(fresh, default);
    assert_eq!(wallet.shielded_fresh_address(1).await.unwrap(), None);

    assert_eq!(wallet.is_own_shielded_address(0, &fresh).await, Some(true));
    assert_eq!(
        wallet.is_own_shielded_address(0, &default).await,
        Some(true)
    );
    let foreign = fixtures::orchard_keys(&[0x24u8; 64], 0)
        .default_address
        .to_raw_address_bytes();
    assert_eq!(
        wallet.is_own_shielded_address(0, &foreign).await,
        Some(false)
    );
    assert_eq!(
        wallet.is_own_shielded_address(0, &fresh[..42]).await,
        Some(false)
    );
    assert_eq!(wallet.is_own_shielded_address(1, &fresh).await, None);
}

pub(super) fn seed_master_key(
    seed: &[u8],
    identity_index: u32,
) -> BTreeMap<dpp::identity::KeyID, IdentityPublicKey> {
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    let master = key_wallet::bip32::ExtendedPrivKey::new_master(Network::Testnet, seed).unwrap();
    let derived = crate::wallet::identity::network::derive_ecdsa_identity_auth_keypair_from_master(
        &master,
        Network::Testnet,
        identity_index,
        crate::wallet::identity::network::MASTER_KEY_INDEX,
    )
    .unwrap();
    BTreeMap::from([(
        0,
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(derived.public_key.to_vec()),
            disabled_at: None,
        }),
    )])
}

#[tokio::test]
async fn should_refuse_tip_account_for_a_placeholder_index_until_it_is_verified() {
    let phrase = crate::test_support::MESSAGE_SIGNING_TEST_MNEMONIC;
    let seed = key_wallet::Mnemonic::from_phrase(phrase)
        .unwrap()
        .to_seed("");
    let (wallet_manager, wallet_id, _, _) =
        crate::test_support::mnemonic_wallet_manager(phrase).await;
    let generation = wallet_manager
        .read()
        .await
        .info(&wallet_id)
        .generation
        .clone();
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let sdk = mock_testnet();
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wallet_manager,
        generation,
        Arc::new(tokio::sync::Notify::new()),
        persister.clone(),
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    );
    let id = identifier(0x55);
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .add_identity(
                fixtures::identity(id, seed_master_key(&seed[..], 5)),
                0,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
    }
    let coordinator = coordinator_at(&temp_dir("tips_placeholder_index"));
    let identity_zero_tips = shielded_identity_account_index(0).unwrap();
    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
    let identity_zero_address = wallet
        .shielded_default_address(identity_zero_tips)
        .await
        .unwrap();

    let refused = wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await;
    assert_matches!(refused, Err(crate::PlatformWalletError::InvalidIdentityData(ref msg)) if msg.contains("not verified"));

    {
        let mut wm = wallet.wallet_manager().write().await;
        let manager = &mut wm.info_mut(&wallet.wallet_id()).identity_manager;
        let identity = manager.remove_identity(&id, wallet.persister()).unwrap();
        manager
            .add_identity(identity, 5, wallet.wallet_id(), wallet.persister())
            .unwrap();
    }
    let address = wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .unwrap();
    assert_ne!(address, identity_zero_address);
    assert_eq!(
        wallet
            .shielded_default_address(shielded_identity_account_index(5).unwrap())
            .await
            .unwrap(),
        address
    );
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(shielded_identity_account_index(5).unwrap())
    );
}

#[tokio::test]
async fn should_restore_tip_account_from_identity_discovery_and_register_for_sync() {
    let phrase = crate::test_support::MESSAGE_SIGNING_TEST_MNEMONIC;
    let seed = key_wallet::Mnemonic::from_phrase(phrase)
        .unwrap()
        .to_seed("");
    let id = identifier(0x33);
    let account = shielded_identity_account_index(3).unwrap();
    let mut original = None;
    for session in 0..2 {
        let persister = Arc::new(CapturingPersistence::default());
        let (wallet_manager, wallet_id, _, _) =
            crate::test_support::mnemonic_wallet_manager(phrase).await;
        let generation = wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .generation
            .clone();
        let spv = Arc::new(crate::spv::SpvRuntime::new(
            Arc::clone(&wallet_manager),
            Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
        ));
        let sdk = mock_testnet();
        let wallet = PlatformWallet::new(
            Arc::new(sdk),
            wallet_id,
            wallet_manager,
            generation,
            Arc::new(tokio::sync::Notify::new()),
            persister.clone(),
            Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            crate::changeset::DurableCursors::default(),
        );
        {
            let mut wm = wallet.wallet_manager().write().await;
            wm.info_mut(&wallet.wallet_id())
                .identity_manager
                .add_identity(
                    fixtures::identity(id, seed_master_key(&seed[..], 3)),
                    3,
                    wallet.wallet_id(),
                    wallet.persister(),
                )
                .unwrap();
        }
        {
            let mut wm = wallet.wallet_manager().write().await;
            wm.info_mut(&wallet.wallet_id())
                .identity_manager
                .add_identity(
                    fixtures::identity(identifier(0x44), BTreeMap::new()),
                    crate::SHIELDED_IDENTITY_ACCOUNT_BASE,
                    wallet.wallet_id(),
                    wallet.persister(),
                )
                .unwrap();
        }
        let coordinator = coordinator_at(&temp_dir(&format!("tips_restore_{session}")));
        assert!(!wallet
            .bind_shielded_from_persisted(&[0], &coordinator)
            .await
            .unwrap());
        let ordinary = super::OrchardKeySet::from_seed(&seed[..], Network::Testnet, 0).unwrap();
        persister.serve_viewing_keys(BTreeMap::from([(
            SubwalletId::new(wallet.wallet_id(), 0),
            ordinary.full_viewing_key.to_bytes().to_vec(),
        )]));
        assert!(!wallet
            .bind_shielded_from_persisted(&[0], &coordinator)
            .await
            .unwrap());
        assert!(!wallet.is_shielded_bound().await);
        assert!(wallet
            .prepare_shielded_identity_address(&[0x11; 64], &id, &coordinator)
            .await
            .is_err());
        assert_matches!(
            wallet
                .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
                .await,
            Err(crate::PlatformWalletError::ShieldedNotBound)
        );
        assert!(!wallet.is_shielded_bound().await);
        assert!(persister.captured_viewing_keys().is_empty());
        assert!(coordinator.registered_subwallets().await.is_empty());
        wallet
            .bind_shielded(&seed[..], &[0], &coordinator)
            .await
            .unwrap();
        assert!(coordinator
            .registered_subwallets()
            .await
            .contains(&SubwalletId::new(wallet.wallet_id(), account)));
        assert!(wallet
            .prepare_shielded_identity_address(&[0x11; 64], &id, &coordinator)
            .await
            .is_err());
        persister.durability_events.lock().unwrap().clear();
        persister.fail_flush.store(true, Ordering::SeqCst);
        assert_matches!(
            wallet
                .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
                .await,
            Err(crate::PlatformWalletError::PersisterFlush(_))
        );
        assert_eq!(
            *persister.durability_events.lock().unwrap(),
            ["store", "flush"]
        );
        assert!(wallet.shielded_default_address(account).await.is_some());
        persister.fail_flush.store(false, Ordering::SeqCst);
        persister.durability_events.lock().unwrap().clear();
        let address = wallet
            .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
            .await
            .unwrap();
        assert!(wallet
            .prepare_shielded_identity_address(&seed[..], &identifier(0x44), &coordinator)
            .await
            .is_err());
        assert_eq!(
            *persister.durability_events.lock().unwrap(),
            ["store", "flush"]
        );
        assert_ne!(wallet.shielded_default_address(0).await.unwrap(), address);
        assert_eq!(
            wallet
                .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
                .await
                .unwrap(),
            address
        );
        assert!(persister
            .captured_viewing_keys()
            .contains_key(&SubwalletId::new(wallet.wallet_id(), account)));
        if let Some(first) = original {
            assert_eq!(first, address);
        } else {
            original = Some(address);
        }
    }
}

#[tokio::test]
async fn should_rebind_retired_tip_accounts_without_profile_or_identity() {
    let seed = [0x42; 64];
    let account = crate::shielded_identity_account_index(7).unwrap();
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let keys = super::OrchardKeySet::from_seed(&seed[..], Network::Testnet, account).unwrap();
    let ordinary = super::OrchardKeySet::from_seed(&seed[..], Network::Testnet, 0).unwrap();
    persister.serve_viewing_keys(BTreeMap::from([
        (
            SubwalletId::new(wallet.wallet_id(), 0),
            ordinary.full_viewing_key.to_bytes().to_vec(),
        ),
        (
            SubwalletId::new(wallet.wallet_id(), account),
            keys.full_viewing_key.to_bytes().to_vec(),
        ),
    ]));
    let coordinator = coordinator_at(&temp_dir("retired_tips"));
    assert!(wallet
        .bind_shielded_from_persisted(&[0], &coordinator)
        .await
        .unwrap());
    assert_eq!(
        wallet.shielded_default_address(account).await.unwrap(),
        keys.default_address.to_raw_address_bytes()
    );
    assert!(coordinator
        .registered_subwallets()
        .await
        .contains(&SubwalletId::new(wallet.wallet_id(), account)));
}

#[tokio::test]
async fn should_bind_more_than_64_persisted_tip_accounts_from_an_ordinary_request() {
    let seed = [0x42; 64];
    let tips: Vec<u32> = (0..70)
        .map(|index| crate::shielded_identity_account_index(index).unwrap())
        .collect();
    for (tag, seeded) in [("many_tips_persisted", false), ("many_tips_seeded", true)] {
        let persister = Arc::new(CapturingPersistence::default());
        let wallet = platform_wallet_with(Arc::clone(&persister)).await;
        let mut rows = BTreeMap::new();
        for &account in std::iter::once(&0).chain(tips.iter()) {
            let keys =
                super::OrchardKeySet::from_seed(&seed[..], wallet.sdk().network, account).unwrap();
            rows.insert(
                SubwalletId::new(wallet.wallet_id(), account),
                keys.full_viewing_key.to_bytes().to_vec(),
            );
        }
        persister.serve_viewing_keys(rows);
        let coordinator = coordinator_at(&temp_dir(tag));
        if seeded {
            wallet
                .bind_shielded(&seed[..], &[0], &coordinator)
                .await
                .unwrap();
        } else {
            assert!(wallet
                .bind_shielded_from_persisted(&[0], &coordinator)
                .await
                .unwrap());
        }
        let bound = wallet.shielded_account_indices().await;
        assert_eq!(bound.len(), 71, "{tag}");
        assert!(
            bound.len() > 64,
            "{tag}: the snapshot exceeds the request cap"
        );
        let ordinary: Vec<u32> = bound
            .iter()
            .copied()
            .filter(|&account| !super::is_shielded_identity_account(account))
            .collect();
        assert_eq!(ordinary, vec![0], "{tag}");
        let registered = coordinator.registered_subwallets().await;
        for &account in &tips {
            assert!(
                registered.contains(&SubwalletId::new(wallet.wallet_id(), account)),
                "{tag}: tip account {account} registered for sync"
            );
        }
    }
}

pub(super) async fn tip_race_fixture(
    tag: &str,
) -> (
    PlatformWallet,
    [u8; 64],
    Identifier,
    Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
) {
    let phrase = crate::test_support::MESSAGE_SIGNING_TEST_MNEMONIC;
    let seed = key_wallet::Mnemonic::from_phrase(phrase)
        .unwrap()
        .to_seed("");
    let (wallet_manager, wallet_id, _, _) =
        crate::test_support::mnemonic_wallet_manager(phrase).await;
    let generation = wallet_manager
        .read()
        .await
        .info(&wallet_id)
        .generation
        .clone();
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let mock_dir = temp_dir(tag);
    std::fs::create_dir_all(&mock_dir).unwrap();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_dump_dir(&mock_dir)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wallet_manager,
        generation,
        Arc::new(tokio::sync::Notify::new()),
        persister.clone(),
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    );
    let id = identifier(0x66);
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .add_identity(
                fixtures::identity(id, seed_master_key(&seed[..], 2)),
                2,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
    }
    let coordinator = coordinator_at(&temp_dir(tag));
    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
    (wallet, *seed, id, coordinator)
}

async fn race_tip_preparation<F, Fut>(
    wallet: &PlatformWallet,
    seed: [u8; 64],
    id: Identifier,
    coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    writer: F,
) where
    F: FnOnce(PlatformWallet) -> Fut,
    Fut: std::future::Future<Output = WalletResult<()>> + Send + 'static,
{
    let (reached, resume) = super::tips::test_hooks::pause_after_snapshot(wallet);
    let preparing = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(coordinator);
        tokio::spawn(async move {
            wallet
                .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
                .await
        })
    };
    reached.await.expect("preparation reached its snapshot");
    let mut writing = tokio::spawn(writer(wallet.clone()));
    let finished_early = tokio::time::timeout(Duration::from_millis(500), &mut writing).await;
    assert!(finished_early.is_err());
    resume.send(()).unwrap();
    preparing.await.unwrap().unwrap();
    writing.await.unwrap().unwrap();
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_keep_an_ordinary_account_bound_during_tip_preparation() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_concurrent_bind").await;
    let tip = shielded_identity_account_index(2).unwrap();
    let bind_coordinator = Arc::clone(&coordinator);
    race_tip_preparation(&wallet, seed, id, &coordinator, move |wallet| async move {
        wallet
            .bind_shielded(&seed[..], &[0, 1], &bind_coordinator)
            .await
    })
    .await;

    let bound = wallet.shielded_account_indices().await;
    for account in [0, 1, tip] {
        assert!(
            bound.contains(&account),
            "account {account} bound: {bound:?}"
        );
    }
    let registered = coordinator.registered_subwallets().await;
    for account in [0, 1, tip] {
        assert!(
            registered.contains(&SubwalletId::new(wallet.wallet_id(), account)),
            "account {account} registered"
        );
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_keep_an_added_account_during_tip_preparation() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_concurrent_add").await;
    let tip = shielded_identity_account_index(2).unwrap();
    race_tip_preparation(&wallet, seed, id, &coordinator, move |wallet| async move {
        wallet.shielded_add_account(&seed[..], 1).await
    })
    .await;

    let bound = wallet.shielded_account_indices().await;
    for account in [0, 1, tip] {
        assert!(
            bound.contains(&account),
            "account {account} bound: {bound:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_tip_preparation_on_a_coordinator_of_another_network() {
    let (wallet, seed, id, _coordinator) = tip_race_fixture("tips_other_network").await;
    let mainnet = coordinator_for(&temp_dir("tips_other_network_mainnet"), Network::Mainnet);
    let bound_before = wallet.shielded_account_indices().await;

    let refused = wallet
        .prepare_shielded_identity_address(&seed, &id, &mainnet)
        .await;

    assert_matches!(
        refused,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );
    assert_eq!(wallet.shielded_account_indices().await, bound_before);
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
}

#[tokio::test]
async fn should_refuse_a_bind_on_a_coordinator_of_another_network() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let mainnet = coordinator_for(&temp_dir("bind_other_network"), Network::Mainnet);

    let seeded = wallet.bind_shielded(&[0x42u8; 64], &[0], &mainnet).await;
    assert_matches!(seeded, Err(crate::PlatformWalletError::InvalidParameter(_)));
    let seedless = wallet.bind_shielded_from_persisted(&[0], &mainnet).await;
    assert_matches!(
        seedless,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );

    assert!(wallet.shielded_account_indices().await.is_empty());
    assert!(mainnet.registered_subwallets().await.is_empty());
    assert!(persister.stored.lock().unwrap().is_empty());
    assert_eq!(*persister.load_calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn should_refuse_a_bind_on_a_coordinator_whose_sdk_is_of_another_network() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let dir = temp_dir("bind_other_sdk_network");
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    let mainnet_sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Mainnet)
        .build()
        .unwrap();
    let mislabelled = Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(mainnet_sdk),
        wallet.network(),
        db_path,
        store,
    ));

    let seeded = wallet
        .bind_shielded(&[0x42u8; 64], &[0], &mislabelled)
        .await;
    assert_matches!(seeded, Err(crate::PlatformWalletError::InvalidParameter(_)));
    let seedless = wallet
        .bind_shielded_from_persisted(&[0], &mislabelled)
        .await;
    assert_matches!(
        seedless,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );

    assert!(wallet.shielded_account_indices().await.is_empty());
    assert!(mislabelled.registered_subwallets().await.is_empty());
    assert!(persister.stored.lock().unwrap().is_empty());
    assert_eq!(*persister.load_calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn should_refuse_an_identity_account_number_among_ordinary_accounts() {
    use crate::{shielded_identity_account_index, SHIELDED_IDENTITY_ACCOUNT_BASE};
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("bind_reserved_account"));
    let seed = [0x42u8; 64];
    let reserved = shielded_identity_account_index(0).unwrap();
    assert_eq!(reserved, SHIELDED_IDENTITY_ACCOUNT_BASE);

    let seeded = wallet
        .bind_shielded(&seed, &[0, reserved], &coordinator)
        .await;
    assert_matches!(seeded, Err(crate::PlatformWalletError::InvalidParameter(_)));
    let seedless = wallet
        .bind_shielded_from_persisted(&[0, reserved + 7], &coordinator)
        .await;
    assert_matches!(
        seedless,
        Err(crate::PlatformWalletError::InvalidParameter(_))
    );
    assert!(wallet.shielded_account_indices().await.is_empty());
    assert!(coordinator.registered_subwallets().await.is_empty());
    assert!(persister.stored.lock().unwrap().is_empty());
    assert_eq!(*persister.load_calls.lock().unwrap(), 0);

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    let stored = persister.stored_count();
    let added = wallet.shielded_add_account(&seed, reserved + 1).await;
    assert_matches!(added, Err(crate::PlatformWalletError::InvalidParameter(_)));
    assert_eq!(persister.stored_count(), stored);
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);
    wallet
        .shielded_add_account(&seed, SHIELDED_IDENTITY_ACCOUNT_BASE - 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_refuse_tip_preparation_when_the_derived_key_is_not_the_master_key() {
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::{IdentityPublicKey, KeyType, SecurityLevel};
    let (wallet, seed, _, coordinator) = tip_race_fixture("tips_not_master_key").await;

    let mut hash_only = seed_master_key(&seed[..], 3);
    let derived_hash = hash_only[&0].public_key_hash().unwrap();
    let Some(IdentityPublicKey::V0(key)) = hash_only.get_mut(&0) else {
        panic!("the helper builds a V0 key");
    };
    key.key_type = KeyType::ECDSA_HASH160;
    key.data = BinaryData::new(derived_hash.to_vec());
    assert_eq!(hash_only[&0].public_key_hash().unwrap(), derived_hash);
    let mut below_master = seed_master_key(&seed[..], 4);
    let Some(IdentityPublicKey::V0(key)) = below_master.get_mut(&0) else {
        panic!("the helper builds a V0 key");
    };
    key.security_level = SecurityLevel::HIGH;

    for (id, index, public_keys) in [
        (identifier(0x71), 3, hash_only),
        (identifier(0x72), 4, below_master),
    ] {
        {
            let mut wm = wallet.wallet_manager().write().await;
            wm.info_mut(&wallet.wallet_id())
                .identity_manager
                .add_identity(
                    fixtures::identity(id, public_keys),
                    index,
                    wallet.wallet_id(),
                    wallet.persister(),
                )
                .unwrap();
        }
        let refused = wallet
            .prepare_shielded_identity_address(&seed, &id, &coordinator)
            .await;
        assert_matches!(refused, Err(crate::PlatformWalletError::InvalidIdentityData(ref msg)) if msg.contains("not verified"),
            "index {index}: {refused:?}");
        assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
    }
}

#[tokio::test]
async fn should_refuse_a_tip_preparation_admitted_behind_a_clear() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_behind_clear").await;
    let install = coordinator.begin_install(wallet.wallet_id()).await;
    let (cleared, prepared, ()) = tokio::join!(
        coordinator.clear(),
        wallet.prepare_shielded_identity_address(&seed, &id, &coordinator),
        async move { drop(install) },
    );

    cleared.unwrap();
    assert_matches!(prepared, Err(crate::PlatformWalletError::ShieldedNotBound));
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test]
async fn should_require_fresh_tip_preparation_after_clear_even_after_rebind() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_clear").await;
    let address = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    let account = wallet
        .prepared_shielded_identity_account(&id)
        .await
        .unwrap();
    assert_eq!(
        wallet.shielded_default_address(account).await,
        Some(address)
    );

    coordinator.clear().await.unwrap();
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);

    assert_eq!(
        wallet
            .prepare_shielded_identity_address(&seed, &id, &coordinator)
            .await
            .unwrap(),
        address
    );
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(account)
    );
}

pub(super) async fn add_identity_at_slot(
    wallet: &PlatformWallet,
    seed: &[u8],
    id_byte: u8,
    slot: u32,
) -> Identifier {
    let id = Identifier::from([id_byte; 32]);
    let mut wm = wallet.wallet_manager().write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .add_identity(
            fixtures::identity(id, seed_master_key(seed, slot)),
            slot,
            wallet.wallet_id(),
            wallet.persister(),
        )
        .unwrap();
    id
}

fn publication_refusal(result: WalletResult<()>) -> String {
    match result {
        Err(PlatformWalletError::InvalidIdentityData(message)) => message,
        other => panic!("expected the publication to be refused, got {other:?}"),
    }
}

#[tokio::test]
async fn should_publish_only_the_prepared_default_address_among_this_wallets_shielded_addresses() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("profile_publication").await;
    wallet
        .bind_shielded(&seed, &[0, 1], &coordinator)
        .await
        .unwrap();
    let prepared = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();

    for account in [0, 1] {
        let keys = fixtures::orchard_keys(&seed, account);
        for address in [
            keys.default_address,
            keys.address_at(17),
            keys.full_viewing_key.address_at(3u32, Scope::Internal),
        ] {
            let message = publication_refusal(
                wallet
                    .check_shielded_address_publication(&id, &address.to_raw_address_bytes())
                    .await,
            );
            assert!(message.contains("ordinary shielded accounts"), "{message}");
        }
    }

    let own = OrchardKeySet::from_seed(
        &seed,
        Network::Testnet,
        crate::shielded_identity_account_index(2).unwrap(),
    )
    .unwrap();
    for index in [0u32, 17] {
        let address = own.full_viewing_key.address_at(index, Scope::Internal);
        let message = publication_refusal(
            wallet
                .check_shielded_address_publication(&id, &address.to_raw_address_bytes())
                .await,
        );
        assert!(
            message.contains("external receiving addresses"),
            "{message}"
        );
    }

    let other_id = add_identity_at_slot(&wallet, &seed, 0x67, 7).await;
    let other = wallet
        .prepare_shielded_identity_address(&seed, &other_id, &coordinator)
        .await
        .unwrap();
    let message = publication_refusal(wallet.check_shielded_address_publication(&id, &other).await);
    assert!(message.contains("was not prepared"), "{message}");
    wallet
        .check_shielded_address_publication(&other_id, &other)
        .await
        .unwrap();

    let message = publication_refusal(
        wallet
            .check_shielded_address_publication(&id, &own.address_at(17).to_raw_address_bytes())
            .await,
    );
    assert!(message.contains("reserved for contacts"), "{message}");

    let external = fixtures::orchard_keys(&[9; 64], 0);
    for address in [
        prepared,
        external.default_address.to_raw_address_bytes(),
        external.address_at(17).to_raw_address_bytes(),
        external
            .full_viewing_key
            .address_at(17u32, Scope::Internal)
            .to_raw_address_bytes(),
    ] {
        wallet
            .check_shielded_address_publication(&id, &address)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn should_refuse_a_prepared_address_once_its_preparation_no_longer_stands() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("profile_publication_clear").await;
    let address = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    wallet
        .check_shielded_address_publication(&id, &address)
        .await
        .unwrap();

    coordinator.clear().await.unwrap();
    let message = publication_refusal(
        wallet
            .check_shielded_address_publication(&id, &address)
            .await,
    );
    assert!(message.contains("was not prepared"), "{message}");

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    wallet
        .check_shielded_address_publication(&id, &address)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_a_clear_while_a_profile_write_publishes_a_prepared_address() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("profile_write_clear").await;
    let address = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();

    let (reached, resume) = super::tips::test_hooks::pause_after_publication_check(&wallet);
    let writing = {
        let wallet = wallet.clone();
        tokio::spawn(async move {
            wallet
                .write_dashpay_profile(
                    &id,
                    crate::ProfileUpdate {
                        shielded_address: crate::PaymentAddressUpdate::Set(address.to_vec()),
                        ..Default::default()
                    },
                    &simple_signer::signer::SimpleSigner::default(),
                    false,
                )
                .await
        })
    };
    reached.await.unwrap();

    let refused = match futures::poll!(std::pin::pin!(coordinator.clear())) {
        std::task::Poll::Ready(refused) => refused,
        std::task::Poll::Pending => {
            resume.send(()).unwrap();
            panic!("the Clear waited for the profile write in flight");
        }
    };
    assert_matches!(
        refused,
        Err(crate::PlatformWalletError::ShieldedOperationInProgress)
    );
    assert!(wallet
        .prepared_shielded_identity_account(&id)
        .await
        .is_some());
    resume.send(()).unwrap();
    let written = writing.await.unwrap();
    assert!(
        !matches!(
            written.as_ref().map_err(crate::PlatformWalletError::dispatched_source),
            Err(crate::PlatformWalletError::InvalidIdentityData(message))
                if message.contains("was not prepared")
        ),
        "the publication check passed with no Clear before it: {written:?}"
    );
    coordinator.clear().await.unwrap();
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_a_profile_write_that_raced_the_first_preparation_of_its_address() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("profile_write_first_prep").await;
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
    let address = OrchardKeySet::from_seed(
        &seed,
        Network::Testnet,
        crate::shielded_identity_account_index(2).unwrap(),
    )
    .unwrap()
    .default_address
    .to_raw_address_bytes();
    let write = |wallet: PlatformWallet| async move {
        wallet
            .write_dashpay_profile(
                &id,
                crate::ProfileUpdate {
                    shielded_address: crate::PaymentAddressUpdate::Set(address.to_vec()),
                    ..Default::default()
                },
                &simple_signer::signer::SimpleSigner::default(),
                false,
            )
            .await
    };

    let (reached, resume) = super::tips::test_hooks::pause_before_publication_check(&wallet);
    let writing = tokio::spawn(write(wallet.clone()));
    reached.await.unwrap();
    assert_eq!(
        wallet
            .prepare_shielded_identity_address(&seed, &id, &coordinator)
            .await
            .unwrap(),
        address
    );
    resume.send(()).unwrap();
    let raced = writing.await.unwrap().unwrap_err();
    assert_eq!(raced.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_matches!(
            raced.dispatched_source(),
            crate::PlatformWalletError::InvalidIdentityData(message)
                if message.contains("was prepared while this profile write was starting"));

    let (reached, resume) = super::tips::test_hooks::pause_after_publication_check(&wallet);
    let writing = tokio::spawn(write(wallet.clone()));
    reached.await.unwrap();
    let refused = match futures::poll!(std::pin::pin!(coordinator.clear())) {
        std::task::Poll::Ready(refused) => refused,
        std::task::Poll::Pending => {
            resume.send(()).unwrap();
            panic!("the Clear waited for the profile write in flight");
        }
    };
    assert_matches!(
        refused,
        Err(crate::PlatformWalletError::ShieldedOperationInProgress)
    );
    resume.send(()).unwrap();
    writing.await.unwrap().unwrap_err();
    coordinator.clear().await.unwrap();
}

#[tokio::test]
async fn should_refuse_a_profile_write_that_publishes_an_ordinary_account_address() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("profile_write_refusal").await;
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    let ordinary = fixtures::orchard_keys(&seed, 0)
        .default_address
        .to_raw_address_bytes();
    let signer = simple_signer::signer::SimpleSigner::default();
    for create in [true, false] {
        let error = wallet
            .write_dashpay_profile(
                &id,
                crate::ProfileUpdate {
                    shielded_address: crate::PaymentAddressUpdate::Set(ordinary.to_vec()),
                    ..Default::default()
                },
                &signer,
                create,
            )
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert_matches!(
                error.dispatched_source(),
                crate::PlatformWalletError::InvalidIdentityData(message)
                    if message.contains("ordinary shielded accounts"));
    }
}

async fn move_identity_to_slot_three(wallet: &PlatformWallet, seed: &[u8], id: &Identifier) {
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    let mut second_master = seed_master_key(seed, 3)
        .remove(&0)
        .expect("the master key derived at slot 3");
    second_master.set_id(1);
    let mut wm = wallet.wallet_manager().write().await;
    let manager = &mut wm.info_mut(&wallet.wallet_id()).identity_manager;
    let mut identity = manager.remove_identity(id, wallet.persister()).unwrap();
    identity.add_public_key(second_master);
    manager
        .add_identity(identity, 3, wallet.wallet_id(), wallet.persister())
        .unwrap();
}

#[tokio::test]
async fn should_refuse_a_tip_preparation_whose_identity_moved_while_it_bound() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_identity_moved").await;
    let (reached, resume) = super::tips::test_hooks::pause_after_snapshot(&wallet);
    let preparing = {
        let wallet = wallet.clone();
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move {
            wallet
                .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
                .await
        })
    };
    reached.await.unwrap();
    move_identity_to_slot_three(&wallet, &seed, &id).await;
    resume.send(()).unwrap();

    let refused = preparing.await.unwrap();
    assert_matches!(refused, Err(crate::PlatformWalletError::InvalidIdentityData(ref msg)) if msg.contains("moved to another slot"));
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);

    let address = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    let account = shielded_identity_account_index(3).unwrap();
    assert_eq!(
        wallet.shielded_default_address(account).await,
        Some(address)
    );
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(account)
    );
}

#[tokio::test]
async fn should_not_report_a_prepared_account_for_an_identity_that_left_its_slot() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_identity_left_slot").await;
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(shielded_identity_account_index(2).unwrap())
    );

    move_identity_to_slot_three(&wallet, &seed, &id).await;
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);

    wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&wallet.wallet_id())
        .identity_manager
        .remove_identity(&id, wallet.persister())
        .unwrap();
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
}

#[tokio::test]
async fn should_drop_prepared_accounts_when_the_wallet_is_removed() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_wallet_removed").await;
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    assert!(wallet
        .prepared_shielded_identity_account(&id)
        .await
        .is_some());

    let funding = wallet.shielded().funding.lock().await;
    let mut prepare = Box::pin(wallet.prepare_shielded_identity_address(&seed, &id, &coordinator));
    assert!(futures::poll!(prepare.as_mut()).is_pending());
    assert!(!coordinator.has_admitted_operation());
    let teardown =
        tokio::time::timeout(Duration::from_secs(1), wallet.generation().teardown_guard())
            .await
            .expect("queued tip preparation must not delay removal");
    finish_removal(&wallet, &coordinator, teardown).await;
    drop(funding);
    assert_matches!(prepare.await, Err(PlatformWalletError::WalletNotFound(_)));
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
}

#[tokio::test]
async fn should_refuse_a_tip_preparation_after_a_clear_until_the_wallet_is_bound_again() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_after_clear").await;
    coordinator.clear().await.unwrap();

    let refused = wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await;
    assert_matches!(refused, Err(crate::PlatformWalletError::ShieldedNotBound));
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);
    assert!(coordinator.registered_subwallets().await.is_empty());

    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
}

async fn add_identity_back_at_slot_two(
    wallet: &PlatformWallet,
    id: Identifier,
    public_keys: BTreeMap<dpp::identity::KeyID, IdentityPublicKey>,
) {
    let mut wm = wallet.wallet_manager().write().await;
    let manager = &mut wm.info_mut(&wallet.wallet_id()).identity_manager;
    manager.remove_identity(&id, wallet.persister()).unwrap();
    manager
        .add_identity(
            fixtures::identity(id, public_keys),
            2,
            wallet.wallet_id(),
            wallet.persister(),
        )
        .unwrap();
}

#[tokio::test]
async fn should_not_report_a_prepared_account_for_an_identity_added_back_without_the_proved_key() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tips_identity_added_back").await;
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(account)
    );

    add_identity_back_at_slot_two(&wallet, id, seed_master_key(&seed, 5)).await;
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);

    add_identity_back_at_slot_two(&wallet, id, seed_master_key(&seed, 2)).await;
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(account)
    );
}

#[tokio::test]
async fn should_report_a_failed_load_in_an_account_add_as_a_persister_load_failure() {
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_with(Arc::clone(&persister)).await;
    let coordinator = coordinator_at(&temp_dir("account_add_load_failure"));
    let seed = [0x42u8; 64];
    wallet
        .bind_shielded(&seed, &[0], &coordinator)
        .await
        .unwrap();

    *persister.fail_next_load.lock().unwrap() = true;
    let failed = wallet.shielded_add_account(&seed, 1).await;
    assert_matches!(failed, Err(crate::PlatformWalletError::PersisterLoad(_)));
    assert_eq!(wallet.shielded_account_indices().await, vec![0]);
}

#[tokio::test]
async fn should_report_only_the_ordinary_accounts_of_a_bound_wallet() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("ordinary_accounts_bound").await;
    wallet
        .prepare_shielded_identity_address(&seed, &id, &coordinator)
        .await
        .unwrap();
    wallet
        .bind_shielded(&seed, &[2, 1], &coordinator)
        .await
        .unwrap();
    let tip = shielded_identity_account_index(2).unwrap();
    assert!(wallet.shielded_account_indices().await.contains(&tip));

    assert_eq!(wallet.shielded_ordinary_account_indices().await, vec![1, 2]);
}

#[tokio::test]
async fn should_keep_the_ordinary_accounts_after_a_clear_and_register_them_again() {
    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    let coordinator = coordinator_at(&temp_dir("ordinary_accounts_after_clear"));
    wallet
        .bind_shielded(&BIND_SEED, &[1, 2], &coordinator)
        .await
        .unwrap();

    coordinator.clear().await.unwrap();
    assert!(coordinator.registered_subwallets().await.is_empty());
    let accounts = wallet.shielded_ordinary_account_indices().await;
    assert_eq!(accounts, vec![1, 2]);

    wallet
        .bind_shielded(&BIND_SEED, &accounts, &coordinator)
        .await
        .unwrap();
    let registered = coordinator.registered_subwallets().await;
    for account in [1, 2] {
        assert!(
            registered.contains(&SubwalletId::new(wallet.wallet_id(), account)),
            "account {account} registered again"
        );
    }
}

#[tokio::test]
async fn should_report_no_ordinary_accounts_for_a_wallet_never_bound() {
    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    assert!(wallet.shielded_ordinary_account_indices().await.is_empty());
}
