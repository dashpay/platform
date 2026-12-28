//! Reads messages the way Tenderdash's generated Go code does.
//!
//! The two decoders agree on every message an honest node sends. They differ on odd encodings
//! that nobody has a reason to send: `prost` refuses a varint with bits beyond the 64th, or a
//! field number beyond the 32nd, where Go drops the bits; and it merges a repeated time or a
//! repeated member of a `oneof`, where Go takes the last one, also when they are in two copies of
//! the message around them; and it wants text to be UTF-8. One such field in a block would be enough to part this engine from the network, so odd bytes are
//! first rewritten to what Go reads.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::LazyLock;

use prost::encoding::{encode_varint, encoded_len_varint};
use prost::{Message, Name};
use prost_types::field_descriptor_proto::{Label, Type};
use prost_types::{DescriptorProto, Duration, FileDescriptorSet, Timestamp};

use crate::block::check_timestamp;
use crate::{ConsensusError, SECOND};

const TIMESTAMP: &str = "google.protobuf.Timestamp";
const DURATION: &str = "google.protobuf.Duration";
/// How many messages a peer's message may hold, whatever its size, and for how many bytes one
/// more.
const MESSAGES_WITHIN: usize = 10_000;
const BYTES_PER_MESSAGE: usize = 64;

/// Decodes a message, accepting and reading exactly what Tenderdash does.
pub fn decode<M: Message + Name + Default>(bytes: &[u8]) -> Result<M, ConsensusError> {
    decode_without(bytes, &[])
}

/// Decodes a message of a peer as [`decode`] does, unless it holds so many messages in itself that
/// they would take far more memory than its bytes. No honest peer sends one.
pub fn decode_from_peer<M: Message + Name + Default>(bytes: &[u8]) -> Result<M, ConsensusError> {
    let mut room = MESSAGES_WITHIN + bytes.len() / BYTES_PER_MESSAGE;
    let schema = SCHEMAS.get(M::full_name().as_str());
    match schema.is_some_and(|schema| holds_more(bytes, schema, &mut room)) {
        true => Err(ConsensusError::decode(M::NAME, "too many messages in one")),
        false => decode(bytes),
    }
}

/// Whether there are more messages within a message than there is room for. Stops where it is
/// damaged.
fn holds_more(bytes: &[u8], schema: &Schema, room: &mut usize) -> bool {
    let mut reader = Reader { bytes, at: 0 };
    while let Ok(tag) = reader.varint() {
        let (number, wire_type) = ((tag >> 3) as i32, tag & 7);
        let content = match (schema.get(&number).map(|field| &field.kind), wire_type) {
            (Some(Kind::Message(name)), 2) => {
                let content = reader.length().and_then(|length| reader.take(length));
                content.map(|content| Some((name, content)))
            }
            _ => reader.skip(wire_type).map(|()| None),
        };
        let Ok(content) = content else { return false };
        let Some((name, content)) = content else {
            continue;
        };
        let Some(left) = room.checked_sub(1) else {
            return true;
        };
        *room = left;
        if SCHEMAS
            .get(name)
            .is_some_and(|schema| holds_more(content, schema, room))
        {
            return true;
        }
    }
    false
}

/// Decodes a message as [`decode`] does, by a schema that does not have some of its fields yet.
pub(crate) fn decode_without<M: Message + Name + Default>(
    bytes: &[u8],
    unknown: &[i32],
) -> Result<M, ConsensusError> {
    let failed = |reason: String| ConsensusError::decode(M::NAME, reason);
    let schema = SCHEMAS
        .get(M::full_name().as_str())
        .ok_or_else(|| failed("an unknown message".to_string()))?;
    if is_ordinary(bytes, schema, unknown) == Some(true) {
        return M::decode(bytes).map_err(|error| failed(error.to_string()));
    }
    let rewritten = rewrite(bytes, schema, unknown).map_err(|reason| failed(reason.to_string()))?;
    M::decode(rewritten.as_slice()).map_err(|error| failed(error.to_string()))
}

