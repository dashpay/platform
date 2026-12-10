//! The persistence conformance kit: one set of checks of the
//! [`PlatformWalletPersistence`] contract that every backend runs.
//!
//! Each `should_…` function checks one obligation of the contract against a
//! [`ConformanceBackend`], which opens the backend under test and can open it
//! again over the same storage. "Durable" always means the same thing here:
//! still there after the persister is dropped and the backend opened again.
//!
//! A backend runs the whole kit with [`persistence_conformance_tests!`](crate::persistence_conformance_tests),
//! which makes one test of each obligation. Where a backend is known to
//! differ from the contract, it says so in its [`Expectations`] and the kit
//! pins that behaviour instead of failing; an obligation that does not apply
//! to a backend (it keeps no buffer, it cannot be made to fail) returns
//! without asserting, saying why on stderr.
//!
//! What the kit does not cover: obligations of an FFI host (its rollback, its
//! upserts), the ban on re-entry, concurrent flushes, and the changeset kinds
//! not listed in [`Kind`].

use std::collections::BTreeSet;
use std::fmt::{Debug, Display};
use std::sync::Arc;

use dashcore::Network;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Wallet;

use crate::changeset::traits::{PersistenceErrorKind, StoreAndCommitError};
use crate::changeset::{
    AccountRegistrationEntry, ClientStartState, PersistenceCapabilities, PersistenceError,
    PlatformAddressChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
    WalletMetadataEntry,
};
use crate::masternode::{PlatformKeySnapshot, TrackedMasternode, TrackedMasternodeSnapshot};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

/// A platform address sync cursor: the height the next pass catches up from,
/// the time of the last scan, and the last block with recent changes.
pub type Cursor = (u64, u64, u64);

/// The backend under test.
pub trait ConformanceBackend {
    /// The persister the backend hands out.
    type Persister: PlatformWalletPersistence + 'static;

    /// Open the backend over its storage. The kit drops the persister it
    /// holds before it calls this again, and takes the second call for a
    /// restart: what the new persister reads is what was durable.
    fn open(&self) -> Self::Persister;

    /// Where this backend is known to differ from the contract. Empty for a
    /// backend that keeps all of it.
    fn expectations(&self) -> Expectations {
        Expectations::default()
    }

    /// Make the next write of `persister` to its storage fail with `kind`:
    /// the next `flush`, or the next `store` of a backend that writes in it.
    /// `false`, the default, when the backend cannot be made to fail; the
    /// obligations about failed writes are then not checked.
    fn fail_next_write(&self, persister: &Self::Persister, kind: PersistenceErrorKind) -> bool {
        let _ = (persister, kind);
        false
    }

    /// The platform address cursor `persister` holds for `wallet_id`, which
    /// is how the kit tells whether a changeset it stored was written. The
    /// default reads it from `load`; a persister that keeps changesets
    /// without rebuilding a start state from them answers from what it kept.
    fn durable_cursor(&self, persister: &Self::Persister, wallet_id: &WalletId) -> Option<Cursor> {
        cursor_in(&loaded(persister), wallet_id)
    }
}

/// A kind of record the kit stores and reads back after a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A wallet's registration: its network, birth height and accounts.
    Wallet,
    /// A wallet's platform address sync cursor.
    PlatformAddressCursor,
    /// The tracked masternode set of a network.
    TrackedMasternodes,
}

impl Kind {
    /// The capabilities a backend attests when it restores this kind.
    pub fn required(self) -> PersistenceCapabilities {
        match self {
            // The cursor has no bit of its own: it comes back with the
            // wallet it belongs to.
            Kind::Wallet | Kind::PlatformAddressCursor => PersistenceCapabilities::WALLET_RESTORE,
            Kind::TrackedMasternodes => PersistenceCapabilities::TRACKED_MASTERNODES,
        }
    }
}

/// Known differences between a backend and the contract, pinned so that the
/// kit fails when the backend's behaviour changes in either direction. Every
/// entry is a finding to resolve, not a licence.
#[derive(Debug, Clone, Copy, Default)]
pub struct Expectations {
    /// Kinds the backend restores although it does not attest their
    /// capabilities.
    pub restored_without_attestation: &'static [Kind],
    /// Kinds whose capabilities the backend attests although it does not
    /// restore them.
    pub attested_without_restore: &'static [Kind],
}

