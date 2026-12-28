use super::super::list::test_support::{evonode, masternode};
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::{
    test_platform_wallet_manager_on, NoopTestEventHandler, NoopTestPersister,
};
use crate::PaymentDelivery;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::version::PlatformVersion;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, RwLock,
};
use std::time::Duration;
use tokio::runtime::Runtime;

fn snapshot_full() -> TrackedMasternodeSnapshot {
    TrackedMasternodeSnapshot {
        list: Some(evonode(7)),
        ever_listed: true,
        registration: Some(RegistrationDetails {
            height: 1000,
            collateral: ([9u8; 32], 1),
            owner_key_hash: [1u8; 20],
            voting_key_hash: [2u8; 20],
            operator_public_key: [3u8; 48],
            payout_script: CoreScript::new_p2pkh([4; 20]).to_bytes(),
            service_address: Some("1.2.3.4:9999".to_string()),
            is_evonode: true,
            platform_node_id: Some([5u8; 20]),
            platform_http_port: Some(443),
        }),
        platform: Some(PlatformKeySnapshot {
            owner_key_hash: Some([1u8; 20]),
            payout_script: Some(CoreScript::new_p2pkh([6; 20]).to_bytes()),
            payout_key_hash: Some([6u8; 20]),
            operator_payout_key_hash: Some([7u8; 20]),
            owner_identity_balance: Some(123_456_789_000),
        }),
        refreshed_at: Some(1_700_000_000),
    }
}

#[test]
fn snapshot_json_round_trips() {
    for snapshot in [
        TrackedMasternodeSnapshot::default(),
        snapshot_full(),
        TrackedMasternodeSnapshot {
            list: Some(masternode(3)),
            ever_listed: true,
            ..Default::default()
        },
    ] {
        let encoded = snapshot_to_json(&snapshot);
        assert_eq!(snapshot_from_json(&encoded), snapshot);
    }
}

#[test]
fn should_not_infer_a_payout_script_from_a_legacy_untyped_hash() {
    let mut row = tracked();
    row.snapshot.registration.as_mut().unwrap().payout_script =
        CoreScript::new_p2sh([6; 20]).to_bytes();
    let mut json: Value = serde_json::from_str(&snapshot_to_json(&row.snapshot)).unwrap();
    json["platform"]
        .as_object_mut()
        .unwrap()
        .remove("payoutScript");
    row.snapshot = snapshot_from_json(&json.to_string());
    let platform = row.snapshot.platform.as_ref().unwrap();
    assert!(platform.owner_identity_balance.is_some());
    assert_eq!(platform.payout_key_hash, Some([6; 20]));
    assert_eq!(platform.payout_script, None);
    assert_eq!(row.record(None).payout_script, None);
    assert_eq!(
        snapshot_from_json(&snapshot_to_json(&row.snapshot)),
        row.snapshot
    );
}

#[test]
fn unreadable_snapshot_json_degrades_to_empty() {
    assert_eq!(
        snapshot_from_json("not json"),
        TrackedMasternodeSnapshot::default()
    );
    assert_eq!(
        snapshot_from_json("{\"v\":999}"),
        TrackedMasternodeSnapshot::default()
    );
}

fn tracked() -> TrackedMasternode {
    TrackedMasternode {
        pro_tx_hash: [7u8; 32],
        label: Some("my node".to_string()),
        added_at: 1,
        snapshot: snapshot_full(),
    }
}

struct RegistryPersister {
    registry: Arc<TrackedMasternodeRegistry>,
    /// The rows a restart would find.
    stored: Mutex<Vec<TrackedMasternode>>,
    /// Fails every read of the stored rows while set.
    unreadable: AtomicBool,
    reject: AtomicBool,
    saw_exclusive_registry_lock: AtomicBool,
    writes: Mutex<Vec<Vec<TrackedMasternode>>>,
}

impl PlatformWalletPersistence for RegistryPersister {
    noop_persistence!(store, load);

    fn persist_tracked_masternodes(
        &self,
        _network: Network,
        records: &[TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        self.saw_exclusive_registry_lock
            .store(self.registry.rows.try_read().is_err(), Ordering::SeqCst);
        if self.reject.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("tracked write rejected"));
        }
        self.writes.lock().unwrap().push(records.to_vec());
        *self.stored.lock().unwrap() = records.to_vec();
        Ok(())
    }

    fn load_tracked_masternodes(
        &self,
        _network: Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("tracked read rejected"));
        }
        Ok(self.stored.lock().unwrap().clone())
    }
}

fn registry_persister(
    initial: TrackedMasternodeMap,
) -> (Arc<TrackedMasternodeRegistry>, Arc<RegistryPersister>) {
    let stored = initial.values().cloned().collect();
    let registry = Arc::new(TrackedMasternodeRegistry {
        rows: RwLock::new(initial),
        read_from_store: AtomicBool::new(true),
        ..Default::default()
    });
    let persister = Arc::new(RegistryPersister {
        registry: Arc::clone(&registry),
        stored: Mutex::new(stored),
        unreadable: AtomicBool::new(false),
        reject: AtomicBool::new(false),
        saw_exclusive_registry_lock: AtomicBool::new(false),
        writes: Mutex::new(Vec::new()),
    });
    (registry, persister)
}

