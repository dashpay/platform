use crate::test_support::prelude::*;
use std::sync::atomic::Ordering;
mod give_up;
use crate::{wallet::asset_lock::manager::AssetLockManager, CoreWallet};
use tokio::sync::Notify;

use super::*;
use crate::test_support::signing::{identity, lock_checking_signer, KeyFilter};
use crate::{error::SIGNER_KEY_UNAVAILABLE_PREFIX, wallet::core::WalletGeneration};
use dpp::{
    data_contract::accessors::v0::DataContractV0Getters,
    identity::{
        accessors::IdentitySettersV0, identity_public_key::contract_bounds::ContractBounds,
    },
};

fn name_state_entry(
    document_id: Identifier,
    wallet_identity_id: Identifier,
    status: DpnsNameSaleStatus,
) -> DpnsNameStateEntry {
    DpnsNameStateEntry {
        document_id,
        wallet_identity_id,
        label: "alice".to_string(),
        normalized_label: "a11ce".to_string(),
        normalized_parent_domain_name: DPNS_PARENT_DOMAIN.to_string(),
        price: None,
        status,
        created_at_ms: None,
        updated_at_ms: None,
        transferred_at_ms: None,
        last_synced_at_ms: 1,
    }
}

#[test]
fn dpns_label_strips_only_the_dash_suffix() {
    assert_eq!(dpns_label("alice"), "alice");
    assert_eq!(dpns_label("alice.dash"), "alice");
    assert_eq!(dpns_label("alice.dash.dash"), "alice.dash");
}

#[test]
fn fee_reserve_is_one_millidash() {
    assert_eq!(DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS, 100_000 * 1_000);
}

#[test]
fn purchase_credit_requirement_rejects_overflow() {
    assert_eq!(
        required_purchase_credits(1).unwrap(),
        DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS + 1
    );

    assert_matches!(
        required_purchase_credits(u64::MAX),
        Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("too large"));
}

#[test]
fn should_keep_a_sync_row_for_the_seller_and_for_the_buyer() {
    let document_id = identifier(1);
    let seller_id = identifier(2);
    let buyer_id = identifier(3);
    let sold = name_state_entry(
        document_id,
        seller_id,
        DpnsNameSaleStatus::Sold { to: buyer_id },
    );
    let owned = name_state_entry(document_id, buyer_id, DpnsNameSaleStatus::Owned);

    for entries in [[sold.clone(), owned.clone()], [owned.clone(), sold.clone()]] {
        let mut rows = BTreeMap::new();
        for entry in entries {
            insert_sync_row(&mut rows, entry);
        }
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[&(seller_id, document_id)], sold);
        assert_eq!(rows[&(buyer_id, document_id)], owned);
    }
}

#[test]
fn should_let_an_owned_sync_row_win_over_a_departed_one_of_the_same_identity() {
    let document_id = identifier(1);
    let identity_id = identifier(2);
    let sold = name_state_entry(
        document_id,
        identity_id,
        DpnsNameSaleStatus::Sold { to: identifier(3) },
    );
    let owned = name_state_entry(document_id, identity_id, DpnsNameSaleStatus::Owned);

    for entries in [[sold.clone(), owned.clone()], [owned.clone(), sold]] {
        let mut rows = BTreeMap::new();
        for entry in entries {
            insert_sync_row(&mut rows, entry);
        }
        assert_eq!(rows.into_values().collect::<Vec<_>>(), vec![owned.clone()]);
    }
}

#[test]
fn departure_attribution_ignores_later_multi_hop_owner() {
    let seller = identifier(1);
    let first_buyer = identifier(2);
    let later_buyer = identifier(3);
    let seller_departure = DpnsNameHistoryEvent {
        kind: DpnsNameHistoryEventKind::Purchased {
            price: 10,
            seller,
            buyer: first_buyer,
        },
        at_ms: 100,
        block_height: None,
    };
    let later_transfer = DpnsNameHistoryEvent {
        kind: DpnsNameHistoryEventKind::Transferred {
            from: first_buyer,
            to: later_buyer,
        },
        at_ms: 200,
        block_height: None,
    };

    assert_eq!(
        direct_departure_candidate(seller_departure, &seller),
        Some((100, DpnsNameSaleStatus::Sold { to: first_buyer }))
    );
    assert_eq!(direct_departure_candidate(later_transfer, &seller), None);
}

const MIRROR_WALLET_ID: WalletId = [0x7A; 32];
const DEPARTED_LABEL: &str = "Alice";

/// Stand-in for the durable host mirror (Swift `PersistentDPNSName`, the Android Room `dpns_names`
/// table, the SQLite `dpns_name_states` table) that survives a process restart.
struct MirrorPersister {
    rows: BTreeMap<(Identifier, String), DpnsNameStateEntry>,
    lookups: std::sync::Mutex<Vec<(WalletId, Identifier, String)>>,
    fail: std::sync::Mutex<Option<PersistenceErrorKind>>,
    stored_dpns: std::sync::Mutex<Vec<DpnsNameStateChangeSet>>,
    stored_identity_labels: std::sync::Mutex<Vec<(Identifier, Vec<String>)>>,
    fail_stores: std::sync::atomic::AtomicBool,
    /// Stores fail for now instead of for good.
    stores_fail_transiently: std::sync::atomic::AtomicBool,
    /// A store that failed for now is rolled back, as on the mobile hosts, not kept as in SQLite.
    rolls_failed_stores_back: std::sync::atomic::AtomicBool,
    fail_identity_stores: std::sync::atomic::AtomicBool,
    fail_flushes: std::sync::atomic::AtomicBool,
    store_order: std::sync::Mutex<Vec<&'static str>>,
}

impl MirrorPersister {
    fn hydrated(rows: Vec<DpnsNameStateEntry>) -> Self {
        Self {
            rows: rows
                .into_iter()
                .map(|entry| {
                    (
                        (entry.wallet_identity_id, entry.normalized_label.clone()),
                        entry,
                    )
                })
                .collect(),
            lookups: std::sync::Mutex::new(Vec::new()),
            fail: std::sync::Mutex::new(None),
            stored_dpns: std::sync::Mutex::new(Vec::new()),
            stored_identity_labels: std::sync::Mutex::new(Vec::new()),
            fail_stores: std::sync::atomic::AtomicBool::new(false),
            stores_fail_transiently: std::sync::atomic::AtomicBool::new(false),
            rolls_failed_stores_back: std::sync::atomic::AtomicBool::new(false),
            fail_identity_stores: std::sync::atomic::AtomicBool::new(false),
            fail_flushes: std::sync::atomic::AtomicBool::new(false),
            store_order: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn fail_stores(&self) {
        self.fail_stores.store(true, Ordering::SeqCst);
    }

    fn fail_identity_stores(&self) {
        self.fail_identity_stores.store(true, Ordering::SeqCst);
    }

    fn fail_flushes(&self) {
        self.fail_flushes.store(true, Ordering::SeqCst);
    }

    fn store_order(&self) -> Vec<&'static str> {
        self.store_order.lock().unwrap().clone()
    }

    fn hydrated_but_failing(rows: Vec<DpnsNameStateEntry>, kind: PersistenceErrorKind) -> Self {
        let mirror = Self::hydrated(rows);
        *mirror.fail.lock().unwrap() = Some(kind);
        mirror
    }

    fn failing_with(kind: PersistenceErrorKind) -> Self {
        Self::hydrated_but_failing(Vec::new(), kind)
    }

    fn heal(&self) {
        *self.fail.lock().unwrap() = None;
    }

    fn lookups(&self) -> Vec<(WalletId, Identifier, String)> {
        self.lookups.lock().unwrap().clone()
    }

    fn stored_dpns_removals(&self) -> Vec<DpnsNameStateKey> {
        self.stored_dpns
            .lock()
            .unwrap()
            .iter()
            .flat_map(|cs| cs.removed.iter().copied())
            .collect()
    }

    fn stored_label_lists(&self, identity_id: &Identifier) -> Vec<Vec<String>> {
        self.stored_identity_labels
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == identity_id)
            .map(|(_, labels)| labels.clone())
            .collect()
    }
}