const BIRTH_HEIGHT: u32 = 7;
const CURSOR: Cursor = (1_101, 1_700_000_100, 1_100);

struct FixtureWallet {
    id: WalletId,
    registration: PlatformWalletChangeSet,
    accounts: BTreeSet<String>,
}

impl FixtureWallet {
    /// A testnet wallet with the default accounts, a different one per
    /// `seed`.
    fn new(seed: u8) -> Self {
        let wallet = Wallet::from_seed_bytes(
            [seed; 64],
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("a wallet from the fixture seed");
        let manifest: Vec<AccountRegistrationEntry> = wallet
            .accounts
            .all_accounts()
            .into_iter()
            .map(|account| AccountRegistrationEntry {
                account_type: account.account_type,
                account_xpub: account.account_xpub,
            })
            .collect();
        let accounts = manifest
            .iter()
            .map(|entry| account_key(&entry.account_type, &entry.account_xpub))
            .collect();
        let registration = PlatformWalletChangeSet {
            wallet_metadata: Some(WalletMetadataEntry {
                network: Network::Testnet,
                wallet_group_id: wallet.wallet_id,
                birth_height: BIRTH_HEIGHT,
            }),
            account_registrations: manifest,
            ..Default::default()
        };
        Self {
            id: wallet.wallet_id,
            registration,
            accounts,
        }
    }

    /// The wallet's registration with `cursor`: a changeset of more than one
    /// kind, which a backend that wrote half of it would show.
    fn write(&self, cursor: Cursor) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            platform_addresses: Some(PlatformAddressChangeSet {
                sync_height: Some(cursor.0),
                sync_timestamp: Some(cursor.1),
                last_known_recent_block: Some(cursor.2),
                ..Default::default()
            }),
            ..self.registration.clone()
        }
    }

    /// Whether `state` holds this wallet as it was registered. Panics when it
    /// holds it differently: that is never a known difference.
    fn restored_in(&self, state: &ClientStartState) -> bool {
        let Some(slice) = state.wallets.get(&self.id) else {
            return false;
        };
        assert_eq!(slice.wallet.network, Network::Testnet);
        assert_eq!(slice.wallet_info.metadata.birth_height, BIRTH_HEIGHT);
        let accounts: BTreeSet<String> = slice
            .wallet
            .accounts
            .all_accounts()
            .into_iter()
            .map(|account| account_key(&account.account_type, &account.account_xpub))
            .collect();
        assert_eq!(
            accounts, self.accounts,
            "the wallet's accounts and their extended public keys"
        );
        true
    }
}

/// An account as the kit compares it: its type and the extended public key
/// its addresses derive from.
fn account_key(account_type: &impl Debug, account_xpub: &impl Display) -> String {
    format!("{account_type:?} {account_xpub}")
}

fn tracked_masternode(byte: u8, label: &str) -> TrackedMasternode {
    TrackedMasternode {
        pro_tx_hash: [byte; 32],
        label: Some(label.to_string()),
        added_at: u64::from(byte),
        snapshot: TrackedMasternodeSnapshot {
            platform: Some(PlatformKeySnapshot {
                owner_key_hash: Some([byte; 20]),
                payout_key_hash: Some([byte ^ 0xFF; 20]),
                operator_payout_key_hash: None,
                owner_identity_balance: Some(1_000 + u64::from(byte)),
            }),
            ever_listed: true,
            ..Default::default()
        },
    }
}

fn loaded<P: PlatformWalletPersistence>(persister: &P) -> ClientStartState {
    persister.load().expect("the backend loads")
}

fn cursor_in(state: &ClientStartState, wallet_id: &WalletId) -> Option<Cursor> {
    state.platform_addresses.get(wallet_id).map(|addresses| {
        (
            addresses.sync_height,
            addresses.sync_timestamp,
            addresses.last_known_recent_block,
        )
    })
}

