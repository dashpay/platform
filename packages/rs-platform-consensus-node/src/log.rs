//! The log of a height: everything the state machine was told and answered, in order.
//!
//! A height has a file of its own. It holds frames of a CRC-32, a length and an [`Entry`]. A
//! frame that is cut short or damaged ends the log, as after a crash.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use platform_consensus::machine::{Beginning, Input, Peer, RunResult, Step, Timeout};
use platform_consensus::proto::abci::ResponsePrepareProposal;
use platform_consensus::proto::consensus as pbc;
use platform_consensus::proto::types as pb;
use platform_consensus::proto::types::SignedMsgType;
use platform_consensus::{BlockId, Message as ConsensusMessage, Time, VoteType};
use prost::Message;

/// The files of the log. Only the last one is written to.
pub trait LogStore: Send {
    /// The content of a height's file, when there is one.
    fn read(&mut self, height: i64) -> io::Result<Option<Vec<u8>>>;
    /// Starts the file of a height, empty, and writes to it from now on.
    fn create(&mut self, height: i64) -> io::Result<()>;
    /// Cuts the file of a height to `length` bytes, and writes to it from now on.
    fn resume(&mut self, height: i64, length: usize) -> io::Result<()>;
    /// Adds bytes to the file.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Puts the file on disk. The file and what it holds survive a crash after this.
    fn sync(&mut self) -> io::Result<()>;
    /// Deletes the files of the heights below one.
    fn remove_below(&mut self, height: i64) -> io::Result<()>;
    /// What another program that ran this node before was told at a height, in the form of
    /// [`write_log`].
    fn handover(&mut self, _height: i64) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

/// One thing in the log.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Entry {
    /// What the height starts with.
    Beginning(Beginning),
    /// An input.
    Input(Input),
    /// What the environment answered to a request.
    Answer(Answer),
}

/// The answer to a request.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct Answer {
    /// Which request it was.
    #[prost(uint32, tag = "1")]
    pub(crate) kind: u32,
    /// A digest of the request.
    #[prost(fixed64, tag = "2")]
    pub(crate) request: u64,
    /// The answer, in the form the kind of request gives it.
    #[prost(bytes = "vec", repeated, tag = "3")]
    pub(crate) parts: Vec<Vec<u8>>,
}

/// The kind of a request for a signature.
pub(crate) const SIGN: u32 = 2;

impl Answer {
    /// Whether the signer was asked and gave nothing. When the guard refused, there is no part.
    fn is_unsigned(&self) -> bool {
        self.kind == SIGN && self.parts.first().is_some_and(Vec::is_empty)
    }
}

#[derive(Clone, PartialEq, Message)]
struct StoredBeginning {
    #[prost(sint64, tag = "1")]
    start_time: i64,
    #[prost(sint64, optional, tag = "2")]
    commit_time: Option<i64>,
    #[prost(bool, tag = "3")]
    propose_immediately: bool,
    #[prost(string, repeated, tag = "4")]
    peers: Vec<String>,
    #[prost(int64, tag = "5")]
    catch_up_height: i64,
    #[prost(sint64, tag = "6")]
    catch_up_until: i64,
}

/// An input. The fields a kind of input does not have stay empty.
#[derive(Clone, PartialEq, Message)]
struct StoredInput {
    #[prost(uint32, tag = "1")]
    kind: u32,
    #[prost(bytes = "vec", tag = "2")]
    message: Vec<u8>,
    #[prost(string, optional, tag = "3")]
    peer: Option<String>,
    #[prost(uint64, tag = "4")]
    connection: u64,
    #[prost(sint64, tag = "5")]
    time: i64,
    #[prost(int64, tag = "6")]
    height: i64,
    #[prost(int32, tag = "7")]
    round: i32,
    #[prost(uint32, tag = "8")]
    step: u32,
    #[prost(int32, tag = "9")]
    vote_type: i32,
}

const START: u32 = 1;
const FIRST_ROUND: u32 = 2;
const MESSAGE: u32 = 3;
const TIMEOUT: u32 = 4;
const TRANSACTIONS: u32 = 5;
const MAJORITY: u32 = 6;
const CONNECTED: u32 = 7;
const DISCONNECTED: u32 = 8;
const CATCH_UP: u32 = 9;
const SIGNED: u32 = 10;
const READY: u32 = 11;
const BUILT: u32 = 12;
const CHECKED: u32 = 13;
const FAILED: u32 = 14;
const RESTARTED: u32 = 15;