impl PlatformWalletPersistence for MirrorPersister {
    fn store_transient_is_reissuable(&self) -> bool {
        self.rolls_failed_stores_back.load(Ordering::SeqCst)
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail_stores.load(Ordering::SeqCst)
            || (changeset.identities.is_some() && self.fail_identity_stores.load(Ordering::SeqCst))
        {
            let kind = if self.stores_fail_transiently.load(Ordering::SeqCst) {
                PersistenceErrorKind::Transient
            } else {
                PersistenceErrorKind::Fatal
            };
            return Err(PersistenceError::backend_with_kind(
                kind,
                "simulated store failure",
            ));
        }
        {
            let mut order = self.store_order.lock().unwrap();
            if changeset.dpns_name_states.is_some() {
                order.push("rows");
            }
            if changeset.identities.is_some() {
                order.push("identity");
            }
        }
        if let Some(cs) = changeset.dpns_name_states {
            self.stored_dpns.lock().unwrap().push(cs);
        }
        if let Some(cs) = changeset.identities {
            let mut log = self.stored_identity_labels.lock().unwrap();
            for (id, entry) in cs.identities {
                let labels = entry.dpns_names.into_iter().map(|n| n.label).collect();
                log.push((id, labels));
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if self.fail_flushes.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "simulated commit failure",
            ));
        }
        Ok(())
    }

    noop_persistence!(load);

    fn get_dpns_name_state(
        &self,
        wallet_id: WalletId,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        self.lookups.lock().unwrap().push((
            wallet_id,
            *wallet_identity_id,
            normalized_label.to_string(),
        ));
        if let Some(kind) = *self.fail.lock().unwrap() {
            return Err(PersistenceError::backend_with_kind(
                kind,
                "simulated mirror read failure",
            ));
        }
        Ok(self
            .rows
            .get(&(*wallet_identity_id, normalized_label.to_string()))
            .cloned())
    }
}

fn mirrored_row(document_id: Identifier, identity_id: Identifier) -> DpnsNameStateEntry {
    let mut entry = name_state_entry(document_id, identity_id, DpnsNameSaleStatus::Owned);
    entry.label = DEPARTED_LABEL.to_string();
    entry.normalized_label = convert_to_homograph_safe_chars(DEPARTED_LABEL);
    entry
}

fn mirror_wallet_persister(mirror: Arc<MirrorPersister>) -> WalletPersister {
    WalletPersister::new(MIRROR_WALLET_ID, mirror)
}

#[test]
fn departed_label_fixture_actually_normalizes() {
    assert_eq!(convert_to_homograph_safe_chars(DEPARTED_LABEL), "a11ce");
    assert_ne!(
        convert_to_homograph_safe_chars(DEPARTED_LABEL),
        DEPARTED_LABEL
    );
}

#[test]
fn departed_document_id_uses_the_in_memory_row_without_reading_the_persister() {
    let document_id = identifier(0x11);
    let identity_id = identifier(0x22);
    let row = mirrored_row(document_id, identity_id);

    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        identifier(0xEE),
        identity_id,
    )]));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    let mut previous_rows = BTreeMap::new();
    previous_rows.insert(row.key(), row);

    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
            .expect("the in-memory hit must not consult the persister at all"),
        Some(document_id)
    );
    assert!(mirror.lookups().is_empty());
}

#[test]
fn departed_document_id_prefers_the_current_owned_row_in_the_snapshot() {
    let identity_id = identifier(0x22);
    let buyer = identifier(0x99);

    for (historical_doc, owned_doc) in [
        (identifier(0x01), identifier(0x02)),
        (identifier(0x03), identifier(0x02)),
    ] {
        let mut historical = mirrored_row(historical_doc, identity_id);
        historical.status = DpnsNameSaleStatus::Sold { to: buyer };
        historical.last_synced_at_ms = 2_000;
        let mut owned = mirrored_row(owned_doc, identity_id);
        owned.last_synced_at_ms = 1_000;
        let mut decoy = mirrored_row(identifier(0xFE), identifier(0xFD));
        decoy.last_synced_at_ms = 9_000;

        let mut previous_rows = BTreeMap::new();
        for entry in [historical, owned, decoy] {
            previous_rows.insert(entry.key(), entry);
        }

        let persister = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
            PersistenceErrorKind::Fatal,
        )));
        assert_eq!(
            previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
                .expect("an in-memory hit must not consult the persister"),
            Some(owned_doc)
        );
    }
}

#[test]
fn departed_document_id_breaks_snapshot_ties_like_the_persistence_contract() {
    let identity_id = identifier(0x23);
    let buyer = identifier(0x99);
    let persister = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
        PersistenceErrorKind::Fatal,
    )));

    let mut stale = mirrored_row(identifier(0x0A), identity_id);
    stale.status = DpnsNameSaleStatus::Sold { to: buyer };
    stale.last_synced_at_ms = 1_000;
    let mut fresh = mirrored_row(identifier(0x09), identity_id);
    fresh.status = DpnsNameSaleStatus::Transferred { to: buyer };
    fresh.last_synced_at_ms = 2_000;
    let fresh_doc = fresh.document_id;
    let mut rows = BTreeMap::new();
    for entry in [stale.clone(), fresh] {
        rows.insert(entry.key(), entry);
    }
    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &rows)
            .expect("an in-memory hit must not consult the persister"),
        Some(fresh_doc)
    );

    let mut twin = mirrored_row(identifier(0x0B), identity_id);
    twin.status = DpnsNameSaleStatus::Sold { to: buyer };
    twin.last_synced_at_ms = 1_000;
    let twin_doc = twin.document_id;
    let mut rows = BTreeMap::new();
    for entry in [stale, twin] {
        rows.insert(entry.key(), entry);
    }
    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &rows)
            .expect("an in-memory hit must not consult the persister"),
        Some(twin_doc)
    );
}

#[test]
fn departed_document_id_falls_back_to_the_persisted_row_after_a_restart() {
    let document_id = identifier(0x33);
    let identity_id = identifier(0x44);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        document_id,
        identity_id,
    )]));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    let previous_rows = BTreeMap::new();

    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
            .expect("a healthy mirror read must succeed"),
        Some(document_id)
    );
    assert_eq!(
        mirror.lookups(),
        vec![(
            MIRROR_WALLET_ID,
            identity_id,
            convert_to_homograph_safe_chars(DEPARTED_LABEL)
        )]
    );
}

