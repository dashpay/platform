//! Where a node keeps the orders of blocks that are ordered ahead: a directory for each stretch of
//! heights, and one signing record over all of them.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use platform_consensus::{Time, SECOND};
use platform_consensus_node::{
    FileLogs, Genesis, LogStore, OrderPlaces, OrderValidator, RocksDatabase, Store, Validator,
};
use platform_consensus_safety::{Guard, PlacedRecord, Record, RecordStore};
use tracing::warn;

use crate::home::SignerSettings;
use crate::program::now;

/// The orders in the data directory of a node.
pub(crate) struct OrderFiles {
    data: PathBuf,
    signer: SignerSettings,
    /// Whether only the operator says that this validator never voted on the chain.
    is_claimed_new: bool,
}

impl OrderFiles {
    pub(crate) fn new(data: &Path, signer: SignerSettings, is_claimed_new: bool) -> Self {
        Self {
            data: data.to_path_buf(),
            signer,
            is_claimed_new,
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

    /// What the signing record of the blocks says about that of the orders. So a node that lost the
    /// latter does not take itself for one that never voted on an order.
    fn note(&self) -> PathBuf {
        self.data.join("signing.orders")
    }

    fn read_note(&self) -> io::Result<Note> {
        let text = match fs::read_to_string(self.note()) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Note::Nothing),
            Err(error) => return Err(error),
        };
        // A note that is cut short is as good as one of a record.
        let time = text
            .strip_prefix(LOST_AT)
            .and_then(|time| time.strip_suffix('\n'));
        let time = time.and_then(|time| time.parse().ok());
        Ok(time.map_or(Note::Exists, |time| Note::LostAt(Time(time))))
    }

    fn write_note(&self, text: &str) -> io::Result<()> {
        let mut file = fs::File::create(self.note())?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::File::open(&self.data)?.sync_all()
    }

    /// The record, if there is one. A damaged one is as good as lost: what it does not tell any more
    /// may be out.
    fn read_record(&self, record: &mut PlacedRecord) -> io::Result<Option<Record>> {
        match record.load() {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                warn!(%error, "this validator starts without its record of orders");
                // The note comes first: with it, no record means a lost one.
                self.write_note("")?;
                record.set_aside()?;
                Ok(None)
            }
            stored => stored,
        }
    }

    /// Notes that this validator has no record of the blocks. It may have had one, and lost it with
    /// that of the orders.
    pub(crate) fn note_loss(&self, now: Time) -> io::Result<()> {
        self.write_note(&format!("{LOST_AT}{}\n", now.0))
    }

    /// Whether this validator can have voted on orders since a time, without a record of it.
    fn may_have_voted_since(&self, start: Time, now: Time) -> io::Result<bool> {
        Ok(match self.read_note()? {
            Note::Nothing => !self.data.join("signing.json").exists(),
            Note::Exists => true,
            // A block from the future shows that this node's clock is behind, and so may it have
            // been when it wrote the note.
            Note::LostAt(time) => time.plus(MARGIN) >= start || start > now.plus(MARGIN),
        })
    }
}

/// How far clocks may be apart.
const MARGIN: i64 = 2 * SECOND;
/// How the note starts that a record was lost.
const LOST_AT: &str = "lost at ";

enum Note {
    /// There is no note, so there was no record of orders.
    Nothing,
    /// There is a record of orders, or will be one as soon as this validator may vote.
    Exists,
    /// There was none of the blocks at this time.
    LostAt(Time),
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
        let path = self.data.join("orders.record");
        let mut record = PlacedRecord::open(&path).map_err(|error| text(&error))?;
        let stored = self
            .read_record(&mut record)
            .map_err(|error| text(&error))?;
        // The record comes first, then the note, and only then a vote. A crash in between leaves
        // an empty record, and nothing was signed.
        let (start, now) = (genesis.time, now().map_err(|error| text(&error))?);
        let is_lost = self
            .may_have_voted_since(start, now)
            .map_err(|error| text(&error))?;
        let is_missing = stored.is_none();
        let first = genesis.chain.initial_height;
        if is_missing && is_lost {
            warn!("this validator lost a signing record, so it waits before it votes on orders");
        } else if is_missing && !self.is_claimed_new {
            // It never voted on an order, whenever it comes to them.
            let beginning = Record::beginning(&genesis.chain.chain_id, pro_tx_hash, first);
            record.save(&beginning).map_err(|error| text(&error))?;
        }
        let mut guard = Guard::open(
            Box::new(record) as Box<dyn RecordStore + Send>,
            signer,
            &genesis.chain.chain_id,
            pro_tx_hash,
            now,
        )
        .map_err(|error| text(&error))?;
        if is_missing && !is_lost && self.is_claimed_new {
            guard
                .start_new_chain(first, 0)
                .map_err(|error| text(&error))?;
        }
        // A guard that waits makes its record by itself, and votes from then on.
        self.write_note("").map_err(|error| text(&error))?;
        Ok((Validator { pro_tx_hash, guard }, second))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_consensus::ConsensusParams;
    use platform_consensus_node::Chain;
    use platform_consensus_safety::Position;