#[test]
fn registry_mutation_remains_exclusive_until_whole_set_is_persisted() {
    let (registry, persister) = registry_persister(TrackedMasternodeMap::new());
    let row = tracked();

    mutate_registry_and_persist(
        registry.as_ref(),
        persister.as_ref(),
        Network::Testnet,
        |rows| {
            rows.insert(row.pro_tx_hash, row.clone());
            Ok(())
        },
    )
    .unwrap();

    assert!(persister.saw_exclusive_registry_lock.load(Ordering::SeqCst));
    assert_eq!(persister.writes.lock().unwrap().as_slice(), &[vec![row]]);
}

#[test]
fn rejected_whole_set_write_restores_the_complete_registry() {
    let original = tracked();
    let mut initial = TrackedMasternodeMap::new();
    initial.insert(original.pro_tx_hash, original.clone());
    let (registry, persister) = registry_persister(initial.clone());
    persister.reject.store(true, Ordering::SeqCst);

    let error = mutate_registry_and_persist(
        registry.as_ref(),
        persister.as_ref(),
        Network::Testnet,
        |rows| {
            rows.get_mut(&original.pro_tx_hash).unwrap().label = Some("changed".to_string());
            rows.insert(
                [8; 32],
                TrackedMasternode {
                    pro_tx_hash: [8; 32],
                    label: None,
                    added_at: 2,
                    snapshot: TrackedMasternodeSnapshot::default(),
                },
            );
            Ok(())
        },
    )
    .unwrap_err();

    assert!(error
        .to_string()
        .contains("failed to persist tracked masternodes"));
    assert_eq!(*registry.rows.read().unwrap(), initial);
}

#[tokio::test]
async fn interleaved_refresh_passes_keep_what_the_other_learned() {
    let hash = [7u8; 32];
    let mut initial = TrackedMasternodeMap::new();
    initial.insert(
        hash,
        TrackedMasternode {
            pro_tx_hash: hash,
            label: Some("my node".to_string()),
            added_at: 1,
            snapshot: TrackedMasternodeSnapshot::default(),
        },
    );
    let (registry, persister) = registry_persister(initial);

    let (learning_tx, learning_rx) = tokio::sync::oneshot::channel();
    let (release_learner_tx, release_learner_rx) = tokio::sync::oneshot::channel();
    let (release_blind_tx, release_blind_rx) = tokio::sync::oneshot::channel();

    let learner = {
        let (registry, persister) = (Arc::clone(&registry), Arc::clone(&persister));
        tokio::spawn(async move {
            refresh_row_and_persist(
                registry.as_ref(),
                persister.as_ref(),
                Network::Testnet,
                &hash,
                move |mut snapshot| async move {
                    learning_tx.send(()).unwrap();
                    release_learner_rx.await.unwrap();
                    snapshot.registration = snapshot_full().registration;
                    (snapshot, RefreshOutcome::default())
                },
            )
            .await
        })
    };
    learning_rx.await.unwrap();

    let blind = {
        let (registry, persister) = (Arc::clone(&registry), Arc::clone(&persister));
        tokio::spawn(async move {
            refresh_row_and_persist(
                registry.as_ref(),
                persister.as_ref(),
                Network::Testnet,
                &hash,
                move |snapshot| async move {
                    release_blind_rx.await.unwrap();
                    (snapshot, RefreshOutcome::default())
                },
            )
            .await
        })
    };
    tokio::task::yield_now().await;

    release_learner_tx.send(()).unwrap();
    learner.await.unwrap().unwrap();
    release_blind_tx.send(()).unwrap();
    blind.await.unwrap().unwrap();

    let live = registry.rows.read().unwrap().get(&hash).unwrap().clone();
    assert_eq!(live.snapshot.registration, snapshot_full().registration);
    let persisted = persister.writes.lock().unwrap().last().cloned().unwrap();
    assert_eq!(persisted, vec![live]);
}

fn bare_row(byte: u8) -> TrackedMasternode {
    TrackedMasternode {
        pro_tx_hash: [byte; 32],
        label: Some(format!("node {byte}")),
        added_at: u64::from(byte),
        snapshot: TrackedMasternodeSnapshot::default(),
    }
}

/// A service whose store holds `stored` and whose registry has read none of it.
fn unloaded_service(
    stored: &[TrackedMasternode],
) -> (TrackedMasternodes, Arc<RegistryPersister>, Runtime) {
    let runtime = Runtime::new().unwrap();
    let (manager, _) = runtime.block_on(test_platform_wallet_manager_on(
        mock_testnet(),
        Arc::new(NoopTestPersister),
    ));
    let (registry, persister) = registry_persister(TrackedMasternodeMap::new());
    registry.read_from_store.store(false, Ordering::SeqCst);
    *persister.stored.lock().unwrap() = stored.to_vec();
    let service = TrackedMasternodes {
        registry,
        commits: Arc::new(CommitQueue::new(Arc::clone(&persister) as _)),
        ..manager.tracked_masternodes_service()
    };
    (service, persister, runtime)
}