/// The cursor a list of committed changesets leaves, each part the last one
/// stored. For a [`ConformanceBackend::durable_cursor`] that answers from the
/// changesets a persister kept.
pub fn cursor_of(changesets: &[PlatformWalletChangeSet]) -> Option<Cursor> {
    let mut cursor = None;
    for addresses in changesets
        .iter()
        .filter_map(|changeset| changeset.platform_addresses.as_ref())
    {
        if addresses.sync_height.is_none()
            && addresses.sync_timestamp.is_none()
            && addresses.last_known_recent_block.is_none()
        {
            continue;
        }
        let (height, timestamp, recent) = cursor.unwrap_or_default();
        cursor = Some((
            addresses.sync_height.unwrap_or(height),
            addresses.sync_timestamp.unwrap_or(timestamp),
            addresses.last_known_recent_block.unwrap_or(recent),
        ));
    }
    cursor
}

fn restart<B: ConformanceBackend>(backend: &B, persister: B::Persister) -> B::Persister {
    drop(persister);
    backend.open()
}

fn skipped(obligation: &str, why: &str) {
    eprintln!("persistence conformance: `{obligation}` is not checked: {why}");
}

/// Store `changeset` and ask for it to be written: the store alone for a
/// backend that commits inline, the store and a flush otherwise.
fn write<P: PlatformWalletPersistence>(
    persister: &P,
    wallet_id: WalletId,
    changeset: PlatformWalletChangeSet,
) -> Result<(), PersistenceError> {
    persister.store(wallet_id, changeset)?;
    if persister.store_commits_inline() {
        return Ok(());
    }
    persister.flush(wallet_id)
}

/// Whether the backend restores `kind` after a restart, checked against what
/// it attests and what it is known to do otherwise.
fn check_round_trip<B: ConformanceBackend>(
    backend: &B,
    persister: &B::Persister,
    kind: Kind,
    restored: bool,
) {
    let attested = persister
        .persistence_capabilities()
        .contains(kind.required());
    let expectations = backend.expectations();
    let expected = if attested {
        !expectations.attested_without_restore.contains(&kind)
    } else {
        expectations.restored_without_attestation.contains(&kind)
    };
    assert_eq!(
        restored, expected,
        "{kind:?} restored after a restart: the backend attests its capabilities: {attested}"
    );
}

/// The capability mask names only declared bits, and the mask and the other
/// attestations are the same after a restart.
pub fn should_attest_only_declared_capabilities_and_the_same_after_a_restart<
    B: ConformanceBackend,
>(
    backend: &B,
) {
    fn attestations<P: PlatformWalletPersistence>(
        persister: &P,
    ) -> (PersistenceCapabilities, [bool; 4]) {
        (
            persister.persistence_capabilities(),
            [
                persister.store_commits_inline(),
                persister.offers_store_and_commit(),
                persister.store_transient_is_reissuable(),
                persister.stores_dashpay_backfill(),
            ],
        )
    }

    let persister = backend.open();
    let before = attestations(&persister);
    assert_eq!(
        before.0.names().len(),
        before.0.bits().count_ones() as usize,
        "every attested bit is a declared capability"
    );
    assert_eq!(attestations(&persister), before);

    let persister = restart(backend, persister);
    assert_eq!(attestations(&persister), before);
}

/// The capabilities that are honoured only together are attested together.
pub fn should_attest_capabilities_that_depend_on_atomic_changesets_only_with_it<
    B: ConformanceBackend,
>(
    backend: &B,
) {
    let persister = backend.open();
    let capabilities = persister.persistence_capabilities();
    let atomic = capabilities.contains(PersistenceCapabilities::ATOMIC_CHANGESETS);

    if capabilities.contains(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE) {
        assert!(
            atomic,
            "the private contact request scan state is attested without atomic changesets"
        );
    }
    if persister.store_transient_is_reissuable() {
        assert!(
            atomic,
            "a store is attested reissuable after a transient failure without atomic changesets"
        );
    }
}

/// A backend that has stored nothing loads an empty start state.
pub fn should_load_an_empty_state_from_a_fresh_store<B: ConformanceBackend>(backend: &B) {
    let persister = backend.open();
    assert!(loaded(&persister).is_empty());
}

/// What the backend does not restore comes back empty, as the start state
/// documents it.
pub fn should_leave_what_it_does_not_restore_empty<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x06);
    let persister = backend.open();
    write(&persister, wallet.id, wallet.write(CURSOR)).expect("the changeset is written");

    let persister = restart(backend, persister);
    let state = loaded(&persister);

    if !persister
        .persistence_capabilities()
        .contains(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE)
    {
        assert!(state.retained_private_contact_scan_states.is_empty());
    }
    for slice in state.wallets.values() {
        // Nothing stored here wrote one of these.
        assert!(slice.unconfirmed_outgoing_txs.is_empty());
        assert!(slice.funding_issuance_floors.is_empty());
        assert!(slice.dashpay_backfill.is_empty());
    }
}

