//! Counts how often the process died while it ran a block. After a power cut the block is not at
//! fault, but one that kills twice runs again only when others managed to run it.
//!
//! When it died in the same transaction both times, only that one is at fault. This node keeps it
//! out of its mempool and builds blocks without it for a day. It never refuses an order that holds
//! it, so the votes of nodes that differ in this do not split.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use platform_consensus::machine::{Run, Task, Witnessed};
use platform_consensus::proto::abci::ResponseCheckTx;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::mempool::Checker;

/// After so many deaths a node runs only the block without transactions, until enough others ran
/// another one.
const TOO_MANY: u32 = 2;
/// How long a transaction stays out that ended the process twice, in seconds.
const QUARANTINE: u64 = 24 * 60 * 60;
/// Another version of the program may have no trouble with it.
const PROGRAM: &str = env!("CARGO_PKG_VERSION");

type Hash = [u8; 32];

/// What is known of the runs of a height.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    height: i64,
    deaths: u32,
    /// The deaths in a block without transactions.
    empty_deaths: u32,
    /// Whether a block runs now, and whether it has no transactions.
    running: Option<bool>,
    /// The transaction that ran at the last death.
    #[serde(default)]
    culprit: Option<Hash>,
    /// What stays out, whatever the height.
    #[serde(default)]
    quarantined: Vec<Quarantined>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Quarantined {
    transaction: Hash,
    /// In seconds since 1970.
    until: u64,
    program: String,
}

fn hash(transaction: &[u8]) -> Hash {
    Sha256::digest(transaction).into()
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// Where a run is, in a file that is not synced: it outlives the process, and need not outlive a
/// power cut. It holds the number of the transaction that runs, and then the hashes of all.
#[derive(Debug)]
pub(crate) struct Place(File);

impl Place {
    fn open(path: &Path, transactions: &[Vec<u8>]) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)?;
        let mut content = u32::MAX.to_le_bytes().to_vec();
        for transaction in transactions {
            content.extend(hash(transaction));
        }
        file.write_all_at(&content, 0)?;
        Ok(Self(file))
    }

    /// Notes that a transaction is about to run.
    pub(crate) fn turn_to(&self, index: usize) {
        // Without it the deaths tell nothing of the transaction, and count all the same.
        let _ = self.0.write_all_at(&(index as u32).to_le_bytes(), 0);
    }

    /// The transaction that ran at last, and all of the run.
    fn read(path: &Path) -> (Option<Hash>, Vec<Hash>) {
        let content = fs::read(path).unwrap_or_default();
        let Some((index, hashes)) = content.split_first_chunk::<4>() else {
            return (None, Vec::new());
        };
        let hashes = hashes.chunks_exact(32);
        let hashes: Vec<Hash> = hashes.filter_map(|one| one.try_into().ok()).collect();
        let index = u32::from_le_bytes(*index) as usize;
        (hashes.get(index).copied(), hashes)
    }
}

/// The transactions that this node keeps out, with the time until when. Clones share them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Quarantine(Arc<BTreeMap<Hash, u64>>);

impl Quarantine {
    fn holds(&self, transaction: &[u8]) -> bool {
        !self.0.is_empty()
            && self
                .0
                .get(&hash(transaction))
                .is_some_and(|until| now() < *until)
    }

    /// The place of a transaction that keeps a task from running, when nobody needs the task.
    pub(crate) fn blocks(&self, run: &Run) -> Option<usize> {
        if run.is_needed {
            return None;
        }
        match &run.task {
            Task::Build { order, without } => {
                let mut kept = order.txs.iter().enumerate();
                kept.find(|(index, one)| !without.contains(index) && self.holds(one))
                    .map(|(index, _)| index)
            }
            Task::Check(request) => request.txs.iter().position(|one| self.holds(one)),
        }
    }

    /// The same check of transactions, which lets none of these through.
    pub(crate) fn guard(&self, checker: Arc<dyn Checker>) -> Arc<dyn Checker> {
        match self.0.is_empty() {
            true => checker,
            false => Arc::new(Guarded {
                checker,
                quarantine: self.clone(),
            }),
        }
    }
}

struct Guarded {
    checker: Arc<dyn Checker>,
    quarantine: Quarantine,
}

impl Checker for Guarded {
    fn check(&self, offered: &Witnessed, is_again: bool) -> Result<ResponseCheckTx, String> {
        if self.quarantine.holds(&offered.transaction) {
            return Err(
                "this transaction ended this node twice, so it takes it not before a day".into(),
            );
        }
        self.checker.check(offered, is_again)
    }
}

