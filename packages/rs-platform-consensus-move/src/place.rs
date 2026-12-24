use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use platform_consensus::Time;
use platform_consensus_node::{FileLogs, RocksDatabase};
use platform_consensus_safety::FileRecord;
use serde::{Deserialize, Serialize};

use crate::error::MoveError;
use crate::source::{self, Locks};
use crate::wal::Wal;

/// Where a node keeps its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The directory of Tenderdash's databases, its `db-dir`.
    pub data: PathBuf,
    /// The kind of those databases, its `db-backend`.
    pub backend: String,
    /// The newest file of Tenderdash's consensus log, its `consensus.wal-file`.
    pub wal: PathBuf,
    /// Where Tenderdash's own signer notes what it signed last, when it has the keys in a file.
    pub sign_state: Option<PathBuf>,
    /// The directory for what the engine stores.
    pub engine: PathBuf,
}

/// Which program the data belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Owner {
    /// The engine, which goes on from Tenderdash's data.
    Engine,
    /// Nobody yet: the data is on its way back to Tenderdash.
    Nobody,
    /// Tenderdash, which can have gone on since.
    Tenderdash,
}

/// What a node of the engine has to know about its data before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    /// Whether the data was taken over. Then this validator can have voted before, whatever the
    /// operator says.
    pub is_imported: bool,
    /// Whether there is data of Tenderdash that nobody took over, and none of the engine.
    pub is_waiting: bool,
}

#[derive(Serialize, Deserialize)]
struct Note {
    owner: Owner,
    /// What Tenderdash's log looked like when the engine took it over.
    #[serde(default)]
    log: Option<String>,
    /// When the engine took it over for a node that was no validator, in nanoseconds.
    #[serde(default)]
    idle_since: Option<i64>,
}

/// Keeps Tenderdash from its data for as long as the value lives.
pub struct Held(#[allow(dead_code)] Locks);

impl Places {
    /// The engine's blocks and state.
    pub fn blocks(&self) -> PathBuf {
        self.engine.join("blocks")
    }

    /// The same while they are put together.
    pub(crate) fn unfinished(&self) -> PathBuf {
        self.engine.join("blocks.import")
    }

    /// The directory of the engine's log.
    pub fn log(&self) -> PathBuf {
        self.engine.join("log")
    }

    /// The record of what the engine signed last.
    pub fn record(&self) -> PathBuf {
        self.engine.join("signing.json")
    }

    /// A directory for files that are only needed meanwhile.
    pub(crate) fn scratch(&self) -> PathBuf {
        self.engine.join("move")
    }

    fn note(&self) -> PathBuf {
        self.engine.join("owner.json")
    }

    pub(crate) fn handover(&self, height: i64) -> PathBuf {
        FileLogs::handover_path(&self.log(), height)
    }

    /// Keeps Tenderdash from its data while the engine runs, so that the two never sign at once.
    pub fn hold(&self) -> Result<Held, MoveError> {
        Locks::take(&self.data).map(Held)
    }

    pub(crate) fn owner(&self) -> Result<Option<Owner>, MoveError> {
        Ok(self.read_note()?.map(|note| note.owner))
    }

    /// Whether Tenderdash ran since the engine took over from it, and so may have signed.
    pub(crate) fn has_foreign_log(&self) -> Result<bool, MoveError> {
        let Some(note) = self.read_note()? else {
            return Ok(false);
        };
        let log = note.log.filter(|_| note.owner == Owner::Engine);
        Ok(log.is_some_and(|log| Wal::new(&self.wal).looks().is_ok_and(|looks| looks != log)))
    }

    fn read_note(&self) -> Result<Option<Note>, MoveError> {
        match fs::read(self.note()) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).map_err(io::Error::from)?,
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn set_owner(&self, owner: Owner) -> Result<(), MoveError> {
        self.write_note(owner, None)
    }

    /// Notes that the engine has the data now, and since when when the node is no validator.
    pub(crate) fn set_engine(&self, idle_since: Option<Time>) -> Result<(), MoveError> {
        self.write_note(
            Owner::Engine,
            idle_since.and_then(|Time(nanos)| nanos.try_into().ok()),
        )
    }

    /// When the engine took the data over, if that was for a node that was no validator.
    pub(crate) fn idle_since(&self) -> Result<Option<Time>, MoveError> {
        let note = self.read_note()?.filter(|note| note.owner == Owner::Engine);
        Ok(note
            .and_then(|note| note.idle_since)
            .map(|nanos| Time(nanos.into())))
    }

    fn write_note(&self, owner: Owner, idle_since: Option<i64>) -> Result<(), MoveError> {
        let note = Note {
            owner,
            log: Some(Wal::new(&self.wal).looks()?),
            idle_since,
        };
        let bytes = serde_json::to_vec(&note).map_err(io::Error::from)?;
        Ok(replace(&self.note(), &bytes)?)
    }

    pub(crate) fn check_backend(&self) -> Result<(), MoveError> {
        match self.backend.as_str() {
            "goleveldb" => Ok(()),
            other => Err(MoveError::refused(format!(
                "Tenderdash's db-backend is {other}, and only goleveldb can be moved"
            ))),
        }
    }

    /// Fails when the engine runs from here. Nobody can start it while the value lives, if this
    /// node is a validator.
    pub(crate) fn stop_engine(&self) -> Result<FileRecord, MoveError> {
        let running = "the engine is running from this directory. Stop it first";
        fs::create_dir_all(&self.engine)?;
        let record = FileRecord::open(&self.record()).map_err(|_| MoveError::refused(running))?;
        for blocks in [self.blocks(), self.unfinished()] {
            if blocks.exists() {
                RocksDatabase::open(&blocks).map_err(|error| {
                    let place = blocks.display();
                    MoveError::refused(format!(
                        "{place} cannot be opened. Is the engine running? {error}"
                    ))
                })?;
            }
        }
        Ok(record)
    }

    /// Looks at the data before the engine starts from it. Fails when the engine must not.
    pub fn check(&self) -> Result<Origin, MoveError> {
        let has_store = self.blocks().exists();
        if !has_store && self.unfinished().exists() {
            return Err(MoveError::refused(
                "an import of Tenderdash's data was interrupted. Run `import` again",
            ));
        }
        let owner = self.owner()?;
        if matches!(owner, Some(Owner::Tenderdash | Owner::Nobody)) {
            return Err(MoveError::refused(
                "this node went back to Tenderdash. Run `import` to take over what it did since",
            ));
        }
        if self.has_foreign_log()? {
            return Err(MoveError::refused(
                "Tenderdash ran from this data since the engine took it over. Run `import` to \
                 take over what it signed",
            ));
        }
        Ok(Origin {
            is_imported: owner == Some(Owner::Engine),
            is_waiting: !has_store && source::has_data(&self.data),
        })
    }
}

/// Replaces a file in one step.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let next = path.with_extension("next");
    let mut file = File::create(&next)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&next, path)?;
    match path.parent() {
        Some(directory) => File::open(directory)?.sync_all(),
        None => Ok(()),
    }
}
