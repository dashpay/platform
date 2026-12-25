//! Where a node keeps the orders of blocks that are ordered ahead: a directory for each stretch of
//! heights, and one signing record over all of them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use platform_consensus_node::{
    FileLogs, Genesis, LogStore, OrderPlaces, OrderValidator, RocksDatabase, Store, Validator,
};
use platform_consensus_safety::{FileRecord, Guard, RecordStore};
use tracing::warn;

use crate::home::SignerSettings;
use crate::program::now;

/// The orders in the data directory of a node.
pub(crate) struct OrderFiles {
    data: PathBuf,
    signer: SignerSettings,
}

impl OrderFiles {
    pub(crate) fn new(data: &Path, signer: SignerSettings) -> Self {
        Self {
            data: data.to_path_buf(),
            signer,
        }
    }

    fn directory(&self) -> PathBuf {
        self.data.join("orders")
    }

    fn stretch(&self, first: i64) -> PathBuf {
        self.directory().join(format!("{first:020}"))
    }

    /// Deletes the stretches before one.
    fn forget_before(&self, first: i64) -> io::Result<()> {
        for entry in fs::read_dir(self.directory())? {
            let path = entry?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let number = name.and_then(|name| name.parse::<i64>().ok());
            if number.is_some_and(|number| number < first) {
                fs::remove_dir_all(path)?;
            }
        }
        Ok(())
    }

    /// The signing record of the blocks says that there is one of orders. So a node that lost the
    /// latter does not take itself for one that never voted on an order.
    fn note(&self) -> PathBuf {
        self.data.join("signing.has-orders")
    }

    fn write_note(&self) -> io::Result<()> {
        fs::File::create(self.note())?.sync_all()?;
        fs::File::open(&self.data)?.sync_all()
    }
}

impl OrderPlaces for OrderFiles {
    fn store(&mut self, first: i64) -> io::Result<Store> {
        let directory = self.stretch(first);
        fs::create_dir_all(&directory)?;
        self.forget_before(first)?;
        let database = RocksDatabase::open(&directory.join("blocks"))?;
        Ok(Store::new(Arc::new(database)))
    }

    fn logs(&mut self, first: i64) -> io::Result<Box<dyn LogStore>> {
        Ok(Box::new(FileLogs::open(&self.stretch(first).join("log"))?))
    }

    fn validator(&mut self, genesis: &Genesis) -> Result<OrderValidator, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let (pro_tx_hash, signer, second) = self.signer.open().map_err(|error| text(&error))?;
        let record = FileRecord::open(&self.data.join("orders.json")).map_err(|e| text(&e))?;
        let mut guard = Guard::open(
            Box::new(record) as Box<dyn RecordStore + Send>,
            signer,
            &genesis.chain.chain_id,
            pro_tx_hash,
            now().map_err(|error| text(&error))?,
        )
        .map_err(|error| text(&error))?;
        // The record comes first, then the note, and only then a vote. A crash in between leaves
        // an empty record, and nothing was signed.
        let is_noted = self.note().exists();
        let has_signed_blocks = self.data.join("signing.json").exists();
        if guard.record().is_none() {
            if is_noted || !has_signed_blocks {
                warn!(
                    "this validator lost a signing record, so it waits before it votes on orders"
                );
            } else {
                guard
                    .start_new_chain(genesis.chain.initial_height, 0)
                    .map_err(|error| text(&error))?;
            }
        }
        if guard.record().is_some() && !is_noted {
            self.write_note().map_err(|error| text(&error))?;
        }
        Ok((Validator { pro_tx_hash, guard }, second))
    }
}