#[test]
fn departed_document_id_does_not_return_another_identitys_row() {
    let identity_id = identifier(0x55);
    let other_identity_id = identifier(0x66);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        identifier(0x77),
        other_identity_id,
    )]));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &BTreeMap::new())
            .expect("a healthy mirror read must succeed"),
        None
    );
    assert_eq!(
        mirror.lookups().first().map(|(_, id, _)| *id),
        Some(identity_id)
    );
}

#[test]
fn departed_document_id_is_none_when_the_backend_does_not_index_dpns_rows() {
    let persister = WalletPersister::new(MIRROR_WALLET_ID, Arc::new(NoPlatformPersistence));
    assert_eq!(
        previous_document_id_for(
            &persister,
            &identifier(0x88),
            DEPARTED_LABEL,
            &BTreeMap::new()
        )
        .expect("the Ok(None) default is not an error"),
        None
    );
}

#[test]
fn departed_document_id_surfaces_the_error_instead_of_flattening_it_to_none() {
    let mirror = Arc::new(MirrorPersister::failing_with(
        PersistenceErrorKind::Transient,
    ));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    let error = previous_document_id_for(
        &persister,
        &identifier(0x99),
        DEPARTED_LABEL,
        &BTreeMap::new(),
    )
    .unwrap_err();
    assert!(
        error.is_transient(),
        "the backend's retry classification must survive the hop: {error}"
    );
    assert_eq!(mirror.lookups().len(), 1);
}

#[tokio::test]
async fn resolve_departed_name_recovers_the_document_id_from_the_persister() {
    let document_id = identifier(0xAB);
    let identity_id = identifier(0xCD);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        document_id,
        identity_id,
    )]));
    let wallet = mirror_backed_identity_wallet(Arc::clone(&mirror));

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert_eq!(resolved.summary.document_id, Some(document_id));
    assert_eq!(
        mirror.lookups(),
        vec![(
            wallet.core.wallet_id,
            identity_id,
            convert_to_homograph_safe_chars(DEPARTED_LABEL)
        )]
    );
    assert_matches!(resolved.resolution, DepartureResolution::Retry);
}

#[tokio::test]
async fn resolve_departed_name_retains_the_departure_when_the_persistence_read_fails() {
    let document_id = identifier(0xA1);
    let identity_id = identifier(0xA2);

    let healthy = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        document_id,
        identity_id,
    )]));
    let control = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&healthy),
        sdk_with_absent_dpns_domain(DEPARTED_LABEL).await,
    );
    let resolved = control
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(resolved.resolution, DepartureResolution::Resolved);
    assert_eq!(resolved.remove_document_id, Some(document_id));

    let failing = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(document_id, identity_id)],
        PersistenceErrorKind::Transient,
    ));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&failing),
        sdk_with_absent_dpns_domain(DEPARTED_LABEL).await,
    );
    let retained = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(retained.resolution, DepartureResolution::Retry);
    assert_eq!(retained.remove_document_id, None);
    assert!(retained.entry.is_none());
    assert_eq!(retained.summary.status, None);
    assert_eq!(retained.summary.document_id, None);

    failing.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(healed.resolution, DepartureResolution::Resolved);
    assert_eq!(healed.remove_document_id, Some(document_id));
    assert_eq!(healed.summary.document_id, Some(document_id));
}

#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_the_persistence_error_is_not_retryable() {
    let document_id = identifier(0xA4);
    let identity_id = identifier(0xA3);
    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_with_absent_dpns_domain(DEPARTED_LABEL).await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    match &resolved.resolution {
        DepartureResolution::Failed(error) => assert!(
            !error.is_transient(),
            "the terminal failure must carry the non-retryable error: {error}"
        ),
        other => panic!(
            "an unrecoverable read under a confirmed-absent document must be a \
             terminal per-item failure — not a retry (which would park the queue \
             for the life of the process) and not a resolution (which would \
             orphan the durable row), got {other:?}"
        ),
    }
    assert_eq!(resolved.remove_document_id, None);
    assert!(resolved.entry.is_none());
    assert_eq!(resolved.summary.document_id, None);

    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(healed.resolution, DepartureResolution::Resolved);
    assert_eq!(healed.remove_document_id, Some(document_id));
    assert_eq!(healed.summary.document_id, Some(document_id));
}

#[tokio::test]
async fn resolve_departed_name_defers_a_fatal_persistence_error_until_the_id_is_needed() {
    let document_id = identifier(0xA5);
    let identity_id = identifier(0xA6);
    let new_owner = identifier(0xA7);
    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        document_id,
        Some(listed_domain_document(document_id, new_owner, None)),
    );
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_answering_dpns_domain_query(DEPARTED_LABEL, documents).await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert_matches!(
        resolved.resolution,
        DepartureResolution::Retry,
        "with the document still present the fatal persistence error is not yet \
         load-bearing; the history-classification fetch failure must yield an \
         ordinary retry, got {:?}",
        resolved.resolution
    );
    assert_eq!(resolved.summary.document_id, Some(document_id));
}

#[tokio::test]
async fn resolve_departed_name_removes_the_prior_incarnation_when_the_label_was_re_registered() {
    let prior_document_id = identifier(0xC1);
    let identity_id = identifier(0xC2);
    let replacement_document_id = identifier(0xC3);
    let replacement_owner = identifier(0xC4);

    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        prior_document_id,
        identity_id,
    )]));
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        replacement_document_id,
        Some(listed_domain_document(
            replacement_document_id,
            replacement_owner,
            None,
        )),
    );
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_with_history_unrelated_dpns_domain(DEPARTED_LABEL, documents, replacement_document_id)
            .await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert_matches!(
        resolved.resolution,
        DepartureResolution::Resolved,
        "test precondition: with the domain and history lookups primed and the \
         mirror healthy, the departure must resolve, got {:?}",
        resolved.resolution
    );
    assert_eq!(resolved.remove_document_id, Some(prior_document_id));
    assert_eq!(resolved.summary.document_id, Some(prior_document_id));
    assert_eq!(resolved.summary.status, None);
    assert!(resolved.entry.is_none());
}

#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_a_re_registered_label_needs_the_failed_lookup()
{
    let prior_document_id = identifier(0xC5);
    let identity_id = identifier(0xC6);
    let replacement_document_id = identifier(0xC7);
    let replacement_owner = identifier(0xC8);

    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(prior_document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        replacement_document_id,
        Some(listed_domain_document(
            replacement_document_id,
            replacement_owner,
            None,
        )),
    );
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_with_history_unrelated_dpns_domain(DEPARTED_LABEL, documents, replacement_document_id)
            .await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    match &resolved.resolution {
        DepartureResolution::Failed(error) => assert!(
            !error.is_transient(),
            "the terminal failure must carry the non-retryable error: {error}"
        ),
        other => panic!(
            "an unrecoverable read under a live, history-unrelated document \
             must be a terminal per-item failure — resolving would remove the \
             wrong row or orphan the durable one, got {other:?}"
        ),
    }
    assert_eq!(resolved.remove_document_id, None);
    assert!(resolved.entry.is_none());
    assert_eq!(resolved.summary.document_id, None);

    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(healed.resolution, DepartureResolution::Resolved);
    assert_eq!(healed.remove_document_id, Some(prior_document_id));
    assert_eq!(healed.summary.document_id, Some(prior_document_id));
}

