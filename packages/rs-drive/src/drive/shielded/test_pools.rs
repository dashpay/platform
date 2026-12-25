//! A drive with the credit pool and a token's pool, for the tests of the methods that take the
//! path of either. Both are in one state, so a method that reads the wrong one gives the wrong
//! answer.

use crate::drive::shielded::paths::{shielded_credit_pool_path_vec, token_shielded_pool_path_vec};
use crate::drive::Drive;
use crate::fees::op::LowLevelDriveOperation;
use crate::state_transition_action::shielded::ShieldedActionNote;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::version::PlatformVersion;

/// The token that has a pool.
pub(super) const TOKEN_ID: [u8; 32] = [7; 32];

/// One of the two pools.
#[derive(Debug, Clone, Copy)]
pub(super) enum Pool {
    Credit,
    Token,
}

impl Pool {
    pub(super) const BOTH: [Self; 2] = [Self::Credit, Self::Token];

    /// The path of the pool.
    pub(super) fn path(self) -> Vec<Vec<u8>> {
        match self {
            Self::Credit => shielded_credit_pool_path_vec(),
            Self::Token => token_shielded_pool_path_vec(TOKEN_ID),
        }
    }

    /// The path of the tree the pool keeps at `key`.
    pub(super) fn tree_path(self, key: u8) -> Vec<Vec<u8>> {
        let mut path = self.path();
        path.push(vec![key]);
        path
    }

    /// Appends `note` to the pool.
    pub(super) fn append_note(self, drive: &Drive, note: &ShieldedActionNote) {
        let ShieldedActionNote {
            nullifier,
            cmx,
            cv_net,
            encrypted_note,
        } = note.clone();
        let platform_version = PlatformVersion::latest();
        apply(
            drive,
            match self {
                Self::Credit => {
                    Drive::insert_note_op(nullifier, cmx, cv_net, encrypted_note, platform_version)
                }
                Self::Token => Drive::insert_token_pool_note_op(
                    TOKEN_ID,
                    nullifier,
                    cmx,
                    cv_net,
                    encrypted_note,
                    platform_version,
                ),
            }
            .expect("expected the note operation"),
        );
    }

    /// Records the anchor of the pool as the end of the block at `height` does.
    pub(super) fn record_anchor(self, drive: &Drive, height: u64) {
        let platform_version = PlatformVersion::latest();
        let transaction = drive.grove.start_transaction();
        match self {
            Self::Credit => {
                drive.record_shielded_pool_anchor_if_changed(height, &transaction, platform_version)
            }
            Self::Token => drive.record_token_shielded_pool_anchor_if_changed(
                TOKEN_ID,
                height,
                &transaction,
                platform_version,
            ),
        }
        .expect("expected the anchor to be recorded");
        drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected the anchor to be committed");
    }
}

pub(super) fn drive_with_pools() -> Drive {
    let drive = setup_drive_with_initial_state_structure(None);
    let operations = drive
        .create_token_shielded_pool_trees_operations(
            TOKEN_ID,
            false,
            &mut None,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected the pool tree operations");
    apply(&drive, operations);
    drive
}

pub(super) fn apply(drive: &Drive, operations: Vec<LowLevelDriveOperation>) {
    drive
        .apply_batch_low_level_drive_operations(
            None,
            None,
            operations,
            &mut vec![],
            &PlatformVersion::latest().drive,
        )
        .expect("expected the operations to apply");
}

pub(super) fn root_hash(drive: &Drive) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .expect("expected the root hash")
}

/// A note no two fields of which are equal, nor two notes of different tags.
pub(super) fn note(tag: u8) -> ShieldedActionNote {
    let field = |field: u8| {
        let mut bytes = [0; 32];
        bytes[..2].copy_from_slice(&[tag, field]);
        bytes
    };
    ShieldedActionNote {
        nullifier: field(1),
        cmx: field(2),
        cv_net: field(3),
        encrypted_note: vec![tag; 216],
    }
}
