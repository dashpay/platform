mod give_up;

use super::super::signing_key::tests::{identity, lock_checking_signer, KeyFilter};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::outbox::Outbox;
use crate::wallet::core::WalletGeneration;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::KeyType;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;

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
    // 0.001 DASH = 100_000 duffs? No: 1 DASH = 100_000_000 duffs, so
    // 0.001 DASH = 100_000 duffs = 100_000_000 credits (1 duff =
    // 1000 credits). Pin the constant against unit drift.
    assert_eq!(DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS, 100_000 * 1_000);
}

#[test]
fn purchase_credit_requirement_rejects_overflow() {
    assert_eq!(
        required_purchase_credits(1).expect("small price should fit"),
        DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS + 1
    );

    assert!(matches!(
        required_purchase_credits(u64::MAX),
        Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("too large")
    ));
}

#[test]
fn owned_sync_row_wins_regardless_of_identity_iteration_order() {
    let document_id = Identifier::from([1; 32]);
    let seller_id = Identifier::from([2; 32]);
    let buyer_id = Identifier::from([3; 32]);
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
        let row = rows.get(&document_id).expect("document row");
        assert_eq!(row.wallet_identity_id, buyer_id);
        assert_eq!(row.status, DpnsNameSaleStatus::Owned);
    }
}

#[test]
fn departure_attribution_ignores_later_multi_hop_owner() {
    let seller = Identifier::from([1; 32]);
    let first_buyer = Identifier::from([2; 32]);
    let later_buyer = Identifier::from([3; 32]);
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

// -----------------------------------------------------------------
// Departed-name document-id recovery
//
// The bug these cover: `info.dpns_name_states` is session-scoped and
// starts EMPTY on every process start (the load path builds it that
// way and nothing rehydrates it). A name that departs during the
// FIRST sync pass after a restart therefore had no in-memory row to
// resolve its `document_id` from — so the pass emitted no removal
// delta while still dropping the label, and the host's persisted
// mirror kept an owned/listed row for a name the wallet no longer
// holds, with nothing left to ever trigger its removal.
// -----------------------------------------------------------------

use crate::changeset::{
    ClientStartState, PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

const MIRROR_WALLET_ID: WalletId = [0x7A; 32];
/// Display label whose homograph normalization is visibly different
/// ("Alice" → "a11ce"), so a reader that forgot to normalize — or
/// normalized the wrong string — cannot pass by accident.
const DEPARTED_LABEL: &str = "Alice";

/// Stand-in for the durable host mirror (Swift `PersistentDPNSName`,
/// the Android Room `dpns_names` table, the SQLite
/// `dpns_name_states` table) that survives a process restart.
///
/// Answers `get_dpns_name_state` from a hydrated map keyed exactly
/// as the trait contract specifies — `(wallet_identity_id,
/// normalized_label)` — and records every lookup, so a test can
/// assert both whether the fallback was consulted and what key it
/// was consulted with.
struct MirrorPersister {
    rows: BTreeMap<(Identifier, String), DpnsNameStateEntry>,
    lookups: std::sync::Mutex<Vec<(WalletId, Identifier, String)>>,
    /// `Some(kind)` makes every read fail with that retry
    /// classification; [`Self::heal`] clears it so a later pass sees
    /// a working backend, which is how the retry arm is proven to
    /// actually make progress rather than merely defer forever.
    fail: std::sync::Mutex<Option<PersistenceErrorKind>>,
    /// Every DPNS name-state changeset handed to [`Self::store`], in
    /// order — the row deltas a real host would apply to its durable
    /// mirror. Lets a test assert not merely what a sync summary
    /// CLAIMS but what actually reached the persistence boundary.
    stored_dpns: std::sync::Mutex<Vec<DpnsNameStateChangeSet>>,
    /// The DPNS label list of every identity snapshot handed to
    /// [`Self::store`], in order, keyed by identity id.
    stored_identity_labels: std::sync::Mutex<Vec<(Identifier, Vec<String>)>>,
    /// When set, every [`Self::store`] fails and records nothing, as a
    /// backend that rejects the whole changeset does.
    fail_stores: std::sync::atomic::AtomicBool,
    /// When set, every store carrying an identity snapshot fails.
    fail_identity_stores: std::sync::atomic::AtomicBool,
    /// When set, every flush fails: a store is buffered but never committed.
    fail_flushes: std::sync::atomic::AtomicBool,
    /// What each successful store carried, in order: `"rows"` for DPNS name-state rows,
    /// `"identity"` for identity snapshots.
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
            fail_identity_stores: std::sync::atomic::AtomicBool::new(false),
            fail_flushes: std::sync::atomic::AtomicBool::new(false),
            store_order: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Make every later store fail.
    fn fail_stores(&self) {
        self.fail_stores
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every later store of an identity snapshot fail.
    fn fail_identity_stores(&self) {
        self.fail_identity_stores
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every later flush fail, so nothing stored is committed.
    fn fail_flushes(&self) {
        self.fail_flushes
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// What the successful stores carried, in order.
    fn store_order(&self) -> Vec<&'static str> {
        self.store_order.lock().expect("store order").clone()
    }

    /// Holds `rows`, but every read fails with `kind` until
    /// [`Self::heal`] is called.
    fn hydrated_but_failing(rows: Vec<DpnsNameStateEntry>, kind: PersistenceErrorKind) -> Self {
        let mirror = Self::hydrated(rows);
        *mirror.fail.lock().expect("fail switch") = Some(kind);
        mirror
    }

    fn failing_with(kind: PersistenceErrorKind) -> Self {
        Self::hydrated_but_failing(Vec::new(), kind)
    }

    /// The backend recovers: subsequent reads answer from `rows`.
    fn heal(&self) {
        *self.fail.lock().expect("fail switch") = None;
    }

    fn lookups(&self) -> Vec<(WalletId, Identifier, String)> {
        self.lookups.lock().expect("lookup log").clone()
    }

    /// Every document id a stored DPNS name-state delta removed, in
    /// store order.
    fn stored_dpns_removals(&self) -> Vec<Identifier> {
        self.stored_dpns
            .lock()
            .expect("stored log")
            .iter()
            .flat_map(|cs| cs.removed.iter().copied())
            .collect()
    }

    /// The DPNS label list of every stored snapshot of `identity_id`,
    /// in store order.
    fn stored_label_lists(&self, identity_id: &Identifier) -> Vec<Vec<String>> {
        self.stored_identity_labels
            .lock()
            .expect("stored identity log")
            .iter()
            .filter(|(id, _)| id == identity_id)
            .map(|(_, labels)| labels.clone())
            .collect()
    }
}

impl PlatformWalletPersistence for MirrorPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail_stores.load(std::sync::atomic::Ordering::SeqCst)
            || (changeset.identities.is_some()
                && self
                    .fail_identity_stores
                    .load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "simulated store failure",
            ));
        }
        {
            let mut order = self.store_order.lock().expect("store order");
            if changeset.dpns_name_states.is_some() {
                order.push("rows");
            }
            if changeset.identities.is_some() {
                order.push("identity");
            }
        }
        if let Some(cs) = changeset.dpns_name_states {
            self.stored_dpns.lock().expect("stored log").push(cs);
        }
        if let Some(cs) = changeset.identities {
            let mut log = self
                .stored_identity_labels
                .lock()
                .expect("stored identity log");
            for (id, entry) in cs.identities {
                let labels = entry.dpns_names.into_iter().map(|n| n.label).collect();
                log.push((id, labels));
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if self.fail_flushes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "simulated commit failure",
            ));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn get_dpns_name_state(
        &self,
        wallet_id: WalletId,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        self.lookups.lock().expect("lookup log").push((
            wallet_id,
            *wallet_identity_id,
            normalized_label.to_string(),
        ));
        if let Some(kind) = *self.fail.lock().expect("fail switch") {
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

/// A persisted row for `DEPARTED_LABEL` owned by `identity_id`, as the
/// host mirror would hold it after a previous session's sync pass.
fn mirrored_row(document_id: Identifier, identity_id: Identifier) -> DpnsNameStateEntry {
    let mut entry = name_state_entry(document_id, identity_id, DpnsNameSaleStatus::Owned);
    entry.label = DEPARTED_LABEL.to_string();
    entry.normalized_label = convert_to_homograph_safe_chars(DEPARTED_LABEL);
    entry
}

fn mirror_wallet_persister(mirror: Arc<MirrorPersister>) -> WalletPersister {
    WalletPersister::new(MIRROR_WALLET_ID, mirror)
}

/// Sanity-check the fixture itself: if normalization were a no-op for
/// `DEPARTED_LABEL`, the "looked the row up by its NORMALIZED label"
/// assertion below would hold vacuously.
#[test]
fn departed_label_fixture_actually_normalizes() {
    assert_eq!(convert_to_homograph_safe_chars(DEPARTED_LABEL), "a11ce");
    assert_ne!(
        convert_to_homograph_safe_chars(DEPARTED_LABEL),
        DEPARTED_LABEL
    );
}

/// Steady state (any pass after the first): the in-memory snapshot has
/// the row, so the persister is never touched. Pins that the fallback
/// is a fallback — not an extra read on the hot path.
#[test]
fn departed_document_id_uses_the_in_memory_row_without_reading_the_persister() {
    let document_id = Identifier::from([0x11; 32]);
    let identity_id = Identifier::from([0x22; 32]);
    let row = mirrored_row(document_id, identity_id);

    // The mirror also holds a row — for a DIFFERENT document — so a
    // wrong-source regression would return the wrong id, not None.
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        Identifier::from([0xEE; 32]),
        identity_id,
    )]));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    let mut previous_rows = BTreeMap::new();
    previous_rows.insert(document_id, row);

    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
            .expect("the in-memory hit must not consult the persister at all"),
        Some(document_id)
    );
    assert!(
        mirror.lookups().is_empty(),
        "a populated in-memory snapshot must not trigger a persistence read"
    );
}

