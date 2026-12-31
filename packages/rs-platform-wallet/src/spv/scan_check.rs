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
//! begin above its birth height was not scanned from that height in this storage.
//!
//! That evidence does not last and has one other cause, so it is taken once:
//!
//! - It does not last. As soon as a wallet has to be scanned from further down, the client
//!   replaces the filters, and they then reach below wallets that were never scanned there. So the
//!   height the filters began at is written to the record before the first run loop of a storage
//!   this version had not seen, and wallets are judged by the recorded height from then on.
//! - A wallet restored at a saved height into new or emptied storage also has filters that begin
//!   above its birth height, and it is whole. So each wallet is judged once, the first time this
//!   version meets it with a client started, and is then listed in the record. A wallet this
//!   version created or scanned is never judged by filters stored afterwards.
//!
//! The height judged is the one the host holds for the wallet, which is what the next start
//! loads, not the one in memory. And a wallet is listed only once a scan from its birth height can
//! reach the skipped blocks: while the sync floor is at or above the filters (mainnet's HD
//! activation height, or a start height the host passes), no scan goes that far down, and the
//! wallet is left unlisted for a start with a lower floor.
//!
//! What is rewound is therefore a wallet first met with filters already in place that begin
//! above its birth height: one whose older blocks were skipped, or one whose storage was emptied
//! under an earlier version, which costs it one scan it did not need. A wallet whose filters were
//! already replaced from further down before this version first ran cannot be told apart from a
//! whole one and is left alone; a resync repairs it.
//!
//! The record is a file beside the storage directory, not inside it: clearing the storage must
//! not make its wallets look unmet. It is the only place the height the filters began at is kept,
//! so nothing is judged by a record that is not on disk: one that cannot be read or written stops
//! the check for that run, and the file is left as it is.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};

use key_wallet_manager::WalletId;

/// What the stored filters say about a wallet's saved scan height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedScan {
    /// Nothing shows a skipped range: the wallet is recorded as checked.
    Whole,
    /// The wallet is saved as scanned over blocks no scan of the storage reached, and a scan
    /// from its birth height reaches them.
    Skipped,
    /// The same, but no scan goes below the sync floor now, which is at or above the filters.
    /// The wallet is left as it is and not recorded, so a start with a lower floor judges it
    /// again.
    SkippedBelowSyncFloor,
}