fn transfer_history_document(
    history_document_id: Identifier,
    from: Identifier,
    to: Identifier,
    at_ms: u64,
) -> Document {
    let mut properties = BTreeMap::new();
    properties.insert(
        "toIdentityId".to_string(),
        Value::Identifier(to.to_buffer()),
    );
    Document::V0(dpp::document::DocumentV0 {
        id: history_document_id,
        owner_id: from,
        properties,
        revision: Some(1),
        created_at: Some(at_ms),
        ..Default::default()
    })
}

#[tokio::test]
async fn resolve_departed_name_retires_the_prior_incarnation_when_the_replacement_also_departed() {
    let prior_document_id = identifier(0xD1);
    let identity_id = identifier(0xD2);
    let replacement_document_id = identifier(0xD3);
    let new_owner = identifier(0xD4);

    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        prior_document_id,
        identity_id,
    )]));
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        replacement_document_id,
        Some(listed_domain_document(
            replacement_document_id,
            new_owner,
            None,
        )),
    );
    let transfer_id = identifier(0xD5);
    let mut transfers = dash_sdk::query_types::Documents::new();
    transfers.insert(
        transfer_id,
        Some(transfer_history_document(
            transfer_id,
            identity_id,
            new_owner,
            900,
        )),
    );
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_with_dpns_domain_history(
            DEPARTED_LABEL,
            documents,
            replacement_document_id,
            dash_sdk::query_types::Documents::new(),
            transfers,
        )
        .await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert_matches!(
        resolved.resolution,
        DepartureResolution::Resolved,
        "test precondition: with the domain and history lookups primed and the \
         mirror healthy, the classified departure must resolve, got {:?}",
        resolved.resolution
    );
    assert_eq!(
        resolved.summary.status,
        Some(DpnsNameSaleStatus::Transferred { to: new_owner })
    );
    assert_eq!(resolved.summary.document_id, Some(replacement_document_id));
    assert_eq!(
        resolved
            .entry
            .as_ref()
            .expect("the classified departure must write the historical row")
            .document_id,
        replacement_document_id
    );
    assert_eq!(resolved.remove_document_id, Some(prior_document_id));
}

#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_a_classified_departure_needs_the_failed_lookup(
) {
    let prior_document_id = identifier(0xD6);
    let identity_id = identifier(0xD7);
    let replacement_document_id = identifier(0xD8);
    let new_owner = identifier(0xD9);

    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(prior_document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        replacement_document_id,
        Some(listed_domain_document(
            replacement_document_id,
            new_owner,
            None,
        )),
    );
    let transfer_id = identifier(0xDA);
    let mut transfers = dash_sdk::query_types::Documents::new();
    transfers.insert(
        transfer_id,
        Some(transfer_history_document(
            transfer_id,
            identity_id,
            new_owner,
            900,
        )),
    );
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_with_dpns_domain_history(
            DEPARTED_LABEL,
            documents,
            replacement_document_id,
            dash_sdk::query_types::Documents::new(),
            transfers,
        )
        .await,
    );

    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    match &resolved.resolution {
        DepartureResolution::Failed(error) => assert!(
            !error.is_transient(),
            "the terminal failure must carry the non-retryable error: {error}"
        ),
        other => panic!(
            "an unrecoverable read under a classified departure must be a \
             terminal per-item failure — resolving could orphan an unknown \
             prior incarnation, got {other:?}"
        ),
    }
    assert!(resolved.entry.is_none());
    assert_eq!(resolved.remove_document_id, None);
    assert_eq!(resolved.summary.document_id, None);

    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert_matches!(healed.resolution, DepartureResolution::Resolved);
    assert_eq!(
        healed.summary.status,
        Some(DpnsNameSaleStatus::Transferred { to: new_owner })
    );
    assert_eq!(healed.remove_document_id, Some(prior_document_id));
    assert_eq!(
        healed.entry.as_ref().unwrap().document_id,
        replacement_document_id
    );
}

async fn dpns_labels(wallet: &IdentityWallet, identity_id: &Identifier) -> Vec<String> {
    let wm = wallet.core.wallet_manager.read().await;
    let info = wm.info(&wallet.core.wallet_id);
    info.identity_manager
        .wallet_identity(&wallet.core.wallet_id, identity_id)
        .unwrap()
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect()
}

#[tokio::test]
async fn sync_pass_surfaces_a_terminal_departure_failure_and_completes_it_once_healed() {
    let document_id = identifier(0xB1);
    let identity_id = identifier(0xB2);
    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await,
    );

    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.identity_manager
            .add_identity(
                fixtures::identity(identity_id, BTreeMap::new()),
                0,
                wallet.core.wallet_id,
                &wallet.persister,
            )
            .unwrap();
        info.identity_manager
            .wallet_identity_mut(&wallet.core.wallet_id, &identity_id)
            .unwrap()
            .dpns_names
            .push(DpnsNameInfo {
                label: DEPARTED_LABEL.to_string(),
                acquired_at: Some(500),
            });
    }

    let summary = wallet.sync_dpns_marketplace().await.unwrap();

    assert_eq!(
        summary.departures_failed.len(),
        1,
        "the fatal mirror read under a confirmed-absent document must land \
         in departures_failed, got {:?}",
        summary.departures_failed
    );
    let failure = &summary.departures_failed[0];
    assert_eq!(failure.identity_id, identity_id);
    assert_eq!(failure.label, DEPARTED_LABEL);
    assert!(
        failure.error.contains("simulated mirror read failure"),
        "the summary must carry the underlying persistence error, got: {}",
        failure.error
    );

    assert!(
        summary.names_departed.is_empty(),
        "a failed departure must not appear in names_departed: {:?}",
        summary.names_departed
    );
    assert!(summary.is_empty_delta());
    assert_eq!(summary.names_tracked, 0);

    assert_eq!(
        dpns_labels(&wallet, &identity_id).await,
        vec![DEPARTED_LABEL.to_string()]
    );

    assert_eq!(
        mirror.stored_dpns_removals(),
        Vec::<DpnsNameStateKey>::new()
    );

    assert!(wallet
        .operations
        .dpns_sync_progress
        .lock()
        .unwrap()
        .get(&identity_id)
        .is_none());

    mirror.heal();
    let healed = wallet.sync_dpns_marketplace().await.unwrap();
    assert!(
        healed.departures_failed.is_empty(),
        "no failure may remain once the backend answers: {:?}",
        healed.departures_failed
    );
    assert_eq!(
        healed.names_departed,
        vec![DepartedDpnsName {
            identity_id,
            label: DEPARTED_LABEL.to_string(),
            document_id: Some(document_id),
            status: None,
        }]
    );
    assert_eq!(
        dpns_labels(&wallet, &identity_id).await,
        Vec::<String>::new()
    );
    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![(identity_id, document_id)]
    );
}

