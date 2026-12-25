//! Counts how often the process died while it ran a block. After a power cut the block is not at
//! fault, but one that kills twice runs again only when others managed to run it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use platform_consensus::machine::{Run, Task};
use serde::{Deserialize, Serialize};

/// After so many deaths a node runs only the block without transactions, until enough others ran
/// another one.
const TOO_MANY: u32 = 2;

/// What is known of the runs of a height.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    height: i64,
    deaths: u32,
    /// The deaths in a block without transactions.
    empty_deaths: u32,
    /// Whether a block runs now, and whether it has no transactions.
    running: Option<bool>,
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
            Some(false) => note.deaths += 1,
            None => {}
        }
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

    /// Notes that a block is about to run. The note is on disk when this returns.
    pub(crate) fn begin(&mut self, run: &Run) -> io::Result<()> {
        if self.note.height != run.height {
            self.note = Note {
                height: run.height,
                ..Note::default()
            };
        }
        self.note.running = Some(is_empty(&run.task));
        self.save()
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
    use std::sync::Arc;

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