/// `previous_rows` is keyed by document id and retains
/// `Sold`/`Transferred` history, so one identity can hold a
/// historical row AND the current `Owned` row under the same
/// normalized label (delete + re-register). The in-memory selection
/// must prefer the CURRENT row with the same deterministic ordering
/// the persistence contract demands of backends — `Owned` first —
/// in BOTH document-id orders: a first-match scan in map order
/// returns whichever row sorts first, and picking the historical
/// one makes recovery remove it, drop the identity's label, and
/// orphan the actual current row for good.
#[test]
fn departed_document_id_prefers_the_current_owned_row_in_the_snapshot() {
    let identity_id = Identifier::from([0x22; 32]);
    let buyer = Identifier::from([0x99; 32]);

    for (historical_doc, owned_doc) in [
        // Historical row FIRST in map order: the first-match scan
        // returns it — this is the orphaning bug.
        (Identifier::from([0x01; 32]), Identifier::from([0x02; 32])),
        // And the reverse, so passing by iteration luck is impossible.
        (Identifier::from([0x03; 32]), Identifier::from([0x02; 32])),
    ] {
        let mut historical = mirrored_row(historical_doc, identity_id);
        historical.status = DpnsNameSaleStatus::Sold { to: buyer };
        // The historical row is deliberately FRESHER: `Owned` must
        // outrank recency, exactly as in the backends' ordering.
        historical.last_synced_at_ms = 2_000;
        let mut owned = mirrored_row(owned_doc, identity_id);
        owned.last_synced_at_ms = 1_000;
        // Decoy for another identity, "better" on every tie-break —
        // the identity filter must exclude it outright.
        let mut decoy = mirrored_row(Identifier::from([0xFE; 32]), Identifier::from([0xFD; 32]));
        decoy.last_synced_at_ms = 9_000;

        let mut previous_rows = BTreeMap::new();
        for entry in [historical, owned, decoy] {
            previous_rows.insert(entry.document_id, entry);
        }

        // A failing mirror proves the in-memory hit still
        // short-circuits: consulting the persister here would error.
        let persister = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
            PersistenceErrorKind::Fatal,
        )));
        assert_eq!(
            previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
                .expect("an in-memory hit must not consult the persister"),
            Some(owned_doc),
            "the current Owned row must win over retained history regardless \
                 of document-id order"
        );
    }
}

/// With no `Owned` row in the snapshot (both matches are retained
/// history), the tie-breaks mirror the persistence contract:
/// greatest `last_synced_at_ms` first, then greatest `document_id`.
#[test]
fn departed_document_id_breaks_snapshot_ties_like_the_persistence_contract() {
    let identity_id = Identifier::from([0x23; 32]);
    let buyer = Identifier::from([0x99; 32]);
    let persister = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
        PersistenceErrorKind::Fatal,
    )));

    // Freshness decides between two historical rows. The fresher row
    // gets the SMALLER document id, so a map-order or id-order scan
    // cannot pass by accident.
    let mut stale = mirrored_row(Identifier::from([0x0A; 32]), identity_id);
    stale.status = DpnsNameSaleStatus::Sold { to: buyer };
    stale.last_synced_at_ms = 1_000;
    let mut fresh = mirrored_row(Identifier::from([0x09; 32]), identity_id);
    fresh.status = DpnsNameSaleStatus::Transferred { to: buyer };
    fresh.last_synced_at_ms = 2_000;
    let fresh_doc = fresh.document_id;
    let mut rows = BTreeMap::new();
    for entry in [stale.clone(), fresh] {
        rows.insert(entry.document_id, entry);
    }
    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &rows)
            .expect("an in-memory hit must not consult the persister"),
        Some(fresh_doc),
        "the fresher retained row must win"
    );

    // An exact freshness tie falls to the greatest document id.
    let mut twin = mirrored_row(Identifier::from([0x0B; 32]), identity_id);
    twin.status = DpnsNameSaleStatus::Sold { to: buyer };
    twin.last_synced_at_ms = 1_000;
    let twin_doc = twin.document_id;
    let mut rows = BTreeMap::new();
    for entry in [stale, twin] {
        rows.insert(entry.document_id, entry);
    }
    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &rows)
            .expect("an in-memory hit must not consult the persister"),
        Some(twin_doc),
        "an exact freshness tie must fall to the greatest document id"
    );
}

/// First pass after a process restart: the in-memory snapshot is
/// empty (exactly what the load path produces) but the durable
/// mirror still holds the row, so the departure recovers the
/// `document_id` its removal delta needs. Answering `None` here
/// would orphan the mirror row forever.
#[test]
fn departed_document_id_falls_back_to_the_persisted_row_after_a_restart() {
    let document_id = Identifier::from([0x33; 32]);
    let identity_id = Identifier::from([0x44; 32]);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        document_id,
        identity_id,
    )]));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    // `BTreeMap::new()` IS the post-restart state: see the wallet load
    // path, which initializes `dpns_name_states` empty.
    let previous_rows = BTreeMap::new();

    assert_eq!(
        previous_document_id_for(&persister, &identity_id, DEPARTED_LABEL, &previous_rows)
            .expect("a healthy mirror read must succeed"),
        Some(document_id),
        "an empty in-memory snapshot must fall back to the durable mirror"
    );
    assert_eq!(
        mirror.lookups(),
        vec![(
            MIRROR_WALLET_ID,
            identity_id,
            convert_to_homograph_safe_chars(DEPARTED_LABEL)
        )],
        "the mirror must be queried once, scoped to this wallet and identity, \
             keyed by the NORMALIZED label"
    );
}