    const START: Time = Time(1_000 * SECOND as i128);

    fn genesis(first: i64) -> Genesis {
        Genesis {
            chain: Chain {
                chain_id: "chain/orders".to_string(),
                initial_height: first,
            },
            time: START,
            core_height: 1,
            params: ConsensusParams::default(),
            quorum_type: 100,
            validators: None,
            app_state: Vec::new(),
        }
    }

    /// Whether a validator may vote on orders at once, after `prepare` set up its files.
    fn may_vote(is_claimed_new: bool, prepare: impl FnOnce(&OrderFiles)) -> bool {
        let data = tempfile::tempdir().expect("a directory");
        let key = data.path().join("key.json");
        let content = serde_json::json!({
            "pro_tx_hash": hex::encode([7; 32]),
            "quorums": {},
        });
        fs::write(&key, content.to_string()).expect("a key");
        let mut files = OrderFiles::new(data.path(), SignerSettings::File(key), is_claimed_new);
        prepare(&files);
        let (validator, _) = files.validator(&genesis(50)).expect("a validator");
        let record = validator.guard.record().cloned();
        if let Some(record) = &record {
            assert_eq!(record.position, Position::start_of(50));
            assert!(matches!(files.read_note(), Ok(Note::Exists)));
        }
        drop(validator);
        // The next start finds what this one left.
        let (again, _) = files.validator(&genesis(80)).expect("a validator");
        assert_eq!(again.guard.record(), record.as_ref());
        record.is_some()
    }

    /// The files of a validator that lost the records of blocks and orders.
    fn lost_files(data: &Path) -> OrderFiles {
        let key = data.join("key.json");
        let content = serde_json::json!({
            "pro_tx_hash": hex::encode([7; 32]),
            "quorums": {},
        });
        fs::write(&key, content.to_string()).expect("a key");
        let files = OrderFiles::new(data, SignerSettings::File(key), false);
        files.note_loss(now().unwrap()).unwrap();
        record_blocks(&files);
        files
    }

    #[test]
    fn should_wait_after_the_loss_of_a_record_that_it_got_by_waiting() {
        let data = tempfile::tempdir().expect("a directory");
        let mut files = lost_files(data.path());
        let start = now().unwrap();
        let at = |time: Time| Genesis {
            time,
            ..genesis(50)
        };
        let (mut validator, _) = files.validator(&at(start.plus(-SECOND))).unwrap();
        assert!(validator.guard.record().is_none(), "it has to wait");
        for number in 1..=2 {
            let time = start.plus(10 * SECOND + number * SECOND);
            validator
                .guard
                .follow_commit(59 + number, time, SECOND / 2, time)
                .unwrap();
        }
        assert!(validator.guard.record().is_some(), "it may vote now");
        drop(validator);
        fs::remove_file(data.path().join("orders.record")).unwrap();
        let (again, _) = files.validator(&at(now().unwrap())).unwrap();
        assert_eq!(again.guard.record(), None);
    }

    #[test]
    fn should_wait_when_its_clock_is_behind() {
        let data = tempfile::tempdir().expect("a directory");
        let mut files = lost_files(data.path());
        let tip = Genesis {
            time: now().unwrap().plus(30 * SECOND),
            ..genesis(50)
        };
        let (validator, _) = files.validator(&tip).unwrap();
        assert_eq!(validator.guard.record(), None);
    }

    fn record_blocks(files: &OrderFiles) {
        fs::write(files.data.join("signing.json"), "{}").expect("a record");
    }

    #[test]
    fn should_vote_on_orders_at_once_when_it_has_only_a_record_of_blocks() {
        assert!(may_vote(false, record_blocks));
        assert!(may_vote(true, record_blocks));
    }

    #[test]
    fn should_wait_when_it_can_have_voted_on_orders() {
        assert!(!may_vote(false, |_| {}));
        assert!(!may_vote(false, |files| {
            record_blocks(files);
            files.write_note("").expect("a note");
        }));
        assert!(!may_vote(false, |files| {
            record_blocks(files);
            files.note_loss(START.plus(SECOND)).expect("a note");
        }));
    }

    /// What it does not tell any more may be out, whether there is a note or not.
    #[test]
    fn should_wait_when_its_record_of_orders_is_damaged() {
        for has_note in [true, false] {
            assert!(!may_vote(false, |files| {
                record_blocks(files);
                if has_note {
                    files.write_note("").expect("a note");
                }
                fs::write(files.data.join("orders.record"), "half a record").expect("a file");
            }));
        }
    }

    #[test]
    fn should_not_wait_for_a_record_that_was_missing_before_there_were_orders() {
        assert!(may_vote(false, |files| {
            files.note_loss(START.plus(-60 * SECOND)).expect("a note");
            record_blocks(files);
        }));
    }
}