/// The bytes of all fields with a number, as they are in a message.
pub(crate) fn raw_fields(bytes: &[u8], number: i32) -> Result<Vec<u8>, ConsensusError> {
    let failed = |reason: &str| ConsensusError::decode("field", reason);
    let mut reader = Reader { bytes, at: 0 };
    let mut found = Vec::new();
    while !reader.is_done() {
        let start = reader.at;
        let tag = reader.varint().map_err(failed)?;
        reader.skip(tag & 7).map_err(failed)?;
        if (tag >> 3) as i32 == number {
            found.extend(&bytes[start..reader.at]);
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// A varint, in the low bits of its type.
    Varint { bits: u32, signed: bool },
    /// Eight or four bytes.
    Fixed(usize),
    /// Bytes.
    Bytes,
    /// Text, which Go takes even when it is not UTF-8. Such text is wrong wherever it matters, so
    /// it may as well be another wrong text.
    Text,
    /// A message, by its full name.
    Message(String),
}

#[derive(Debug)]
struct Field {
    kind: Kind,
    is_repeated: bool,
    /// The number of its `oneof`, of which only the last member counts.
    oneof: Option<i32>,
}

type Schema = BTreeMap<i32, Field>;

/// The fields of every message, from the descriptors the build left behind.
static SCHEMAS: LazyLock<BTreeMap<String, Schema>> = LazyLock::new(|| {
    let descriptors = include_bytes!(concat!(env!("OUT_DIR"), "/descriptors.bin"));
    let set = FileDescriptorSet::decode(descriptors.as_slice()).unwrap_or_default();
    let mut schemas = BTreeMap::new();
    for file in &set.file {
        for message in &file.message_type {
            add_schema(&mut schemas, file.package(), message);
        }
    }
    schemas
});

fn add_schema(schemas: &mut BTreeMap<String, Schema>, scope: &str, message: &DescriptorProto) {
    let name = format!("{scope}.{}", message.name());
    for nested in &message.nested_type {
        add_schema(schemas, &name, nested);
    }
    let schema = message
        .field
        .iter()
        .map(|field| {
            let varint = |bits, signed| Kind::Varint { bits, signed };
            let kind = match field.r#type() {
                Type::Message | Type::Group => {
                    Kind::Message(field.type_name().trim_start_matches('.').to_string())
                }
                Type::Bytes => Kind::Bytes,
                Type::String => Kind::Text,
                Type::Fixed64 | Type::Sfixed64 | Type::Double => Kind::Fixed(8),
                Type::Fixed32 | Type::Sfixed32 | Type::Float => Kind::Fixed(4),
                Type::Int32 | Type::Enum => varint(32, true),
                Type::Uint32 | Type::Sint32 => varint(32, false),
                Type::Bool | Type::Int64 | Type::Uint64 | Type::Sint64 => varint(64, false),
            };
            let field_schema = Field {
                kind,
                is_repeated: field.label() == Label::Repeated,
                oneof: field.oneof_index,
            };
            (field.number(), field_schema)
        })
        .collect();
    schemas.insert(name, schema);
}

/// The bytes of a message that are still to be read.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

const CUT_SHORT: &str = "the message is cut short";

impl<'a> Reader<'a> {
    fn is_done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    /// Ten bytes at most, of which bits beyond the 64th are dropped.
    fn varint(&mut self) -> Result<u64, &'static str> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = *self.bytes.get(self.at).ok_or(CUT_SHORT)?;
            self.at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err("a varint is too long")
    }

    /// A varint without needless bytes or bits.
    fn shortest_varint(&mut self) -> Option<u64> {
        let start = self.at;
        let value = self.varint().ok()?;
        let has_all_bits = self.at - start < 10 || self.bytes[self.at - 1] == 1;
        (has_all_bits && self.at - start == encoded_len_varint(value)).then_some(value)
    }

    fn shortest_length(&mut self) -> Option<usize> {
        usize::try_from(self.shortest_varint()? as i64).ok()
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], &'static str> {
        let end = self.at.checked_add(length).ok_or(CUT_SHORT)?;
        let taken = self.bytes.get(self.at..end).ok_or(CUT_SHORT)?;
        self.at = end;
        Ok(taken)
    }

    /// A list of numbers in one field. Its last number may reach beyond its end.
    fn list(&mut self, mut each: impl FnMut(u64)) -> Result<(), &'static str> {
        let length = self.length()?;
        let end = self.at.checked_add(length).ok_or(CUT_SHORT)?;
        if end > self.bytes.len() {
            return Err(CUT_SHORT);
        }
        while self.at < end {
            each(self.varint()?);
        }
        Ok(())
    }

    fn length(&mut self) -> Result<usize, &'static str> {
        usize::try_from(self.varint()? as i64).map_err(|_| "a negative length")
    }

    /// Passes over a field nobody knows, and over the group it may start.
    fn skip(&mut self, wire_type: u64) -> Result<(), &'static str> {
        let mut depth = 0;
        let mut wire_type = wire_type;
        loop {
            match wire_type {
                0 => drop(self.varint()?),
                1 => drop(self.take(8)?),
                2 => {
                    let length = self.length()?;
                    self.take(length)?;
                }
                3 => depth += 1,
                4 if depth == 0 => return Err("the end of no group"),
                4 => depth -= 1,
                5 => drop(self.take(4)?),
                _ => return Err("an unknown wire type"),
            }
            if depth == 0 {
                return Ok(());
            }
            wire_type = self.varint()? & 7;
        }
    }
}