/// A wallet's registration comes back after a restart exactly when the
/// backend attests that it restores wallets.
pub fn should_restore_the_wallet_when_it_attests_it<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x07);
    let persister = backend.open();
    write(&persister, wallet.id, wallet.registration.clone()).expect("the registration is written");

    let persister = restart(backend, persister);
    let restored = wallet.restored_in(&loaded(&persister));

    check_round_trip(backend, &persister, Kind::Wallet, restored);
}

/// A wallet's platform address cursor comes back after a restart, as it was
/// given, exactly when the backend attests that it restores wallets.
pub fn should_restore_the_platform_address_cursor_when_it_attests_it<B: ConformanceBackend>(
    backend: &B,
) {
    let wallet = FixtureWallet::new(0x08);
    let persister = backend.open();
    write(&persister, wallet.id, wallet.write(CURSOR)).expect("the cursor is written");

    let persister = restart(backend, persister);
    let found = cursor_in(&loaded(&persister), &wallet.id);

    if let Some(found) = found {
        assert_eq!(found, CURSOR, "a restored cursor is the one stored");
    }
    check_round_trip(
        backend,
        &persister,
        Kind::PlatformAddressCursor,
        found.is_some(),
    );
}

/// The tracked masternode set comes back after a restart exactly when the
/// backend attests it, and a second set replaces the first as a whole.
pub fn should_restore_the_tracked_masternodes_when_it_attests_them<B: ConformanceBackend>(
    backend: &B,
) {
    let network = Network::Testnet;
    let kept = tracked_masternode(1, "renamed");
    let persister = backend.open();
    persister
        .persist_tracked_masternodes(
            network,
            &[
                tracked_masternode(1, "first"),
                tracked_masternode(2, "second"),
            ],
        )
        .expect("the first set is persisted");
    persister
        .persist_tracked_masternodes(network, std::slice::from_ref(&kept))
        .expect("the second set is persisted");

    let persister = restart(backend, persister);
    let found = persister
        .load_tracked_masternodes(network)
        .expect("the tracked masternodes load");

    if !found.is_empty() {
        assert_eq!(found, vec![kept], "the second set replaced the first");
    }
    check_round_trip(
        backend,
        &persister,
        Kind::TrackedMasternodes,
        !found.is_empty(),
    );
}

/// A successful store is durable before any flush when the backend says its
/// stores commit inline. When it does not say so, the store is durable after
/// the flush at the latest.
pub fn should_make_a_store_durable_when_it_says_it_does<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x10);
    let persister = backend.open();
    let inline = persister.store_commits_inline();
    persister
        .store(wallet.id, wallet.write(CURSOR))
        .expect("the changeset is stored");

    let persister = restart(backend, persister);
    let found = backend.durable_cursor(&persister, &wallet.id);
    if inline {
        assert_eq!(
            found,
            Some(CURSOR),
            "a store that commits inline is durable without a flush"
        );
        return;
    }
    // A backend that does not say so may still write at once: only the
    // flush is owed.
    assert!(
        found.is_none() || found == Some(CURSOR),
        "what is durable before a flush is what was stored"
    );

    persister
        .store(wallet.id, wallet.write(CURSOR))
        .expect("the changeset is stored again");
    persister.flush(wallet.id).expect("the buffer is flushed");
    let persister = restart(backend, persister);
    assert_eq!(
        backend.durable_cursor(&persister, &wallet.id),
        Some(CURSOR),
        "a flushed store is durable"
    );
}