/// The mirror is asked for this identity's row specifically. A
/// `Sold`/`Transferred` row is retained after a name leaves, so a
/// lookup that dropped the identity scope could remove another
/// identity's document.
#[test]
fn departed_document_id_does_not_return_another_identitys_row() {
    let identity_id = Identifier::from([0x55; 32]);
    let other_identity_id = Identifier::from([0x66; 32]);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        Identifier::from([0x77; 32]),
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
        Some(identity_id),
        "the lookup must carry the departing identity, not any row's identity"
    );
}

/// A backend that cannot answer (the `Ok(None)` default, e.g.
/// `NoPlatformPersistence` or an unwired FFI vtable) degrades to the
/// pre-fix behaviour rather than failing the departure.
#[test]
fn departed_document_id_is_none_when_the_backend_does_not_index_dpns_rows() {
    let persister = WalletPersister::new(
        MIRROR_WALLET_ID,
        Arc::new(crate::wallet::persister::NoPlatformPersistence),
    );
    assert_eq!(
        previous_document_id_for(
            &persister,
            &Identifier::from([0x88; 32]),
            DEPARTED_LABEL,
            &BTreeMap::new()
        )
        .expect("the Ok(None) default is not an error"),
        None
    );
}

/// A persistence read FAILURE must stay distinguishable from
/// `Ok(None)`. `Ok(None)` means "the backend answered and has no
/// better id"; `Err` means "we do not know". Flattening the two here
/// is what let a failed read reach the departure path as a confirmed
/// absence — see
/// [`resolve_departed_name_retains_the_departure_when_the_persister_read_fails`].
#[test]
fn departed_document_id_surfaces_the_error_instead_of_flattening_it_to_none() {
    let mirror = Arc::new(MirrorPersister::failing_with(
        PersistenceErrorKind::Transient,
    ));
    let persister = mirror_wallet_persister(Arc::clone(&mirror));

    let error = previous_document_id_for(
        &persister,
        &Identifier::from([0x99; 32]),
        DEPARTED_LABEL,
        &BTreeMap::new(),
    )
    .expect_err("a failed read must not read as an empty mirror");
    assert!(
        error.is_transient(),
        "the backend's retry classification must survive the hop: {error}"
    );
    assert_eq!(
        mirror.lookups().len(),
        1,
        "the failing read must have actually been attempted"
    );
}

/// End-to-end through the real `resolve_departed_name`, proving the
/// fallback is wired into the production path and not just reachable
/// as a standalone helper.
///
/// The SDK is a mock with no expectations, so the domain-document
/// lookup fails and resolution takes its retry arm — the one arm
/// reachable without a live Platform. That arm still reports the
/// departed name's `document_id`, which is sourced from exactly the
/// same resolution the removal delta uses, so a regression that
/// unwired the persister fallback fails here too.
#[tokio::test]
async fn resolve_departed_name_recovers_the_document_id_from_the_persister() {
    let document_id = Identifier::from([0xAB; 32]);
    let identity_id = Identifier::from([0xCD; 32]);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
        document_id,
        identity_id,
    )]));
    let wallet = mirror_backed_identity_wallet(Arc::clone(&mirror));

    // Post-restart in-memory state: empty.
    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert_eq!(
        resolved.summary.document_id,
        Some(document_id),
        "resolve_departed_name must resolve the departed name's document id \
             through the persister when the in-memory snapshot is empty"
    );
    assert_eq!(
        mirror.lookups(),
        vec![(
            wallet.wallet_id,
            identity_id,
            convert_to_homograph_safe_chars(DEPARTED_LABEL)
        )]
    );
    assert!(
        matches!(resolved.resolution, DepartureResolution::Retry),
        "test precondition: the mock SDK has no expectations, so the domain \
             lookup must fail and request a retry"
    );
}

/// The departure path. Platform CONFIRMS the name is gone (the mock
/// answers the domain query with an empty document set), which is
/// the branch that resolves the departure, drops the identity's
/// label, and emits the removal delta. A persistence lookup for the
/// `document_id` that FAILS must not be mistaken for one answering
/// "no row": resolving with no id would remove the label — the only
/// trigger for future departure detection — and orphan the durable
/// row for good.
///
/// The first assertion block establishes that this mock really does
/// take the confirmed-absent branch, so the retention assertion that
/// follows cannot pass by accident.
#[tokio::test]
async fn resolve_departed_name_retains_the_departure_when_the_persistence_read_fails() {
    let document_id = Identifier::from([0xA1; 32]);
    let identity_id = Identifier::from([0xA2; 32]);

    // Control: healthy mirror, Platform confirms absence. The
    // departure RESOLVES and carries its removal delta.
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
    assert!(
        matches!(resolved.resolution, DepartureResolution::Resolved),
        "test precondition: with the mock answering 'no such document', the \
             departure must take the confirmed-absent branch, not a retry arm"
    );
    assert_eq!(
        resolved.remove_document_id,
        Some(document_id),
        "test precondition: the confirmed-absent branch emits the removal delta"
    );

    // Same Platform answer, but the mirror read fails transiently.
    // The departure must be RETAINED instead of resolved: `retry`
    // makes the sync loop push it back on the queue and break before
    // it can call `remove_dpns_label`, so the label, the queue entry
    // and the durable row all survive to the next pass.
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
    assert!(
        matches!(retained.resolution, DepartureResolution::Retry),
        "a transiently failed persistence read must retain the departure for \
             the next pass"
    );
    assert_eq!(
        retained.remove_document_id, None,
        "nothing may be removed while the document id is UNKNOWN"
    );
    assert!(retained.entry.is_none());
    assert_eq!(retained.summary.status, None);
    assert_eq!(
        retained.summary.document_id, None,
        "the summary must not claim an id the lookup never produced"
    );

    // Next pass, backend recovered: the retained departure resolves
    // normally and finally carries its removal delta.
    failing.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert!(
        matches!(healed.resolution, DepartureResolution::Resolved),
        "a healed backend must let the departure resolve"
    );
    assert_eq!(healed.remove_document_id, Some(document_id));
    assert_eq!(healed.summary.document_id, Some(document_id));
}

/// A NON-retryable persistence error
/// (`Fatal` / `Constraint` / `LockPoisoned`) cannot be retried into
/// success, so it must not park this identity's departure queue —
/// but it does not establish that no durable row exists, either.
/// Degrading it to "no previous id" and carrying on would, with
/// Platform confirming the document absent, RESOLVE the departure,
/// drop the label — the only trigger for future departure
/// detection — and report a successful sync, leaving any persisted
/// row orphaned for good. It must instead be a terminal per-item
/// FAILURE: no retry, no label drop, no deltas.
#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_the_persistence_error_is_not_retryable() {
    let document_id = Identifier::from([0xA4; 32]);
    let identity_id = Identifier::from([0xA3; 32]);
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
    assert_eq!(
        resolved.remove_document_id, None,
        "nothing may be removed while the document id is unknown"
    );
    assert!(resolved.entry.is_none());
    assert_eq!(
        resolved.summary.document_id, None,
        "the summary must not claim an id the lookup never produced"
    );

    // Once the backend is repaired, the SAME departure — re-detected
    // through the label the failure preserved — resolves normally and
    // finally carries its removal delta.
    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert!(
        matches!(healed.resolution, DepartureResolution::Resolved),
        "a repaired backend must let the preserved departure resolve"
    );
    assert_eq!(healed.remove_document_id, Some(document_id));
    assert_eq!(healed.summary.document_id, Some(document_id));
}