#[tokio::test]
async fn sync_pass_resolves_a_departure_whose_label_was_already_pruned() {
    let document_id = identifier(0xC1);
    let identity_id = identifier(0xC2);
    let row = mirrored_row(document_id, identity_id);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![row.clone()]));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await,
    );

    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.identity_manager
            .add_identity(
                fixtures::identity(identity_id, BTreeMap::new()),
                0,
                wallet.core.wallet_id,
                &wallet.persister,
            )
            .unwrap();
        info.dpns_name_states.insert(row.key(), row);
    }
    assert!(dpns_labels(&wallet, &identity_id).await.is_empty());

    let summary = wallet.sync_dpns_marketplace().await.unwrap();

    assert_eq!(
        summary.names_departed,
        vec![DepartedDpnsName {
            identity_id,
            label: DEPARTED_LABEL.to_string(),
            document_id: Some(document_id),
            status: None,
        }]
    );
    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![(identity_id, document_id)]
    );
}

fn mirror_backed_identity_wallet(mirror: Arc<MirrorPersister>) -> IdentityWallet {
    mirror_backed_identity_wallet_with_sdk(mirror, fixtures::mock_sdk())
}

async fn sdk_with_absent_dpns_domain(label: &str) -> Arc<dash_sdk::Sdk> {
    sdk_answering_dpns_domain_query(label, dash_sdk::query_types::Documents::new()).await
}

async fn sdk_answering_dpns_domain_query(
    label: &str,
    documents: dash_sdk::query_types::Documents,
) -> Arc<dash_sdk::Sdk> {
    Arc::new(mock_sdk_answering_dpns_domain_query(label, documents).await)
}

pub(in crate::wallet::identity::network) async fn mock_sdk_answering_dpns_domain_query(
    label: &str,
    documents: dash_sdk::query_types::Documents,
) -> dash_sdk::Sdk {
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(DpnsContractProvider(Arc::new(contract.clone())))
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.clone()))
        .await
        .unwrap();
    let query = domain_by_normalized_label_query(
        Arc::new(contract),
        convert_to_homograph_safe_chars(dpns_label(label)),
    );
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, dash_sdk::query_types::Documents>(
            query,
            Some(documents),
        )
        .await
        .unwrap();
    sdk
}

async fn sdk_with_dpns_domain_history(
    label: &str,
    documents: dash_sdk::query_types::Documents,
    history_document_id: Identifier,
    purchase_documents: dash_sdk::query_types::Documents,
    transfer_documents: dash_sdk::query_types::Documents,
) -> Arc<dash_sdk::Sdk> {
    let mut sdk = mock_sdk_answering_dpns_domain_query(label, documents).await;
    let history_contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DocumentHistory,
        PlatformVersion::latest(),
    )
    .expect("bundled Document History contract");
    sdk.mock()
        .expect_fetch(
            document_history_contract_id(),
            Some(history_contract.clone()),
        )
        .await
        .expect("Document History contract expectation");
    let history_contract = Arc::new(history_contract);
    for (doc_type, page) in [
        (HISTORY_TYPE_PURCHASE, purchase_documents),
        (HISTORY_TYPE_TRANSFER, transfer_documents),
    ] {
        let query = history_by_source_document_query(
            Arc::clone(&history_contract),
            doc_type,
            &dpns_contract_id(),
            &history_document_id,
            None,
        );
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, dash_sdk::query_types::Documents>(
                query,
                Some(page),
            )
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

async fn sdk_with_history_unrelated_dpns_domain(
    label: &str,
    documents: dash_sdk::query_types::Documents,
    history_document_id: Identifier,
) -> Arc<dash_sdk::Sdk> {
    sdk_with_dpns_domain_history(
        label,
        documents,
        history_document_id,
        dash_sdk::query_types::Documents::new(),
        dash_sdk::query_types::Documents::new(),
    )
    .await
}

async fn sdk_for_departed_identity_sync(
    identity_id: &Identifier,
    label: &str,
) -> Arc<dash_sdk::Sdk> {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .unwrap();
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.clone()))
        .await
        .unwrap();
    let contract = Arc::new(contract);
    let page_query = DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: Arc::clone(&contract),
        document_type_name: DPNS_DOCUMENT_TYPE.to_string(),
        where_clauses: vec![WhereClause {
            field: "records.identity".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(identity_id.to_buffer()),
        }],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![],
        limit: SYNC_QUERY_LIMIT,
        offset: None,
        start: None,
    };
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, dash_sdk::query_types::Documents>(
            page_query,
            Some(dash_sdk::query_types::Documents::new()),
        )
        .await
        .expect("identity domain-page expectation");
    let label_query = domain_by_normalized_label_query(
        contract,
        convert_to_homograph_safe_chars(dpns_label(label)),
    );
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, dash_sdk::query_types::Documents>(
            label_query,
            Some(dash_sdk::query_types::Documents::new()),
        )
        .await
        .unwrap();
    Arc::new(sdk)
}

fn mirror_backed_identity_wallet_with_sdk(
    mirror: Arc<MirrorPersister>,
    sdk: Arc<dash_sdk::Sdk>,
) -> IdentityWallet {
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .unwrap();
    let generation = Arc::clone(&wm.info(&wallet_id).generation);
    let wallet_manager = Arc::new(RwLock::new(wm));

    let persister = WalletPersister::new(wallet_id, mirror);
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(spv));
    let core = Arc::new(CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        broadcaster,
        generation,
    ));
    let asset_locks = Arc::new(AssetLockManager::for_core(
        core,
        Arc::new(Notify::new()),
        persister,
    ));
    IdentityWallet::new(
        asset_locks,
        Default::default(),
        Default::default(),
        #[cfg(feature = "shielded")]
        Default::default(),
    )
}

#[tokio::test]
async fn a_sync_pass_of_a_replaced_generation_reports_the_wallet_gone() {
    let identity_id = identifier(0xE4);
    let sdk = sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await;
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::new(MirrorPersister::hydrated(Vec::new())),
        sdk,
    );
    wallet
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet.core.wallet_id)
        .generation = Arc::new(WalletGeneration::new());

    let error = wallet.sync_dpns_marketplace().await.unwrap_err();
    assert_matches!(error, PlatformWalletError::WalletNotFound(_));
}

#[tokio::test]
async fn trade_writes_skip_a_key_bound_to_another_contract() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    let owner_id = identifier(0xE3);
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    owner.set_id(owner_id);
    let mut bound = owner.public_keys().get(&1).cloned().unwrap();
    if let IdentityPublicKey::V0(key) = &mut bound {
        key.contract_bounds = Some(ContractBounds::SingleContract {
            id: identifier(0x0E),
        });
    }
    owner.add_public_key(bound);
    wallet
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet.core.wallet_id)
        .identity_manager
        .add_identity(owner, 0, wallet.core.wallet_id, &wallet.persister)
        .unwrap();
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .unwrap();

    let domain = contract
        .document_type_cloned_for_name(DPNS_DOCUMENT_TYPE)
        .unwrap();

    let key = wallet
        .select_document_signing_key(
            &owner_id,
            &domain,
            SigningScope::DocumentType {
                contract_id: contract.id(),
                document_type_name: DPNS_DOCUMENT_TYPE,
            },
            &KeyFilter(|_| true),
        )
        .await
        .unwrap();
    assert_eq!(key.id(), 2);
}

