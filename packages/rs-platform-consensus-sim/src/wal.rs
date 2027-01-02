//! Reads Tenderdash's write-ahead log.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use platform_consensus::proto::consensus::TimedWalMessage;
use prost::Message;

/// Reads the parts of the log in order. The one that is being written comes last.
pub fn read_log(directory: &Path) -> Result<Vec<TimedWalMessage>, Box<dyn Error>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    paths.sort_by_key(|path| (path.extension().is_none(), path.clone()));
    let mut messages = Vec::new();
    for path in paths {
        let bytes = fs::read(path)?;
        let mut rest = bytes.as_slice();
        // A checksum, a length and the message. The last one of a file may be cut short, and the
        // log then went on in another file.
        while let Some((head, tail)) = rest.split_at_checked(8) {
            let length = u32::from_be_bytes(head[4..].try_into()?) as usize;
            let Some((message, tail)) = tail.split_at_checked(length) else {
                break;
            };
            messages.push(TimedWalMessage::decode(message)?);
            rest = tail;
        }
    }
    Ok(messages)
}
