//! The persistence conformance kit: one set of checks of the
//! [`PlatformWalletPersistence`] contract that every backend runs.

use std::collections::BTreeSet;
use std::fmt::{Debug, Display};
use std::sync::Arc;

use dashcore::Network;
use dpp::identity::core_script::CoreScript;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Seed;
use key_wallet::Wallet;

use crate::changeset::traits::PersistenceErrorKind;
use crate::changeset::{
    AccountRegistrationEntry, ClientStartState, PersistenceCapabilities, PlatformAddressChangeSet,
    PlatformWalletChangeSet, PlatformWalletPersistence, WalletMetadataEntry,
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

    /// Make the next `store` of `persister` fail with `kind`. `false`, the default, when the
    /// backend cannot be made to fail; the obligations about failed writes are then not checked.
    fn fail_next_write(&self, persister: &Self::Persister, kind: PersistenceErrorKind) -> bool {
        let _ = (persister, kind);
        false
    }

    /// The platform address cursor `persister` holds for `wallet_id`, which
    /// is how the kit tells whether a changeset it stored was written.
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
    fn new(seed: u8) -> Self {
        let wallet = Wallet::from_seed(
            Seed::new([seed; 64]),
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
                payout_script: Some(CoreScript::new_p2pkh([byte ^ 0xFF; 20]).to_bytes()),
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
/// stored.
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
    ) -> (PersistenceCapabilities, bool) {
        (
            persister.persistence_capabilities(),
            persister.stores_dashpay_backfill(),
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
    persister
        .store(wallet.id, wallet.write(CURSOR))
        .expect("the changeset is written");

    let persister = restart(backend, persister);
    let state = loaded(&persister);

    if !persister
        .persistence_capabilities()
        .contains(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE)
    {
        assert!(state.retained_private_contact_scan_states.is_empty());
    }
    for slice in state.wallets.values() {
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
    persister
        .store(wallet.id, wallet.registration.clone())
        .expect("the registration is written");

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
    persister
        .store(wallet.id, wallet.write(CURSOR))
        .expect("the cursor is written");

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

/// A successful store is durable.
pub fn should_make_a_store_durable<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x10);
    let persister = backend.open();
    persister
        .store(wallet.id, wallet.write(CURSOR))
        .expect("the changeset is stored");

    let persister = restart(backend, persister);
    assert_eq!(
        backend.durable_cursor(&persister, &wallet.id),
        Some(CURSOR),
        "a store that succeeded is durable"
    );
}

/// What a wallet's handle reports stored is there after a restart.
pub fn should_report_a_store_durable_only_when_it_survives_a_restart<B: ConformanceBackend>(
    backend: &B,
) {
    let wallet = FixtureWallet::new(0x15);
    let persister: Arc<dyn PlatformWalletPersistence> = Arc::new(backend.open());
    let handle = WalletPersister::new(wallet.id, Arc::clone(&persister));
    handle
        .store(wallet.write(CURSOR))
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

/// A store that failed leaves none of its changeset behind, neither at once nor with a later store.
pub fn should_keep_nothing_of_a_store_that_failed<B: ConformanceBackend>(backend: &B) {
    let later = FixtureWallet::new(0x18);
    for (seed, kind) in [
        (0x16, PersistenceErrorKind::Fatal),
        (0x17, PersistenceErrorKind::Transient),
    ] {
        let wallet = FixtureWallet::new(seed);
        let persister = backend.open();
        if !backend.fail_next_write(&persister, kind) {
            skipped(
                "a store that failed leaves nothing",
                "the backend cannot be made to fail",
            );
            return;
        }

        let failure = persister
            .store(wallet.id, wallet.write(CURSOR))
            .expect_err("the armed store fails");
        assert_eq!(failure.kind(), Some(kind));
        persister
            .store(later.id, later.write(CURSOR))
            .expect("a later store is not affected");
        persister
            .store(wallet.id, PlatformWalletChangeSet::default())
            .expect("a later store of the same wallet is not affected");

        let persister = restart(backend, persister);
        assert_eq!(backend.durable_cursor(&persister, &wallet.id), None);
        assert!(!loaded(&persister).wallets.contains_key(&wallet.id));
    }
}

/// A changeset whose store failed without being refused for good is taken when it is issued again.
pub fn should_take_a_changeset_again_after_a_transient_failure<B: ConformanceBackend>(backend: &B) {
    for (seed, kind) in [
        (0x19, PersistenceErrorKind::Transient),
        (0x1b, PersistenceErrorKind::Unsettled),
    ] {
        let wallet = FixtureWallet::new(seed);
        let persister = backend.open();
        if !backend.fail_next_write(&persister, kind) {
            skipped(
                "a changeset is taken again after a failure that may pass",
                "the backend cannot be made to fail so",
            );
            continue;
        }

        let failure = persister
            .store(wallet.id, wallet.write(CURSOR))
            .expect_err("the armed store fails");
        assert_eq!(failure.kind(), Some(kind));
        assert!(failure.is_reissuable());
        persister
            .store(wallet.id, wallet.write(CURSOR))
            .expect("the same changeset is taken");

        let persister = restart(backend, persister);
        assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
    }
}

/// Storing a changeset a second time leaves what storing it once leaves.
pub fn should_store_a_changeset_twice_as_once<B: ConformanceBackend>(backend: &B) {
    let wallet = FixtureWallet::new(0x1a);
    let persister = backend.open();
    for _ in 0..2 {
        persister
            .store(wallet.id, wallet.write(CURSOR))
            .expect("the changeset is written");
    }

    let persister = restart(backend, persister);
    assert_eq!(backend.durable_cursor(&persister, &wallet.id), Some(CURSOR));
    let state = loaded(&persister);
    if state.wallets.contains_key(&wallet.id) {
        assert!(wallet.restored_in(&state));
        assert_eq!(state.wallets.len(), 1);
    }
}

#[macro_export]
/// Make one test of every obligation of the persistence conformance kit for
/// a backend. `$backend` builds a fresh
/// [`ConformanceBackend`](crate::test_support::persistence_conformance::ConformanceBackend)
/// and is evaluated once per test. Put each use in a module of its own: the
/// tests have fixed names.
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
            should_make_a_store_durable,
            should_report_a_store_durable_only_when_it_survives_a_restart,
            should_keep_nothing_of_a_store_that_failed,
            should_take_a_changeset_again_after_a_transient_failure,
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
mod tests;
