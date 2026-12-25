//! Finds a wallet that is saved as scanned over blocks no filter scan reached, and keeps the
//! record that makes the check run once per wallet.
//!
//! A wallet's saved scan height says "every block from my scan floor up to here was matched
//! against my scripts". Nothing stored with it says where that scan really began. dash-spv before
//! its header backfill could not go below the checkpoint its chain files began at, so a phrase
//! imported next to a newer wallet was scanned from that checkpoint only and still saved as
//! scanned to the tip. Later versions trust the saved height and never look at the older blocks.
//!
//! The stored filters are the evidence that is left: a scan stores every filter it matches, and
//! storage is dense from its lowest filter up. A wallet saved as scanned through filters that
//! begin above its scan floor was not scanned from that floor in this storage.
//!
//! That evidence does not last and has one other cause, so it is taken once:
//!
//! - It does not last. As soon as a wallet has to be scanned from further down, the client
//!   replaces the filters, and they then reach below wallets that were never scanned there. So the
//!   height the filters began at is written to the record before the first run loop of a storage
//!   this version had not seen, and wallets are judged by the recorded height from then on.
//! - A wallet restored at a saved height into new or emptied storage also has filters that begin
//!   above its floor, and it is whole. So each wallet is judged once, the first time this version
//!   meets it with a client started, and is then listed in the record. A wallet this version
//!   created or scanned is never judged by filters stored afterwards.
//!
//! What is rewound is therefore a wallet first met with filters already in place that begin
//! above its scan floor: one whose older blocks were skipped, or one whose storage was emptied
//! under an earlier version, which costs it one scan it did not need. A wallet whose filters were
//! already replaced from further down before this version first ran cannot be told apart from a
//! whole one and is left alone; a resync repairs it.
//!
//! The record is a file beside the storage directory, not inside it: clearing the storage must
//! not make its wallets look unmet.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use key_wallet_manager::WalletId;

/// Whether a wallet saved as scanned up to `synced_height` counts as scanned over blocks that no
/// scan of the storage reached: the stored filters began at `filters_start`, above the height its
/// scan has to begin at (`scan_floor`), and the saved height lies within them.
///
/// A saved height below the filters says nothing about them, so such a wallet is left alone: it
/// is the shape of a wallet restored into newer storage, and of one this check has rewound.
pub(crate) fn is_saved_as_scanned_below_stored_filters(
    scan_floor: u32,
    synced_height: u32,
    filters_start: Option<u32>,
) -> bool {
    filters_start.is_some_and(|start| scan_floor < start && start <= synced_height)
}

/// What the scan check keeps about one SPV storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ScanCheckRecord {
    /// Height of the lowest filter the storage held when this version first started a client on
    /// it, `None` when it held none. No scan made before that began below it.
    pub(crate) filters_start: Option<u32>,
    /// The wallets already judged against `filters_start`.
    pub(crate) checked: BTreeSet<WalletId>,
}

/// The file a [`ScanCheckRecord`] is kept in: `<storage directory>.scan-check`, beside the
/// storage directory.
#[derive(Debug)]
pub(crate) struct ScanCheckFile {
    path: PathBuf,
}

impl ScanCheckFile {
    const SUFFIX: &'static str = ".scan-check";
    const FILTERS_START: &'static str = "filters-start ";
    const NO_FILTERS: &'static str = "none";

    /// The record file of the storage at `storage_path`, or `None` for a path with no final
    /// component, which has no place beside it.
    pub(crate) fn beside(storage_path: &Path) -> Option<Self> {
        let mut name: OsString = storage_path.file_name()?.to_os_string();
        name.push(Self::SUFFIX);
        Some(Self {
            path: storage_path.with_file_name(name),
        })
    }