type Change = fn(&TrackedMasternodes, &Runtime) -> WalletResult<()>;

/// The first byte of each row's hash, with its label.
type Labels<'a> = Vec<(u8, Option<&'a str>)>;

/// Every call that changes the tracked set, and the rows it leaves of nodes 1 and 2.
fn changes() -> [(&'static str, Change, Labels<'static>); 4] {
    [
        (
            "track",
            |service, _| service.track_blocking([3; 32], None).map(drop),
            vec![(1, Some("node 1")), (2, Some("node 2")), (3, None)],
        ),
        (
            "rename",
            |service, _| service.set_label_blocking(&[1; 32], Some("renamed".to_string())),
            vec![(1, Some("renamed")), (2, Some("node 2"))],
        ),
        (
            "refresh",
            // The mock network answers nothing, and what a refresh learned is stored all the same.
            |service, runtime| match runtime.block_on(service.refresh(&[1; 32])) {
                Err(PlatformWalletError::InvalidIdentityData(_)) => Ok(()),
                other => other.map(drop),
            },
            vec![(1, Some("node 1")), (2, Some("node 2"))],
        ),
        (
            "untrack",
            |service, _| {
                assert!(service.untrack_blocking(&[1; 32])?, "node 1 was tracked");
                Ok(())
            },
            vec![(2, Some("node 2"))],
        ),
    ]
}

fn labels(rows: &[TrackedMasternode]) -> Labels<'_> {
    rows.iter()
        .map(|row| (row.pro_tx_hash[0], row.label.as_deref()))
        .collect()
}

#[test]
fn should_keep_the_stored_masternodes_when_a_change_comes_before_the_load() {
    for (name, change, expected) in changes() {
        let (service, persister, runtime) = unloaded_service(&[bare_row(1), bare_row(2)]);

        change(&service, &runtime).unwrap_or_else(|error| panic!("{name}: {error}"));

        assert_eq!(
            labels(&persister.stored.lock().unwrap()),
            expected,
            "{name}"
        );
        let held: Vec<TrackedMasternode> = service
            .registry
            .rows
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        assert_eq!(held, *persister.stored.lock().unwrap(), "{name}");
    }
}

#[test]
fn should_refuse_every_change_until_the_stored_masternodes_can_be_read() {
    for (name, change, expected) in changes() {
        let stored = [bare_row(1), bare_row(2)];
        let (service, persister, runtime) = unloaded_service(&stored);
        persister.unreadable.store(true, Ordering::SeqCst);
        service.load_from_persistence_blocking();

        let refused = change(&service, &runtime).expect_err(name);

        assert_matches!(refused, PlatformWalletError::PersisterLoad(_), "{name}");
        assert_eq!(*persister.stored.lock().unwrap(), stored, "{name}");
        assert!(service.hashes().is_empty(), "{name}: nothing was changed");

        // The read is tried again with the next change: no restart is needed.
        persister.unreadable.store(false, Ordering::SeqCst);
        change(&service, &runtime).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            labels(&persister.stored.lock().unwrap()),
            expected,
            "{name}"
        );
    }
}

/// The load tells the wallets which collaterals to lock. A set read after it has to do the same,
/// or a wallet could spend the collateral of a masternode it follows.
#[test]
fn should_have_the_wallets_watch_the_collaterals_of_a_set_read_late() {
    let row = tracked();
    let collateral = named_collateral(
        &row.pro_tx_hash,
        row.snapshot.registration.as_ref().unwrap().collateral,
    );
    let reads: [Change; 2] = [
        |service, _| service.list_blocking().map(drop),
        |service, runtime| {
            let untracked = runtime.block_on(service.refresh(&[0xEE; 32]));
            assert_matches!(untracked, Err(PlatformWalletError::InvalidParameter(_)));
            Ok(())
        },
    ];
    for read in reads {
        let (service, _persister, runtime) = unloaded_service(std::slice::from_ref(&row));

        read(&service, &runtime).unwrap();

        assert_eq!(watched_collaterals(&service), BTreeSet::from([collateral]));
    }
}

fn watched_collaterals(service: &TrackedMasternodes) -> BTreeSet<OutPoint> {
    let wallets = service.wallet_manager.blocking_read();
    let [wallet_id] = wallets.list_wallets()[..] else {
        panic!("one wallet");
    };
    wallets
        .get_wallet_info(wallet_id)
        .unwrap()
        .tracked_collaterals
        .clone()
}

/// A dropped call must not leave the set read with the wallets not told: no later call would.
#[test]
fn should_read_the_set_again_after_a_call_dropped_before_the_wallets_were_told() {
    let row = tracked();
    let (service, _persister, runtime) = unloaded_service(std::slice::from_ref(&row));

    let busy = service.wallet_manager.blocking_write();
    let dropped = runtime.block_on(async {
        tokio::time::timeout(Duration::from_millis(20), service.refresh(&row.pro_tx_hash)).await
    });
    assert!(dropped.is_err(), "it waited for the wallets");
    drop(busy);

    service.list_blocking().unwrap();
    assert_eq!(watched_collaterals(&service), service.known_collaterals());
    assert!(!service.known_collaterals().is_empty());
}

