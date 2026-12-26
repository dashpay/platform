//! Tenderdash's consensus log: what it was told at each height, in order.
//!
//! It is a group of files, `wal.000`, `wal.001` and so on, with the newest one called `wal`. They
//! hold frames of a CRC-32C, a length and a message, both numbers with the high byte first.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use platform_consensus::machine::{Input, Peer, Step, Timeout};
use platform_consensus::proto::consensus::wal_message::Sum;
use platform_consensus::proto::consensus::{
    EndHeight, MsgInfo, TimedWalMessage, TimeoutInfo, WalMessage,
};
use platform_consensus::proto::types::EventDataRoundState;
use platform_consensus::{Message as ConsensusMessage, Time, SECOND};
use prost::Message;

use crate::level::read_file;
use crate::signed::place_of;

/// The longest message that Tenderdash writes.
const MAX_MESSAGE: usize = (1 << 20) + 24;
const HEAD: usize = 8;

/// Something in the log.
#[derive(Debug, Clone, PartialEq)]
// Most of them are inputs.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Entry {
    /// A message or a timeout.
    Input(Input),
    /// Where Tenderdash went.
    Step {
        height: i64,
        round: i32,
        step: String,
    },
    /// A height is decided.
    End(i64),
}

impl Entry {
    /// The height that Tenderdash was at, when the entry tells it.
    pub(crate) fn own_height(&self) -> Option<i64> {
        match self {
            Self::Step { height, .. } => Some(*height),
            Self::Input(Input::Message { from: Some(_), .. }) | Self::End(_) => None,
            Self::Input(input) => place_of(input).map(|(height, _)| height),
        }
    }
}

/// Where the log is, by its newest file.
pub(crate) struct Wal(PathBuf);

/// A file as far as it could be read.
struct Read {
    entries: Vec<Entry>,
    /// Where the last whole message ends.
    end: usize,
    /// Why there is no more.
    problem: Option<Problem>,
}

#[derive(Debug, PartialEq)]
enum Problem {
    /// The last message was not written to its end, as when the process is killed.
    CutShort,
    Damaged(String),
}

fn frame(bytes: &[u8]) -> Option<(u32, usize)> {
    let head = bytes.get(..HEAD)?;
    let number = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?))
    };
    Some((number(0)?, number(4)? as usize))
}

/// Whether there is a whole message anywhere in some bytes.
fn has_message(bytes: &[u8]) -> bool {
    (0..bytes.len()).any(|start| {
        let bytes = &bytes[start..];
        frame(bytes).is_some_and(|(checksum, length)| {
            (1..=MAX_MESSAGE).contains(&length)
                && bytes
                    .get(HEAD..HEAD + length)
                    .is_some_and(|message| crc32c::crc32c(message) == checksum)
        })
    })
}

fn read(bytes: &[u8]) -> Read {
    let mut entries = Vec::new();
    let mut end = 0;
    let problem = loop {
        let rest = &bytes[end..];
        if rest.is_empty() {
            break None;
        }
        let whole = frame(rest).and_then(|(checksum, length)| {
            let message = rest.get(HEAD..HEAD.checked_add(length)?)?;
            Some((checksum, message))
        });
        let Some((checksum, message)) = whole else {
            // A damaged length looks the same, but has messages after it.
            let is_too_long = frame(rest).is_some_and(|(_, length)| length > MAX_MESSAGE);
            break Some(match is_too_long || has_message(&rest[1..]) {
                true => Problem::Damaged("a length is wrong".to_string()),
                false => Problem::CutShort,
            });
        };
        if message.is_empty() || crc32c::crc32c(message) != checksum {
            // After a power failure the last message can be there with other content.
            break Some(match has_message(&rest[1..]) {
                true => Problem::Damaged("a checksum is wrong".to_string()),
                false => Problem::CutShort,
            });
        }
        match decode(message) {
            Ok(entry) => entries.extend(entry),
            Err(reason) => break Some(Problem::Damaged(reason)),
        }
        end += HEAD + message.len();
    };
    Read {
        entries,
        end,
        problem,
    }
}

/// Reads a message. Some only steer gossip and give nothing.
fn decode(bytes: &[u8]) -> Result<Option<Entry>, String> {
    let message = TimedWalMessage::decode(bytes).map_err(|error| error.to_string())?;
    let time = Time::from(message.time.unwrap_or_default()).canonical();
    let sum = message.msg.and_then(|message| message.sum);
    Ok(Some(match sum.ok_or("an empty message")? {
        Sum::EventDataRoundState(at) => Entry::Step {
            height: at.height,
            round: at.round,
            step: at.step,
        },
        Sum::EndHeight(end) => Entry::End(end.height),
        Sum::TimeoutInfo(timeout) => {
            let step = u8::try_from(timeout.step).map_err(|error| error.to_string())?;
            let duration = timeout.duration.unwrap_or_default();
            Entry::Input(Input::Timeout(Timeout {
                duration: duration
                    .seconds
                    .saturating_mul(SECOND)
                    .saturating_add(duration.nanos.into()),
                height: timeout.height,
                round: timeout.round,
                step: Step::try_from(step).map_err(|step| format!("there is no step {step}"))?,
            }))
        }
        Sum::MsgInfo(info) => {
            let message = info.msg.ok_or("no message")?;
            let read = ConsensusMessage::from_proto(&message);
            let message = match read {
                Ok(Some(message)) => message,
                Ok(None) => return Ok(None),
                // Tenderdash logs what peers send before it looks at it.
                Err(_) if !info.peer_id.is_empty() => return Ok(None),
                Err(error) => return Err(error.to_string()),
            };
            Entry::Input(Input::Message {
                message,
                from: (!info.peer_id.is_empty()).then_some(Peer {
                    id: info.peer_id,
                    connection: 0,
                }),
                received: time,
            })
        }
    }))
}

