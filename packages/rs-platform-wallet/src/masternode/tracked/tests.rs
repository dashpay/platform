use super::super::list::test_support::{evonode, masternode};
use super::*;
use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletChangeSet};
use crate::wallet::platform_wallet::WalletId;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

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
            payout_script: p2pkh_script(&[4u8; 20]),
            service_address: Some("1.2.3.4:9999".to_string()),
            is_evonode: true,
            platform_node_id: Some([5u8; 20]),
            platform_http_port: Some(443),
        }),
        platform: Some(PlatformKeySnapshot {
            owner_key_hash: Some([1u8; 20]),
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
        assert_eq!(snapshot_from_json(&encoded), snapshot, "{encoded}");
    }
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
    reject: AtomicBool,
    saw_exclusive_registry_lock: AtomicBool,
    writes: Mutex<Vec<Vec<TrackedMasternode>>>,
}

impl PlatformWalletPersistence for RegistryPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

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
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn registry_persister(
    initial: TrackedMasternodeMap,
) -> (Arc<TrackedMasternodeRegistry>, Arc<RegistryPersister>) {
    let registry = Arc::new(TrackedMasternodeRegistry {
        rows: RwLock::new(initial),
        gates: Default::default(),
    });
    let persister = Arc::new(RegistryPersister {
        registry: Arc::clone(&registry),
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

/// Two refresh passes over one node, interleaved so the pass that
/// learns nothing writes last. Its snapshot must not be the pre-read
/// clone that predates what the other pass learned — in memory or in
/// the persisted set.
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

    // The pass that learns the registration, held mid-pass so the other
    // one can start while it is still in its network half.
    let learner = {
        let (registry, persister) = (Arc::clone(&registry), Arc::clone(&persister));
        tokio::spawn(async move {
            refresh_row_and_persist(
                registry.as_ref(),
                persister.as_ref(),
                Network::Testnet,
                &hash,
                move |mut snapshot| async move {
                    learning_tx.send(()).expect("the test awaits this");
                    release_learner_rx.await.expect("the test releases this");
                    snapshot.registration = snapshot_full().registration;
                    (snapshot, RefreshOutcome::default())
                },
            )
            .await
        })
    };
    learning_rx
        .await
        .expect("the learner starts its network half");

    // The pass whose network half comes back empty: it keeps a field by
    // not overwriting it, so it may only write a snapshot it read AFTER
    // the learner's.
    let blind = {
        let (registry, persister) = (Arc::clone(&registry), Arc::clone(&persister));
        tokio::spawn(async move {
            refresh_row_and_persist(
                registry.as_ref(),
                persister.as_ref(),
                Network::Testnet,
                &hash,
                move |snapshot| async move {
                    release_blind_rx.await.expect("the test releases this");
                    (snapshot, RefreshOutcome::default())
                },
            )
            .await
        })
    };
    // Let it get as far as it can while the learner still holds the row.
    tokio::task::yield_now().await;

    release_learner_tx.send(()).expect("the learner waits");
    learner.await.expect("learner task").expect("learner pass");
    release_blind_tx.send(()).expect("the blind pass waits");
    blind.await.expect("blind task").expect("blind pass");

    let live = registry
        .rows
        .read()
        .unwrap()
        .get(&hash)
        .expect("still tracked")
        .clone();
    assert_eq!(live.snapshot.registration, snapshot_full().registration);
    let persisted = persister
        .writes
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("both passes persisted the set");
    assert_eq!(persisted, vec![live]);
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

/// The operator identity id derived from the listed key bytes, then the
/// one derived from the same key's legacy-scheme bytes.
fn operator_candidates() -> (Identifier, Identifier) {
    (Identifier::from([1u8; 32]), Identifier::from([2u8; 32]))
}

/// Run the operator identity lookup over `[listed, legacy]`, answering
/// each fetch with `answer`. Returns the id of the identity it settled
/// on (or its error) and every id it requested, in order.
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

/// A node whose operator key Core re-encodes has no identity under the
/// listed bytes; its identity lives under the legacy-scheme id.
#[tokio::test]
async fn operator_identity_lookup_falls_back_to_the_legacy_id_when_the_listed_one_is_missing() {
    let (listed, legacy) = operator_candidates();
    let (found, requested) =
        lookup_operator_identity(|id| Ok((id == legacy).then(|| bare_identity(id)))).await;
    assert_eq!(requested, vec![listed, legacy]);
    assert_eq!(found, Ok(Some(legacy)));
}

/// An identity under the listed bytes is the current one: the legacy id
/// is never requested, even when an identity exists there too.
#[tokio::test]
async fn operator_identity_lookup_stops_at_the_first_identity_found() {
    let (listed, _) = operator_candidates();
    let (found, requested) = lookup_operator_identity(|id| Ok(Some(bare_identity(id)))).await;
    assert_eq!(requested, vec![listed]);
    assert_eq!(found, Ok(Some(listed)));
}

/// A failed fetch of the listed id is reported, not papered over with
/// the identity under the legacy id: that one may be stale while the
/// current one was merely unreadable.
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
    // Live entry present and valid ⇒ Active, live fields win.
    let mut live = evonode(7);
    live.platform_http_port = Some(1443);
    let record = t.record(Some(Some(&live)));
    assert_eq!(record.status, MasternodeStatus::Active);
    assert_eq!(record.platform_http_port, Some(1443));
    assert_eq!(record.source, MasternodeSource::Tracked);
    assert_eq!(record.label.as_deref(), Some("my node"));
    // Platform payout key wins over the registered script.
    assert_eq!(record.payout_script, Some(p2pkh_script(&[6u8; 20])));
    assert_eq!(record.owner_key_hash, Some([1u8; 20]));
    assert!(record.has_registration);
    assert_eq!(record.registration_height, 1000);

    // List available but node gone ⇒ Retired (snapshot fields still
    // render).
    let record = t.record(Some(None));
    assert_eq!(record.status, MasternodeStatus::Retired);
    assert!(record.service_address.is_some());

    // List unavailable ⇒ Unknown, never a fabricated Active.
    let record = t.record(None);
    assert_eq!(record.status, MasternodeStatus::Unknown);

    // PoSe-banned live entry ⇒ Inactive.
    let mut banned = evonode(7);
    banned.is_valid = false;
    assert_eq!(
        t.record(Some(Some(&banned))).status,
        MasternodeStatus::Inactive
    );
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
    // Voting / operator / node id come from the (current) list entry of
    // `evonode(7)`, not the registration.
    assert_eq!(reference.voting_key_id, Some([7u8; 20]));
    assert_eq!(reference.operator_public_key, Some([7u8; 48]));
    assert_eq!(reference.platform_node_id, Some([7u8 ^ 0xFF; 20]));
    // Owner / payout come from Platform.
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
    assert_eq!(records[0].type_index, 1, "Masternode 1");
    assert_eq!(records[1].type_index, 1, "Evonode 1");
    assert_eq!(records[2].type_index, 2, "Evonode 2");
}

#[test]
fn registration_details_lift_from_a_proregtx() {
    // Reuse the aggregation fixture: rust-dashcore's testnet ProRegTx.
    let raw = "0300010001ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab58010000006b483045022100fe8fec0b3880bcac29614348887769b0b589908e3f5ec55a6cf478a6652e736502202f30430806a6690524e4dd599ba498e5ff100dea6a872ebb89c2fd651caa71ed012103d85b25d6886f0b3b8ce1eef63b720b518fad0b8e103eba4e85b6980bfdda2dfdffffffff018e37807e090000001976a9144ee1d4e5d61ac40a13b357ac6e368997079678c888ac00000000fd1201010000000000ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab580000000000000000000000000000ffff010205064e1f3dd03f9ec192b5f275a433bfc90f468ee1a3eb4c157b10706659e25eb362b5d902d809f9160b1688e201ee6e94b40f9b5062d7074683ef05a2d5efb7793c47059c878dfad38a30fafe61575db40f05ab0a08d55119b0aad300001976a9144fbc8fb6e11e253d77e5a9c987418e89cf4a63d288ac3477990b757387cb0406168c2720acf55f83603736a314a37d01b135b873a27b411fb37e49c1ff2b8057713939a5513e6e711a71cff2e517e6224df724ed750aef1b7f9ad9ec612b4a7250232e1e400da718a9501e1d9a5565526e4b1ff68c028763";
    let bytes = hex::decode(raw).unwrap();
    let tx: dashcore::Transaction = dashcore::consensus::encode::deserialize(&bytes).unwrap();
    let details = registration_from_transaction(&tx, 4242).expect("ProRegTx lifts");
    assert_eq!(details.height, 4242);
    assert_eq!(details.service_address.as_deref(), Some("1.2.5.6:19999"));
    assert!(!details.is_evonode);
    assert_eq!(details.platform_node_id, None);
    assert!(p2pkh_script_hash(&details.payout_script).is_some());
    // A non-provider tx lifts nothing.
    let plain = dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    assert_eq!(registration_from_transaction(&plain, 1), None);
}

/// A reply that is not the requested transaction is refused, so its
/// registration is never cached and its collateral never locked.
#[test]
fn should_refuse_a_fetched_registration_that_is_not_the_requested_transaction() {
    use super::super::record::core_v24_vectors::*;

    let transaction = decode(PRO_REG_TX_ONE_PAYOUT);
    let requested = transaction.txid().to_byte_array();

    assert!(fetched_registration(&requested, &transaction, 15_146)
        .expect("the requested transaction")
        .is_some());
    assert!(matches!(
        fetched_registration(&[0x99; 32], &transaction, 15_146),
        Err(PlatformWalletError::InvalidIdentityData(_))
    ));
}

/// A tracked node's ProRegTx is fetched once and cached, so a version-3
/// registration must be read right the first time: its payout from the
/// payout list when it names one payout, none when it splits the reward
/// (never an empty script), and its platform HTTP port from the extended
/// address map.
#[test]
fn registration_details_lift_from_a_core_v24_proregtx() {
    use super::super::record::core_v24_vectors::*;

    let one = registration_from_transaction(&decode(PRO_REG_TX_ONE_PAYOUT), 15_146)
        .expect("ProRegTx lifts");
    assert_eq!(
        devnet_address(&one.payout_script),
        "yQohnoFhM5avKnzVzAX79xT8uCKviaPxj4"
    );
    assert_eq!(one.service_address, None, "it announces no address");
    assert_eq!(one.platform_http_port, None);

    let p2sh = registration_from_transaction(&decode(PRO_REG_TX_P2SH_PAYOUT), 15_166)
        .expect("ProRegTx lifts");
    assert_eq!(
        devnet_address(&p2sh.payout_script),
        "8yyRcXHGCXypDWTCNZMHUYZJJEC87GqLfK"
    );

    let split = registration_from_transaction(&decode(PRO_REG_TX_TWO_PAYOUTS), 15_153)
        .expect("ProRegTx lifts");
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

    let details =
        registration_from_transaction(&evonode_registration(), 15_146).expect("ProRegTx lifts");
    assert!(details.is_evonode);
    assert_eq!(
        details.service_address.as_deref(),
        Some("68.67.122.237:20001")
    );
    assert_eq!(details.platform_http_port, Some(1443));
}