/// A search marks what is already tracked, and a key is checked against the tracked record, also
/// when the load did not read the set.
#[test]
fn should_look_up_a_tracked_masternode_the_load_did_not_read() {
    let row = tracked();
    let stored = TrackedMasternodeMap::from([(row.pro_tx_hash, row.clone())]);
    let runtime = Runtime::new().unwrap();
    let manager = || {
        let (_, persister) = registry_persister(stored.clone());
        runtime
            .block_on(test_platform_wallet_manager_on(mock_testnet(), persister))
            .0
    };

    assert_eq!(
        manager().masternode_locator_blocking().tracked,
        BTreeSet::from([row.pro_tx_hash])
    );
    let reference = manager()
        .masternode_key_reference_blocking(&row.pro_tx_hash)
        .unwrap()
        .expect("the tracked record is a reference");
    assert_eq!(reference.owner_key_hash, row.key_reference().owner_key_hash);
}

/// A host may load again. What the registry holds was stored by the change that made it, so an
/// older answer of the store must not bring a row back or undo a rename.
#[test]
fn should_not_read_the_stored_masternodes_over_later_changes() {
    let (service, persister, _runtime) = unloaded_service(&[bare_row(1), bare_row(2)]);
    service.load_from_persistence_blocking();
    service.untrack_blocking(&[1; 32]).unwrap();
    service
        .set_label_blocking(&[2; 32], Some("renamed".to_string()))
        .unwrap();

    *persister.stored.lock().unwrap() = vec![bare_row(1), bare_row(2)];
    service.load_from_persistence_blocking();

    let node = service.get(&[2; 32]).expect("still tracked");
    assert_eq!(node.label.as_deref(), Some("renamed"));
    assert_eq!(service.get(&[1; 32]), None);
}

fn bare_identity(id: Identifier) -> Identity {
    use dpp::identity::v0::IdentityV0;
    IdentityV0 {
        id,
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    }
    .into()
}

fn operator_candidates() -> (Identifier, Identifier) {
    (Identifier::from([1u8; 32]), Identifier::from([2u8; 32]))
}

async fn lookup_operator_identity(
    answer: impl Fn(Identifier) -> Result<Option<Identity>, String>,
) -> (Result<Option<Identifier>, String>, Vec<Identifier>) {
    let (listed, legacy) = operator_candidates();
    let mut requested = Vec::new();
    let found = first_operator_identity([listed, legacy], |id| {
        requested.push(id);
        std::future::ready(answer(id))
    })
    .await;
    (found.map(|identity| identity.map(|i| i.id())), requested)
}

#[tokio::test]
async fn operator_identity_lookup_falls_back_to_the_legacy_id_when_the_listed_one_is_missing() {
    let (listed, legacy) = operator_candidates();
    let (found, requested) =
        lookup_operator_identity(|id| Ok((id == legacy).then(|| bare_identity(id)))).await;
    assert_eq!(requested, vec![listed, legacy]);
    assert_eq!(found, Ok(Some(legacy)));
}

#[tokio::test]
async fn operator_identity_lookup_stops_at_the_first_identity_found() {
    let (listed, _) = operator_candidates();
    let (found, requested) = lookup_operator_identity(|id| Ok(Some(bare_identity(id)))).await;
    assert_eq!(requested, vec![listed]);
    assert_eq!(found, Ok(Some(listed)));
}

#[tokio::test]
async fn operator_identity_lookup_returns_a_fetch_error_without_trying_the_next_id() {
    let (listed, _) = operator_candidates();
    let (found, requested) = lookup_operator_identity(|id| {
        if id == listed {
            Err("listed id unreadable".to_string())
        } else {
            Ok(Some(bare_identity(id)))
        }
    })
    .await;
    assert_eq!(requested, vec![listed]);
    assert_eq!(found, Err("listed id unreadable".to_string()));
}

#[test]
fn record_prefers_live_list_then_snapshot_then_registration() {
    let t = tracked();
    let mut live = evonode(7);
    live.platform_http_port = Some(1443);
    let record = t.record(Some(Some(&live)));
    assert_eq!(record.status, MasternodeStatus::Active);
    assert_eq!(record.platform_http_port, Some(1443));
    assert_eq!(record.source, MasternodeSource::Tracked);
    assert_eq!(record.label.as_deref(), Some("my node"));
    assert_eq!(
        record.payout_script,
        Some(CoreScript::new_p2pkh([6; 20]).to_bytes())
    );
    assert_eq!(record.owner_key_hash, Some([1u8; 20]));
    assert!(record.has_registration);
    assert_eq!(record.registration_height, 1000);

    assert_eq!(record.collateral, Some(([9u8; 32], 1)));

    let record = t.record(Some(None));
    assert_eq!(record.status, MasternodeStatus::Retired);
    assert!(record.service_address.is_some());

    let record = t.record(None);
    assert_eq!(record.status, MasternodeStatus::Unknown);

    let mut banned = evonode(7);
    banned.is_valid = false;
    assert_eq!(
        t.record(Some(Some(&banned))).status,
        MasternodeStatus::Inactive
    );
}