/// A flush with nothing buffered succeeds, and a flush of one wallet neither
/// writes nor drops what another wallet has buffered.
pub fn should_flush_one_wallet_without_another<B: ConformanceBackend>(backend: &B) {
    let flushed = FixtureWallet::new(0x12);
    let left = FixtureWallet::new(0x13);
    let persister = backend.open();
    persister
        .flush(flushed.id)
        .expect("a flush with nothing buffered succeeds");

    if persister.store_commits_inline() {
        skipped(
            "a flush of one wallet writes nothing of another",
            "the backend's stores commit inline",
        );
        return;
    }
    for wallet in [&flushed, &left] {
        persister
            .store(wallet.id, wallet.write(CURSOR))
            .expect("the changeset is stored");
    }
    // A backend may write a store at once without saying so, and then has
    // no buffer for the flush to leave alone.
    let buffers = backend.durable_cursor(&persister, &left.id).is_none();
    persister.flush(flushed.id).expect("one wallet is flushed");
    assert_eq!(
        backend.durable_cursor(&persister, &flushed.id),
        Some(CURSOR),
        "a flush that returned wrote its wallet"
    );
    if buffers {
        assert_eq!(
            backend.durable_cursor(&persister, &left.id),
            None,
            "the flush of one wallet wrote what another had buffered"
        );
    }
    persister.flush(left.id).expect("the other is flushed");

    let persister = restart(backend, persister);
    assert_eq!(
        backend.durable_cursor(&persister, &flushed.id),
        Some(CURSOR)
    );
    assert_eq!(
        backend.durable_cursor(&persister, &left.id),
        Some(CURSOR),
        "the flush of one wallet dropped what another had buffered"
    );
}

/// `store_and_commit` leaves the changeset durable when the backend offers
/// the step, and refuses it without staging anything when it does not.
pub fn should_answer_for_the_one_step_commit_as_it_attests<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x14);
    let persister = backend.open();
    let offered = persister.offers_store_and_commit();
    let outcome = persister.store_and_commit(wallet.id, wallet.write(CURSOR));

    if offered {
        outcome.expect("the offered step commits the changeset");
    } else {
        assert!(
            matches!(outcome, Err(StoreAndCommitError::NotStaged(_))),
            "a step that is not offered refuses the changeset before staging it"
        );
        persister
            .flush(wallet.id)
            .expect("a flush after the refusal succeeds");
    }

    let persister = restart(backend, persister);
    assert_eq!(
        backend.durable_cursor(&persister, &wallet.id),
        offered.then_some(CURSOR)
    );
}

/// What `WalletPersister::store_durably` reports durable is there after a
/// restart, whichever way the backend makes a store durable.
pub fn should_report_a_store_durable_only_when_it_survives_a_restart<B: ConformanceBackend>(
    backend: &B,
) {
    let wallet = FixtureWallet::new(0x15);
    let persister: Arc<dyn PlatformWalletPersistence> = Arc::new(backend.open());
    let handle = WalletPersister::new(wallet.id, Arc::clone(&persister));
    handle
        .store_durably(wallet.write(CURSOR))
        .expect("the changeset is reported durable");
    drop(handle);
    drop(persister);

    let persister = backend.open();
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
    let restores_wallets = persister
        .persistence_capabilities()
        .contains(Kind::Wallet.required())
        && !backend
            .expectations()
            .attested_without_restore
            .contains(&Kind::Wallet);
    if restores_wallets {
        assert!(
            wallet.restored_in(&loaded(&persister)),
            "the wallet stored with the cursor is durable too"
        );
    }
}

/// A write that failed for good leaves none of its changeset behind, neither
/// at once nor at a later flush, and a backend that counts the buffers it
/// drops counts this one.
pub fn should_keep_nothing_of_a_write_that_failed_for_good<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x16);
    let persister = backend.open();
    if !backend.fail_next_write(&persister, PersistenceErrorKind::Fatal) {
        skipped(
            "a write that failed for good leaves nothing",
            "the backend cannot be made to fail",
        );
        return;
    }
    let dropped_before = persister.buffered_writes_dropped(wallet.id);

    let failure =
        write(&persister, wallet.id, wallet.write(CURSOR)).expect_err("the armed write fails");
    assert_ne!(failure.kind(), Some(PersistenceErrorKind::Transient));
    persister
        .flush(wallet.id)
        .expect("a flush after the buffer was dropped has nothing to write");
    if let (Some(before), Some(after)) =
        (dropped_before, persister.buffered_writes_dropped(wallet.id))
    {
        assert!(after > before, "the dropped buffer is counted");
    }

    let persister = restart(backend, persister);
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), None);
    assert!(!loaded(&persister).wallets.contains_key(&wallet.id));
}

