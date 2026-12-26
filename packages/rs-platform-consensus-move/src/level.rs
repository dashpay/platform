//! LevelDB databases that Tenderdash wrote, or is to read.
//!
//! LevelDB writes when it opens a database, and puts nothing on disk for sure when it is asked to.
//! So a database is opened as an overlay: what is written goes to a directory of its own, and the
//! database itself stays as it is until [`Level::publish`] adds the new files and then names them
//! in one step.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_leveldb::compressor::SnappyCompressor;
use rusty_leveldb::env::{Env, FileLock, Logger, RandomAccess};
use rusty_leveldb::{
    CompressorId, DBIterator, FilterPolicy, LdbIterator, Options, Status, StatusCode, WriteBatch,
    DB,
};

use crate::error::MoveError;
use crate::keys::key;

/// Leaves out the filters of tables. See [`Level::get`].
struct NoFilter;

impl FilterPolicy for NoFilter {
    fn name(&self) -> &'static str {
        "none"
    }

    fn create_filter(&self, _: &[u8], _: &[usize]) -> Vec<u8> {
        Vec::new()
    }

    fn key_may_match(&self, _: &[u8], _: &[u8]) -> bool {
        true
    }
}

type LevelResult<T> = rusty_leveldb::Result<T>;

/// The file that names the current list of files.
const CURRENT: &str = "CURRENT";
const LOCK: &str = "LOCK";
/// The bytes after which a batch is written.
const BATCH_SIZE: usize = 1 << 20;
/// Far fewer files than a process may have open.
const MAX_OPEN_FILES: usize = 200;

/// The files of a database, and those that were written on top.
struct Overlay {
    base: PathBuf,
    top: PathBuf,
    /// The files of the database that are not needed any more.
    gone: Rc<RefCell<BTreeSet<OsString>>>,
}

fn name_of(path: &Path) -> &OsStr {
    path.file_name().unwrap_or_default()
}

impl Overlay {
    fn find(&self, path: &Path) -> PathBuf {
        let name = name_of(path);
        let top = self.top.join(name);
        if top.exists() || self.gone.borrow().contains(name) {
            return top;
        }
        self.base.join(name)
    }

    fn open(&self, path: &Path) -> LevelResult<File> {
        let path = self.find(path);
        File::open(&path).map_err(|error| failed(&path, error))
    }
}

fn failed(path: &Path, error: io::Error) -> Status {
    let mut status = Status::from(error);
    status.err = format!("{}: {}", path.display(), status.err);
    status
}

impl Env for Overlay {
    fn open_sequential_file(&self, path: &Path) -> LevelResult<Box<dyn Read>> {
        let mut content = Vec::new();
        self.open(path)?.read_to_end(&mut content)?;
        Ok(Box::new(Cursor::new(content)))
    }

    fn open_random_access_file(&self, path: &Path) -> LevelResult<Box<dyn RandomAccess>> {
        Ok(Box::new(self.open(path)?))
    }

    fn open_writable_file(&self, path: &Path) -> LevelResult<Box<dyn Write>> {
        let path = self.top.join(name_of(path));
        let file = File::create(&path).map_err(|error| failed(&path, error))?;
        Ok(Box::new(file))
    }

    fn open_appendable_file(&self, path: &Path) -> LevelResult<Box<dyn Write>> {
        let path = self.top.join(name_of(path));
        let file = File::options().create(true).append(true).open(&path);
        Ok(Box::new(file.map_err(|error| failed(&path, error))?))
    }

    fn exists(&self, path: &Path) -> LevelResult<bool> {
        Ok(self.find(path).exists())
    }