/// A registration that creates its own collateral names it with an all-zero transaction id. Rows
/// stored earlier hold that value, so the record resolves it.
#[test]
fn should_name_the_registration_as_the_collateral_it_creates() {
    let mut row = tracked();
    row.snapshot.registration.as_mut().unwrap().collateral = ([0; 32], 2);
    row.snapshot = snapshot_from_json(&snapshot_to_json(&row.snapshot));

    assert_eq!(row.record(None).collateral, Some((row.pro_tx_hash, 2)));
}

#[test]
fn bare_tracked_row_models_everything_unknown() {
    let bare = TrackedMasternode {
        pro_tx_hash: [1u8; 32],
        label: None,
        added_at: 0,
        snapshot: TrackedMasternodeSnapshot::default(),
    };
    let record = bare.record(None);
    assert_eq!(record.status, MasternodeStatus::Unknown);
    assert!(!record.has_registration);
    assert_eq!(record.owner_key_hash, None);
    assert_eq!(record.payout_script, None);
    assert_eq!(record.service_address, None);
    let reference = bare.key_reference();
    assert_eq!(reference, MasternodeKeyReference::default());
}

#[test]
fn key_reference_prefers_current_values() {
    let reference = tracked().key_reference();
    assert_eq!(reference.voting_key_id, Some([7u8; 20]));
    assert_eq!(reference.operator_public_key, Some([7u8; 48]));
    assert_eq!(reference.platform_node_id, Some([7u8 ^ 0xFF; 20]));
    assert_eq!(reference.owner_key_hash, Some([1u8; 20]));
    assert_eq!(reference.payout_key_hash, Some([6u8; 20]));
    assert_eq!(reference.operator_payout_key_hash, Some([7u8; 20]));
}

#[test]
fn capabilities_follow_roles() {
    use MasternodeKeyRole::*;
    assert_eq!(
        capabilities_for_roles([]),
        MasternodeCapabilities::default()
    );
    assert!(capabilities_for_roles([Owner]).can_withdraw);
    assert!(capabilities_for_roles([OwnerPayout]).can_withdraw);
    assert!(!capabilities_for_roles([Voting]).can_withdraw);
    assert!(capabilities_for_roles([Voting]).can_vote);
    assert!(capabilities_for_roles([Operator]).can_update_service);
    assert!(capabilities_for_roles([PlatformNode]).identifies_platform_node);
    let all = capabilities_for_roles(MasternodeKeyRole::ALL);
    assert!(all.can_withdraw && all.can_vote && all.can_update_service);
}

#[test]
fn numbering_is_per_type_in_order() {
    let t = tracked();
    let mut records = vec![
        {
            let mut r = t.record(None);
            r.is_evonode = false;
            r
        },
        t.record(None),
        t.record(None),
    ];
    number_records(&mut records);
    assert_eq!(records[0].order_index, 0);
    assert_eq!(records[0].type_index, 1);
    assert_eq!(records[1].type_index, 1);
    assert_eq!(records[2].type_index, 2);
}

#[test]
fn registration_details_lift_from_a_proregtx() {
    let raw = "0300010001ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab58010000006b483045022100fe8fec0b3880bcac29614348887769b0b589908e3f5ec55a6cf478a6652e736502202f30430806a6690524e4dd599ba498e5ff100dea6a872ebb89c2fd651caa71ed012103d85b25d6886f0b3b8ce1eef63b720b518fad0b8e103eba4e85b6980bfdda2dfdffffffff018e37807e090000001976a9144ee1d4e5d61ac40a13b357ac6e368997079678c888ac00000000fd1201010000000000ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab580000000000000000000000000000ffff010205064e1f3dd03f9ec192b5f275a433bfc90f468ee1a3eb4c157b10706659e25eb362b5d902d809f9160b1688e201ee6e94b40f9b5062d7074683ef05a2d5efb7793c47059c878dfad38a30fafe61575db40f05ab0a08d55119b0aad300001976a9144fbc8fb6e11e253d77e5a9c987418e89cf4a63d288ac3477990b757387cb0406168c2720acf55f83603736a314a37d01b135b873a27b411fb37e49c1ff2b8057713939a5513e6e711a71cff2e517e6224df724ed750aef1b7f9ad9ec612b4a7250232e1e400da718a9501e1d9a5565526e4b1ff68c028763";
    let bytes = hex::decode(raw).unwrap();
    let tx: dashcore::Transaction = dashcore::consensus::encode::deserialize(&bytes).unwrap();
    let details = registration_from_transaction(&tx, 4242).unwrap();
    assert_eq!(details.height, 4242);
    assert_eq!(details.service_address.as_deref(), Some("1.2.5.6:19999"));
    assert!(!details.is_evonode);
    assert_eq!(details.platform_node_id, None);
    assert!(p2pkh_script_hash(&details.payout_script).is_some());
    let plain = fixtures::transaction(2, vec![], vec![]);
    assert_eq!(registration_from_transaction(&plain, 1), None);
}

