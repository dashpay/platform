use std::io;
use std::path::Path;

use rocksdb::{Direction, IteratorMode, Options, WriteBatch, WriteOptions, DB};

use crate::database::{Batch, Database, Write};

/// A database on disk.
pub struct RocksDatabase(DB);

impl RocksDatabase {
    /// Opens the database in a directory, which is made when it is not there.
    pub fn open(directory: &Path) -> io::Result<Self> {
        let mut options = Options::default();
        options.create_if_missing(true);
        // Block parts are large already, and transactions hardly compress.
        options.set_max_open_files(256);
        options.set_keep_log_file_num(4);
        DB::open(&options, directory)
            .map(Self)
            .map_err(io::Error::other)
    }
}

impl Database for RocksDatabase {
    fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        self.0.get(key).map_err(io::Error::other)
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
        options.set_sync(sync);
        self.0.write_opt(writes, &options).map_err(io::Error::other)
    }

    fn scan(&self, from: &[u8], to: &[u8], limit: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut entries = Vec::new();
        for entry in self
            .0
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
        for entry in self.0.iterator(IteratorMode::From(to, Direction::Reverse)) {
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
