//! The path and the owner lock of a SQLite file this crate owns.
//!
//! A store that keeps reservations in memory, or that cleans up at open what
//! an earlier process left, must be the only live store on its file. It takes
//! an exclusive lock on the sidecar `<path>.lock` for its lifetime, and
//! identifies the file by its canonical parent directory and file name, so
//! relative paths and symlinked directories reach the same lock.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Why a store file could not be resolved or locked. Each store reports it in
/// its own words.
#[derive(Debug)]
pub(crate) enum StoreFileError {
    /// The requested path has no file name.
    NoFileName,
    /// The parent directory could not be canonicalized.
    ResolveDirectory {
        /// The directory.
        directory: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The last component of the path is a symlink.
    IsSymlink,
    /// The file could not be inspected.
    Inspect {
        /// The canonical path.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The lock file could not be opened.
    OpenLock {
        /// The lock file.
        lock_path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// Another live store, in this process or another, holds the lock.
    AlreadyOpen,
    /// The lock could not be taken.
    Lock {
        /// The lock file.
        lock_path: PathBuf,
        /// Why.
        source: io::Error,
    },
}

/// The one path a store uses for `requested`: its canonical parent joined
/// with its file name, so a file that does not exist yet is created through
/// the canonical parent. A last component that is a symlink is refused.
pub(crate) fn canonical_store_path(requested: &Path) -> Result<PathBuf, StoreFileError> {
    let name = requested.file_name().ok_or(StoreFileError::NoFileName)?;
    let parent = requested
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|source| StoreFileError::ResolveDirectory {
            directory: parent.to_path_buf(),
            source,
        })?;
    let path = parent.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(StoreFileError::IsSymlink),
        Ok(_) => Ok(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(source) => Err(StoreFileError::Inspect { path, source }),
    }
}

/// Take a store's lifetime lock on the sidecar `<path>.lock`, where `path` is
/// the canonical store path. The SQLite file itself is never locked here, so
/// SQLite's own locking is untouched. The OS releases the lock when the
/// process exits, so a crash leaves nothing stale.
pub(crate) fn lock_owner(path: &Path) -> Result<File, StoreFileError> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock_path = PathBuf::from(lock_path);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    options.mode(0o600);
    let lock = options
        .open(&lock_path)
        .map_err(|source| StoreFileError::OpenLock {
            lock_path: lock_path.clone(),
            source,
        })?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(StoreFileError::AlreadyOpen),
        Err(TryLockError::Error(source)) => Err(StoreFileError::Lock { lock_path, source }),
    }
}