#[test]
fn should_refuse_a_fetched_registration_that_is_not_the_requested_transaction() {
    use super::super::record::core_v24_vectors::*;

    let transaction = decode(PRO_REG_TX_ONE_PAYOUT);
    let requested = transaction.txid().to_byte_array();

    assert!(fetched_registration(&requested, &transaction, 15_146)
        .unwrap()
        .is_some());
    assert_matches!(
        fetched_registration(&[0x99; 32], &transaction, 15_146),
        Err(PlatformWalletError::InvalidIdentityData(_))
    );
}

#[test]
fn registration_details_lift_from_a_core_v24_proregtx() {
    use super::super::record::core_v24_vectors::*;

    let one = registration_from_transaction(&decode(PRO_REG_TX_ONE_PAYOUT), 15_146).unwrap();
    assert_eq!(
        devnet_address(&one.payout_script),
        "yQohnoFhM5avKnzVzAX79xT8uCKviaPxj4"
    );
    assert_eq!(one.service_address, None);
    assert_eq!(one.platform_http_port, None);

    let p2sh = registration_from_transaction(&decode(PRO_REG_TX_P2SH_PAYOUT), 15_166).unwrap();
    assert_eq!(
        devnet_address(&p2sh.payout_script),
        "8yyRcXHGCXypDWTCNZMHUYZJJEC87GqLfK"
    );

    let split = registration_from_transaction(&decode(PRO_REG_TX_TWO_PAYOUTS), 15_153).unwrap();
    assert!(split.payout_script.is_empty());
    let tracked = TrackedMasternode {
        pro_tx_hash: [0x31; 32],
        label: None,
        added_at: 0,
        snapshot: TrackedMasternodeSnapshot {
            registration: Some(split),
            ..Default::default()
        },
    };
    assert_eq!(tracked.record(None).payout_script, None);
    assert_eq!(tracked.key_reference().payout_key_hash, None);

    let details = registration_from_transaction(&evonode_registration(), 15_146).unwrap();
    assert!(details.is_evonode);
    assert_eq!(
        details.service_address.as_deref(),
        Some("68.67.122.237:20001")
    );
    assert_eq!(details.platform_http_port, Some(1443));
}

fn payout_identity(ids: impl IntoIterator<Item = u32>, enabled: &[u32]) -> Identity {
    let mut identity = bare_identity(identifier(7));
    for id in ids {
        identity.public_keys_mut().insert(
            id,
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: true,
                data: BinaryData::new(vec![id as u8; 20]),
                disabled_at: (!enabled.contains(&id)).then_some(1),
            }
            .into(),
        );
    }
    identity
}

#[test]
fn should_keep_an_explicit_payout_key_outside_the_default_withdrawal_window() {
    let mut row = tracked();
    let identity = payout_identity([0, 2, 3, 4, 5, 6, 7], &[0]);
    let platform = row.snapshot.platform.as_mut().unwrap();
    platform.update_owner(&identity, PayoutRule::Legacy);
    platform.update_operator(&identity);
    assert_eq!(platform.payout_script, None);
    assert_eq!(platform.payout_key_hash, Some([0; 20]));
    assert_eq!(platform.operator_payout_key_hash, Some([0; 20]));
    assert_eq!(row.key_reference().payout_key_hash, Some([0; 20]));
    assert_eq!(row.record(None).payout_script, None);
}

#[test]
fn should_select_the_highest_numeric_transfer_id_for_signing() {
    let identity = payout_identity([255, 256], &[255, 256]);
    let mut platform = PlatformKeySnapshot::default();
    platform.update_owner(&identity, PayoutRule::Legacy);
    assert_eq!(platform.payout_key_hash, Some([0; 20]));
    assert_eq!(
        platform.payout_script,
        Some(CoreScript::new_p2pkh([255; 20]).to_bytes())
    );
}

#[tokio::test]
async fn should_keep_the_proved_latest_payout_when_status_is_unavailable() {
    let identity = payout_identity([255, 256], &[255, 256]);
    let mut platform = PlatformKeySnapshot::default();
    let rule = PayoutRule::fetch(&mock_testnet(), PlatformVersion::latest().protocol_version).await;
    platform.update_owner(&identity, rule);
    assert_eq!(
        platform.payout_script,
        Some(CoreScript::new_p2pkh([0; 20]).to_bytes())
    );
}

#[test]
fn should_clear_an_uncertain_owner_payout_without_losing_the_signing_key() {
    let mut row = tracked();
    let identity = payout_identity([255, 256], &[255, 256]);
    let max = PlatformVersion::latest()
        .system_limits
        .max_transfer_keys_read_for_withdrawal
        .unwrap();
    for (rule, expected) in [
        (PayoutRule::Legacy, Some([255; 20])),
        (PayoutRule::Capped(max), Some([0; 20])),
        (PayoutRule::RequireAgreement, None),
        (PayoutRule::Unsupported, None),
    ] {
        let platform = row.snapshot.platform.as_mut().unwrap();
        platform.update_owner(&identity, rule);
        assert_eq!(platform.payout_key_hash, Some([0; 20]));
        row.snapshot = snapshot_from_json(&snapshot_to_json(&row.snapshot));
        assert_eq!(
            row.record(None).payout_script,
            expected.map(|hash| CoreScript::new_p2pkh(hash).to_bytes())
        );
    }
}