/// The held non-retryable error must not fail departures that never
/// need the persisted id: with the domain document still PRESENT,
/// resolution proceeds past the confirmed-absent branch into history
/// classification (whose fetch fails on this mock and requests a
/// plain retry). A regression that failed the departure eagerly —
/// before knowing whether the id is needed — would turn every
/// departure whose network state is merely transiently unreadable
/// into a permanent failure instead of an ordinary retry.
#[tokio::test]
async fn resolve_departed_name_defers_a_fatal_persistence_error_until_the_id_is_needed() {
    let document_id = Identifier::from([0xA5; 32]);
    let identity_id = Identifier::from([0xA6; 32]);
    let new_owner = Identifier::from([0xA7; 32]);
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

    assert!(
        matches!(resolved.resolution, DepartureResolution::Retry),
        "with the document still present the fatal persistence error is not yet \
             load-bearing; the history-classification fetch failure must yield an \
             ordinary retry, got {:?}",
        resolved.resolution
    );
    assert_eq!(
        resolved.summary.document_id,
        Some(document_id),
        "the id comes from the live document, not the failed persistence read"
    );
}

/// DPNS domain documents are deletable, and a label can be
/// re-registered under a fresh document id: persisted document A
/// (the identity's own row) was deleted and an unrelated identity
/// registered document B under the same normalized label. The
/// domain query answers with B, whose history never departs the
/// wallet identity, so classification yields no sale status.
/// Reporting and removing B — the replacement owner's document,
/// never a row of this departure — would leave the identity's
/// durable row A with no label left to ever trigger its
/// reconciliation. The removal delta must target the RECOVERED prior
/// incarnation A and leave the replacement B untouched.
#[tokio::test]
async fn resolve_departed_name_removes_the_prior_incarnation_when_the_label_was_re_registered() {
    let prior_document_id = Identifier::from([0xC1; 32]);
    let identity_id = Identifier::from([0xC2; 32]);
    let replacement_document_id = Identifier::from([0xC3; 32]);
    let replacement_owner = Identifier::from([0xC4; 32]);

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

    // Post-restart in-memory state: empty, so the prior incarnation
    // is recovered through the persister — the restart shape in which
    // the orphan was originally reported.
    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert!(
        matches!(resolved.resolution, DepartureResolution::Resolved),
        "test precondition: with the domain and history lookups primed and the \
             mirror healthy, the departure must resolve, got {:?}",
        resolved.resolution
    );
    assert_eq!(
        resolved.remove_document_id,
        Some(prior_document_id),
        "the removal delta must target the identity's recovered prior \
             incarnation, not the re-registered replacement"
    );
    assert_eq!(
        resolved.summary.document_id,
        Some(prior_document_id),
        "the departed document is the prior incarnation, not the replacement"
    );
    assert_eq!(
        resolved.summary.status, None,
        "a deleted-and-re-registered name departs without a sale"
    );
    assert!(
        resolved.entry.is_none(),
        "the replacement belongs to an unrelated identity — no row may be \
             written for it"
    );
}

/// The companion failure arm of the round-5 regression: with a live,
/// history-unrelated document on the label, the recovered prior id
/// decides WHICH row the removal delta targets, so the held
/// non-retryable persistence error is load-bearing here exactly as it
/// is under a confirmed-absent document. Resolving anyway would
/// either remove the replacement's document id or orphan the
/// identity's durable row; the departure must fail terminally,
/// preserving the label, and complete once the backend is repaired.
#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_a_re_registered_label_needs_the_failed_lookup()
{
    let prior_document_id = Identifier::from([0xC5; 32]);
    let identity_id = Identifier::from([0xC6; 32]);
    let replacement_document_id = Identifier::from([0xC7; 32]);
    let replacement_owner = Identifier::from([0xC8; 32]);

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
    assert_eq!(
        resolved.remove_document_id, None,
        "nothing may be removed while WHICH row departs is unknown"
    );
    assert!(resolved.entry.is_none());
    assert_eq!(
        resolved.summary.document_id, None,
        "the summary must not claim an id the lookup never produced"
    );

    // Backend repaired: the SAME departure — re-detected through the
    // label the failure preserved — resolves against the prior
    // incarnation and leaves the replacement untouched.
    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert!(
        matches!(healed.resolution, DepartureResolution::Resolved),
        "a repaired backend must let the preserved departure resolve"
    );
    assert_eq!(healed.remove_document_id, Some(prior_document_id));
    assert_eq!(healed.summary.document_id, Some(prior_document_id));
}

/// A Document History `transfer` document recording that `from`
/// transferred the source domain document to `to` at `at_ms`. Only
/// the fields [`history_event_from_document`] reads are populated
/// (`$ownerId` is the departing side, `toIdentityId` the recipient).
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

/// Successor to the case above: the re-registered replacement
/// itself passed through this wallet identity and departed.
/// Persisted document A (the identity's own row) was deleted, the
/// label was re-registered as B, and B was acquired by this identity
/// and transferred away — all before this sync pass.
/// `classify_departure(B)` correctly yields `Transferred`, but
/// writing B's historical entry with `remove_document_id: None`
/// would let the caller drop the label — the only trigger that
/// would ever revisit the durable row — leaving recovered row A
/// persisted as `Owned` forever. B's classified entry and A's
/// retirement must land in the same changeset.
#[tokio::test]
async fn resolve_departed_name_retires_the_prior_incarnation_when_the_replacement_also_departed() {
    let prior_document_id = Identifier::from([0xD1; 32]);
    let identity_id = Identifier::from([0xD2; 32]);
    let replacement_document_id = Identifier::from([0xD3; 32]);
    let new_owner = Identifier::from([0xD4; 32]);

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
    let transfer_id = Identifier::from([0xD5; 32]);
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

    // Post-restart in-memory state: empty, so the prior incarnation
    // is recovered through the persister.
    let resolved = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;

    assert!(
        matches!(resolved.resolution, DepartureResolution::Resolved),
        "test precondition: with the domain and history lookups primed and the \
             mirror healthy, the classified departure must resolve, got {:?}",
        resolved.resolution
    );
    assert_eq!(
        resolved.summary.status,
        Some(DpnsNameSaleStatus::Transferred { to: new_owner }),
        "the departure is classified from the replacement's own history"
    );
    assert_eq!(
        resolved.summary.document_id,
        Some(replacement_document_id),
        "a classified departure reports the document the identity departed from"
    );
    assert_eq!(
        resolved
            .entry
            .as_ref()
            .expect("the classified departure must write the historical row")
            .document_id,
        replacement_document_id,
        "the historical row is keyed by the departed (replacement) document"
    );
    assert_eq!(
        resolved.remove_document_id,
        Some(prior_document_id),
        "the recovered prior incarnation must be retired alongside the \
             classified entry — the caller's label drop leaves nothing else to \
             ever reconcile it"
    );
}