#[tokio::test]
async fn a_handle_of_a_replaced_generation_writes_nothing() {
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet(Arc::clone(&mirror));
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    let owner_id = identifier(0xE1);
    owner.set_id(owner_id);
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.identity_manager
            .add_identity(owner, 0, wallet.core.wallet_id, &wallet.persister)
            .unwrap();
        info.managed_mut(&owner_id).set_dpns_names(
            vec![DpnsNameInfo {
                label: DEPARTED_LABEL.to_string(),
                acquired_at: Some(1),
            }],
            &wallet.persister,
        );
        info.generation = Arc::new(WalletGeneration::new());
    }
    let stores_before = mirror.store_order().len();

    let mut row = name_state_entry(identifier(0xE2), owner_id, DpnsNameSaleStatus::Owned);
    row.label = "Bob".to_string();
    wallet.record_dpns_name_states(vec![row], vec![]).await;
    wallet
        .record_dpns_names(DpnsNameUpdate {
            labels_dropped: vec![(owner_id, DEPARTED_LABEL.to_string())],
            ..Default::default()
        })
        .await;
    wallet
        .add_dpns_label_if_missing(&owner_id, "Bob", Some(2))
        .await;

    assert_eq!(mirror.store_order().len(), stores_before);
    assert!(!wallet.is_wallet_identity(&owner_id).await);
    let wm = wallet.core.wallet_manager.read().await;
    let info = wm.info(&wallet.core.wallet_id);
    assert!(info.dpns_name_states.is_empty());
    let labels: Vec<String> = info
        .managed(&owner_id)
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect();
    assert_eq!(labels, vec![DEPARTED_LABEL.to_string()]);
}

async fn wallet_with_identities(
    mirror: Arc<MirrorPersister>,
    identities: &[Identifier],
) -> IdentityWallet {
    let wallet = mirror_backed_identity_wallet(mirror);
    let mut wm = wallet.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet.core.wallet_id);
    for (index, id) in identities.iter().enumerate() {
        info.identity_manager
            .add_identity(
                fixtures::identity(*id, BTreeMap::new()),
                index as u32,
                wallet.core.wallet_id,
                &wallet.persister,
            )
            .unwrap();
    }
    drop(wm);
    wallet
}

/// The rows the wallet holds for `identity_id`, as `(status, price)`.
async fn row_states(
    wallet: &IdentityWallet,
    identity_id: &Identifier,
) -> Vec<(DpnsNameSaleStatus, Option<Credits>)> {
    wallet
        .local_dpns_name_states(Some(identity_id))
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.status, row.price))
        .collect()
}

#[tokio::test]
async fn should_track_a_name_traded_between_two_identities_of_one_wallet_on_both() {
    let document_id = identifier(0xF1);
    let alice = identifier(0xF2);
    let bob = identifier(0xF3);
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = wallet_with_identities(Arc::clone(&mirror), &[alice, bob]).await;
    let held_by = |owner, price| {
        DpnsDomainState::from_document(&listed_domain_document(document_id, owner, price)).unwrap()
    };
    let owned = |price| vec![(DpnsNameSaleStatus::Owned, price)];
    let sold = |to| vec![(DpnsNameSaleStatus::Sold { to }, None)];
    let sell = |from: Identifier, to: Identifier| {
        let (wallet, state) = (&wallet, held_by(to, None));
        async move {
            wallet
                .record_dpns_handover(&state, &from, &to, DpnsNameSaleStatus::Sold { to })
                .await
        }
    };

    sell(alice, bob).await;
    assert_eq!(row_states(&wallet, &alice).await, sold(bob));
    assert_eq!(row_states(&wallet, &bob).await, owned(None));
    assert!(dpns_labels(&wallet, &alice).await.is_empty());
    assert_eq!(dpns_labels(&wallet, &bob).await, vec![DEPARTED_LABEL]);
    let stored = mirror.stored_dpns.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        stored.names.keys().copied().collect::<Vec<_>>(),
        vec![(alice, document_id), (bob, document_id)]
    );

    sell(bob, alice).await;
    assert_eq!(row_states(&wallet, &alice).await, owned(None));
    assert_eq!(row_states(&wallet, &bob).await, sold(alice));

    let outsider = identifier(0xF4);
    wallet
        .record_dpns_handover(
            &held_by(outsider, Some(7_000)),
            &alice,
            &outsider,
            DpnsNameSaleStatus::Transferred { to: outsider },
        )
        .await;
    assert_eq!(
        row_states(&wallet, &alice).await,
        vec![(DpnsNameSaleStatus::Transferred { to: outsider }, None)],
        "the new owner's listing is not the departed row's price"
    );
    assert_eq!(row_states(&wallet, &bob).await, sold(alice));
    assert!(row_states(&wallet, &outsider).await.is_empty());
}

/// Two stores would let an interrupted app keep a seller without the label and without the row
/// that says where the name went, which no later sync could rebuild.
#[tokio::test]
async fn should_store_the_labels_and_the_rows_of_a_sale_together_or_not_at_all() {
    let (alice, bob) = (identifier(0xF6), identifier(0xF7));
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = wallet_with_identities(Arc::clone(&mirror), &[alice, bob]).await;
    let name = DpnsNameInfo {
        label: DEPARTED_LABEL.to_string(),
        acquired_at: Some(1),
    };
    wallet
        .record_dpns_names(DpnsNameUpdate {
            labels_added: vec![(alice, name)],
            ..Default::default()
        })
        .await;
    let state =
        DpnsDomainState::from_document(&listed_domain_document(identifier(0xF5), bob, None))
            .unwrap();
    let sell =
        || wallet.record_dpns_handover(&state, &alice, &bob, DpnsNameSaleStatus::Sold { to: bob });

    mirror.fail_stores();
    sell().await;
    assert_eq!(
        dpns_labels(&wallet, &alice).await,
        vec![DEPARTED_LABEL],
        "the label is what the next sync finds the departure by"
    );
    assert!(dpns_labels(&wallet, &bob).await.is_empty());

    mirror.fail_stores.store(false, Ordering::SeqCst);
    let stores_before = mirror.store_order().len();
    sell().await;
    assert_eq!(mirror.store_order()[stores_before..], ["rows", "identity"]);
    assert_eq!(mirror.stored_dpns.lock().unwrap().len(), 1);
    assert_eq!(
        mirror.stored_label_lists(&alice).last(),
        Some(&Vec::<String>::new())
    );
    assert_eq!(
        mirror.stored_label_lists(&bob).last(),
        Some(&vec![DEPARTED_LABEL.to_string()])
    );
}

/// A backend that still holds the changeset commits it later, so the wallet keeps what it says.
/// One that rolled it back holds nothing, so the labels go back.
#[tokio::test]
async fn should_keep_the_labels_of_a_sale_only_if_its_failed_store_is_retried() {
    for rolled_back in [false, true] {
        let (alice, bob) = (identifier(0xF8), identifier(0xF9));
        let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
        let wallet = wallet_with_identities(Arc::clone(&mirror), &[alice, bob]).await;
        let state =
            DpnsDomainState::from_document(&listed_domain_document(identifier(0xFA), bob, None))
                .unwrap();
        mirror.fail_stores();
        mirror.stores_fail_transiently.store(true, Ordering::SeqCst);
        mirror
            .rolls_failed_stores_back
            .store(rolled_back, Ordering::SeqCst);

        wallet
            .record_dpns_handover(&state, &alice, &bob, DpnsNameSaleStatus::Sold { to: bob })
            .await;

        assert_eq!(
            dpns_labels(&wallet, &bob).await.is_empty(),
            rolled_back,
            "rolled back: {rolled_back}"
        );
    }
}

