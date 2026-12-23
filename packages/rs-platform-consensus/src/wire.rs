//! Reads messages the way Tenderdash's generated Go code does.
//!
//! The two decoders agree on every message an honest node sends. They differ on odd encodings
//! that nobody has a reason to send: `prost` refuses a varint with bits beyond the 64th, or a
//! field number beyond the 32nd, where Go drops the bits; and it merges a repeated time or a
//! repeated member of a `oneof`, where Go takes the last one; and it wants text to be UTF-8. One
//! such field in a block would be enough to part this engine from the network, so odd bytes are
//! first rewritten to what Go reads.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use prost::encoding::{encode_varint, encoded_len_varint};
use prost::{Message, Name};
use prost_types::field_descriptor_proto::{Label, Type};
use prost_types::{DescriptorProto, FileDescriptorSet, Timestamp};

use crate::block::check_timestamp;
use crate::ConsensusError;

const TIMESTAMP: &str = "google.protobuf.Timestamp";

/// Decodes a message, accepting and reading exactly what Tenderdash does.
pub fn decode<M: Message + Name + Default>(bytes: &[u8]) -> Result<M, ConsensusError> {
    decode_without(bytes, 0)
}

/// Decodes a message as [`decode`] does, by a schema that does not have one of its fields yet.
pub(crate) fn decode_without<M: Message + Name + Default>(
    bytes: &[u8],
    unknown: i32,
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
fn is_ordinary(bytes: &[u8], schema: &Schema, unknown: i32) -> Option<bool> {
    let mut reader = Reader { bytes, at: 0 };
    // The `oneof`s and the times there were, by their numbers.
    let (mut oneofs, mut times) = (0_u64, 0_u64);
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
        let field = schema.get(&number).filter(|_| number != unknown)?;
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
                    Kind::Message(name) if name == TIMESTAMP => {
                        let is_repeated = !field.is_repeated && is_second(&mut times, number);
                        let time = Timestamp::decode(content).ok()?;
                        !is_repeated
                            && check_timestamp(&time).is_ok()
                            && is_ordinary(content, SCHEMAS.get(name)?, 0)?
                    }
                    Kind::Message(name) => is_ordinary(content, SCHEMAS.get(name)?, 0)?,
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
fn rewrite(bytes: &[u8], schema: &Schema, unknown: i32) -> Result<Vec<u8>, &'static str> {
    let mut reader = Reader { bytes, at: 0 };
    let mut fields: Vec<Vec<u8>> = Vec::new();
    // Where the last field of each kind is that a later one takes the place of.
    let mut replaced: HashMap<Replaces, usize> = HashMap::new();
    while !reader.is_done() {
        let tag = reader.varint()?;
        let (number, wire_type) = ((tag >> 3) as i32, tag & 7);
        if wire_type == 4 {
            return Err("the end of no group");
        }
        if number <= 0 {
            return Err("an illegal field number");
        }
        let Some(field) = schema.get(&number).filter(|_| number != unknown) else {
            reader.skip(wire_type)?;
            continue;
        };
        let written = rewrite_field(&mut reader, number, wire_type, field)?;
        let replaces = match (&field.kind, field.oneof) {
            (_, Some(oneof)) => Some(Replaces::Oneof(oneof)),
            (Kind::Message(name), _) if name == TIMESTAMP && !field.is_repeated => {
                Some(Replaces::Field(number))
            }
            _ => None,
        };
        let earlier = replaces.and_then(|replaces| replaced.insert(replaces, fields.len()));
        if let Some(earlier) = earlier.and_then(|earlier| fields.get_mut(earlier)) {
            earlier.clear();
        }
        fields.push(written);
    }
    Ok(fields.concat())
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
) -> Result<Vec<u8>, &'static str> {
    const WRONG_TYPE: &str = "a wrong wire type";
    let mut written = Vec::new();
    let tag = |wire_type: u64| (number as u64) << 3 | wire_type;
    match &field.kind {
        Kind::Varint { bits, signed } => {
            let mut write = |value: u64| {
                let value = match (bits, signed) {
                    (32, true) => value as i32 as u64,
                    (32, false) => value as u32 as u64,
                    _ => value,
                };
                encode_varint(tag(0), &mut written);
                encode_varint(value, &mut written);
            };
            match wire_type {
                0 => write(reader.varint()?),
                2 if field.is_repeated => {
                    let length = reader.length()?;
                    let end = reader.at.checked_add(length).ok_or(CUT_SHORT)?;
                    if end > reader.bytes.len() {
                        return Err(CUT_SHORT);
                    }
                    // The last number may reach beyond the end of the list.
                    while reader.at < end {
                        write(reader.varint()?);
                    }
                }
                _ => return Err(WRONG_TYPE),
            }
        }
        Kind::Fixed(size) => {
            let fixed = if *size == 8 { 1 } else { 5 };
            if wire_type != fixed {
                return Err(WRONG_TYPE);
            }
            encode_varint(tag(fixed), &mut written);
            written.extend(reader.take(*size)?);
        }
        Kind::Bytes | Kind::Text | Kind::Message(_) => {
            if wire_type != 2 {
                return Err(WRONG_TYPE);
            }
            let length = reader.length()?;
            let content = reader.take(length)?;
            encode_varint(tag(2), &mut written);
            match &field.kind {
                Kind::Message(name) => {
                    let schema = SCHEMAS.get(name).ok_or("an unknown message")?;
                    let content = rewrite(content, schema, 0)?;
                    if name == TIMESTAMP {
                        let time = Timestamp::decode(content.as_slice());
                        if !time.is_ok_and(|time| check_timestamp(&time).is_ok()) {
                            return Err("a time is out of range");
                        }
                    }
                    encode_varint(content.len() as u64, &mut written);
                    written.extend(content);
                }
                Kind::Text => {
                    let text = String::from_utf8_lossy(content);
                    encode_varint(text.len() as u64, &mut written);
                    written.extend(text.as_bytes());
                }
                _ => {
                    encode_varint(content.len() as u64, &mut written);
                    written.extend(content);
                }
            }
        }
    }
    Ok(written)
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
        // Without the field at the end, nothing would have to be rewritten.
        let mut message = [0x08, 2].repeat(500_000);
        message.extend([0x08, 1, 0x7a, 0]);
        let start = std::time::Instant::now();
        let vote: Result<pb::Vote, _> = decode(&message);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(vote.map(|vote| vote.r#type), Ok(1));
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
                    let rewritten = rewrite(&bytes, schema, 0);
                    let theirs = rewritten.ok().map(|bytes| pbc::Message::decode(&*bytes));
                    let ours = decode::<pbc::Message>(&bytes).ok();
                    assert_eq!(ours, theirs.and_then(Result::ok), "{bytes:?}");
                    match is_ordinary(&bytes, schema, 0) {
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