    fn children(&self, _: &Path) -> LevelResult<Vec<PathBuf>> {
        let mut names = BTreeSet::new();
        for directory in [&self.base, &self.top] {
            match fs::read_dir(directory) {
                Ok(entries) => {
                    for entry in entries {
                        names.insert(entry?.file_name());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(failed(directory, error)),
            }
        }
        let gone = self.gone.borrow();
        let left = names
            .into_iter()
            .filter(|name| !gone.contains(name) || self.top.join(name).exists());
        // The library stops at names that are not text.
        let left = left.filter(|name| name.to_str().is_some());
        Ok(left.map(PathBuf::from).collect())
    }

    fn size_of(&self, path: &Path) -> LevelResult<usize> {
        let path = self.find(path);
        let metadata = fs::metadata(&path).map_err(|error| failed(&path, error))?;
        Ok(metadata.len() as usize)
    }

    fn delete(&self, path: &Path) -> LevelResult<()> {
        let name = name_of(path);
        let top = self.top.join(name);
        if top.exists() {
            fs::remove_file(&top).map_err(|error| failed(&top, error))?;
        }
        self.gone.borrow_mut().insert(name.to_os_string());
        Ok(())
    }

    fn mkdir(&self, _: &Path) -> LevelResult<()> {
        Ok(fs::create_dir_all(&self.top)?)
    }

    fn rmdir(&self, _: &Path) -> LevelResult<()> {
        Err(Status::new(StatusCode::NotSupported, "no directory goes"))
    }

    fn rename(&self, from: &Path, to: &Path) -> LevelResult<()> {
        let (from, to) = (self.top.join(name_of(from)), self.top.join(name_of(to)));
        fs::rename(&from, to).map_err(|error| failed(&from, error))
    }

    // [`Files`] holds the lock that others look at.
    fn lock(&self, path: &Path) -> LevelResult<FileLock> {
        Ok(FileLock {
            id: path.display().to_string(),
        })
    }

    fn unlock(&self, _: FileLock) -> LevelResult<()> {
        Ok(())
    }

    fn new_logger(&self, _: &Path) -> LevelResult<Logger> {
        Ok(Logger::new(Box::new(io::sink())))
    }

    fn micros(&self) -> u64 {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.map_or(0, |since| since.as_micros() as u64)
    }

    fn sleep_for(&self, _: u32) {}
}

/// Whether there is a database in a directory.
pub(crate) fn is_there(directory: &Path) -> bool {
    directory.join(CURRENT).exists()
}

/// Keeps Tenderdash from opening a database for as long as the value lives.
pub(crate) struct Lock(#[allow(dead_code)] File);

impl Lock {
    /// Takes the lock of a database, or fails when a process has it open.
    pub(crate) fn take(directory: &Path) -> Result<Self, MoveError> {
        let path = directory.join(LOCK);
        let file = match File::open(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => File::create(&path)?,
            file => file?,
        };
        file.try_lock().map_err(|_| {
            let place = directory.display();
            MoveError::refused(format!(
                "Tenderdash is running: {place} is in use. Stop it first"
            ))
        })?;
        Ok(Self(file))
    }
}

/// An open database.
pub(crate) struct Level {
    database: DB,
    base: PathBuf,
    top: PathBuf,
    gone: Rc<RefCell<BTreeSet<OsString>>>,
    batch: WriteBatch,
    batched: usize,
}

fn open(base: &Path, top: &Path, gone: &Rc<RefCell<BTreeSet<OsString>>>) -> LevelResult<DB> {
    let overlay = Overlay {
        base: base.to_path_buf(),
        top: top.to_path_buf(),
        gone: gone.clone(),
    };
    let options = Options {
        env: Rc::new(Box::new(overlay)),
        // An old file would have to be copied to go on in it.
        reuse_logs: false,
        reuse_manifest: false,
        max_open_files: MAX_OPEN_FILES,
        filter_policy: Rc::new(Box::new(NoFilter)),
        compressor: SnappyCompressor::ID,
        ..Options::default()
    };
    DB::open(base, options)
}

fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

impl Level {
    /// Opens the database in `base`, or makes one. What is written goes to `top`, whose content is
    /// deleted first.
    pub(crate) fn open(base: &Path, top: &Path) -> Result<Self, MoveError> {
        if base.to_str().is_none() {
            return Err(MoveError::refused("the path of a database is not text"));
        }
        match fs::remove_dir_all(top) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        fs::create_dir_all(top)?;
        let gone = Rc::default();
        Ok(Self {
            database: open(base, top, &gone)?,
            base: base.to_path_buf(),
            top: top.to_path_buf(),
            gone,
            batch: WriteBatch::default(),
            batched: 0,
        })
    }

    /// The value of a key. The library's own way to look one up passes over tables that it wrote
    /// itself, as it misreads their filters, and gives values from before. Its iterators do not.
    pub(crate) fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, MoveError> {
        let mut iterator = self.database.new_iter()?;
        iterator.seek(key);
        let found = iterator.current().filter(|(found, _)| **found == *key);
        Ok(found.map(|(_, value)| value.to_vec()))
    }

    /// The entries of a kind from a height on, in order.
    pub(crate) fn entries(&mut self, kind: i64, from: i64) -> Result<Entries, MoveError> {
        let mut iterator = self.database.new_iter()?;
        iterator.seek(&key(&[kind, from]));
        Ok(Entries {
            iterator,
            end: key(&[kind + 1]),
        })
    }

    /// The height of the first entry of a kind.
    pub(crate) fn first(&mut self, kind: i64) -> Result<Option<i64>, MoveError> {
        let entry = self.entries(kind, 0)?.next();
        Ok(entry.and_then(|(key, _)| crate::keys::height_in(&key)))
    }

    /// Writes an entry. It is there for others only after [`Self::publish`].
    pub(crate) fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), MoveError> {
        self.batch.put(key, value);
        self.batched += key.len() + value.len();
        if self.batched >= BATCH_SIZE {
            self.write()?;
        }
        Ok(())
    }

    pub(crate) fn delete(&mut self, key: &[u8]) {
        self.batch.delete(key);
        self.batched += key.len();
    }

    fn write(&mut self) -> Result<(), MoveError> {
        let batch = std::mem::take(&mut self.batch);
        self.batched = 0;
        Ok(self.database.write(batch, false)?)
    }

    /// Ends the writing. Everything is in tables after this, and none of it in LevelDB's log.
    pub(crate) fn finish(mut self) -> Result<Finished, MoveError> {
        if self.batched > 0 {
            self.write()?;
        }
        self.database.close()?;
        let Self {
            database,
            base,
            top,
            gone,
            ..
        } = self;
        drop(database);
        // Opening a database moves what is in its log to a table.
        open(&base, &top, &gone)?.close()?;
        for entry in fs::read_dir(&top)? {
            sync(&entry?.path())?;
        }
        sync(&top)?;
        let gone = gone.take();
        Ok(Finished { base, top, gone })
    }
}

/// A database that is written and not yet in its place.
pub(crate) struct Finished {
    base: PathBuf,
    top: PathBuf,
    gone: BTreeSet<OsString>,
}

impl Finished {
    /// Puts the database in its place. After a crash there is the old one or the new one.
    pub(crate) fn publish(self) -> io::Result<()> {
        let is_new = !self.base.exists();
        fs::create_dir_all(&self.base)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.top)? {
            names.push(entry?.file_name());
        }
        for name in &names {
            let extension = Path::new(name).extension();
            // The old list of files would take a log it does not know for its own.
            if name == CURRENT || extension == Some(OsStr::new("log")) {
                continue;
            }
            fs::rename(self.top.join(name), self.base.join(name))?;
        }
        sync(&self.base)?;
        fs::rename(self.top.join(CURRENT), self.base.join(CURRENT))?;
        sync(&self.base)?;
        if is_new {
            if let Some(parent) = self.base.parent() {
                sync(parent)?;
            }
        }
        for name in self.gone.difference(&names.into_iter().collect()) {
            match fs::remove_file(self.base.join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        fs::remove_dir_all(&self.top)
    }
}

/// Entries in the order of their keys.
pub(crate) struct Entries {
    iterator: DBIterator,
    end: Vec<u8>,
}

impl Iterator for Entries {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        let (key, value) = self.iterator.current()?;
        if key.as_ref() >= self.end.as_slice() {
            return None;
        }
        self.iterator.advance();
        Some((key.to_vec(), value.to_vec()))
    }
}

/// Entries to look keys up in that come in order, which is much faster than one by one.
pub(crate) struct Lookup {
    entries: Entries,
    next: Option<(Vec<u8>, Vec<u8>)>,
}

impl Lookup {
    pub(crate) fn new(mut entries: Entries) -> Self {
        let next = entries.next();
        Self { entries, next }
    }

    /// The value of a key that comes after the last one that was asked for.
    pub(crate) fn get(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        while self.next.as_ref().is_some_and(|(next, _)| **next < *key) {
            self.next = self.entries.next();
        }
        let (_, value) = self.next.take_if(|(next, _)| *next == key)?;
        self.next = self.entries.next();
        Some(value)
    }
}

/// Reads a file from its start.
pub(crate) fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    BufReader::new(File::open(path)?).read_to_end(&mut content)?;
    Ok(content)
}