/// A pass that was reading Platform while the identity was removed must not bring its rows back.
#[tokio::test]
async fn should_record_no_row_for_an_identity_the_wallet_does_not_hold() {
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet(Arc::clone(&mirror));
    let row = name_state_entry(identifier(1), identifier(2), DpnsNameSaleStatus::Owned);

    wallet.record_dpns_name_states(vec![row], vec![]).await;

    assert!(wallet
        .local_dpns_name_states(None)
        .await
        .unwrap()
        .is_empty());
    assert!(mirror.store_order().is_empty());
}

fn listed_domain_document(
    document_id: Identifier,
    owner: Identifier,
    price: Option<Credits>,
) -> Document {
    let mut properties = BTreeMap::new();
    properties.insert("label".to_string(), Value::Text(DEPARTED_LABEL.to_string()));
    properties.insert(
        "normalizedLabel".to_string(),
        Value::Text(convert_to_homograph_safe_chars(DEPARTED_LABEL)),
    );
    properties.insert(
        "normalizedParentDomainName".to_string(),
        Value::Text(DPNS_PARENT_DOMAIN.to_string()),
    );
    if let Some(price) = price {
        properties.insert(PRICE.to_string(), Value::U64(price));
    }
    Document::V0(dpp::document::DocumentV0 {
        id: document_id,
        owner_id: owner,
        properties,
        revision: Some(1),
        created_at: Some(1_700_000_000_000),
        ..Default::default()
    })
}

async fn wallet_seeing_listing(
    document_id: Identifier,
    owner: Identifier,
    price: Option<Credits>,
) -> IdentityWallet {
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(
        document_id,
        Some(listed_domain_document(document_id, owner, price)),
    );
    mirror_backed_identity_wallet_with_sdk(
        Arc::new(MirrorPersister::hydrated(Vec::new())),
        sdk_answering_dpns_domain_query(DEPARTED_LABEL, documents).await,
    )
}

#[tokio::test]
async fn should_preserve_unavailable_signer_when_setting_dpns_price() {
    let owner = identifier(0xB2);
    let document_id = identifier(0xB1);
    let listed = listed_domain_document(document_id, owner, None);
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(document_id, Some(listed.clone()));
    let mut sdk = mock_sdk_answering_dpns_domain_query(DEPARTED_LABEL, documents).await;
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .unwrap();
    sdk.mock()
        .expect_fetch(
            DocumentQuery::new(Arc::new(contract), DPNS_DOCUMENT_TYPE)
                .unwrap()
                .with_document_id(&document_id),
            Some(listed),
        )
        .await
        .unwrap();
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::new(MirrorPersister::hydrated(Vec::new())),
        Arc::new(sdk),
    );
    let mut identity = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    identity.set_id(owner);
    wallet
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet.core.wallet_id)
        .identity_manager
        .add_identity(identity, 0, wallet.core.wallet_id, &wallet.persister)
        .unwrap();

    let error = wallet
        .set_dpns_name_price(&owner, DEPARTED_LABEL, 1000, &lock_checking_signer(&wallet))
        .await
        .unwrap_err();
    assert_matches!(error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(ref message)))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));
}

#[test]
fn purchase_preflight_rejects_a_zero_price_ahead_of_the_price_comparison() {
    let document_id = identifier(0xB0);
    let owner = identifier(0xB9);
    let state = |price: Option<Credits>| {
        DpnsDomainState::from_document(&listed_domain_document(document_id, owner, price)).unwrap()
    };

    let not_for_sale = preflight_purchase_price(&state(None), DEPARTED_LABEL, 5_000).unwrap_err();
    assert_eq!(
        not_for_sale.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_matches!(
        not_for_sale.dispatched_source(),
        PlatformWalletError::DocumentNotForSale { document_id: got } if *got == document_id);

    match preflight_purchase_price(&state(Some(0)), DEPARTED_LABEL, 5_000) {
        Err(PlatformWalletError::InvalidParameter(message)) => assert!(
            message.contains("0 credits"),
            "the rejection must name the zero price: {message}"
        ),
        other => {
            panic!("a zero listing must be InvalidParameter, never DocumentPriceChanged: {other:?}")
        }
    }

    let moved = preflight_purchase_price(&state(Some(7_000)), DEPARTED_LABEL, 5_000).unwrap_err();
    assert_eq!(
        moved.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert_matches!(
        moved.dispatched_source(),
        PlatformWalletError::DocumentPriceChanged {
            expected: 5_000,
            actual: 7_000,
            ..
        }
    );
    assert!(preflight_purchase_price(&state(Some(5_000)), DEPARTED_LABEL, 5_000).is_ok());
}

#[tokio::test]
async fn purchase_dpns_name_rejects_a_zero_listed_price_before_signing() {
    let document_id = identifier(0xB1);
    let seller = identifier(0xB2);
    let purchaser = identifier(0xB3);
    let wallet = wallet_seeing_listing(document_id, seller, Some(0)).await;
    let signer = simple_signer::signer::SimpleSigner::default();

    match wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 5_000, &signer)
        .await
        .unwrap_err()
    {
        PlatformWalletError::InvalidParameter(message) => assert!(
            message.contains("0 credits"),
            "the rejection must name the zero price: {message}"
        ),
        other => panic!(
            "expected the zero-price guard to reject ahead of the price \
             comparison and ahead of signing, got {other:?}"
        ),
    }

    match wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 0, &signer)
        .await
        .unwrap_err()
    {
        PlatformWalletError::InvalidParameter(message) => assert!(
            message.contains("0 credits"),
            "the rejection must name the zero price: {message}"
        ),
        other => {
            panic!("a matching zero price must still be refused BEFORE signing, got {other:?}")
        }
    }
}

#[tokio::test]
async fn purchase_dpns_name_lets_a_matching_non_zero_price_past_the_guard() {
    let document_id = identifier(0xB4);
    let seller = identifier(0xB5);
    let purchaser = identifier(0xB6);
    let wallet = wallet_seeing_listing(document_id, seller, Some(5_000)).await;
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 5_000, &signer)
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::IdentityNotFound(id) if id == purchaser);
}

#[tokio::test]
async fn set_dpns_name_price_rejects_a_zero_price_before_any_network_work() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    // Empty: the guard rejects long before a transition is signed, so
    // this signer must never be asked for a key.
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .set_dpns_name_price(&identifier(0x01), DEPARTED_LABEL, 0, &signer)
        .await
        .unwrap_err();

    match error {
        PlatformWalletError::InvalidParameter(message) => {
            assert!(
                message.contains("0 credits"),
                "the rejection must name the zero price: {message}"
            );
        }
        other => panic!(
            "expected a typed InvalidParameter rejection ahead of any network \
             work, got {other:?}"
        ),
    }
}

#[tokio::test]
async fn set_dpns_name_price_lets_a_non_zero_price_reach_the_network() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .set_dpns_name_price(&identifier(0x01), DEPARTED_LABEL, 1, &signer)
        .await
        .unwrap_err();

    assert!(
        !matches!(error, PlatformWalletError::InvalidParameter(_)),
        "a price of 1 credit must pass the zero-price guard and fail later, \
         at the network: {error:?}"
    );
}