/// The companion failure arm of the round-6 regression: the label
/// carries a live document whose history DOES depart this identity,
/// and the persistence read fails non-retryably. Whether a prior
/// incarnation must be retired with the classified entry is
/// unknowable, so resolving anyway could orphan a durable row under
/// a different id. The departure must fail terminally — preserving
/// the label — and complete, entry and retirement together, once the
/// backend is repaired.
#[tokio::test]
async fn resolve_departed_name_fails_terminally_when_a_classified_departure_needs_the_failed_lookup(
) {
    let prior_document_id = Identifier::from([0xD6; 32]);
    let identity_id = Identifier::from([0xD7; 32]);
    let replacement_document_id = Identifier::from([0xD8; 32]);
    let new_owner = Identifier::from([0xD9; 32]);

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
    let transfer_id = Identifier::from([0xDA; 32]);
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
    assert!(
        resolved.entry.is_none(),
        "no historical row may be written while the retirement set is unknown"
    );
    assert_eq!(
        resolved.remove_document_id, None,
        "nothing may be removed while the prior incarnation is unknown"
    );
    assert_eq!(
        resolved.summary.document_id, None,
        "the summary must not claim an id the lookup never produced"
    );

    // Backend repaired: the SAME departure — re-detected through the
    // label the failure preserved — writes the classified entry AND
    // retires the recovered prior incarnation.
    mirror.heal();
    let healed = wallet
        .resolve_departed_name(&identity_id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
        .await;
    assert!(
        matches!(healed.resolution, DepartureResolution::Resolved),
        "a repaired backend must let the preserved departure resolve"
    );
    assert_eq!(
        healed.summary.status,
        Some(DpnsNameSaleStatus::Transferred { to: new_owner })
    );
    assert_eq!(healed.remove_document_id, Some(prior_document_id));
    assert_eq!(
        healed.entry.as_ref().expect("classified entry").document_id,
        replacement_document_id
    );
}

/// The labels `identity_id` currently carries in the wallet manager —
/// the departure trigger the Failed arm must preserve.
async fn dpns_labels(wallet: &IdentityWallet, identity_id: &Identifier) -> Vec<String> {
    let wm = wallet.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id).expect("wallet info");
    info.identity_manager
        .wallet_identity(&wallet.wallet_id, identity_id)
        .expect("managed identity")
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect()
}

/// [`DepartureResolution::Failed`] as the SYNC LOOP consumes it —
/// the load-bearing caller branch the resolver-level tests above
/// cannot reach. A managed identity still carries [`DEPARTED_LABEL`],
/// Platform confirms the domain document absent, and the mirror read
/// fails fatally. The pass must surface the failure on
/// `departures_failed` while leaving EVERYTHING else untouched: were
/// the arm to regress to the old degrade-to-`None` behavior, the pass
/// would instead report a successful departure with no document id,
/// drop the label (the only re-detection trigger), and orphan the
/// mirror's durable row for good — every assertion below fails on
/// that regression. The healed second pass then proves the retained
/// label really does let a later pass finish the removal, so the
/// terminal failure neither parks the queue nor loses the departure.
#[tokio::test]
async fn sync_pass_surfaces_a_terminal_departure_failure_and_completes_it_once_healed() {
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;

    let document_id = Identifier::from([0xB1; 32]);
    let identity_id = Identifier::from([0xB2; 32]);
    let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
        vec![mirrored_row(document_id, identity_id)],
        PersistenceErrorKind::Fatal,
    ));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await,
    );

    // The wallet still holds the identity AND its label; Platform
    // (the mock) no longer shows the identity owning any document.
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .expect("wallet info");
        info.identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: identity_id,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet.wallet_id,
                &wallet.persister,
            )
            .expect("add identity");
        info.identity_manager
            .wallet_identity_mut(&wallet.wallet_id, &identity_id)
            .expect("managed identity")
            .dpns_names
            .push(DpnsNameInfo {
                label: DEPARTED_LABEL.to_string(),
                acquired_at: Some(500),
            });
    }

    let summary = wallet
        .sync_dpns_marketplace()
        .await
        .expect("a terminal PER-ITEM failure must not fail the pass");

    // Surfaced on the summary, not silently swallowed...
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

    // ...and NOT reported as a successful departure or any other delta.
    assert!(
        summary.names_departed.is_empty(),
        "a failed departure must not appear in names_departed: {:?}",
        summary.names_departed
    );
    assert!(
        summary.is_empty_delta(),
        "the failed pass must apply no adds, departures or price changes"
    );
    assert_eq!(summary.names_tracked, 0);

    // The label survives — it is the only trigger for re-detection.
    assert_eq!(
        dpns_labels(&wallet, &identity_id).await,
        vec![DEPARTED_LABEL.to_string()],
        "the failed departure must leave the identity's label in place"
    );

    // No row delta reached the durable mirror.
    assert_eq!(
        mirror.stored_dpns_removals(),
        Vec::<Identifier>::new(),
        "nothing may be removed from the mirror while the document id is unknown"
    );

    // The queue is not parked: the failed item was consumed, not
    // requeued, so the identity carries no pending sync progress and
    // the next pass starts from a clean scan (which re-detects the
    // departure from the retained label).
    assert!(
        wallet
            .dpns_sync_progress
            .lock()
            .expect("progress lock")
            .get(&identity_id)
            .is_none(),
        "a terminal failure must not park the departure queue"
    );

    // Backend repaired: the SAME departure — re-detected through the
    // preserved label — now resolves, drops the label, and finally
    // emits the removal delta for the mirror's row.
    mirror.heal();
    let healed = wallet
        .sync_dpns_marketplace()
        .await
        .expect("healed pass must succeed");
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
        }],
        "the healed pass must complete the departure with the document id \
             recovered from the mirror"
    );
    assert_eq!(
        dpns_labels(&wallet, &identity_id).await,
        Vec::<String>::new(),
        "the completed departure finally drops the label"
    );
    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![document_id],
        "the removal delta must finally reach the durable mirror"
    );
}

/// A wallet identity whose label list lost a departed name (a restore
/// that brought back the marketplace rows but not the list — a username
/// fetch never prunes a wallet identity's labels) still has the name's
/// `Owned` row. The sweep must discover the departure from that row,
/// resolve it, and retire the row — otherwise the sale/transfer is never
/// classified and the stale row stays.
#[tokio::test]
async fn sync_pass_resolves_a_departure_whose_label_was_already_pruned() {
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;

    let document_id = Identifier::from([0xC1; 32]);
    let identity_id = Identifier::from([0xC2; 32]);
    let row = mirrored_row(document_id, identity_id);
    let mirror = Arc::new(MirrorPersister::hydrated(vec![row.clone()]));
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::clone(&mirror),
        sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await,
    );

    // The identity does not carry the label (its list was lost); only
    // the tracked marketplace row remembers the name.
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .expect("wallet info");
        info.identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: identity_id,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet.wallet_id,
                &wallet.persister,
            )
            .expect("add identity");
        info.dpns_name_states.insert(document_id, row);
    }
    assert!(dpns_labels(&wallet, &identity_id).await.is_empty());

    let summary = wallet
        .sync_dpns_marketplace()
        .await
        .expect("sync pass must succeed");

    assert_eq!(
        summary.names_departed,
        vec![DepartedDpnsName {
            identity_id,
            label: DEPARTED_LABEL.to_string(),
            document_id: Some(document_id),
            status: None,
        }],
        "the departure must be discovered from the tracked row"
    );
    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![document_id],
        "the departed row must be retired"
    );
}

/// A live `IdentityWallet` over a bare mock SDK (no expectations, so
/// every network read fails) whose persister is `mirror`.
fn mirror_backed_identity_wallet(mirror: Arc<MirrorPersister>) -> IdentityWallet {
    mirror_backed_identity_wallet_with_sdk(
        mirror,
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
    )
}

/// A mock SDK primed so the departed-name domain lookup for `label`
/// answers "no such document" — Platform CONFIRMING the name is
/// gone, which is the branch that resolves a departure and emits its
/// removal delta. Without this the mock has no expectations, every
/// fetch errors, and resolution can only ever take its retry arm —
/// which would make a "retained on persistence failure" assertion
/// vacuous, since the network failure alone already retains.
async fn sdk_with_absent_dpns_domain(label: &str) -> Arc<dash_sdk::Sdk> {
    sdk_answering_dpns_domain_query(label, dash_sdk::query_types::Documents::new()).await
}

/// A mock SDK primed to answer the DPNS contract fetch and the
/// exact-match domain query for `label` with `documents`.
async fn sdk_answering_dpns_domain_query(
    label: &str,
    documents: dash_sdk::query_types::Documents,
) -> Arc<dash_sdk::Sdk> {
    Arc::new(mock_sdk_answering_dpns_domain_query(label, documents).await)
}