/// The note on disk, which is there before a block runs. A node without a file only remembers.
#[derive(Debug, Clone, Default)]
pub struct Deaths {
    path: Option<PathBuf>,
    note: Note,
}

fn is_empty(task: &Task) -> bool {
    match task {
        Task::Build { order, without } => order.txs.len() == without.len(),
        Task::Check(request) => request.txs.is_empty(),
    }
}

impl Note {
    /// Takes in that the process died in a transaction of a run.
    fn take_death(&mut self, (culprit, all): (Option<Hash>, Vec<Hash>)) {
        self.deaths += 1;
        let last = std::mem::replace(&mut self.culprit, culprit);
        if self.deaths < TOO_MANY {
            return;
        }
        let guilty = match culprit.filter(|_| culprit == last) {
            // The others can run without it.
            Some(culprit) => {
                (self.deaths, self.culprit) = (0, None);
                vec![culprit]
            }
            None => all,
        };
        let until = now() + QUARANTINE;
        for transaction in guilty {
            warn!(
                transaction = hex::encode(transaction),
                height = self.height,
                "a transaction ended this node twice, so it keeps it out for a day"
            );
            self.quarantined.push(Quarantined {
                transaction,
                until,
                program: PROGRAM.to_string(),
            });
        }
    }
}

impl Deaths {
    /// Reads the note. One that says that a block ran is a death.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut note = match fs::read(path) {
            // A half written note is from a time before the run.
            Ok(content) => serde_json::from_slice::<Note>(&content).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Note::default(),
            Err(error) => return Err(error),
        };
        match note.running.take() {
            Some(true) => note.empty_deaths += 1,
            Some(false) => note.take_death(Place::read(&path.with_extension("place"))),
            None => {}
        }
        note.quarantined
            .retain(|one| now() < one.until && one.program == PROGRAM);
        let deaths = Self {
            path: Some(path.to_path_buf()),
            note,
        };
        deaths.save()?;
        if deaths.note.empty_deaths >= TOO_MANY {
            return Err(io::Error::other(format!(
                "the block of height {} ends this program even without any transaction",
                deaths.note.height
            )));
        }
        Ok(deaths)
    }

    /// The height whose transactions killed this node too often, if any.
    pub fn careful_height(&self) -> Option<i64> {
        (self.note.deaths >= TOO_MANY).then_some(self.note.height)
    }

    /// What this node keeps out.
    pub(crate) fn quarantine(&self) -> Quarantine {
        let quarantined = self.note.quarantined.iter();
        let quarantined = quarantined.map(|one| (one.transaction, one.until));
        Quarantine(Arc::new(quarantined.collect()))
    }

    /// Notes that a block is about to run. The note is on disk when this returns. Gives where to
    /// note the transactions.
    pub(crate) fn begin(&mut self, run: &Run) -> io::Result<Option<Place>> {
        if self.note.height != run.height {
            self.note = Note {
                height: run.height,
                quarantined: std::mem::take(&mut self.note.quarantined),
                ..Note::default()
            };
        }
        self.note.running = Some(is_empty(&run.task));
        let transactions = match &run.task {
            Task::Build { order, .. } => &order.txs,
            Task::Check(request) => &request.txs,
        };
        let place = self.path.as_ref().map(|path| path.with_extension("place"));
        let place = place.map(|place| Place::open(&place, transactions));
        self.save()?;
        place.transpose()
    }

    /// Notes that the run is over. A crash that comes before this reaches the disk counts as a
    /// death, and one is not too many.
    pub(crate) fn end(&mut self) {
        self.note.running = None;
        if let Some(path) = &self.path {
            let content = serde_json::to_vec(&self.note).unwrap_or_default();
            // The next note says the same.
            let _ = fs::write(path, content);
        }
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let next = path.with_extension("next");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&next)?;
        file.write_all(&serde_json::to_vec(&self.note)?)?;
        file.sync_all()?;
        fs::rename(&next, path)?;
        match path.parent() {
            Some(directory) if !directory.as_os_str().is_empty() => {
                File::open(directory)?.sync_all()
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use platform_consensus::proto::abci::RequestProcessProposal;

    use super::*;

    fn run(height: i64, without: &[usize]) -> Run {
        let order = RequestProcessProposal {
            height,
            txs: vec![vec![1], vec![2]],
            ..Default::default()
        };
        Run {
            height,
            number: 1,
            pause: 0,
            is_needed: false,
            task: Task::Build {
                order: Arc::new(order),
                without: without.iter().copied().collect::<BTreeSet<_>>(),
            },
        }
    }

    #[test]
    fn should_be_careful_after_the_second_death_at_a_height() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("run.json");
        let mut deaths = Deaths::open(&path).expect("it opens");
        deaths.begin(&run(5, &[])).expect("it writes");
        deaths.end();
        let deaths = Deaths::open(&path).expect("it opens");
        assert_eq!(deaths.careful_height(), None);
        for count in 1..=2 {
            let mut deaths = Deaths::open(&path).expect("it opens");
            deaths.begin(&run(5, &[])).expect("it writes");
            let deaths = Deaths::open(&path).expect("it opens");
            assert_eq!(deaths.careful_height(), (count == 2).then_some(5));
        }
        let mut deaths = Deaths::open(&path).expect("it opens");
        deaths.begin(&run(6, &[])).expect("it writes");
        let deaths = Deaths::open(&path).expect("it opens");
        assert_eq!(deaths.careful_height(), None);
    }

    /// Dies in the run of an order at a height, in the transaction at a place.
    fn die_at(path: &Path, height: i64, place: usize) -> Deaths {
        let mut deaths = Deaths::open(path).expect("it opens");
        let noted = deaths.begin(&run(height, &[])).expect("it writes");
        noted.expect("a file").turn_to(place);
        Deaths::open(path).expect("it opens")
    }

    #[test]
    fn should_keep_out_only_the_transaction_that_ended_the_process_twice() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("run.json");
        assert_eq!(die_at(&path, 5, 1).quarantine().blocks(&run(5, &[])), None);
        let mut deaths = die_at(&path, 5, 1);
        assert_eq!(deaths.careful_height(), None, "the rest can run");
        let quarantine = deaths.quarantine();
        assert_eq!(quarantine.blocks(&run(5, &[])), Some(1));
        assert_eq!(quarantine.blocks(&run(5, &[1])), None);
        let needed = Run {
            is_needed: true,
            ..run(5, &[])
        };
        assert_eq!(quarantine.blocks(&needed), None, "others ran it");

        struct Good;
        impl Checker for Good {
            fn check(&self, _: &Witnessed, _: bool) -> Result<ResponseCheckTx, String> {
                Ok(ResponseCheckTx::default())
            }
        }
        let checker = quarantine.guard(Arc::new(Good));
        assert!(checker.check(&Witnessed::from(vec![1]), false).is_ok());
        assert!(checker.check(&Witnessed::from(vec![2]), false).is_err());

        // It stays out at the next heights and after the next start, for a day.
        deaths.begin(&run(6, &[1])).expect("it writes");
        deaths.end();
        let mut deaths = Deaths::open(&path).expect("it opens");
        assert_eq!(deaths.quarantine().blocks(&run(7, &[])), Some(1));
        deaths.note.quarantined[0].until = now();
        deaths.save().expect("it writes");
        let mut deaths = Deaths::open(&path).expect("it opens");
        assert_eq!(deaths.note.quarantined, []);
        deaths.note.quarantined = vec![Quarantined {
            transaction: hash(&[2]),
            until: now() + 1000,
            program: "another".to_string(),
        }];
        deaths.save().expect("it writes");
        let deaths = Deaths::open(&path).expect("it opens");
        assert_eq!(deaths.quarantine().blocks(&run(7, &[])), None);
    }

    #[test]
    fn should_keep_out_all_when_it_cannot_tell_which_transaction_is_at_fault() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("run.json");
        die_at(&path, 5, 0);
        let deaths = die_at(&path, 5, 1);
        assert_eq!(deaths.careful_height(), Some(5));
        assert_eq!(deaths.quarantine().blocks(&run(5, &[0])), Some(1));
        assert_eq!(deaths.quarantine().blocks(&run(5, &[1])), Some(0));
    }

    #[test]
    fn should_not_start_after_two_deaths_without_any_transaction() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("run.json");
        for is_over in [false, true] {
            let mut deaths = Deaths::open(&path).expect("it opens");
            deaths.begin(&run(5, &[0, 1])).expect("it writes");
            assert_eq!(Deaths::open(&path).is_err(), is_over);
        }
    }
}