/// Whether nothing in a message is odd, so that `prost` reads it as Go does. Gives nothing when it
/// is damaged.
fn is_ordinary(bytes: &[u8], schema: &Schema, unknown: &[i32]) -> Option<bool> {
    let mut reader = Reader { bytes, at: 0 };
    // The `oneof`s and the messages there were that belong there once, by their numbers.
    let (mut oneofs, mut messages) = (0_u64, 0_u64);
    let is_second = |seen: &mut u64, number: i32| {
        let Some(bit) = u32::try_from(number)
            .ok()
            .and_then(|n| 1_u64.checked_shl(n))
        else {
            return true;
        };
        let was_there = *seen & bit != 0;
        *seen |= bit;
        was_there
    };
    while !reader.is_done() {
        let tag = u32::try_from(reader.shortest_varint()?).ok()?;
        let (number, wire_type) = ((tag >> 3) as i32, u64::from(tag & 7));
        let field = schema.get(&number).filter(|_| !unknown.contains(&number))?;
        if field
            .oneof
            .is_some_and(|oneof| is_second(&mut oneofs, oneof))
        {
            return Some(false);
        }
        match &field.kind {
            Kind::Varint { .. } if wire_type == 0 => drop(reader.shortest_varint()?),
            Kind::Varint { .. } if wire_type == 2 && field.is_repeated => {
                let length = reader.shortest_length()?;
                let bytes = reader.take(length).ok()?;
                let mut list = Reader { bytes, at: 0 };
                while !list.is_done() {
                    list.shortest_varint()?;
                }
            }
            Kind::Fixed(size @ 8) if wire_type == 1 => drop(reader.take(*size).ok()?),
            Kind::Fixed(size @ 4) if wire_type == 5 => drop(reader.take(*size).ok()?),
            Kind::Bytes | Kind::Text | Kind::Message(_) if wire_type == 2 => {
                let length = reader.shortest_length()?;
                let content = reader.take(length).ok()?;
                let is_ordinary = match &field.kind {
                    Kind::Text => std::str::from_utf8(content).is_ok(),
                    Kind::Message(name) => {
                        let is_repeated = !field.is_repeated && is_second(&mut messages, number);
                        !is_repeated
                            && (!is_time(name) || is_in_range(name, content))
                            && is_ordinary(content, SCHEMAS.get(name)?, &[])?
                    }
                    _ => true,
                };
                if !is_ordinary {
                    return Some(false);
                }
            }
            _ => return Some(false),
        }
    }
    Some(true)
}