#[derive(Clone, PartialEq, Message)]
struct StoredEntry {
    #[prost(message, optional, tag = "1")]
    beginning: Option<StoredBeginning>,
    #[prost(message, optional, tag = "2")]
    input: Option<StoredInput>,
    #[prost(message, optional, tag = "3")]
    answer: Option<Answer>,
}

fn nanos(time: Time) -> i64 {
    time.0.clamp(i64::MIN.into(), i64::MAX.into()) as i64
}

/// Whether an input goes into the log. Heartbeats and votes to skip a round do not: what comes of
/// them is a round skip certificate, which does.
pub(crate) fn is_logged(input: &Input) -> bool {
    !matches!(
        input,
        Input::ProposerSilent(_)
            | Input::RoundSkipSigned { .. }
            | Input::HeartbeatSigned { .. }
            | Input::Message {
                message: ConsensusMessage::ProposerHeartbeat(_)
                    | ConsensusMessage::RoundSkipVote(_),
                ..
            }
    )
}

impl StoredInput {
    fn new(input: &Input) -> Self {
        let kind = |kind| Self {
            kind,
            ..Self::default()
        };
        match input {
            Input::Start => kind(START),
            Input::FirstRound => kind(FIRST_ROUND),
            Input::Message {
                message,
                from,
                received,
            } => Self {
                message: message.to_proto().encode_to_vec(),
                peer: from.as_ref().map(|peer| peer.id.clone()),
                connection: from.as_ref().map_or(0, |peer| peer.connection),
                time: nanos(*received),
                ..kind(MESSAGE)
            },
            Input::Timeout(timeout) => Self {
                time: timeout.duration,
                height: timeout.height,
                round: timeout.round,
                step: timeout.step as u32,
                ..kind(TIMEOUT)
            },
            Input::TransactionsAvailable => kind(TRANSACTIONS),
            Input::PeerMajority {
                peer,
                height,
                round,
                vote_type,
                block_id,
            } => Self {
                peer: Some(peer.clone()),
                height: *height,
                round: *round,
                vote_type: SignedMsgType::from(*vote_type).into(),
                message: block_id.to_proto().encode_to_vec(),
                ..kind(MAJORITY)
            },
            Input::PeerConnected(peer) => Self {
                peer: Some(peer.clone()),
                ..kind(CONNECTED)
            },
            Input::PeerDisconnected(peer) => Self {
                peer: Some(peer.clone()),
                ..kind(DISCONNECTED)
            },
            Input::CatchUp { height } => Self {
                height: *height,
                ..kind(CATCH_UP)
            },
            Input::Ready { height, is_careful } => Self {
                height: *height,
                step: u32::from(*is_careful),
                ..kind(READY)
            },
            Input::Restarted => kind(RESTARTED),
            Input::Ran {
                height,
                number,
                result,
            } => {
                let number = *number;
                match result {
                    RunResult::Built { response, is_cut } => Self {
                        height: *height,
                        connection: number,
                        step: u32::from(*is_cut),
                        message: response.encode_to_vec(),
                        ..kind(BUILT)
                    },
                    RunResult::Checked => Self {
                        height: *height,
                        connection: number,
                        ..kind(CHECKED)
                    },
                    RunResult::Failed { at } => Self {
                        connection: number,
                        height: *height,
                        round: at.and_then(|at| i32::try_from(at).ok()).unwrap_or(-1),
                        ..kind(FAILED)
                    },
                }
            }
            Input::Signed { round, lock } => {
                let (locked_round, block_id) = lock.clone().unzip();
                Self {
                    round: *round,
                    height: locked_round.map_or(-1, i64::from),
                    message: block_id
                        .map(|block_id| block_id.to_proto().encode_to_vec())
                        .unwrap_or_default(),
                    ..kind(SIGNED)
                }
            }
            // These are not logged.
            Input::ProposerSilent(_)
            | Input::RoundSkipSigned { .. }
            | Input::HeartbeatSigned { .. } => Self::default(),
        }
    }