/// [`sdk_answering_dpns_domain_query`] before the `Arc` wrap, for
/// helpers that need to register further expectations.
async fn mock_sdk_answering_dpns_domain_query(
    label: &str,
    documents: dash_sdk::query_types::Documents,
) -> dash_sdk::Sdk {
    // Pin the protocol version. Expectations are keyed by the ENCODED
    // request, and an unpinned SDK seeds at the network minimum and
    // ratchets up on the first response it sees — so the contract
    // fetch would silently re-encode every later query into a
    // different version than the one these expectations were
    // registered against, and none of them would match.
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(dpp::version::PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        dpp::version::PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.clone()))
        .await
        .expect("DPNS contract expectation");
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
        .expect("domain-document expectation");
    sdk
}

/// A mock SDK primed like [`sdk_answering_dpns_domain_query`] and
/// additionally answering the Document History contract fetch and the
/// purchase/transfer history lookups for `history_document_id` with
/// the given pages. Without these expectations the history fetch
/// errors and resolution can only take its retry arm, never reaching
/// the branches under test.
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
        dpp::version::PlatformVersion::latest(),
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
            .expect("history-document expectation");
    }
    Arc::new(sdk)
}

/// [`sdk_with_dpns_domain_history`] with EMPTY history pages — a live
/// domain document whose history never departs any wallet identity,
/// which is exactly what [`IdentityWallet::classify_departure`] sees
/// when a label was deleted and re-registered by an unrelated party.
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

/// A mock SDK primed for a full [`IdentityWallet::sync_dpns_marketplace`]
/// pass over one identity that has LOST `label`: the DPNS contract
/// fetch, the identity-owned domain page query (answered empty — the
/// identity owns no documents on Platform, so every label it still
/// carries locally is a departure) and the exact-match domain query
/// for `label` (also empty — Platform CONFIRMING the name is gone,
/// the branch whose removal delta needs the persisted document id).
async fn sdk_for_departed_identity_sync(
    identity_id: &Identifier,
    label: &str,
) -> Arc<dash_sdk::Sdk> {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(dpp::version::PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        dpp::version::PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.clone()))
        .await
        .expect("DPNS contract expectation");
    let contract = Arc::new(contract);
    // The exact first (cursor-less) page query
    // `dpns_domain_states_page` issues during a sync pass. If the
    // production query drifts from this shape the mock stops
    // matching, the page fetch errors, and the test fails on its
    // `departures_failed` precondition — loudly, not vacuously.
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
        .expect("domain-document expectation");
    Arc::new(sdk)
}

/// A live `IdentityWallet` over `sdk` whose persister is `mirror`.
/// Mirrors `PlatformWallet::new`'s wiring; only the persister and the
/// SDK are substituted.
fn mirror_backed_identity_wallet_with_sdk(
    mirror: Arc<MirrorPersister>,
    sdk: Arc<dash_sdk::Sdk>,
) -> IdentityWallet {
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    let mut wm =
        WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    // The live generation, as `PlatformWallet::new` takes it.
    let generation = Arc::clone(
        &wm.get_wallet_info(&wallet_id)
            .expect("the wallet's info")
            .generation,
    );
    let wallet_manager = Arc::new(RwLock::new(wm));

    let persister = WalletPersister::new(wallet_id, mirror);
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(spv));
    let asset_locks = Arc::new(crate::wallet::asset_lock::manager::AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(tokio::sync::Notify::new()),
        Arc::clone(&broadcaster),
        persister.clone(),
    ));
    IdentityWallet {
        sdk: Arc::clone(&sdk),
        outbox: Arc::new(Outbox::in_memory()),
        wallet_manager,
        wallet_id,
        asset_locks,
        persister,
        sync_fault: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        durable_cursors: crate::changeset::DurableCursors::default(),
        generation,
        broadcaster,
        sdk_writer: Arc::new(super::super::sdk_writer::SdkWriter::new(sdk)),
        document_erase_gate: Default::default(),
        dpns_operation_gate: Default::default(),
        dpns_sync_progress: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        #[cfg(feature = "shielded")]
        contact_shielded_addresses: Default::default(),
    }
}

/// A sync pass on a handle whose wallet was removed and re-created under its id is
/// reported as discarded (the wallet is not found), not as a successful refresh. Here the
/// replacement happens before the pass, so its snapshot read refuses it; a pass that
/// resumes after a replacement is refused the same way by the check before it returns.
#[tokio::test]
async fn a_sync_pass_of_a_replaced_generation_reports_the_wallet_gone() {
    let identity_id = Identifier::from([0xE4; 32]);
    let sdk = sdk_for_departed_identity_sync(&identity_id, DEPARTED_LABEL).await;
    let wallet = mirror_backed_identity_wallet_with_sdk(
        Arc::new(MirrorPersister::hydrated(Vec::new())),
        sdk,
    );
    // The wallet is replaced before the pass gets to apply anything
    wallet
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id)
        .expect("wallet info")
        .generation = Arc::new(WalletGeneration::new());

    let error = wallet
        .sync_dpns_marketplace()
        .await
        .expect_err("the pass is discarded");
    assert!(
        matches!(error, PlatformWalletError::WalletNotFound(_)),
        "{error:?}"
    );
}

/// A trade write's key, which the generic write selects, must be allowed the `domain`
/// type: a signer-reachable key bound to another contract is skipped for a later key
/// without bounds.
#[tokio::test]
async fn trade_writes_skip_a_key_bound_to_another_contract() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    let owner_id = Identifier::from([0xE3; 32]);
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    owner.set_id(owner_id);
    let mut bound = owner.public_keys().get(&1).cloned().expect("key 1");
    if let IdentityPublicKey::V0(key) = &mut bound {
        key.contract_bounds = Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        });
    }
    owner.add_public_key(bound);
    wallet
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id)
        .expect("wallet info")
        .identity_manager
        .add_identity(owner, 0, wallet.wallet_id, &wallet.persister)
        .expect("add identity");
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        dpp::version::PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");

    let domain = contract
        .document_type_cloned_for_name(DPNS_DOCUMENT_TYPE)
        .expect("the domain type");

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
        .expect("a key is selected");
    assert_eq!(key.id(), 2, "the key bound to another contract is skipped");
}

/// A handle whose wallet was removed and re-created under the same id (a new
/// generation) writes nothing into the replacement: a marketplace pass or trade that
/// started on the old generation finishes without touching the new one's labels, rows
/// or persister.
#[tokio::test]
async fn a_handle_of_a_replaced_generation_writes_nothing() {
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet(Arc::clone(&mirror));
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    let owner_id = Identifier::from([0xE1; 32]);
    owner.set_id(owner_id);
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .expect("wallet info");
        info.identity_manager
            .add_identity(owner, 0, wallet.wallet_id, &wallet.persister)
            .expect("add identity");
        info.identity_manager
            .managed_identity_mut(&owner_id)
            .expect("the identity")
            .set_dpns_names(
                vec![DpnsNameInfo {
                    label: DEPARTED_LABEL.to_string(),
                    acquired_at: Some(1),
                }],
                &wallet.persister,
            );
        // The wallet is removed and re-created under its id
        info.generation = Arc::new(WalletGeneration::new());
    }
    let stores_before = mirror.store_order().len();

    let mut row = name_state_entry(
        Identifier::from([0xE2; 32]),
        owner_id,
        DpnsNameSaleStatus::Owned,
    );
    row.label = "Bob".to_string();
    wallet.record_dpns_name_states(vec![row], vec![]).await;
    wallet.remove_dpns_label(&owner_id, DEPARTED_LABEL).await;
    wallet
        .add_dpns_label_if_missing(&owner_id, "Bob", Some(2))
        .await;

    assert_eq!(
        mirror.store_order().len(),
        stores_before,
        "nothing is stored"
    );
    assert!(!wallet.is_wallet_identity(&owner_id).await);
    let wm = wallet.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id).expect("wallet info");
    assert!(info.dpns_name_states.is_empty(), "no row is written");
    let labels: Vec<String> = info
        .identity_manager
        .managed_identity(&owner_id)
        .expect("the identity")
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect();
    assert_eq!(
        labels,
        vec![DEPARTED_LABEL.to_string()],
        "labels are untouched"
    );
}