    /// The record, `None` when none was written yet.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidData`] for a file whose first line is not the filters' start, and
    /// the error of a file that cannot be read. Lines after it that are not a wallet id are
    /// skipped: such a wallet is judged again.
    pub(crate) fn load(&self) -> io::Result<Option<ScanCheckRecord>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut lines = text.lines();
        let filters_start = lines
            .next()
            .and_then(|line| line.strip_prefix(Self::FILTERS_START))
            .and_then(|start| match start.trim() {
                Self::NO_FILTERS => Some(None),
                height => height.parse().ok().map(Some),
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the scan check record does not begin with the filters' start",
                )
            })?;
        let checked = lines
            .filter_map(|line| {
                let mut wallet_id = WalletId::default();
                hex::decode_to_slice(line.trim(), &mut wallet_id).ok()?;
                Some(wallet_id)
            })
            .collect();
        Ok(Some(ScanCheckRecord {
            filters_start,
            checked,
        }))
    }

    /// Replace the stored record with `record`. The new one is complete on disk before it takes
    /// the old one's place, so a process that ends here leaves one of the two.
    pub(crate) fn store(&self, record: &ScanCheckRecord) -> io::Result<()> {
        let mut name: OsString = self
            .path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        let staged = self.path.with_file_name(name);
        let written = (|| {
            let mut file = File::create(&staged)?;
            match record.filters_start {
                Some(height) => writeln!(file, "{}{height}", Self::FILTERS_START)?,
                None => writeln!(file, "{}{}", Self::FILTERS_START, Self::NO_FILTERS)?,
            }
            for wallet_id in &record.checked {
                writeln!(file, "{}", hex::encode(wallet_id))?;
            }
            file.sync_all()?;
            fs::rename(&staged, &self.path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&staged);
        }
        written
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_flag_only_a_saved_height_inside_filters_that_begin_above_the_scan_floor() {
        let flagged = is_saved_as_scanned_below_stored_filters;
        // Saved as scanned to the tip, filters from a checkpoint above the birth height.
        assert!(flagged(0, 1_617_297, Some(1_548_000)));
        assert!(flagged(0, 1_548_000, Some(1_548_000)));
        // The filters reach the floor: the wallet was scanned from it.
        assert!(!flagged(0, 1_617_297, Some(0)));
        assert!(!flagged(1_550_000, 1_617_297, Some(1_548_000)));
        assert!(!flagged(1_548_000, 1_617_297, Some(1_548_000)));
        // A saved height below the filters: restored into newer storage, or rewound already.
        assert!(!flagged(0, 1_547_999, Some(1_548_000)));
        assert!(!flagged(0, 0, Some(1_548_000)));
        // Nothing was stored: nothing to judge by.
        assert!(!flagged(0, 1_617_297, None));
    }

    #[test]
    fn should_keep_the_record_beside_the_storage_directory_through_a_clear() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("spv").join("testnet");
        fs::create_dir_all(&storage).unwrap();
        let file = ScanCheckFile::beside(&storage).unwrap();
        assert_eq!(
            file.path(),
            dir.path().join("spv").join("testnet.scan-check")
        );
        assert_eq!(file.load().unwrap(), None);

        let record = ScanCheckRecord {
            filters_start: Some(1_548_000),
            checked: BTreeSet::from([[0x11; 32], [0xEE; 32]]),
        };
        file.store(&record).unwrap();
        assert_eq!(file.load().unwrap(), Some(record.clone()));

        // Emptying the storage directory, as a storage clear does, keeps the record.
        fs::remove_dir_all(&storage).unwrap();
        fs::create_dir_all(&storage).unwrap();
        assert_eq!(file.load().unwrap(), Some(record));

        let none_stored = ScanCheckRecord::default();
        file.store(&none_stored).unwrap();
        assert_eq!(file.load().unwrap(), Some(none_stored));
        assert!(!dir
            .path()
            .join("spv")
            .join("testnet.scan-check.tmp")
            .exists());
    }

    #[test]
    fn should_judge_again_a_wallet_whose_line_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = ScanCheckFile::beside(&dir.path().join("testnet")).unwrap();
        fs::write(
            file.path(),
            format!(
                "filters-start 9\n{}\nnot hex\n\nabcd\n",
                hex::encode([0x33; 32])
            ),
        )
        .unwrap();
        assert_eq!(
            file.load().unwrap(),
            Some(ScanCheckRecord {
                filters_start: Some(9),
                checked: BTreeSet::from([[0x33; 32]]),
            })
        );
    }

    #[test]
    fn should_refuse_a_record_that_does_not_begin_with_the_filters_start() {
        let dir = tempfile::tempdir().unwrap();
        let file = ScanCheckFile::beside(&dir.path().join("testnet")).unwrap();
        for text in ["", "filters-start\n", "filters-start soon\n", "abcd\n"] {
            fs::write(file.path(), text).unwrap();
            assert_eq!(
                file.load().unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{text:?}"
            );
        }
    }

    #[test]
    fn should_have_no_record_for_a_path_without_a_final_component() {
        assert!(ScanCheckFile::beside(Path::new("/")).is_none());
        assert!(ScanCheckFile::beside(Path::new("..")).is_none());
    }
}