fn encode(entry: &Entry, time: Time) -> Option<Vec<u8>> {
    let sum = match entry {
        Entry::Step {
            height,
            round,
            step,
        } => Sum::EventDataRoundState(EventDataRoundState {
            height: *height,
            round: *round,
            step: step.clone(),
        }),
        Entry::End(height) => Sum::EndHeight(EndHeight { height: *height }),
        Entry::Input(Input::Timeout(timeout)) => Sum::TimeoutInfo(TimeoutInfo {
            duration: Some(prost_types::Duration {
                seconds: timeout.duration / SECOND,
                nanos: (timeout.duration % SECOND) as i32,
            }),
            height: timeout.height,
            round: timeout.round,
            step: timeout.step as u32,
        }),
        Entry::Input(Input::Message { message, from, .. }) => Sum::MsgInfo(MsgInfo {
            msg: Some(message.to_proto()),
            peer_id: from
                .as_ref()
                .map(|peer| peer.id.clone())
                .unwrap_or_default(),
        }),
        Entry::Input(_) => return None,
    };
    let message = TimedWalMessage {
        time: Some(time.into()),
        msg: Some(WalMessage { sum: Some(sum) }),
    }
    .encode_to_vec();
    let mut frame = crc32c::crc32c(&message).to_be_bytes().to_vec();
    frame.extend((message.len() as u32).to_be_bytes());
    frame.extend(message);
    Some(frame)
}

/// Tenderdash judges a proposal by the time it got it. Only messages have a time of their own, and
/// what is between them gets the one of the last message.
fn write_all(entries: &[Entry], now: Time) -> Vec<u8> {
    let mut times = entries.iter().map(|entry| match entry {
        Entry::Input(Input::Message { received, .. }) => Some(*received),
        _ => None,
    });
    let mut time = times.find_map(|time| time).unwrap_or(now);
    let mut bytes = Vec::new();
    for entry in entries {
        if let Entry::Input(Input::Message { received, .. }) = entry {
            time = *received;
        }
        bytes.extend(encode(entry, time).unwrap_or_default());
    }
    bytes
}

impl Wal {
    pub(crate) fn new(newest: &Path) -> Self {
        Self(newest.to_path_buf())
    }

    fn numbered(&self, number: u32) -> PathBuf {
        let mut path = self.0.clone().into_os_string();
        path.push(format!(".{number:03}"));
        path.into()
    }