// -----------------------------------------------------------------
// Zero-price guards (listing side and purchase side)
// -----------------------------------------------------------------

/// A DPNS `domain` document for [`DEPARTED_LABEL`] owned by `owner`,
/// carrying `price` as `$price` when listed. Only the fields
/// [`DpnsDomainState::from_document`] reads are populated.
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

/// A wallet whose Platform answers the domain query for
/// [`DEPARTED_LABEL`] with a single document listed at `price`.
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

/// The price write selects its own key once it has read the domain document: a signer
/// that holds no eligible key keeps the structured key-unavailable failure through the
/// marketplace call.
#[tokio::test]
async fn should_preserve_unavailable_signer_when_setting_dpns_price() {
    let owner = Identifier::from([0xB2; 32]);
    let document_id = Identifier::from([0xB1; 32]);
    let listed = listed_domain_document(document_id, owner, None);
    let mut documents = dash_sdk::query_types::Documents::new();
    documents.insert(document_id, Some(listed.clone()));
    let mut sdk = mock_sdk_answering_dpns_domain_query(DEPARTED_LABEL, documents).await;
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        dpp::version::PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");
    // The price write reads the current document by id before it selects a key.
    sdk.mock()
        .expect_fetch(
            DocumentQuery::new(Arc::new(contract), DPNS_DOCUMENT_TYPE)
                .expect("the domain type")
                .with_document_id(&document_id),
            Some(listed),
        )
        .await
        .expect("expects the document read");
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
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id)
        .unwrap()
        .identity_manager
        .add_identity(identity, 0, wallet.wallet_id, &wallet.persister)
        .unwrap();

    let error = wallet
        .set_dpns_name_price(&owner, DEPARTED_LABEL, 1000, &lock_checking_signer(&wallet))
        .await
        .unwrap_err();
    assert!(
        matches!(error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(ref message)))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ),
        "expected signer-unavailable error, got {error:?}"
    );
}

/// The purchase pre-flight's rejection ORDER, as a pure decision.
/// `$price` absent outranks everything; a `$price` of 0 is rejected
/// as an invalid listing BEFORE the `expected_price` comparison, so
/// the caller is told the listing is not purchasable rather than
/// that the price moved.
#[test]
fn purchase_preflight_rejects_a_zero_price_ahead_of_the_price_comparison() {
    let document_id = Identifier::from([0xB0; 32]);
    let owner = Identifier::from([0xB9; 32]);
    let state = |price: Option<Credits>| {
        DpnsDomainState::from_document(&listed_domain_document(document_id, owner, price))
            .expect("fixture document must decode")
    };

    // The wallet's own reading of the listing, before anything is
    // signed: `NotSent`, though the same variants from Platform after a
    // submission are `MaybeSent`.
    let not_for_sale = preflight_purchase_price(&state(None), DEPARTED_LABEL, 5_000)
        .expect_err("an unlisted name must be refused");
    assert_eq!(
        not_for_sale.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert!(matches!(
        not_for_sale.dispatched_source(),
        PlatformWalletError::DocumentNotForSale { document_id: got } if *got == document_id
    ));

    match preflight_purchase_price(&state(Some(0)), DEPARTED_LABEL, 5_000) {
        Err(PlatformWalletError::InvalidParameter(message)) => assert!(
            message.contains("0 credits"),
            "the rejection must name the zero price: {message}"
        ),
        other => {
            panic!("a zero listing must be InvalidParameter, never DocumentPriceChanged: {other:?}")
        }
    }

    let moved = preflight_purchase_price(&state(Some(7_000)), DEPARTED_LABEL, 5_000)
        .expect_err("a moved price must be refused");
    assert_eq!(
        moved.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
    assert!(matches!(
        moved.dispatched_source(),
        PlatformWalletError::DocumentPriceChanged {
            expected: 5_000,
            actual: 7_000,
            ..
        }
    ));
    assert!(preflight_purchase_price(&state(Some(5_000)), DEPARTED_LABEL, 5_000).is_ok());
}

/// End-to-end through the real `purchase_dpns_name` against a mock
/// Platform that serves a domain document listed at `$price = 0`.
///
/// The purchaser is deliberately NOT one of this wallet's identities,
/// so every step after the price pre-flight — the credit check, the
/// signing-key selection, the broadcast — fails with a DIFFERENT,
/// clearly identifiable error. A typed `InvalidParameter` back from
/// the call is therefore proof that the guard fired and that nothing
/// downstream of it ran.
#[tokio::test]
async fn purchase_dpns_name_rejects_a_zero_listed_price_before_signing() {
    let document_id = Identifier::from([0xB1; 32]);
    let seller = Identifier::from([0xB2; 32]);
    let purchaser = Identifier::from([0xB3; 32]);
    let wallet = wallet_seeing_listing(document_id, seller, Some(0)).await;
    let signer = simple_signer::signer::SimpleSigner::default();

    // Non-zero expectation: without the zero guard this is a plain
    // 0-vs-5000 mismatch and would surface as DocumentPriceChanged,
    // inviting a "refresh the price and retry" loop that can never
    // succeed.
    match wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 5_000, &signer)
        .await
        .expect_err("a zero-credit listing must not be purchasable")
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

    // Zero expectation: the prices MATCH, so without the guard the
    // pre-flight would pass and the call would run on into signing
    // and broadcast. Reaching an identity/signing error here instead
    // of InvalidParameter is exactly the regression.
    match wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 0, &signer)
        .await
        .expect_err("a zero-credit listing must not be purchasable at any price")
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

/// The positive control: a non-zero listing that matches
/// `expected_price` passes the price pre-flight and fails at the NEXT
/// step (the buyer is not a wallet identity, so the credit check
/// cannot find its balance). Pins that the guard rejects only zero,
/// and that the pre-flight really does sit ahead of the credit /
/// signing stages rather than replacing them.
#[tokio::test]
async fn purchase_dpns_name_lets_a_matching_non_zero_price_past_the_guard() {
    let document_id = Identifier::from([0xB4; 32]);
    let seller = Identifier::from([0xB5; 32]);
    let purchaser = Identifier::from([0xB6; 32]);
    let wallet = wallet_seeing_listing(document_id, seller, Some(5_000)).await;
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .purchase_dpns_name(&purchaser, DEPARTED_LABEL, 5_000, &signer)
        .await
        .expect_err("the buyer is not a wallet identity, so the credit check must fail");

    assert!(
        matches!(error, PlatformWalletError::IdentityNotFound(id) if id == purchaser),
        "a matching non-zero price must pass the price pre-flight and fail at the \
             credit check: {error:?}"
    );
}

/// A zero-credit listing is refused BEFORE any network work, so the
/// mock SDK (which has no expectations and would fail every fetch)
/// never gets a chance to speak. A regression that moved the guard
/// below the domain fetch would surface as the fetch's
/// `InvalidIdentityData` error instead.
#[tokio::test]
async fn set_dpns_name_price_rejects_a_zero_price_before_any_network_work() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    // Empty: the guard rejects long before a transition is signed, so
    // this signer must never be asked for a key.
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .set_dpns_name_price(&Identifier::from([0x01; 32]), DEPARTED_LABEL, 0, &signer)
        .await
        .expect_err("a zero-credit listing must be refused");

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

/// A non-zero price passes the guard and proceeds to the (mocked-out,
/// therefore failing) domain fetch. Pins that the guard rejects ONLY
/// zero — a regression that rejected every price would fail here.
#[tokio::test]
async fn set_dpns_name_price_lets_a_non_zero_price_reach_the_network() {
    let wallet = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(Vec::new())));
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = wallet
        .set_dpns_name_price(&Identifier::from([0x01; 32]), DEPARTED_LABEL, 1, &signer)
        .await
        .expect_err("the mock SDK has no expectations, so the fetch must fail");

    assert!(
        !matches!(error, PlatformWalletError::InvalidParameter(_)),
        "a price of 1 credit must pass the zero-price guard and fail later, \
             at the network: {error:?}"
    );
}