#[test]
fn should_refresh_payout_hashes_from_only_the_active_p2pkh_key() {
    let mut row = tracked();
    let platform = row.snapshot.platform.as_mut().unwrap();
    let mut identity = payout_identity(1..=3, &[2]);
    platform.update_owner(&identity, PayoutRule::Legacy);
    platform.update_operator(&identity);
    assert_eq!(platform.payout_key_hash, Some([2; 20]));
    assert_eq!(platform.operator_payout_key_hash, Some([2; 20]));

    identity
        .public_keys_mut()
        .get_mut(&2)
        .unwrap()
        .set_key_type(KeyType::BIP13_SCRIPT_HASH);
    platform.update_owner(&identity, PayoutRule::Legacy);
    platform.update_operator(&identity);
    assert_eq!(platform.payout_key_hash, None);
    assert_eq!(platform.operator_payout_key_hash, None);
    assert_eq!(row.key_reference().payout_key_hash, None);
    let payout = CoreScript::new_p2sh([2; 20]).to_bytes();
    assert_eq!(row.record(None).payout_script.as_ref(), Some(&payout));
    row.snapshot.registration.as_mut().unwrap().payout_script =
        CoreScript::new_p2sh([4; 20]).to_bytes();
    assert_eq!(row.record(None).payout_script.as_ref(), Some(&payout));
    row.snapshot.registration = None;
    row.snapshot = snapshot_from_json(&snapshot_to_json(&row.snapshot));
    assert_eq!(row.record(None).payout_script, Some(payout));
}

#[test]
fn should_stop_showing_the_registration_payout_after_an_owner_fetch_without_a_payout() {
    let mut row = tracked();
    let old = CoreScript::new_p2sh([4; 20]).to_bytes();
    row.snapshot.registration.as_mut().unwrap().payout_script = old.clone();
    row.snapshot.platform = Some(PlatformKeySnapshot::default());
    assert_eq!(row.record(None).payout_script, Some(old));
    row.snapshot
        .platform
        .as_mut()
        .unwrap()
        .update_owner(&bare_identity(identifier(7)), PayoutRule::RequireAgreement);
    assert_eq!(row.record(None).payout_script, None);
}

async fn tracked_owner_withdrawal_error(
    payout_type: KeyType,
    registration_script: Option<Vec<u8>>,
) -> PlatformWalletError {
    let secret = [0x42; 32];
    let owner = RawSecretCoreSigner::from_bytes(&secret)
        .unwrap()
        .public_key_hash160();
    let mut row = tracked();
    let hash = row.pro_tx_hash;
    let platform = row.snapshot.platform.as_mut().unwrap();
    let payout = [6; 20];
    match registration_script {
        Some(script) => row.snapshot.registration.as_mut().unwrap().payout_script = script,
        None => row.snapshot.registration = None,
    }

    let mut identity = bare_identity(Identifier::from(hash));
    for (id, purpose, key_type, data) in [
        (0, Purpose::OWNER, KeyType::ECDSA_HASH160, owner),
        (1, Purpose::TRANSFER, payout_type, payout),
    ] {
        identity.public_keys_mut().insert(
            id,
            IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type,
                read_only: true,
                data: BinaryData::new(data.to_vec()),
                disabled_at: None,
            }
            .into(),
        );
    }
    platform.update_owner(&identity, PayoutRule::Legacy);
    let mut sdk = mock_testnet();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(identity.id(), Some(identity))
        .await
        .unwrap();
    let (manager, _) = test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let service = manager.tracked_masternodes_service();
    service.registry.rows.write().unwrap().insert(hash, row);
    let error = service
        .withdraw(&hash, 1_000_000, MasternodeKeyRole::Owner, &secret, None)
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    error
}

#[tokio::test]
async fn should_check_the_registered_payout_even_when_the_tracked_platform_cache_disagrees() {
    let payout = CoreScript::new_p2sh([6; 20]).to_bytes();
    let error = tracked_owner_withdrawal_error(KeyType::ECDSA_HASH160, Some(payout)).await;
    assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.contains("different script"));
}

#[tokio::test]
async fn should_request_a_nonce_for_a_matching_tracked_p2sh_payout() {
    let payout = CoreScript::new_p2sh([6; 20]).to_bytes();
    let error = tracked_owner_withdrawal_error(KeyType::BIP13_SCRIPT_HASH, Some(payout)).await;
    // The mock has no nonce response. Reaching the request means the guard passed.
    assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.contains("GetIdentityNonce"));
}

