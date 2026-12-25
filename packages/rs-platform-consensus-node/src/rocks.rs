use std::io;
use std::path::Path;

use rocksdb::{Direction, IteratorMode, Options, WriteBatch, WriteOptions, DB};

use crate::database::{Batch, Database, Write};

/// What to collect in memory before a file of a database that gets filled is written.
const FILL_BUFFER: usize = 128 << 20;
/// More files than there will ever be.
const NEVER: i32 = 1 << 30;

/// A database on disk.
pub struct RocksDatabase {
    database: DB,
    /// Whether what is written goes to a log first.
    has_log: bool,
}

fn options() -> Options {
    let mut options = Options::default();
    options.create_if_missing(true);
    // Block parts are large already, and transactions hardly compress.
    options.set_max_open_files(256);
    options.set_keep_log_file_num(4);
    options
}

impl RocksDatabase {
    /// Opens the database in a directory, which is made when it is not there.
    pub fn open(directory: &Path) -> io::Result<Self> {
        Self::open_with(&options(), directory, true)
    }

    /// Opens a database that is to get much at once. It writes everything one time: there is no
    /// log, so a crash loses more of the last batches, and nothing is compacted while it fills.
    /// Everything lands on level zero, where RocksDB slows writes down at 20 files and stops them
    /// at 36, so [`RocksDatabase::tidy`] must put it in order before a node opens it to run.
    pub fn open_to_fill(directory: &Path) -> io::Result<Self> {
        let mut options = options();
        options.set_write_buffer_size(FILL_BUFFER);
        options.set_disable_auto_compactions(true);
        options.set_level_zero_slowdown_writes_trigger(NEVER);
        options.set_level_zero_stop_writes_trigger(NEVER);
        Self::open_with(&options, directory, false)
    }

    fn open_with(options: &Options, directory: &Path, has_log: bool) -> io::Result<Self> {
        let database = DB::open(options, directory).map_err(io::Error::other)?;
        Ok(Self { database, has_log })
    }
}

impl Database for RocksDatabase {
    fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        self.database.get(key).map_err(io::Error::other)
    }

    fn write(&self, batch: Batch, sync: bool) -> io::Result<()> {
        let mut writes = WriteBatch::default();
        for write in batch {
            match write {
                Write::Put(key, value) => writes.put(key, value),
                Write::Delete(key) => writes.delete(key),
                Write::DeleteRange(from, to) => writes.delete_range(from, to),
            }
        }
        let mut options = WriteOptions::default();
        options.set_sync(sync && self.has_log);
        options.disable_wal(!self.has_log);
        self.database
            .write_opt(writes, &options)
            .map_err(io::Error::other)?;
        match sync && !self.has_log {
            true => self.database.flush().map_err(io::Error::other),
            false => Ok(()),
        }
    }

    fn tidy(&self) -> io::Result<()> {
        self.database.compact_range::<&[u8], &[u8]>(None, None);
        Ok(())
    }

    fn scan(&self, from: &[u8], to: &[u8], limit: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut entries = Vec::new();
        for entry in self
            .database
            .iterator(IteratorMode::From(from, Direction::Forward))
            .take(limit)
        {
            let (key, value) = entry.map_err(io::Error::other)?;
            if key.as_ref() >= to {
                break;
            }
            entries.push((key.into_vec(), value.into_vec()));
        }
        Ok(entries)
    }

    fn scan_back(
        &self,
        from: &[u8],
        to: &[u8],
        limit: usize,
    ) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut entries = Vec::new();
        for entry in self
            .database
            .iterator(IteratorMode::From(to, Direction::Reverse))
        {
            let (key, value) = entry.map_err(io::Error::other)?;
            if key.as_ref() < from || entries.len() >= limit {
                break;
            }
            // It starts at the end, which does not belong to it.
            if key.as_ref() < to {
                entries.push((key.into_vec(), value.into_vec()));
            }
        }
        Ok(entries)
    }
}