    /// The numbers of the older files, in order.
    fn numbers(&self) -> io::Result<Vec<u32>> {
        let Some((directory, name)) = self.0.parent().zip(self.0.file_name()) else {
            return Ok(Vec::new());
        };
        let entries = match fs::read_dir(directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut numbers = Vec::new();
        for entry in entries {
            let entry = entry?.file_name();
            let (entry, name) = (entry.to_string_lossy(), name.to_string_lossy());
            let number = entry.strip_prefix(&*name);
            let number = number.and_then(|rest| rest.strip_prefix('.'));
            numbers.extend(number.and_then(|number| number.parse::<u32>().ok()));
        }
        numbers.sort_unstable();
        Ok(numbers)
    }

    /// The files with their sizes, which change whenever Tenderdash runs.
    pub(crate) fn looks(&self) -> io::Result<String> {
        let numbered = self
            .numbers()?
            .into_iter()
            .map(|number| self.numbered(number));
        let sizes = numbered
            .chain([self.0.clone()])
            .map(|path| match fs::metadata(path) {
                Ok(file) => Ok(file.len().to_string()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("none".to_string()),
                Err(error) => Err(error),
            });
        Ok(sizes.collect::<io::Result<Vec<_>>>()?.join(" "))
    }

    fn newest(&self) -> io::Result<Option<Vec<u8>>> {
        match read_file(&self.0) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether Tenderdash found its log damaged after the end of a height. It keeps the damaged
    /// file and goes on with what comes before the damage.
    fn was_cut_since(&self, height: i64) -> io::Result<bool> {
        let mut path = self.0.clone().into_os_string();
        path.push(".CORRUPTED");
        let bytes = match read_file(Path::new(&path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            bytes => bytes?,
        };
        let read = read(&bytes);
        let is_later = |entry: &Entry| match entry {
            Entry::End(end) => *end >= height,
            Entry::Step { height: at, .. } => *at > height,
            Entry::Input(_) => false,
        };
        let is_lost = matches!(read.problem, Some(Problem::Damaged(_)));
        Ok(is_lost && (read.entries.is_empty() || read.entries.iter().any(is_later)))
    }

    /// What was logged after a height, or why nobody can tell. Tenderdash syncs its log before it
    /// asks for a signature, so a log without gaps that reaches back to that height or an earlier
    /// one has everything that was signed since. When Tenderdash fetched the blocks before the
    /// current height it did not log their ends.
    pub(crate) fn since(&self, height: i64) -> io::Result<Result<Vec<Entry>, String>> {
        let Some(newest) = self.newest()? else {
            return Ok(Err("Tenderdash's log is missing".to_string()));
        };
        if self.was_cut_since(height)? {
            return Ok(Err(
                "Tenderdash dropped damaged parts of its log at this height".to_string(),
            ));
        }
        let mut numbers = self.numbers()?;
        let mut later: Vec<Entry> = Vec::new();
        let mut bytes = newest;
        let mut is_newest = true;
        let mut last_number = None;
        loop {
            let read = read(&bytes);
            if let Some(Problem::Damaged(reason)) = &read.problem {
                return Ok(Err(format!("Tenderdash's log is damaged: {reason}")));
            }
            if read.problem.is_some() && !is_newest {
                return Ok(Err("a file of Tenderdash's log is cut short".to_string()));
            }
            let start = read
                .entries
                .iter()
                .position(|entry| *entry == Entry::End(height));
            if let Some(start) = start {
                let mut entries: Vec<Entry> = read.entries.into_iter().skip(start + 1).collect();
                entries.append(&mut later);
                return Ok(Ok(entries));
            }
            // The end of height 0 starts every log, also one that takes the place of a lost one,
            // and peers may tell of old heights at any time.
            let reaches_back = |entry: &Entry| match entry {
                Entry::End(end) => (1..height).contains(end),
                entry => entry.own_height().is_some_and(|at| at <= height),
            };
            let goes_back = read.entries.iter().any(reaches_back);
            let mut entries = read.entries;
            entries.append(&mut later);
            if goes_back {
                return Ok(Ok(entries));
            }
            let Some(number) = numbers.pop() else {
                let reason = format!("Tenderdash's log does not lead up to height {height}");
                return Ok(Err(reason));
            };
            if last_number.is_some_and(|last| last != number + 1) {
                return Ok(Err("a file of Tenderdash's log is missing".to_string()));
            }
            last_number = Some(number);
            later = entries;
            bytes = read_file(&self.numbered(number))?;
            is_newest = false;
        }
    }

    /// Whether the log has the end of a height, from which Tenderdash would go on.
    pub(crate) fn has_end(&self, height: i64) -> io::Result<bool> {
        let mut bytes = self.newest()?.unwrap_or_default();
        for number in self.numbers()?.into_iter().rev() {
            let mut ends = read(&bytes)
                .entries
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::End(end) => Some(end),
                    _ => None,
                });
            if let Some(end) = ends.find(|end| *end > 0) {
                if end <= height {
                    break;
                }
            }
            bytes = read_file(&self.numbered(number))?;
        }
        Ok(read(&bytes).entries.contains(&Entry::End(height)))
    }

    /// Goes on with the log at the height after `height`, which this log does not lead up to.
    pub(crate) fn begin(&self, height: i64, entries: &[Entry], now: Time) -> io::Result<()> {
        let mut all = vec![Entry::End(height)];
        all.extend_from_slice(entries);
        let next = self.write_next(&write_all(&all, now))?;
        if self.0.exists() {
            let last = self.numbers()?.last().copied();
            let number = last.map_or(0, |last| last + 1);
            fs::rename(&self.0, self.numbered(number))?;
        }
        self.publish(&next)
    }

    /// Adds to the log of the current height.
    pub(crate) fn append(&self, entries: &[Entry], now: Time) -> io::Result<()> {
        let mut bytes = self.newest()?.unwrap_or_default();
        let end = read(&bytes).end;
        bytes.truncate(end);
        bytes.extend(write_all(entries, now));
        let next = self.write_next(&bytes)?;
        self.publish(&next)
    }

    fn directory(&self) -> &Path {
        self.0.parent().unwrap_or(Path::new("."))
    }

    fn write_next(&self, bytes: &[u8]) -> io::Result<PathBuf> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(self.directory())?;
        let mut next = self.0.clone().into_os_string();
        next.push(".next");
        let next = PathBuf::from(next);
        let mut options = File::options();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&next)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(next)
    }

    /// The new file takes the place of the newest one in one step.
    fn publish(&self, next: &Path) -> io::Result<()> {
        fs::rename(next, &self.0)?;
        File::open(self.directory())?.sync_all()
    }
}