#[tokio::test]
async fn should_refuse_a_tracked_owner_withdrawal_without_a_registered_payout() {
    for script in [None, Some(Vec::new())] {
        let error = tracked_owner_withdrawal_error(KeyType::BIP13_SCRIPT_HASH, script).await;
        assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidParameter(message)
            if message.contains("registered payout script"));
    }
}

/// An owner key the owner identity lacks is refused as such, before any request, once that
/// identity has been read; a refresh is asked for only while it has not been. The payout refusal
/// stays a parameter error.
#[tokio::test]
async fn should_refuse_an_owner_key_the_read_owner_identity_lacks_without_asking_for_a_refresh() {
    let secret = [0x42; 32];
    let (manager, _) =
        test_platform_wallet_manager_on(mock_testnet(), Arc::new(NoopTestPersister)).await;
    let service = manager.tracked_masternodes_service();
    let withdraw = |role| service.withdraw(&[7u8; 32], 1_000_000, role, &secret, None);

    let mut unread = tracked();
    unread.snapshot.registration = None;
    unread.snapshot.platform = None;
    service
        .registry
        .rows
        .write()
        .unwrap()
        .insert([7u8; 32], unread);
    for role in [MasternodeKeyRole::Owner, MasternodeKeyRole::OwnerPayout] {
        assert_matches!(withdraw(role).await, Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("refresh the node first"));
    }

    let mut read = tracked();
    let mut platform = PlatformKeySnapshot::default();
    platform.update_owner(&bare_identity(identifier(7)), PayoutRule::Legacy);
    read.snapshot.platform = Some(platform);
    service
        .registry
        .rows
        .write()
        .unwrap()
        .insert([7u8; 32], read);
    let refused = withdraw(MasternodeKeyRole::Owner).await.unwrap_err();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());
    assert_matches!(refused.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.contains("owner key") && !message.contains("refresh"));
    // The payout refusal keeps its parameter error (FFI `ErrorInvalidParameter`) and wording.
    assert_matches!(withdraw(MasternodeKeyRole::OwnerPayout).await, Err(PlatformWalletError::InvalidParameter(message))
        if message == "the masternode's payout address isn't known yet — refresh the node first");
}

fn owner_identity(id: u32, hash: [u8; 20], disabled: bool) -> Identity {
    let mut identity = bare_identity(identifier(7));
    identity.public_keys_mut().insert(
        id,
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::OWNER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: true,
            data: BinaryData::new(hash.to_vec()),
            disabled_at: disabled.then_some(1),
        }
        .into(),
    );
    identity
}

/// Once the owner identity has been read, the owner key is its enabled OWNER
/// key, with no fallback to the registered one; before that read, the
/// registration's owner key is all there is.
#[test]
fn should_not_fall_back_to_the_registered_owner_key_once_the_owner_identity_was_read() {
    let mut node = tracked();
    node.snapshot.platform = None;
    let registered = node
        .snapshot
        .registration
        .as_ref()
        .expect("fixture has a registration")
        .owner_key_hash;
    assert_eq!(node.key_reference().owner_key_hash, Some(registered));
    assert_eq!(node.record(None).owner_key_hash, Some(registered));

    let mut platform = PlatformKeySnapshot::default();
    platform.update_owner(&owner_identity(1, registered, true), PayoutRule::Legacy);
    node.snapshot.platform = Some(platform);
    assert_eq!(node.key_reference().owner_key_hash, None);
    assert_eq!(node.record(None).owner_key_hash, None);

    node.snapshot
        .platform
        .as_mut()
        .expect("set above")
        .update_owner(&owner_identity(2, [0x22; 20], false), PayoutRule::Legacy);
    assert_eq!(node.key_reference().owner_key_hash, Some([0x22; 20]));
    assert_eq!(node.record(None).owner_key_hash, Some([0x22; 20]));
}

/// A refresh that could not read a list following the chain is no full
/// refresh: `refreshed_at` keeps its last value although every other
/// step succeeded. A manager whose SPV never started has no such list.
#[tokio::test]
async fn should_not_advance_refreshed_at_while_the_list_is_unavailable() {
    let pro_tx_hash = [7u8; 32];
    let snapshot = TrackedMasternodeSnapshot {
        list: None,
        ..snapshot_full()
    };
    let operator_key = snapshot
        .registration
        .as_ref()
        .expect("fixture has a registration")
        .operator_public_key;
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(Identifier::from(pro_tx_hash), None)
        .await
        .expect("owner identity expectation");
    for id in operator_identity_ids(&pro_tx_hash, &operator_key) {
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(id, None)
            .await
            .expect("operator identity expectation");
    }
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(NoPlatformPersistence),
        Arc::new(NoopTestEventHandler) as Arc<dyn PlatformEventHandler>,
    );

    let (learned, outcome) = manager
        .tracked_masternodes_service()
        .learn(&pro_tx_hash, snapshot)
        .await;

    assert!(outcome.list_now.is_none(), "the list must be unavailable");
    assert!(
        outcome.first_error.is_none(),
        "every other step must succeed: {:?}",
        outcome.first_error
    );
    assert_eq!(learned.refreshed_at, Some(1_700_000_000));
}