/// A message in the form `prost` reads as Go reads the original.
fn rewrite(bytes: &[u8], schema: &Schema, unknown: &[i32]) -> Result<Vec<u8>, &'static str> {
    let mut reader = Reader { bytes, at: 0 };
    let mut written = Vec::with_capacity(bytes.len());
    // Where the last field of each kind is that a later one takes the place of, and those that
    // gave way to later ones.
    let mut replaced: HashMap<Replaces, Range<usize>> = HashMap::new();
    let mut gone: Vec<Range<usize>> = Vec::new();
    // The contents of messages that belong there once.
    let mut messages: BTreeMap<i32, Vec<&[u8]>> = BTreeMap::new();
    while !reader.is_done() {
        let tag = reader.varint()?;
        let (number, wire_type) = ((tag >> 3) as i32, tag & 7);
        if wire_type == 4 {
            return Err("the end of no group");
        }
        if number <= 0 {
            return Err("an illegal field number");
        }
        let Some(field) = schema.get(&number).filter(|_| !unknown.contains(&number)) else {
            reader.skip(wire_type)?;
            continue;
        };
        let replaces = match (&field.kind, field.oneof) {
            (_, Some(oneof)) => Some(Replaces::Oneof(oneof)),
            (Kind::Message(_), _) if field.is_repeated => None,
            (Kind::Message(name), _) if is_time(name) => Some(Replaces::Field(number)),
            (Kind::Message(_), _) if wire_type == 2 => {
                let length = reader.length()?;
                let contents = messages.entry(number).or_default();
                contents.push(reader.take(length)?);
                continue;
            }
            _ => None,
        };
        let start = written.len();
        rewrite_field(&mut reader, number, wire_type, field, &mut written)?;
        let earlier = replaces.and_then(|replaces| replaced.insert(replaces, start..written.len()));
        gone.extend(earlier);
    }
    if !gone.is_empty() {
        gone.sort_unstable_by_key(|range| range.start);
        let mut kept = Vec::with_capacity(written.len());
        let mut at = 0;
        for range in gone {
            kept.extend_from_slice(&written[at..range.start]);
            at = range.end;
        }
        kept.extend_from_slice(&written[at..]);
        written = kept;
    }
    for (number, contents) in messages {
        let Some(Kind::Message(name)) = schema.get(&number).map(|field| &field.kind) else {
            continue;
        };
        // Go reads a second one into what it read from the first.
        match contents[..] {
            [content] => rewrite_message(number, name, content, &mut written)?,
            _ => {
                let schema = SCHEMAS.get(name).ok_or("an unknown message")?;
                for content in &contents {
                    check_ends(content, schema)?;
                }
                rewrite_message(number, name, &contents.concat(), &mut written)?;
            }
        }
    }
    Ok(written)
}

/// Whether Go keeps a type of its own for a message, which it does not merge.
fn is_time(name: &str) -> bool {
    name == TIMESTAMP || name == DURATION
}

/// Checks that a message ends where its last field does.
fn check_ends(bytes: &[u8], schema: &Schema) -> Result<(), &'static str> {
    let mut reader = Reader { bytes, at: 0 };
    while !reader.is_done() {
        let tag = reader.varint()?;
        let (number, wire_type) = ((tag >> 3) as i32, tag & 7);
        match schema.get(&number).map(|field| &field.kind) {
            Some(Kind::Varint { .. }) if wire_type == 2 => reader.list(|_| ())?,
            _ => reader.skip(wire_type)?,
        }
    }
    Ok(())
}

fn rewrite_message(
    number: i32,
    name: &str,
    content: &[u8],
    written: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let schema = SCHEMAS.get(name).ok_or("an unknown message")?;
    let content = rewrite(content, schema, &[])?;
    if is_time(name) && !is_in_range(name, &content) {
        return Err("a time is out of range");
    }
    encode_varint((number as u64) << 3 | 2, written);
    encode_varint(content.len() as u64, written);
    written.extend(content);
    Ok(())
}

/// Whether Go takes a time or a duration.
fn is_in_range(name: &str, content: &[u8]) -> bool {
    if name == TIMESTAMP {
        return Timestamp::decode(content).is_ok_and(|time| check_timestamp(&time).is_ok());
    }
    Duration::decode(content).is_ok_and(|Duration { seconds, nanos }| {
        let total = i128::from(seconds) * i128::from(SECOND) + i128::from(nanos);
        nanos.unsigned_abs() < 1_000_000_000
            && (seconds == 0 || nanos == 0 || (seconds < 0) == (nanos < 0))
            && i64::try_from(total).is_ok()
    })
}

/// What a later field takes the place of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Replaces {
    Oneof(i32),
    Field(i32),
}