    fn read(self) -> Option<Input> {
        let block_id = || {
            let block_id = pb::BlockId::decode(self.message.as_slice()).ok()?;
            BlockId::from_proto(Some(&block_id)).ok()
        };
        Some(match self.kind {
            START => Input::Start,
            FIRST_ROUND => Input::FirstRound,
            MESSAGE => {
                let message = pbc::Message::decode(self.message.as_slice()).ok()?;
                Input::Message {
                    message: ConsensusMessage::from_proto(&message).ok()??,
                    from: self.peer.map(|id| Peer {
                        id,
                        connection: self.connection,
                    }),
                    received: Time(self.time.into()),
                }
            }
            TIMEOUT => Input::Timeout(Timeout {
                duration: self.time,
                height: self.height,
                round: self.round,
                step: Step::try_from(self.step as u8).ok()?,
            }),
            TRANSACTIONS => Input::TransactionsAvailable,
            MAJORITY => Input::PeerMajority {
                block_id: block_id()?,
                peer: self.peer?,
                height: self.height,
                round: self.round,
                vote_type: VoteType::try_from(self.vote_type).ok()?,
            },
            CONNECTED => Input::PeerConnected(self.peer?),
            DISCONNECTED => Input::PeerDisconnected(self.peer?),
            CATCH_UP => Input::CatchUp {
                height: self.height,
            },
            READY => Input::Ready {
                height: self.height,
                is_careful: self.step != 0,
            },
            RESTARTED => Input::Restarted,
            BUILT => Input::Ran {
                height: self.height,
                number: self.connection,
                result: RunResult::Built {
                    response: Box::new(
                        ResponsePrepareProposal::decode(self.message.as_slice()).ok()?,
                    ),
                    is_cut: self.step != 0,
                },
            },
            CHECKED => Input::Ran {
                height: self.height,
                number: self.connection,
                result: RunResult::Checked,
            },
            FAILED => Input::Ran {
                height: self.height,
                number: self.connection,
                result: RunResult::Failed {
                    at: usize::try_from(self.round).ok(),
                },
            },
            SIGNED => Input::Signed {
                lock: match i32::try_from(self.height).ok()? {
                    -1 => None,
                    round => Some((round, block_id()?)),
                },
                round: self.round,
            },
            _ => return None,
        })
    }
}

impl Entry {
    fn encode(&self) -> Vec<u8> {
        let mut stored = StoredEntry::default();
        match self {
            Self::Beginning(beginning) => {
                let (height, until) = beginning.catch_up.unwrap_or_default();
                stored.beginning = Some(StoredBeginning {
                    start_time: nanos(beginning.start_time),
                    commit_time: beginning.commit_time.map(nanos),
                    propose_immediately: beginning.propose_immediately,
                    peers: beginning.peers.iter().cloned().collect(),
                    catch_up_height: height,
                    catch_up_until: nanos(until),
                });
            }
            Self::Input(input) => stored.input = Some(StoredInput::new(input)),
            Self::Answer(answer) => stored.answer = Some(answer.clone()),
        }
        stored.encode_to_vec()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let stored = StoredEntry::decode(bytes).ok()?;
        if let Some(beginning) = stored.beginning {
            let catch_up = (beginning.catch_up_height > 0).then_some((
                beginning.catch_up_height,
                Time(beginning.catch_up_until.into()),
            ));
            return Some(Self::Beginning(Beginning {
                start_time: Time(beginning.start_time.into()),
                commit_time: beginning.commit_time.map(|time| Time(time.into())),
                propose_immediately: beginning.propose_immediately,
                peers: beginning.peers.into_iter().collect::<BTreeSet<_>>(),
                catch_up,
            }));
        }
        if let Some(input) = stored.input {
            return Some(Self::Input(input.read()?));
        }
        stored.answer.map(Self::Answer)
    }

    /// The entry with its checksum and length.
    pub(crate) fn frame(&self) -> Vec<u8> {
        let content = self.encode();
        let mut frame = crc32fast::hash(&content).to_le_bytes().to_vec();
        frame.extend((content.len() as u32).to_le_bytes());
        frame.extend(content);
        frame
    }
}