const WATCHED_IDENTITY: [u8; 32] = [0xD1; 32];

fn fetched_username(n: u32) -> (String, Identifier) {
    let mut id = [0xE0; 32];
    id[28..].copy_from_slice(&n.to_be_bytes());
    (format!("name-{n:04}"), Identifier::from(id))
}

fn fetched_username_document(identity_id: Identifier, n: u32) -> (Identifier, Option<Document>) {
    let (label, id) = fetched_username(n);
    let mut properties = BTreeMap::new();
    properties.insert(
        "normalizedLabel".to_string(),
        Value::Text(convert_to_homograph_safe_chars(&label)),
    );
    properties.insert("label".to_string(), Value::Text(label));
    properties.insert(
        "normalizedParentDomainName".to_string(),
        Value::Text(DPNS_PARENT_DOMAIN.to_string()),
    );
    properties.insert(
        "records".to_string(),
        Value::Map(vec![(
            Value::Text("identity".to_string()),
            Value::Identifier(identity_id.to_buffer()),
        )]),
    );
    let document = Document::V0(dpp::document::DocumentV0 {
        id,
        owner_id: identity_id,
        properties,
        revision: Some(1),
        ..Default::default()
    });
    (id, Some(document))
}

/// Serves the bundled DPNS contract (nothing else), the way a host's context provider does, so the
/// username query resolves its contract without a network fetch or a dump directory.
struct DpnsContractProvider(Arc<DataContract>);

impl dash_sdk::platform::ContextProvider for DpnsContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, dash_sdk::error::ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<
        Option<dpp::data_contract::associated_token::token_configuration::TokenConfiguration>,
        dash_sdk::error::ContextProviderError,
    > {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], dash_sdk::error::ContextProviderError> {
        Err(dash_sdk::error::ContextProviderError::Config(
            "no quorum keys in this test".to_string(),
        ))
    }

    fn get_platform_activation_height(
        &self,
    ) -> Result<dpp::prelude::CoreBlockHeight, dash_sdk::error::ContextProviderError> {
        Ok(1)
    }
}

async fn sdk_answering_username_pages(
    version: &'static PlatformVersion,
    identity_id: Identifier,
    page_sizes: &[u32],
) -> Arc<dash_sdk::Sdk> {
    let contract = Arc::new(
        dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::DPNS,
            PlatformVersion::latest(),
        )
        .unwrap(),
    );
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(version)
        .with_context_provider(DpnsContractProvider(Arc::clone(&contract)))
        .build()
        .unwrap();
    let mut start_after: Option<Identifier> = None;
    let mut next = 0u32;
    for &size in page_sizes {
        let range = next..next + size;
        next += size;
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: Arc::clone(&contract),
            document_type_name: DPNS_DOCUMENT_TYPE.to_string(),
            where_clauses: vec![WhereClause {
                field: "records.identity".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(identity_id.to_buffer()),
            }],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: DPNS_USERNAMES_PAGE_LIMIT,
            offset: None,
            start: start_after.map(|id| Start::StartAfter(id.to_vec())),
        };
        let page: dash_sdk::query_types::Documents = range
            .clone()
            .map(|n| fetched_username_document(identity_id, n))
            .collect();
        start_after = range.last().map(|n| fetched_username(n).1);
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, dash_sdk::query_types::Documents>(
                query,
                Some(page),
            )
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

async fn wallet_watching_identity_with(
    sdk: Arc<dash_sdk::Sdk>,
    known: &[&str],
) -> (IdentityWallet, Arc<MirrorPersister>, Identifier) {
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), sdk);
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.identity_manager
            .add_out_of_wallet_identity(
                fixtures::identity(identity_id, BTreeMap::new()),
                &wallet.persister,
            )
            .unwrap();
        info.managed_mut(&identity_id).set_dpns_names(
            known
                .iter()
                .map(|label| DpnsNameInfo {
                    label: label.to_string(),
                    acquired_at: Some(1),
                })
                .collect(),
            &wallet.persister,
        );
    }
    (wallet, mirror, identity_id)
}

async fn watched_labels(wallet: &IdentityWallet, identity_id: &Identifier) -> Vec<String> {
    let wm = wallet.core.wallet_manager.read().await;
    wm.info(&wallet.core.wallet_id)
        .managed(identity_id)
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect()
}

fn username_labels(range: std::ops::Range<u32>) -> Vec<String> {
    range.map(|n| fetched_username(n).0).collect()
}

#[tokio::test]
async fn sync_dpns_names_replaces_a_watched_list_after_a_short_page() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk =
        sdk_answering_username_pages(PlatformVersion::latest(), identity_id, &[limit, 1]).await;
    let first = fetched_username(0).0;
    let (wallet, mirror, identity_id) =
        wallet_watching_identity_with(sdk, &["departed", &first]).await;
    let stores_before = mirror.stored_label_lists(&identity_id).len();

    let added = wallet.sync_dpns_names(&identity_id).await.unwrap();

    let expected = username_labels(0..limit + 1);
    assert_eq!(added, limit);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
    let stores = mirror.stored_label_lists(&identity_id);
    assert_eq!(&stores[stores_before..], [expected]);
}

#[tokio::test]
async fn sync_dpns_names_only_grows_a_watched_list_when_the_page_budget_runs_out() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let max_pages = DPNS_USERNAMES_MAX_PAGES as u32;
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(
        PlatformVersion::latest(),
        identity_id,
        &vec![limit; max_pages as usize],
    )
    .await;
    let first = fetched_username(0).0;
    let (wallet, mirror, identity_id) = wallet_watching_identity_with(sdk, &["kept", &first]).await;
    let stores_before = mirror.stored_label_lists(&identity_id).len();

    let added = wallet
        .sync_dpns_names(&identity_id)
        .await
        .expect("every page within the budget answers");

    let mut expected = vec!["kept".to_string()];
    expected.extend(username_labels(0..max_pages * limit));
    assert_eq!(added, max_pages * limit - 1);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
    assert_eq!(
        mirror.stored_label_lists(&identity_id).len(),
        stores_before + 1
    );
}

#[tokio::test]
async fn sync_dpns_names_only_grows_a_watched_list_after_a_full_page_on_the_v0_lowering() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let v13 = PlatformVersion::get(13).unwrap();
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(v13, identity_id, &[limit]).await;
    let (wallet, _mirror, identity_id) = wallet_watching_identity_with(sdk, &["kept"]).await;

    let added = wallet.sync_dpns_names(&identity_id).await.unwrap();

    let mut expected = vec!["kept".to_string()];
    expected.extend(username_labels(0..limit));
    assert_eq!(added, limit);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
}

#[tokio::test]
async fn refresh_dpns_names_replaces_a_watched_list_after_a_complete_fetch() {
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(PlatformVersion::latest(), identity_id, &[2]).await;
    let first = fetched_username(0).0;
    let (wallet, mirror, identity_id) =
        wallet_watching_identity_with(sdk, &["departed", &first]).await;
    let stores_before = mirror.stored_label_lists(&identity_id).len();

    wallet.refresh_dpns_names().await.unwrap();

    let expected = username_labels(0..2);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
    assert_eq!(
        &mirror.stored_label_lists(&identity_id)[stores_before..],
        [expected]
    );
}