fn rewrite_field(
    reader: &mut Reader<'_>,
    number: i32,
    wire_type: u64,
    field: &Field,
    written: &mut Vec<u8>,
) -> Result<(), &'static str> {
    const WRONG_TYPE: &str = "a wrong wire type";
    let tag = |wire_type: u64| (number as u64) << 3 | wire_type;
    match &field.kind {
        Kind::Varint { bits, signed } => {
            let mut write = |value: u64| {
                let value = match (bits, signed) {
                    (32, true) => value as i32 as u64,
                    (32, false) => value as u32 as u64,
                    _ => value,
                };
                encode_varint(tag(0), written);
                encode_varint(value, written);
            };
            match wire_type {
                0 => write(reader.varint()?),
                2 if field.is_repeated => reader.list(write)?,
                _ => return Err(WRONG_TYPE),
            }
        }
        Kind::Fixed(size) => {
            let fixed = if *size == 8 { 1 } else { 5 };
            if wire_type != fixed {
                return Err(WRONG_TYPE);
            }
            encode_varint(tag(fixed), written);
            written.extend(reader.take(*size)?);
        }
        Kind::Bytes | Kind::Text | Kind::Message(_) => {
            if wire_type != 2 {
                return Err(WRONG_TYPE);
            }
            let length = reader.length()?;
            let content = reader.take(length)?;
            let text;
            let content = match &field.kind {
                Kind::Message(name) => return rewrite_message(number, name, content, written),
                Kind::Text => {
                    text = String::from_utf8_lossy(content);
                    text.as_bytes()
                }
                _ => content,
            };
            encode_varint(tag(2), written);
            encode_varint(content.len() as u64, written);
            written.extend(content);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::consensus as pbc;
    use crate::proto::types as pb;

    #[test]
    fn should_read_ordinary_messages_unchanged() {
        let header = pb::Header {
            height: -5,
            chain_id: "chain".to_string(),
            time: Some(Timestamp {
                seconds: -7,
                nanos: 9,
            }),
            ..Default::default()
        };
        let read: pb::Header = decode(&header.encode_to_vec()).unwrap();
        assert_eq!(read, header);
    }

    #[test]
    fn should_read_many_repeated_fields_in_little_time() {
        let start = std::time::Instant::now();
        // An unknown field at the end, so that they have to be rewritten.
        let mut message = [0x08, 2].repeat(500_000);
        message.extend([0x08, 1, 0x7a, 0]);
        let vote: pb::Vote = decode(&message).unwrap();
        assert_eq!(vote.r#type, 1);
        // Members of a `oneof`, times, and copies of one message.
        let mut message = [0x0a, 0].repeat(500_000);
        message.extend([0x12, 0]);
        let read: pbc::Message = decode(&message).unwrap();
        assert!(matches!(
            read.sum,
            Some(pbc::message::Sum::NewValidBlock(_))
        ));
        let message = [0x22, 2, 0x08, 5].repeat(300_000);
        let header: pb::Header = decode(&message).unwrap();
        assert_eq!(header.time.unwrap().seconds, 5);
        let message = [0x0a, 2, 0x18, 7].repeat(300_000);
        let block: pb::Block = decode(&message).unwrap();
        assert_eq!(block.header.unwrap().height, 7);
        // Far more than a busy machine needs, and far less than when each field looks at all others.
        assert!(start.elapsed() < std::time::Duration::from_secs(200));
    }

    #[test]
    fn should_refuse_a_message_of_a_peer_that_is_much_larger_in_memory() {
        let set = |count| pb::ValidatorSet {
            validators: vec![pb::Validator::default(); count],
            ..pb::ValidatorSet::default()
        };
        // Each validator takes two bytes.
        let small = set(10_000).encode_to_vec();
        assert!(decode_from_peer::<pb::ValidatorSet>(&small).is_ok());
        let large = set(20_000).encode_to_vec();
        assert!(decode_from_peer::<pb::ValidatorSet>(&large).is_err());
        assert!(decode::<pb::ValidatorSet>(&large).is_ok());
    }

    #[test]
    fn should_read_a_second_copy_of_a_message_into_the_first() {
        let header = |time, height| pb::Header {
            time,
            height,
            ..Default::default()
        };
        let time = |seconds, nanos| Some(Timestamp { seconds, nanos });
        let first = pb::Block {
            header: Some(header(time(9, 123_000_000), 4)),
            ..Default::default()
        };
        let second = pb::Block {
            header: Some(header(time(9, 0), 0)),
            ..Default::default()
        };
        let both = [first.encode_to_vec(), second.encode_to_vec()].concat();
        let block: pb::Block = decode(&both).unwrap();
        assert_eq!(block.header, Some(header(time(9, 0), 4)));

        // One that is cut short does not go on in the next.
        let cut = [0x0a, 2, 0x22, 2, 0x0a, 2, 0x08, 5];
        assert!(decode::<pb::Block>(&cut).is_err());
        let cut = [0x22, 3, 0x12, 1, 0x80, 0x22, 4, 0x08, 19, 0x08, 0];
        assert!(decode::<pbc::NewValidBlock>(&cut).is_err());
    }

    #[test]
    fn should_read_a_damaged_message_the_same_with_and_without_rewriting_it() {
        let vote = pb::Vote {
            r#type: 2,
            height: 300,
            round: -1,
            block_id: Some(pb::BlockId {
                hash: vec![7; 4],
                ..Default::default()
            }),
            vote_extensions: vec![pb::VoteExtension::default(); 2],
            ..Default::default()
        };
        let message = pbc::Message {
            sum: Some(pbc::message::Sum::Vote(pbc::Vote { vote: Some(vote) })),
        }
        .encode_to_vec();
        let schema = &SCHEMAS[&pbc::Message::full_name()];
        let (mut ordinary, mut odd) = (0, 0);
        for at in 0..message.len() {
            for byte in 0..=u8::MAX {
                let mut replaced = message.clone();
                replaced[at] = byte;
                let mut inserted = message.clone();
                inserted.insert(at, byte);
                let doubled = [&message[..at], message.as_slice()].concat();
                for bytes in [replaced, inserted, doubled] {
                    let rewritten = rewrite(&bytes, schema, &[]);
                    let theirs = rewritten.ok().map(|bytes| pbc::Message::decode(&*bytes));
                    let ours = decode::<pbc::Message>(&bytes).ok();
                    assert_eq!(ours, theirs.and_then(Result::ok), "{bytes:?}");
                    match is_ordinary(&bytes, schema, &[]) {
                        Some(true) => ordinary += 1,
                        _ => odd += 1,
                    }
                }
            }
        }
        assert!(ordinary > 1000 && odd > 1000, "{ordinary} and {odd}");
    }

    #[test]
    fn should_drop_bits_a_varint_has_no_room_for() {
        // Height 3 with an eleventh significant byte's worth of bits set.
        let mut bytes = vec![0x18, 0x83];
        bytes.extend([0x80; 8]);
        bytes.push(0x7e);
        assert!(pb::Header::decode(bytes.as_slice()).is_err());
        assert_eq!(decode::<pb::Header>(&bytes).unwrap().height, 3);
        *bytes.last_mut().unwrap() = 0x80;
        bytes.push(0);
        assert!(decode::<pb::Header>(&bytes).is_err());
    }

    #[test]
    fn should_drop_bits_a_field_number_has_no_room_for() {
        let mut bytes = Vec::new();
        encode_varint(((1u64 << 32) + 3) << 3, &mut bytes);
        bytes.push(3);
        assert_eq!(decode::<pb::Header>(&bytes).unwrap().height, 3);
    }

    #[test]
    fn should_take_the_last_time_whole() {
        // Two times: one with seconds only, one with nanoseconds only.
        let bytes = [0x22, 0x02, 0x08, 0x05, 0x22, 0x02, 0x10, 0x06];
        let time = decode::<pb::Header>(&bytes).unwrap().time;
        assert_eq!(
            time,
            Some(Timestamp {
                seconds: 0,
                nanos: 6
            })
        );
    }

    #[test]
    fn should_take_the_last_member_of_a_oneof_whole() {
        let vote = |height, round| {
            pbc::Message {
                sum: Some(pbc::message::Sum::HasVote(pbc::HasVote {
                    height,
                    round,
                    ..Default::default()
                })),
            }
            .encode_to_vec()
        };
        let bytes = [vote(5, 0), vote(0, 6)].concat();
        let read: pbc::Message = decode(&bytes).unwrap();
        assert_eq!(read.encode_to_vec(), vote(0, 6));
    }

    #[test]
    fn should_refuse_times_that_do_not_exist() {
        let bytes = [0x22, 0x06, 0x10, 0x80, 0x94, 0xeb, 0xdc, 0x03];
        assert!(decode::<pb::Header>(&bytes).is_err());
    }
}