/// The entries at the start of a file that are whole, each with the offset where it ends.
pub(crate) fn read_entries(bytes: &[u8]) -> Vec<(Entry, usize)> {
    let mut entries = Vec::new();
    let mut at = 0;
    while let Some((entry, end)) = read_entry(bytes, at) {
        entries.push((entry, end));
        at = end;
    }
    entries
}

/// Something in the log that matters to another program that goes on from here.
#[derive(Debug, Clone, PartialEq)]
pub enum Logged {
    /// An input.
    Input(Box<Input>),
    /// The signer was asked for a signature, and gave none.
    NotSigned,
}

/// Reads what is in the log of a height, as far as it is whole.
pub fn read_log(bytes: &[u8]) -> Vec<Logged> {
    read_entries(bytes)
        .into_iter()
        .filter_map(|(entry, _)| match entry {
            Entry::Input(input) => Some(Logged::Input(Box::new(input))),
            Entry::Answer(answer) if answer.is_unsigned() => Some(Logged::NotSigned),
            Entry::Beginning(_) | Entry::Answer(_) => None,
        })
        .collect()
}

/// Writes inputs as the log holds them.
pub fn write_log(inputs: &[Input]) -> Vec<u8> {
    let frames = inputs
        .iter()
        .map(|input| Entry::Input(input.clone()).frame());
    frames.flatten().collect()
}

/// Describes the entries of a file, one a line, for people who look into a fault.
pub fn describe_log(bytes: &[u8]) -> Vec<String> {
    read_entries(bytes)
        .into_iter()
        .map(|(entry, end)| match entry {
            Entry::Beginning(beginning) => format!("{end}: {beginning:?}"),
            Entry::Input(input) => format!("{end}: {input:?}"),
            Entry::Answer(answer) => {
                let sizes: Vec<_> = answer.parts.iter().map(Vec::len).collect();
                format!("{end}: answer {} with {sizes:?} bytes", answer.kind)
            }
        })
        .collect()
}

fn read_entry(bytes: &[u8], at: usize) -> Option<(Entry, usize)> {
    let number = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let checksum = number(at)?;
    let start = at + 8;
    let end = start.checked_add(number(at + 4)? as usize)?;
    let content = bytes.get(start..end)?;
    if crc32fast::hash(content) != checksum {
        return None;
    }
    Some((Entry::decode(content)?, end))
}

#[derive(Debug, Default)]
struct Files {
    /// The bytes of each file, and how many of them are on disk. A file whose creation is not on
    /// disk has none.
    files: BTreeMap<i64, (Vec<u8>, Option<usize>)>,
    current: i64,
}

/// A log in memory. [`MemoryLogs::crash`] makes it forget what was not synced.
#[derive(Debug, Clone, Default)]
pub struct MemoryLogs(Arc<Mutex<Files>>);

impl MemoryLogs {
    fn files(&self) -> MutexGuard<'_, Files> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Loses what was not synced, except for the first `kept` bytes of it.
    pub fn crash(&self, kept: usize) {
        let mut files = self.files();
        files.files.retain(|_, (bytes, synced)| match synced {
            Some(synced) => {
                bytes.truncate(synced.saturating_add(kept));
                *synced = bytes.len();
                true
            }
            None => false,
        });
    }

    /// The bytes that are not synced.
    pub fn unsynced(&self) -> usize {
        let files = self.files();
        files
            .files
            .values()
            .map(|(bytes, synced)| bytes.len() - synced.unwrap_or(0))
            .sum()
    }

    /// Loses everything, as with a new disk.
    pub fn clear(&self) {
        self.files().files.clear();
    }
}

impl LogStore for MemoryLogs {
    fn read(&mut self, height: i64) -> io::Result<Option<Vec<u8>>> {
        Ok(self
            .files()
            .files
            .get(&height)
            .map(|(bytes, _)| bytes.clone()))
    }

    fn create(&mut self, height: i64) -> io::Result<()> {
        let mut files = self.files();
        files.files.insert(height, (Vec::new(), None));
        files.current = height;
        Ok(())
    }