/// Judges a wallet the host holds as scanned up to `saved_height`. It counts as scanned over
/// blocks that no scan of the storage reached when the stored filters began at `filters_start`,
/// above its birth height, and the saved height lies within them. `sync_floor` is the height no
/// scan goes below whatever the birth height.
///
/// A saved height below the filters says nothing about them, so such a wallet is whole: it is
/// the shape of a wallet restored into newer storage, and of one this check has rewound.
pub(crate) fn judge_saved_scan(
    birth_height: u32,
    sync_floor: u32,
    saved_height: u32,
    filters_start: Option<u32>,
) -> SavedScan {
    match filters_start {
        Some(start) if birth_height < start && start <= saved_height => {
            if sync_floor < start {
                SavedScan::Skipped
            } else {
                SavedScan::SkippedBelowSyncFloor
            }
        }
        _ => SavedScan::Whole,
    }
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

    /// The record, `None` when none was written yet. Read on the blocking pool.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidData`] for a file whose first line is not the filters' start, and
    /// the error of a file that cannot be read. Lines after it that are not a wallet id are
    /// skipped: such a wallet is judged again.
    pub(crate) async fn load(&self) -> io::Result<Option<ScanCheckRecord>> {
        let path = self.path.clone();
        on_the_blocking_pool(move || Self::read(&path)).await
    }

    fn read(path: &Path) -> io::Result<Option<ScanCheckRecord>> {
        let text = match fs::read_to_string(path) {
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

    /// Replace the stored record with `record`, on the blocking pool. The new one is complete on
    /// disk before it takes the old one's place, and the directory entry is synced after, so a
    /// process or a device that stops here leaves one of the two.
    pub(crate) async fn store(&self, record: &ScanCheckRecord) -> io::Result<()> {
        let path = self.path.clone();
        let record = record.clone();
        on_the_blocking_pool(move || Self::write(&path, &record)).await
    }

    fn write(path: &Path, record: &ScanCheckRecord) -> io::Result<()> {
        let mut name: OsString = path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        let staged = path.with_file_name(name);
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
            fs::rename(&staged, path)?;
            sync_directory_of(path)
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

/// Make the directory entry of `path` durable. A rename is on disk only once its directory is.
/// A path of one component is in the current directory, which `parent` gives as an empty path.
#[cfg(unix)]
fn sync_directory_of(path: &Path) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(directory)?.sync_all()
}

/// A directory cannot be opened for syncing here; the rename is as durable as the platform
/// makes it.
#[cfg(not(unix))]
fn sync_directory_of(_path: &Path) -> io::Result<()> {
    Ok(())
}

async fn on_the_blocking_pool<T, F>(read_or_write: F) -> io::Result<T>
where
    F: FnOnce() -> io::Result<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(read_or_write).await {
        Ok(result) => result,
        Err(join_error) if join_error.is_panic() => resume_unwind(join_error.into_panic()),
        Err(cancelled) => Err(io::Error::other(cancelled)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_judge_a_saved_height_by_where_the_stored_filters_began() {
        use SavedScan::{Skipped, SkippedBelowSyncFloor, Whole};
        // Saved as scanned to the tip, filters from a checkpoint above the birth height.
        assert_eq!(judge_saved_scan(0, 0, 1_617_297, Some(1_548_000)), Skipped);
        assert_eq!(judge_saved_scan(0, 0, 1_548_000, Some(1_548_000)), Skipped);
        // The filters reach the birth height: the wallet was scanned from it.
        assert_eq!(judge_saved_scan(0, 0, 1_617_297, Some(0)), Whole);
        assert_eq!(
            judge_saved_scan(1_550_000, 0, 1_617_297, Some(1_548_000)),
            Whole
        );
        assert_eq!(
            judge_saved_scan(1_548_000, 0, 1_617_297, Some(1_548_000)),
            Whole
        );
        // A saved height below the filters: restored into newer storage, or rewound already.
        assert_eq!(judge_saved_scan(0, 0, 1_547_999, Some(1_548_000)), Whole);
        assert_eq!(judge_saved_scan(0, 0, 0, Some(1_548_000)), Whole);
        // Nothing was stored: nothing to judge by.
        assert_eq!(judge_saved_scan(0, 0, 1_617_297, None), Whole);
        // No scan goes below the sync floor: as on mainnet, where the filters of a wallet with
        // birth height 0 begin at the checkpoint below the floor.
        assert_eq!(
            judge_saved_scan(0, 227_121, 2_300_000, Some(200_000)),
            SkippedBelowSyncFloor
        );
        assert_eq!(
            judge_saved_scan(0, 1_548_000, 1_617_297, Some(1_548_000)),
            SkippedBelowSyncFloor
        );
        assert_eq!(
            judge_saved_scan(0, 227_121, 2_300_000, Some(2_290_000)),
            Skipped
        );
    }

    #[tokio::test]
    async fn should_keep_the_record_beside_the_storage_directory_through_a_clear() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("spv").join("testnet");
        fs::create_dir_all(&storage).unwrap();
        let file = ScanCheckFile::beside(&storage).unwrap();
        assert_eq!(
            file.path(),
            dir.path().join("spv").join("testnet.scan-check")
        );
        assert_eq!(file.load().await.unwrap(), None);

        let record = ScanCheckRecord {
            filters_start: Some(1_548_000),
            checked: BTreeSet::from([[0x11; 32], [0xEE; 32]]),
        };
        file.store(&record).await.unwrap();
        assert_eq!(file.load().await.unwrap(), Some(record.clone()));

        // Emptying the storage directory, as a storage clear does, keeps the record.
        fs::remove_dir_all(&storage).unwrap();
        fs::create_dir_all(&storage).unwrap();
        assert_eq!(file.load().await.unwrap(), Some(record));

        let none_stored = ScanCheckRecord::default();
        file.store(&none_stored).await.unwrap();
        assert_eq!(file.load().await.unwrap(), Some(none_stored));
        assert!(!dir
            .path()
            .join("spv")
            .join("testnet.scan-check.tmp")
            .exists());
    }

    #[tokio::test]
    async fn should_judge_again_a_wallet_whose_line_cannot_be_read() {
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
            file.load().await.unwrap(),
            Some(ScanCheckRecord {
                filters_start: Some(9),
                checked: BTreeSet::from([[0x33; 32]]),
            })
        );
    }

    #[tokio::test]
    async fn should_refuse_a_record_that_does_not_begin_with_the_filters_start() {
        let dir = tempfile::tempdir().unwrap();
        let file = ScanCheckFile::beside(&dir.path().join("testnet")).unwrap();
        for text in ["", "filters-start\n", "filters-start soon\n", "abcd\n"] {
            fs::write(file.path(), text).unwrap();
            assert_eq!(
                file.load().await.unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{text:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_leave_no_staged_file_when_the_record_cannot_take_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let file = ScanCheckFile::beside(&dir.path().join("testnet")).unwrap();
        // A directory where the record belongs: the rename is refused.
        fs::create_dir(file.path()).unwrap();

        assert!(file.store(&ScanCheckRecord::default()).await.is_err());
        assert!(file.load().await.is_err());
        assert!(!dir.path().join("testnet.scan-check.tmp").exists());
    }

    /// A host may pass a storage path of one component, such as `testnet`.
    #[cfg(unix)]
    #[test]
    fn should_sync_the_current_directory_for_a_record_path_of_one_component() {
        let file = ScanCheckFile::beside(Path::new("testnet")).unwrap();
        assert_eq!(file.path(), Path::new("testnet.scan-check"));

        sync_directory_of(file.path()).unwrap();
    }

    #[test]
    fn should_have_no_record_for_a_path_without_a_final_component() {
        assert!(ScanCheckFile::beside(Path::new("/")).is_none());
        assert!(ScanCheckFile::beside(Path::new("..")).is_none());
    }
}