/// A backend that does not take a changeset again after a transient failure
/// keeps it: the next flush writes it.
pub fn should_keep_a_write_that_failed_transiently_for_the_next_flush<B: ConformanceBackend>(
    backend: &B,
) {
    let wallet = FixtureWallet::new(0x17);
    let persister = backend.open();
    if persister.store_transient_is_reissuable() {
        skipped(
            "a transiently failed write is kept for the next flush",
            "the backend takes the changeset again instead",
        );
        return;
    }
    if !backend.fail_next_write(&persister, PersistenceErrorKind::Transient) {
        skipped(
            "a transiently failed write is kept for the next flush",
            "the backend cannot be made to fail",
        );
        return;
    }

    let failure =
        write(&persister, wallet.id, wallet.write(CURSOR)).expect_err("the armed write fails");
    assert_eq!(failure.kind(), Some(PersistenceErrorKind::Transient));
    persister
        .flush(wallet.id)
        .expect("the next flush writes what was kept");

    let persister = restart(backend, persister);
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
}

/// A backend that attests a store may be issued again after a transient
/// failure takes the same changeset again.
pub fn should_take_a_changeset_again_after_a_transient_store_failure<B: ConformanceBackend>(
    backend: &B,
) {
    let wallet = FixtureWallet::new(0x18);
    let persister = backend.open();
    if !persister.store_transient_is_reissuable() {
        skipped(
            "a changeset is taken again after a transient store failure",
            "the backend does not attest it",
        );
        return;
    }
    if !backend.fail_next_write(&persister, PersistenceErrorKind::Transient) {
        skipped(
            "a changeset is taken again after a transient store failure",
            "the backend cannot be made to fail",
        );
        return;
    }

    let failure =
        write(&persister, wallet.id, wallet.write(CURSOR)).expect_err("the armed write fails");
    assert_eq!(failure.kind(), Some(PersistenceErrorKind::Transient));
    write(&persister, wallet.id, wallet.write(CURSOR)).expect("the same changeset is taken");

    let persister = restart(backend, persister);
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
}

/// Storing a changeset a second time leaves what storing it once leaves.
pub fn should_store_a_changeset_twice_as_once<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x19);
    let persister = backend.open();
    for _ in 0..2 {
        write(&persister, wallet.id, wallet.write(CURSOR)).expect("the changeset is written");
    }

    let persister = restart(backend, persister);
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
    let state = loaded(&persister);
    if state.wallets.contains_key(&wallet.id) {
        assert!(wallet.restored_in(&state));
        assert_eq!(state.wallets.len(), 1);
    }
}