    fn resume(&mut self, height: i64, length: usize) -> io::Result<()> {
        let mut files = self.files();
        files.current = height;
        if let Some((bytes, synced)) = files.files.get_mut(&height) {
            bytes.truncate(length);
            *synced = synced.map(|synced| synced.min(length));
        }
        Ok(())
    }

    fn append(&mut self, content: &[u8]) -> io::Result<()> {
        let mut files = self.files();
        let current = files.current;
        if let Some((bytes, _)) = files.files.get_mut(&current) {
            bytes.extend(content);
        }
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        let mut files = self.files();
        let current = files.current;
        if let Some((bytes, synced)) = files.files.get_mut(&current) {
            *synced = Some(bytes.len());
        }
        Ok(())
    }

    fn remove_below(&mut self, height: i64) -> io::Result<()> {
        self.files().files.retain(|other, _| *other >= height);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_back_every_kind_of_entry() {
        let block_id = BlockId {
            hash: vec![1; 32],
            state_id: vec![2; 32],
            ..Default::default()
        };
        let entries = [
            Entry::Beginning(Beginning {
                start_time: Time(-5),
                commit_time: Some(Time(7)),
                propose_immediately: true,
                peers: ["a".to_string(), "b".to_string()].into(),
                catch_up: Some((9, Time(8))),
            }),
            Entry::Beginning(Beginning::fresh(Time(3))),
            Entry::Input(Input::Start),
            Entry::Input(Input::FirstRound),
            Entry::Input(Input::Timeout(Timeout {
                duration: -4,
                height: 5,
                round: 6,
                step: Step::PrevoteWait,
            })),
            Entry::Input(Input::TransactionsAvailable),
            Entry::Input(Input::PeerMajority {
                peer: "a".to_string(),
                height: 3,
                round: 2,
                vote_type: VoteType::Precommit,
                block_id: block_id.clone(),
            }),
            Entry::Input(Input::PeerConnected("a".to_string())),
            Entry::Input(Input::PeerDisconnected("a".to_string())),
            Entry::Input(Input::CatchUp { height: 4 }),
            Entry::Input(Input::Signed {
                round: 3,
                lock: Some((0, block_id)),
            }),
            Entry::Input(Input::Signed {
                round: 3,
                lock: None,
            }),
            Entry::Input(Input::Ready {
                height: 8,
                is_careful: true,
            }),
            Entry::Input(Input::Restarted),
            Entry::Input(Input::Ran {
                height: 8,
                number: 9,
                result: RunResult::Built {
                    response: Box::new(ResponsePrepareProposal {
                        app_hash: vec![4; 32],
                        app_version: 18,
                        ..Default::default()
                    }),
                    is_cut: true,
                },
            }),
            Entry::Input(Input::Ran {
                height: 8,
                number: 10,
                result: RunResult::Checked,
            }),
            Entry::Input(Input::Ran {
                height: 8,
                number: 11,
                result: RunResult::Failed { at: Some(0) },
            }),
            Entry::Input(Input::Ran {
                height: 8,
                number: 12,
                result: RunResult::Failed { at: None },
            }),
            Entry::Answer(Answer {
                kind: 3,
                request: u64::MAX,
                parts: vec![vec![1], Vec::new()],
            }),
        ];
        let mut bytes: Vec<u8> = entries.iter().flat_map(Entry::frame).collect();
        let whole = bytes.len();
        // A crash cuts the last entry short.
        bytes.extend(&Entry::Input(Input::Start).frame()[..5]);
        let read = read_entries(&bytes);
        assert_eq!(read.last().map(|(_, end)| *end), Some(whole));
        let read: Vec<_> = read.into_iter().map(|(entry, _)| entry).collect();
        assert_eq!(read, entries);
    }

    #[test]
    fn should_stop_at_damage() {
        let mut bytes = Entry::Input(Input::Start).frame();
        let first = bytes.len();
        bytes.extend(Entry::Input(Input::FirstRound).frame());
        bytes.extend(Entry::Input(Input::FirstRound).frame());
        bytes[first + 9] ^= 1;
        assert_eq!(read_entries(&bytes), [(Entry::Input(Input::Start), first)]);
        assert_eq!(crc32fast::hash(b"123456789"), 0xcbf4_3926);
    }
}
