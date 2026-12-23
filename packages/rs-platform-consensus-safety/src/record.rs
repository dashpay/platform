use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use platform_consensus::{BlockId, PartSetHeader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What a validator can sign once in a round, in the order it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordStep {
    /// Nothing is signed yet.
    Start,
    /// A proposal.
    Proposal,
    /// A prevote.
    Prevote,
    /// A precommit with its vote extensions.
    Precommit,
}

/// A place in the order of everything a validator may sign once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Position {
    /// The height.
    pub height: i64,
    /// The round.
    pub round: i32,
    /// The step.
    pub step: RecordStep,
}

/// The block a validator precommitted last at a height. It may prevote another one only with
/// prevotes from a round at least as new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// The round of the precommit.
    pub round: i32,
    #[serde(with = "hex")]
    hash: Vec<u8>,
    parts: u32,
    #[serde(with = "hex")]
    parts_hash: Vec<u8>,
    #[serde(with = "hex")]
    state_id: Vec<u8>,
}

impl Lock {
    /// A lock on a block since a round.
    pub fn new(round: i32, block_id: &BlockId) -> Self {
        Self {
            round,
            hash: block_id.hash.clone(),
            parts: block_id.part_set_header.total,
            parts_hash: block_id.part_set_header.hash.clone(),
            state_id: block_id.state_id.clone(),
        }
    }

    /// The block.
    pub fn block_id(&self) -> BlockId {
        BlockId {
            hash: self.hash.clone(),
            part_set_header: PartSetHeader {
                total: self.parts,
                hash: self.parts_hash.clone(),
            },
            state_id: self.state_id.clone(),
        }
    }
}

impl Position {
    /// Before everything that is signed at a height.
    pub fn start_of(height: i64) -> Self {
        Self {
            height,
            round: 0,
            step: RecordStep::Start,
        }
    }
}

/// The last thing a validator signed on a chain, or was about to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The chain.
    pub chain_id: String,
    /// The validator, as Dash Core prints its proTxHash.
    #[serde(with = "hex")]
    pub pro_tx_hash: [u8; 32],
    /// Where it signed.
    pub position: Position,
    /// The hash that covers everything it signed there.
    #[serde(with = "hex")]
    pub digest: [u8; 32],
    /// The block it is locked on at this height.
    pub lock: Option<Lock>,
    /// Why it signs nothing any more: another process signs for the same validator.
    pub stopped: Option<String>,
}

impl Record {
    /// The record of a validator that may sign from a height on.
    pub fn beginning(chain_id: &str, pro_tx_hash: [u8; 32], height: i64) -> Self {
        Self {
            chain_id: chain_id.to_string(),
            pro_tx_hash,
            position: Position::start_of(height),
            digest: [0; 32],
            lock: None,
            stopped: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    record: Record,
    #[serde(with = "hex")]
    checksum: [u8; 32],
}

fn checksum(record: &Record) -> io::Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(record)?).into())
}

/// Where a guard keeps its record.
pub trait RecordStore {
    /// Reads the record, when there is one. One that cannot be read is an error, never none.
    /// What this gives is on disk, even when the process died while it saved it.
    fn load(&mut self) -> io::Result<Option<Record>>;

    /// Replaces the record. It must be on disk when this returns.
    fn save(&mut self, record: &Record) -> io::Result<()>;

    /// Forgets the record. It must be gone from the disk when this returns.
    fn clear(&mut self) -> io::Result<()>;
}

impl<T: RecordStore + ?Sized> RecordStore for Box<T> {
    fn load(&mut self) -> io::Result<Option<Record>> {
        (**self).load()
    }

    fn save(&mut self, record: &Record) -> io::Result<()> {
        (**self).save(record)
    }

    fn clear(&mut self) -> io::Result<()> {
        (**self).clear()
    }
}

/// A record in a file, which this process locks for as long as the value lives.
pub struct FileRecord {
    path: PathBuf,
    _lock: File,
}

/// Opens files that only this user can read.
fn private() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

impl FileRecord {
    /// Takes the file for this process, or fails when another one has it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let lock = private().open(path.with_extension("lock"))?;
        lock.try_lock()?;
        Ok(Self {
            path: path.to_path_buf(),
            _lock: lock,
        })
    }

    fn directory(&self) -> &Path {
        match self.path.parent() {
            Some(directory) if !directory.as_os_str().is_empty() => directory,
            _ => Path::new("."),
        }
    }
}

impl RecordStore for FileRecord {
    fn load(&mut self) -> io::Result<Option<Record>> {
        let content = match fs::read(&self.path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let stored: Stored = serde_json::from_slice(&content)?;
        if checksum(&stored.record)? != stored.checksum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the signing record is damaged",
            ));
        }
        // A process that died after the rename may not have synced it.
        File::open(&self.path)?.sync_all()?;
        File::open(self.directory())?.sync_all()?;
        Ok(Some(stored.record))
    }

    fn save(&mut self, record: &Record) -> io::Result<()> {
        let stored = Stored {
            checksum: checksum(record)?,
            record: record.clone(),
        };
        // The old record stays whole until the new one is on disk.
        let next = self.path.with_extension("next");
        let mut file = private().truncate(true).open(&next)?;
        file.write_all(&serde_json::to_vec_pretty(&stored)?)?;
        file.sync_all()?;
        fs::rename(&next, &self.path)?;
        File::open(self.directory())?.sync_all()
    }

    fn clear(&mut self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => File::open(self.directory())?.sync_all(),
        }
    }
}