/// Make one test of every obligation of the persistence conformance kit for
/// a backend. `$backend` builds a fresh
/// [`ConformanceBackend`](crate::test_support::persistence_conformance::ConformanceBackend)
/// and is evaluated once per test. Put each use in a module of its own: the
/// tests have fixed names.
#[macro_export]
macro_rules! persistence_conformance_tests {
    ($backend:expr) => {
        $crate::persistence_conformance_tests!(@each $backend;
            should_attest_only_declared_capabilities_and_the_same_after_a_restart,
            should_attest_capabilities_that_depend_on_atomic_changesets_only_with_it,
            should_load_an_empty_state_from_a_fresh_store,
            should_leave_what_it_does_not_restore_empty,
            should_restore_the_wallet_when_it_attests_it,
            should_restore_the_platform_address_cursor_when_it_attests_it,
            should_restore_the_tracked_masternodes_when_it_attests_them,
            should_make_a_store_durable_when_it_says_it_does,
            should_flush_one_wallet_without_another,
            should_answer_for_the_one_step_commit_as_it_attests,
            should_report_a_store_durable_only_when_it_survives_a_restart,
            should_keep_nothing_of_a_write_that_failed_for_good,
            should_keep_a_write_that_failed_transiently_for_the_next_flush,
            should_take_a_changeset_again_after_a_transient_store_failure,
            should_store_a_changeset_twice_as_once,
        );
    };
    (@each $backend:expr; $($obligation:ident),* $(,)?) => {
        $(
            #[test]
            fn $obligation() {
                $crate::test_support::persistence_conformance::$obligation(&$backend);
            }
        )*
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{GatedPersister, RecordingPersister, RecordingStore};

    /// A [`RecordingPersister`] shaped by `shape`, over one store for the
    /// life of the backend.
    struct Recording {
        store: Arc<RecordingStore>,
        shape: fn(RecordingPersister) -> RecordingPersister,
    }

    impl Recording {
        fn shaped(shape: fn(RecordingPersister) -> RecordingPersister) -> Self {
            Self {
                store: Arc::default(),
                shape,
            }
        }
    }

    impl ConformanceBackend for Recording {
        type Persister = RecordingPersister;

        fn open(&self) -> RecordingPersister {
            (self.shape)(RecordingPersister::over(Arc::clone(&self.store)))
        }

        fn fail_next_write(
            &self,
            persister: &RecordingPersister,
            kind: PersistenceErrorKind,
        ) -> bool {
            persister.fail_next_write(kind);
            true
        }

        fn durable_cursor(
            &self,
            persister: &RecordingPersister,
            wallet_id: &WalletId,
        ) -> Option<Cursor> {
            cursor_of(&persister.committed(wallet_id))
        }
    }

    /// A buffering [`RecordingPersister`] behind an open gate.
    struct Gated(Recording);

    impl ConformanceBackend for Gated {
        type Persister = GatedPersister<RecordingPersister>;

        fn open(&self) -> Self::Persister {
            GatedPersister::new(self.0.open())
        }

        fn fail_next_write(&self, persister: &Self::Persister, kind: PersistenceErrorKind) -> bool {
            self.0.fail_next_write(persister.inner(), kind)
        }

        fn durable_cursor(
            &self,
            persister: &Self::Persister,
            wallet_id: &WalletId,
        ) -> Option<Cursor> {
            self.0.durable_cursor(persister.inner(), wallet_id)
        }
    }

    mod buffering {
        use super::*;
        crate::persistence_conformance_tests!(Recording::shaped(|persister| persister));
    }

    mod committing_inline {
        use super::*;
        crate::persistence_conformance_tests!(Recording::shaped(
            RecordingPersister::committing_inline
        ));
    }

    mod offering_the_one_step_commit {
        use super::*;
        crate::persistence_conformance_tests!(Recording::shaped(
            RecordingPersister::offering_store_and_commit
        ));
    }

    mod committing_inline_and_offering_the_step {
        use super::*;
        crate::persistence_conformance_tests!(Recording::shaped(|persister| persister
            .committing_inline()
            .offering_store_and_commit()));
    }

    mod reissuing_a_store_after_a_transient_failure {
        use super::*;
        crate::persistence_conformance_tests!(Recording::shaped(
            RecordingPersister::reissuing_a_store_after_a_transient_failure
        ));
    }

    mod gated {
        use super::*;
        crate::persistence_conformance_tests!(Gated(Recording::shaped(|persister| persister)));
    }

    /// A persister that says its stores commit inline and buffers them: the
    /// kit has to catch it, or it checks nothing.
    struct ClaimsInline(RecordingPersister);

    impl PlatformWalletPersistence for ClaimsInline {
        fn store_commits_inline(&self) -> bool {
            true
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.store(wallet_id, changeset)
        }

        fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.0.flush(wallet_id)
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.0.load()
        }
    }

    struct Lying(Arc<RecordingStore>);

    impl ConformanceBackend for Lying {
        type Persister = ClaimsInline;

        fn open(&self) -> ClaimsInline {
            ClaimsInline(RecordingPersister::over(Arc::clone(&self.0)))
        }

        fn durable_cursor(&self, persister: &ClaimsInline, wallet_id: &WalletId) -> Option<Cursor> {
            cursor_of(&persister.0.committed(wallet_id))
        }
    }

    #[test]
    #[should_panic(expected = "a store that commits inline is durable without a flush")]
    fn should_fail_a_backend_that_buffers_a_store_it_says_it_commits() {
        should_make_a_store_durable_when_it_says_it_does(&Lying(Arc::default()));
    }

    #[test]
    #[should_panic(expected = "TrackedMasternodes restored after a restart")]
    fn should_fail_a_backend_that_attests_a_kind_it_does_not_restore() {
        should_restore_the_tracked_masternodes_when_it_attests_them(&Recording::shaped(
            |persister| persister.attesting(PersistenceCapabilities::TRACKED_MASTERNODES),
        ));
    }
}