// -----------------------------------------------------------------
// Username sync: the `DpnsFetch` each call site forwards
// -----------------------------------------------------------------

/// The identity a username sync test watches (out-of-wallet bucket, so
/// a complete fetch is allowed to drop names).
const WATCHED_IDENTITY: [u8; 32] = [0xD1; 32];

/// The label and document id of the `n`th fetched username; ids ascend
/// with `n`, as Platform returns them on the `records.identity` index.
fn fetched_username(n: u32) -> (String, Identifier) {
    let mut id = [0xE0; 32];
    id[28..].copy_from_slice(&n.to_be_bytes());
    (format!("name-{n:04}"), Identifier::from(id))
}

/// A parseable DPNS `domain` document for the `n`th fetched username.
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

/// Serves the bundled DPNS contract (nothing else), the way a host's
/// context provider does, so the username query resolves its contract
/// without a network fetch or a dump directory.
struct DpnsContractProvider(Arc<DataContract>);

impl dash_sdk::platform::ContextProvider for DpnsContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &dpp::version::PlatformVersion,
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

/// A mock SDK pinned to `version` answering the paged username query
/// for `identity_id` with pages of `page_sizes` consecutive usernames
/// (numbered from 0), each continuation keyed on the previous page's
/// last document id —
/// the exact requests `Sdk::get_all_dpns_usernames_by_identity` issues.
/// A request without an expectation fails the fetch.
async fn sdk_answering_username_pages(
    version: &'static dpp::version::PlatformVersion,
    identity_id: Identifier,
    page_sizes: &[u32],
) -> Arc<dash_sdk::Sdk> {
    let contract = Arc::new(
        dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::DPNS,
            dpp::version::PlatformVersion::latest(),
        )
        .expect("bundled DPNS contract"),
    );
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(version)
        .with_context_provider(DpnsContractProvider(Arc::clone(&contract)))
        .build()
        .expect("mock sdk");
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
            .expect("username page expectation");
    }
    Arc::new(sdk)
}

/// A wallet over `sdk` watching [`WATCHED_IDENTITY`], which already
/// carries `known` labels (a name that left it, plus the first fetched
/// one). Returns the wallet, its mirror and the identity id.
async fn wallet_watching_identity_with(
    sdk: Arc<dash_sdk::Sdk>,
    known: &[&str],
) -> (IdentityWallet, Arc<MirrorPersister>, Identifier) {
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;

    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), sdk);
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .expect("wallet info");
        info.identity_manager
            .add_out_of_wallet_identity(
                Identity::V0(IdentityV0 {
                    id: identity_id,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                &wallet.persister,
            )
            .expect("watch identity");
        info.identity_manager
            .managed_identity_mut(&identity_id)
            .expect("watched identity")
            .set_dpns_names(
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
    let wm = wallet.wallet_manager.read().await;
    wm.get_wallet_info(&wallet.wallet_id)
        .expect("wallet info")
        .identity_manager
        .managed_identity(identity_id)
        .expect("watched identity")
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect()
}

fn username_labels(range: std::ops::Range<u32>) -> Vec<String> {
    range.map(|n| fetched_username(n).0).collect()
}

/// A full page followed by a short one is the identity's whole owned
/// set: `sync_dpns_names` must forward `DpnsFetch::Complete`, so the
/// watched identity's list is replaced (the departed name drops out) in
/// a single store.
#[tokio::test]
async fn sync_dpns_names_replaces_a_watched_list_after_a_short_page() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(
        dpp::version::PlatformVersion::latest(),
        identity_id,
        &[limit, 1],
    )
    .await;
    let first = fetched_username(0).0;
    let (wallet, mirror, identity_id) =
        wallet_watching_identity_with(sdk, &["departed", &first]).await;
    let stores_before = mirror.stored_label_lists(&identity_id).len();

    let added = wallet
        .sync_dpns_names(&identity_id)
        .await
        .expect("both pages answer");

    let expected = username_labels(0..limit + 1);
    assert_eq!(added, limit, "every fetched name but the known first one");
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
    let stores = mirror.stored_label_lists(&identity_id);
    assert_eq!(
        &stores[stores_before..],
        [expected],
        "one snapshot for the whole fetch"
    );
}

/// Reaching the page budget with every page full proves nothing about
/// what lies beyond: `sync_dpns_names` must forward `DpnsFetch::Partial`,
/// so the watched identity's list only grows.
#[tokio::test]
async fn sync_dpns_names_only_grows_a_watched_list_when_the_page_budget_runs_out() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let max_pages = DPNS_USERNAMES_MAX_PAGES as u32;
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(
        dpp::version::PlatformVersion::latest(),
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
    assert_eq!(
        watched_labels(&wallet, &identity_id).await,
        expected,
        "a lower bound must not drop the name it did not see"
    );
    assert_eq!(
        mirror.stored_label_lists(&identity_id).len(),
        stores_before + 1
    );
}

/// On a platform version whose query lowering cannot continue a page
/// (protocol version <= 13), a full first page is all that is read, and
/// it is only a lower bound: the watched list only grows. Only the first
/// page has an expectation, so a continuation would fail the sync.
#[tokio::test]
async fn sync_dpns_names_only_grows_a_watched_list_after_a_full_page_on_the_v0_lowering() {
    let limit = DPNS_USERNAMES_PAGE_LIMIT;
    let v13 = dpp::version::PlatformVersion::get(13).expect("protocol version 13");
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk = sdk_answering_username_pages(v13, identity_id, &[limit]).await;
    let (wallet, _mirror, identity_id) = wallet_watching_identity_with(sdk, &["kept"]).await;

    let added = wallet
        .sync_dpns_names(&identity_id)
        .await
        .expect("only the first page is requested");

    let mut expected = vec!["kept".to_string()];
    expected.extend(username_labels(0..limit));
    assert_eq!(added, limit);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
}

/// `refresh_dpns_names` forwards the same `DpnsFetch`: a complete fetch
/// replaces a watched identity's list in one store.
#[tokio::test]
async fn refresh_dpns_names_replaces_a_watched_list_after_a_complete_fetch() {
    let identity_id = Identifier::from(WATCHED_IDENTITY);
    let sdk =
        sdk_answering_username_pages(dpp::version::PlatformVersion::latest(), identity_id, &[2])
            .await;
    let first = fetched_username(0).0;
    let (wallet, mirror, identity_id) =
        wallet_watching_identity_with(sdk, &["departed", &first]).await;
    let stores_before = mirror.stored_label_lists(&identity_id).len();

    wallet
        .refresh_dpns_names()
        .await
        .expect("refresh must succeed");

    let expected = username_labels(0..2);
    assert_eq!(watched_labels(&wallet, &identity_id).await, expected);
    assert_eq!(
        &mirror.stored_label_lists(&identity_id)[stores_before..],
        [expected]
    );
}
