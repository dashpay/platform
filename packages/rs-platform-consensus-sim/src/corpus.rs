//! The corpus `oracle/main.go` dumps from a Tenderdash node: each height's inputs, and the
//! digests Tenderdash computes from them.
//!
//! A file holds one record a height, each a `u32` length and then fields of a `u8` tag, a `u32`
//! length and the bytes. Integers are little-endian.

use std::fs;
use std::path::{Path, PathBuf};

/// An error in reading a corpus.
#[derive(Debug, thiserror::Error)]
pub enum CorpusError {
    #[error("cannot read {path}: {error}")]
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
    #[error("{0} is cut short or not a corpus file")]
    Malformed(PathBuf),
}

macro_rules! fields {
    ($($(#[$doc:meta])* $name:ident = $tag:literal,)*) => {
        /// One height of a chain as Tenderdash holds it.
        #[derive(Debug, Default, Clone)]
        pub struct Record {
            $($(#[$doc])* pub $name: Vec<u8>,)*
        }

        impl Record {
            fn set(&mut self, tag: u8, value: &[u8]) -> bool {
                match tag {
                    $($tag => self.$name = value.to_vec(),)*
                    _ => return false,
                }
                true
            }
        }
    };
}

fields! {
    /// The height, a `u64`.
    height = 1,
    /// The block's bytes as its parts held them.
    block = 2,
    /// The commit that decided the block.
    commit = 3,
    /// The application's `ResponseProcessProposal`.
    response = 4,
    /// The validator set of the first height in a file.
    validator_set = 5,
    /// The consensus parameters of the first height in a file.
    params = 6,
    /// The bytes of the witnesses, when the block has any and the node had them.
    witnesses = 7,
    header_hash = 16,
    part_set_header = 17,
    state_id = 18,
    data_hash = 19,
    last_commit_hash = 20,
    evidence_hash = 21,
    validators_hash = 22,
    next_validators_hash = 23,
    params_hash = 24,
    next_params_hash = 25,
    results_hash = 26,
    /// The hash the quorum signed for the block.
    block_sign_hash = 27,
    /// The hashes the quorum signed for the vote extensions, one after another.
    extension_sign_hashes = 28,
    /// The proTxHash of the proposer of the commit's round.
    proposer = 29,
}

/// The files of a corpus in the order of their heights.
pub fn files(directory: &Path) -> Result<Vec<PathBuf>, CorpusError> {
    let io = |error| CorpusError::Io {
        path: directory.to_path_buf(),
        error,
    };
    let mut files = fs::read_dir(directory)
        .map_err(io)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(io)?;
    files.retain(|path| path.extension().is_some_and(|extension| extension == "rec"));
    files.sort();
    Ok(files)
}

/// Reads the records of one file.
pub fn read(path: &Path) -> Result<Vec<Record>, CorpusError> {
    let bytes = fs::read(path).map_err(|error| CorpusError::Io {
        path: path.to_path_buf(),
        error,
    })?;
    parse(&bytes).ok_or_else(|| CorpusError::Malformed(path.to_path_buf()))
}

fn parse(mut bytes: &[u8]) -> Option<Vec<Record>> {
    let mut records = Vec::new();
    while !bytes.is_empty() {
        let mut fields = take_sized(&mut bytes)?;
        let mut record = Record::default();
        while let Some((&tag, rest)) = fields.split_first() {
            fields = rest;
            let value = take_sized(&mut fields)?;
            if !record.set(tag, value) {
                return None;
            }
        }
        records.push(record);
    }
    Some(records)
}

fn take_sized<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = bytes.split_first_chunk::<4>()?;
    let (value, rest) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
    *bytes = rest;
    Some(value)
}
