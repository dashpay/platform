use std::collections::BTreeMap;
use std::io;
use std::ops::Bound;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// One change to a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    /// Sets the value of a key.
    Put(Vec<u8>, Vec<u8>),
    /// Deletes a key.
    Delete(Vec<u8>),
    /// Deletes the keys from the first up to, but not including, the second.
    DeleteRange(Vec<u8>, Vec<u8>),
}

/// Changes that take effect together.
pub type Batch = Vec<Write>;

/// An ordered key-value store that many threads can use.
pub trait Database: Send + Sync {
    /// The value of a key.
    fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>>;

    /// Writes a batch. With `sync` it is on disk when this returns, as is everything written
    /// before it. A crash loses the last batches that were not synced, never one in the middle.
    fn write(&self, batch: Batch, sync: bool) -> io::Result<()>;

    /// Puts the store in order after much was written at once, so that the next reader finds it
    /// as if it had grown block by block. It does nothing for a store that is already in order.
    fn tidy(&self) -> io::Result<()> {
        Ok(())
    }

    /// Up to `limit` entries with keys from `from` up to, but not including, `to`.
    fn scan(&self, from: &[u8], to: &[u8], limit: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>>;

    /// The same entries from the last one on.
    fn scan_back(
        &self,
        from: &[u8],
        to: &[u8],
        limit: usize,
    ) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>>;
}

type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Debug, Default)]
struct State {
    entries: Entries,
    /// The entries as they are on disk, and the batches that are not there yet.
    durable: Entries,
    pending: Vec<Batch>,
}

/// A database in memory. [`MemoryDatabase::crash`] makes it forget what was not synced.
#[derive(Debug, Default)]
pub struct MemoryDatabase(Mutex<State>);

fn apply(entries: &mut Entries, batch: Batch) {
    for write in batch {
        match write {
            Write::Put(key, value) => {
                entries.insert(key, value);
            }
            Write::Delete(key) => {
                entries.remove(&key);
            }
            Write::DeleteRange(from, to) => entries.retain(|key, _| *key < from || *key >= to),
        }
    }
}

impl MemoryDatabase {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Loses the batches that were not synced, except for the first `kept` of them.
    pub fn crash(&self, kept: usize) {
        let mut state = self.state();
        let pending = std::mem::take(&mut state.pending);
        for batch in pending.into_iter().take(kept) {
            apply(&mut state.durable, batch);
        }
        state.entries = state.durable.clone();
    }

    /// The number of batches that are not synced.
    pub fn unsynced(&self) -> usize {
        self.state().pending.len()
    }
}

impl Database for MemoryDatabase {
    fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(self.state().entries.get(key).cloned())
    }

    fn write(&self, batch: Batch, sync: bool) -> io::Result<()> {
        let mut state = self.state();
        apply(&mut state.entries, batch.clone());
        state.pending.push(batch);
        if sync {
            let pending = std::mem::take(&mut state.pending);
            for batch in pending {
                apply(&mut state.durable, batch);
            }
        }
        Ok(())
    }

    fn scan(&self, from: &[u8], to: &[u8], limit: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if from >= to {
            return Ok(Vec::new());
        }
        Ok(self
            .state()
            .entries
            .range::<[u8], _>((Bound::Included(from), Bound::Excluded(to)))
            .take(limit)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    fn scan_back(
        &self,
        from: &[u8],
        to: &[u8],
        limit: usize,
    ) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if from >= to {
            return Ok(Vec::new());
        }
        Ok(self
            .state()
            .entries
            .range::<[u8], _>((Bound::Included(from), Bound::Excluded(to)))
            .rev()
            .take(limit)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }
}
