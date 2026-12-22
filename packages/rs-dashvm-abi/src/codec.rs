//! The encoding of every type that crosses the boundary.
//!
//! Bincode with big endian variable length integers, the form Platform serializes in. Decoding
//! refuses trailing bytes and goes through the untrusted decoder: a length prefix larger than
//! the bytes that follow it fails without the storage it claims being allocated.

use alloc::vec::Vec;
use bincode::config::{self, BigEndian, Configuration, NoLimit, Varint};
use bincode::de::read::Reader;
use bincode::enc::write::Writer;
use bincode::error::{DecodeError, EncodeError};
use bincode::{DecodeUntrusted, Encode};
use core::fmt;

const CONFIG: Configuration<BigEndian, Varint, NoLimit> = config::standard().with_big_endian();

/// Bytes that are not the encoding of the expected type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The value cannot be encoded.
    Encode,
    /// The bytes are cut short, malformed, nested too deeply or name an unknown variant.
    Decode,
    /// The bytes continue after the value.
    TrailingBytes,
    /// The bytes decode, but are not the one encoding of what they decode to.
    NotCanonical,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CodecError::Encode => "the value cannot be encoded",
            CodecError::Decode => "the bytes are malformed",
            CodecError::TrailingBytes => "the bytes continue after the value",
            CodecError::NotCanonical => "the bytes are not the canonical encoding",
        })
    }
}

impl core::error::Error for CodecError {}

/// The bytes of a value, as they are written.
///
/// Bincode's own writer to a vector measures the value first. That is a second copy of the
/// encoder of every type, which a guest would pay for in code and in computation.
struct Bytes(Vec<u8>);

impl Writer for Bytes {
    fn write(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

/// Encodes a value.
pub fn encode<T: Encode>(value: &T) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Bytes(Vec::new());
    bincode::encode_into_writer(value, &mut bytes, CONFIG).map_err(|_| CodecError::Encode)?;
    Ok(bytes.0)
}

/// Decodes a value that takes up all of `bytes`.
pub fn decode<T: DecodeUntrusted<()>>(bytes: &[u8]) -> Result<T, CodecError> {
    let (value, read) =
        bincode::decode_from_slice_untrusted(bytes, CONFIG).map_err(|_| CodecError::Decode)?;
    if read != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok(value)
}

/// Hands out bytes, and counts how often it is asked for some.
struct Counted<'a> {
    bytes: &'a [u8],
    items: u64,
    most: u64,
}

impl Reader for Counted<'_> {
    fn read(&mut self, target: &mut [u8]) -> Result<(), DecodeError> {
        self.items += 1;
        if self.items > self.most {
            return Err(DecodeError::LimitExceeded);
        }
        let (read, rest) =
            self.bytes
                .split_at_checked(target.len())
                .ok_or(DecodeError::UnexpectedEnd {
                    additional: target.len(),
                })?;
        target.copy_from_slice(read);
        self.bytes = rest;
        Ok(())
    }
}

/// Decodes a value like [`decode`], and counts its items: the numbers, lengths, tags and texts, and
/// every kilobyte of a long text or array of bytes. The time and the memory a value takes follow
/// them more than its bytes.
///
/// # Returns
/// The value and how many items were read, which is one more than `most` if there are more.
pub fn decode_counted<T: DecodeUntrusted<()>>(
    bytes: &[u8],
    most: u64,
) -> (Result<T, CodecError>, u64) {
    let mut reader = Counted {
        bytes,
        items: 0,
        most,
    };
    let value = bincode::decode_from_reader_untrusted(&mut reader, CONFIG);
    let value = match value {
        Ok(_) if !reader.bytes.is_empty() => Err(CodecError::TrailingBytes),
        value => value.map_err(|_| CodecError::Decode),
    };
    (value, reader.items)
}

/// Decodes a value and refuses any encoding but its own, so equal values have equal hashes.
pub fn decode_canonical<T: DecodeUntrusted<()> + Encode>(bytes: &[u8]) -> Result<T, CodecError> {
    let value = decode(bytes)?;
    if encode::<T>(&value)? != bytes {
        return Err(CodecError::NotCanonical);
    }
    Ok(value)
}
