use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use arc_swap::ArcSwap;
use dpp::prelude::{BlockHeight, TimestampMillis};
use grovedb::GroveDb;

use crate::drive::{Checkpoint, CheckpointInfo, CheckpointsMap};
use crate::error::Error;

/// Loads existing checkpoints from the checkpoints directory.
///
/// This function scans the `<db_path>/checkpoints/` directory for existing checkpoint
/// subdirectories (named by block height), opens each one as a GroveDb, and returns
/// an ArcSwap containing the loaded checkpoints. A directory without a RocksDB `CURRENT`
/// file holds no database and is skipped: opening it would create an empty one.
///
/// # Arguments
/// * `db_path` - The path to the database directory (parent of the checkpoints directory)
///
/// # Returns
/// * An `ArcSwap` containing a `BTreeMap` of checkpoints keyed by block height
pub fn load_current_checkpoints<P: AsRef<Path>>(db_path: P) -> Result<CheckpointsMap, Error> {
    let checkpoints_dir = db_path.as_ref().join("checkpoints");

    let mut checkpoints = BTreeMap::new();

    // If the checkpoints directory doesn't exist, return an empty map
    if !checkpoints_dir.exists() {
        return Ok(ArcSwap::from_pointee(checkpoints));
    }

    // Read the checkpoints directory
    let entries = match std::fs::read_dir(&checkpoints_dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(ArcSwap::from_pointee(checkpoints)),
    };

    for entry in entries.flatten() {
        let path = entry.path();

        // Skip if not a directory
        if !path.is_dir() {
            continue;
        }

        // Try to parse the directory name as a block height
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name,
            None => continue,
        };

        let block_height: BlockHeight = match file_name.parse() {
            Ok(height) => height,
            Err(_) => continue,
        };

        if !path.join("CURRENT").is_file() {
            tracing::warn!(?path, "skipping a checkpoint directory without a database");
            continue;
        }

        // Try to open the checkpoint as a GroveDb
        let grove_db = match GroveDb::open(&path) {
            Ok(db) => db,
            Err(error) => {
                tracing::warn!(?error, ?path, "skipping a checkpoint that failed to open");
                continue;
            }
        };

        // Get the modification time as the checkpoint timestamp
        // If we can't get the metadata, use 0 as a fallback
        let timestamp_ms: TimestampMillis = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as TimestampMillis)
            .unwrap_or(0);

        let checkpoint = Checkpoint::new(grove_db, path);
        checkpoints.insert(
            block_height,
            CheckpointInfo::new(timestamp_ms, Arc::new(checkpoint)),
        );
    }

    Ok(ArcSwap::from_pointee(checkpoints))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn should_skip_checkpoint_directories_without_a_database() {
        let db_path = TempDir::new().expect("temporary directory");
        let checkpoints_path = db_path.path().join("checkpoints");
        std::fs::create_dir(&checkpoints_path).expect("checkpoints directory");
        GroveDb::open(db_path.path().join("live"))
            .expect("live database")
            .create_checkpoint(checkpoints_path.join("5"))
            .expect("checkpoint");

        let empty = checkpoints_path.join("7");
        std::fs::create_dir(&empty).expect("empty directory");
        let half_deleted = checkpoints_path.join("8");
        std::fs::create_dir(&half_deleted).expect("half-deleted directory");
        std::fs::write(half_deleted.join("platform_state.bin"), b"state").expect("state file");

        let checkpoints = load_current_checkpoints(db_path.path()).expect("load checkpoints");

        assert_eq!(
            checkpoints.load().keys().copied().collect::<Vec<_>>(),
            vec![5]
        );
        let entries = |path: &Path| std::fs::read_dir(path).expect("read directory").count();
        assert_eq!(entries(&empty), 0);
        assert_eq!(entries(&half_deleted), 1);
    }
}
