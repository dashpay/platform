//! Shared test kit for `wallet/shielded` unit tests.
//!
//! Centralizes temp-dir file-backed stores, coordinators, keysets, synthetic
//! and real Orchard notes, redrives, activity rows, encrypted chunks, and
//! re-exports of the crate-wide test doubles and persisters.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dash_sdk::Sdk;
use dashcore::Network;
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note, NoteValue, RandomSeed, Rho};
use tempfile::TempDir;

use super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use super::coordinator::NetworkShieldedCoordinator;
use super::file_store::FileBackedShieldedStore;
use super::keys::OrchardKeySet;
use super::store::{PendingRedrive, ShieldedNote, SubwalletId};
use crate::wallet::platform_wallet::WalletId;

pub(crate) use crate::test_support::doubles::{
    mock_testnet_sdk, NoopEventHandler, UnreachableProver,
};
pub(crate) use crate::test_support::persisters::{GatedPersister, RecordingPersister};

/// Default test seed shared across shielded unit tests.
pub(crate) const TEST_SEED: [u8; 64] = [0x42; 64];

/// Self-contained shielded test environment backed by a `TempDir`.
pub(crate) struct TestShieldedEnv {
    pub(crate) dir: TempDir,
    pub(crate) db_path: PathBuf,
    pub(crate) sdk: Arc<Sdk>,
    pub(crate) coordinator: Arc<NetworkShieldedCoordinator>,
    pub(crate) keys: OrchardKeySet,
    pub(crate) wallet_id: WalletId,
    pub(crate) subwallet_id: SubwalletId,
}

impl TestShieldedEnv {
    /// Build a testnet environment with `TEST_SEED` and wallet `[0x11; 32]`.
    pub(crate) fn new() -> Self {
        Self::with_sdk(Arc::new(mock_testnet_sdk()), Network::Testnet, &TEST_SEED)
    }

    /// Build an environment on `network` with a custom `sdk` and `seed`.
    pub(crate) fn with_sdk(sdk: Arc<Sdk>, network: Network, seed: &[u8]) -> Self {
        let dir = tempfile::tempdir().expect("tempdir for TestShieldedEnv");
        let db_path = dir.path().join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&sdk),
            network,
            db_path.clone(),
            store,
        ));
        let keys = OrchardKeySet::from_seed(seed, network, 0).expect("derive test keyset");
        let wallet_id = [0x11; 32];
        let subwallet_id = SubwalletId::new(wallet_id, 0);
        Self {
            dir,
            db_path,
            sdk,
            coordinator,
            keys,
            wallet_id,
            subwallet_id,
        }
    }
}

/// Open a `FileBackedShieldedStore` at `dir/tree.sqlite` with retention 100.
pub(crate) fn open_file_store(dir: &Path) -> FileBackedShieldedStore {
    FileBackedShieldedStore::open_path(dir.join("tree.sqlite"), 100).expect("open file store")
}

/// Derive a deterministic testnet `OrchardKeySet` for `(seed_byte, account)`.
pub(crate) fn test_keys(seed_byte: u8, account: u32) -> OrchardKeySet {
    OrchardKeySet::from_seed(&[seed_byte; 32], Network::Testnet, account).expect("derive keyset")
}

/// Build a synthetic unspent `ShieldedNote` with deterministic fields.
pub(crate) fn note(position: u64, value: u64, tag: u8) -> ShieldedNote {
    let mut cmx = [tag; 32];
    cmx[0..8].copy_from_slice(&position.to_le_bytes());
    let mut nullifier = [tag.wrapping_add(1); 32];
    nullifier[0..8].copy_from_slice(&position.to_le_bytes());
    ShieldedNote {
        position,
        cmx,
        nullifier,
        block_height: 100,
        is_spent: false,
        value,
        note_data: vec![0u8; 115],
    }
}

/// Build a real, deserializable Orchard `ShieldedNote` for `keys` at `position` worth `value`.
///
/// `note_data` matches `deserialize_note`'s 115-byte layout and `cmx` is the
/// note's true extracted commitment so tree witnesses validate against it.
pub(crate) fn real_note(
    keys: &OrchardKeySet,
    position: u64,
    value: u64,
    block_height: u64,
) -> ShieldedNote {
    let seed_offset = u16::try_from(position % 60_000).unwrap_or(0) + 1;
    let rho = (seed_offset..=u16::MAX)
        .find_map(|n| {
            let mut b = [0u8; 32];
            b[0..2].copy_from_slice(&n.to_le_bytes());
            Rho::from_bytes(&b).into_option()
        })
        .expect("canonical rho");
    let rseed = (seed_offset..=u16::MAX)
        .find_map(|m| {
            let mut b = [0u8; 32];
            b[2..4].copy_from_slice(&m.to_le_bytes());
            RandomSeed::from_bytes(b, &rho).into_option()
        })
        .expect("canonical rseed");

    let orchard_note =
        Note::from_parts(keys.default_address, NoteValue::from_raw(value), rho, rseed)
            .into_option()
            .expect("valid note");
    let cmx = ExtractedNoteCommitment::from(orchard_note.commitment()).to_bytes();
    let nullifier = orchard_note.nullifier(&keys.full_viewing_key).to_bytes();

    let mut note_data = Vec::with_capacity(115);
    note_data.extend_from_slice(&orchard_note.recipient().to_raw_address_bytes());
    note_data.extend_from_slice(&orchard_note.value().inner().to_le_bytes());
    note_data.extend_from_slice(&orchard_note.rho().to_bytes());
    note_data.extend_from_slice(orchard_note.rseed().as_bytes());

    ShieldedNote {
        position,
        cmx,
        nullifier,
        block_height,
        is_spent: false,
        value,
        note_data,
    }
}

/// Build a minimal `PendingRedrive` record for tests.
pub(crate) fn redrive(
    activity_id: [u8; 32],
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    st_bytes: Vec<u8>,
) -> PendingRedrive {
    PendingRedrive {
        activity_id,
        anchor,
        nullifiers,
        st_bytes,
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    }
}

/// Build a minimal `ShieldedActivityEntry` for tests.
pub(crate) fn activity(
    id: [u8; 32],
    direction: ShieldedDirection,
    kind: ShieldedActivityKind,
    amount: u64,
    status: ShieldedActivityStatus,
) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id,
        kind,
        direction,
        amount,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status,
        created_at_ms: 0,
        min_note_position: None,
        note_cmxs: Vec::new(),
        spent_nullifiers: Vec::new(),
    }
}

/// Build a serialized chunk of `(cmx, nullifier, encrypted_note)` tuples for sync tests.
pub(crate) fn chunk(entries: &[([u8; 32], [u8; 32], Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (cmx, nf, enc) in entries {
        out.extend_from_slice(cmx);
        out.extend_from_slice(nf);
        out.extend_from_slice(enc);
    }
    out
}
