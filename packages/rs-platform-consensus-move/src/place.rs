use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use platform_consensus_node::{FileLogs, RocksDatabase};
use platform_consensus_safety::FileRecord;
use serde::{Deserialize, Serialize};

use crate::error::MoveError;
use crate::source;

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
}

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

    pub(crate) fn owner(&self) -> Result<Option<Owner>, MoveError> {
        match fs::read(self.note()) {
            Ok(bytes) => {
                let note: Note = serde_json::from_slice(&bytes).map_err(io::Error::from)?;
                Ok(Some(note.owner))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn set_owner(&self, owner: Owner) -> Result<(), MoveError> {
        let bytes = serde_json::to_vec(&Note { owner }).map_err(io::Error::from)?;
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
