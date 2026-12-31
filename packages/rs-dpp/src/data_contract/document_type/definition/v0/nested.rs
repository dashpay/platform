//! The nesting bound of a definition. A definition arrives in a state transition, so its bytes
//! come from anyone: each level of nesting counts against a bound, and bytes nested deeper are
//! refused before the stack runs out. Properties, the literals of `enum`, `const` and
//! `examples`, rules and their expressions, references and their conditions all count against
//! the one bound, [`MAX_DEFINITION_DEPTH`].
//!
//! The bound holds in every direction, so that what is written can be read: reading a schema,
//! writing one, encoding and decoding each refuse a definition nested deeper. A definition
//! built in Rust past the bound is refused when it is encoded or written as a schema.
//!
//! [`Nested`] changes neither the bytes nor the JSON: it encodes, and serializes, as the value it
//! holds.

use bincode::de::{BorrowDecoder, BorrowUntrustedDecoder, Decoder, UntrustedDecoder};
use bincode::enc::Encoder;
use bincode::error::{DecodeError, EncodeError};
use bincode::{BorrowDecode, BorrowDecodeUntrusted, Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::Cell;

/// The deepest nesting a definition may hold, across everything of it that nests.
///
/// A schema registration admits is at most 256 values deep (`max_depth`), and a property
/// nested in an object sits two values deeper than the object (under its `properties`, then
/// under its own name), so every nesting of objects a schema can register stays within the
/// bound. Two things nest one value a level, and so can be registered deeper than a definition
/// holds them: a `contains` inside a `contains`, and a list inside a list among the literals of
/// an `enum`, a `const` or an `examples`. A schema nesting either past the bound has no
/// definition, and is refused when it is read. No document type registered on mainnet or
/// testnet nests anywhere near it (the contract corpus test reads every one of them).
///
/// The bound is what keeps the recursion that reads, writes, encodes and decodes a definition
/// within a thread's stack, on bytes anyone can send. The deepest objects registration admits
/// take under 1 MiB of it in an optimized build and under 4 MiB in an unoptimized one, each way.
/// A node's workers have 8 MiB (`drive-abci`, `rs-dapi`). A client on a smaller stack, such as
/// a WebAssembly one of 1 MiB, has less to spare at such a depth.
///
/// The bound is part of what a definition decodes. It is never lowered, and it can be raised as
/// a keyword is added: from a protocol version on.
pub const MAX_DEFINITION_DEPTH: usize = 128;

std::thread_local! {
    /// How many nested values of a definition this thread is reading, writing, encoding or
    /// decoding inside one another.
    static DEFINITION_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// A value of the definition that can hold values of its own kind: each one counts a level
/// against [`MAX_DEFINITION_DEPTH`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nested<T>(pub T);

impl<T> From<T> for Nested<T> {
    fn from(value: T) -> Self {
        Nested(value)
    }
}

impl<T> std::ops::Deref for Nested<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// One level of nesting entered: left when dropped, however the work inside it ends.
struct Level;

impl Level {
    /// Enters a level, or says why not: the bound is passed.
    fn enter() -> Result<Self, String> {
        let depth = DEFINITION_DEPTH.with(Cell::get) + 1;
        if depth > MAX_DEFINITION_DEPTH {
            return Err(format!(
                "document type definition nesting depth {depth} exceeds the maximum of \
                 {MAX_DEFINITION_DEPTH}"
            ));
        }
        DEFINITION_DEPTH.with(|current| current.set(depth));
        Ok(Level)
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        DEFINITION_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

impl<T: Encode> Encode for Nested<T> {
    fn encode<E: Encoder>(&self, encoder: &mut E) -> Result<(), EncodeError> {
        let _level = Level::enter().map_err(EncodeError::OtherString)?;
        self.0.encode(encoder)
    }
}

impl<Context, T: Decode<Context>> Decode<Context> for Nested<T> {
    fn decode<D: Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, DecodeError> {
        let _level = Level::enter().map_err(DecodeError::OtherString)?;
        T::decode(decoder).map(Nested)
    }
}

impl<'de, Context, T: BorrowDecode<'de, Context>> BorrowDecode<'de, Context> for Nested<T> {
    fn borrow_decode<D: BorrowDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        let _level = Level::enter().map_err(DecodeError::OtherString)?;
        T::borrow_decode(decoder).map(Nested)
    }
}

impl<Context, T: DecodeUntrusted<Context>> DecodeUntrusted<Context> for Nested<T> {
    fn decode_untrusted<D: UntrustedDecoder<Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        let _level = Level::enter().map_err(DecodeError::OtherString)?;
        T::decode_untrusted(decoder).map(Nested)
    }
}

impl<'de, Context, T: BorrowDecodeUntrusted<'de, Context>> BorrowDecodeUntrusted<'de, Context>
    for Nested<T>
{
    fn borrow_decode_untrusted<D: BorrowUntrustedDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        let _level = Level::enter().map_err(DecodeError::OtherString)?;
        T::borrow_decode_untrusted(decoder).map(Nested)
    }
}

impl<T: Serialize> Serialize for Nested<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let _level = Level::enter().map_err(serde::ser::Error::custom)?;
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Nested<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let _level = Level::enter().map_err(serde::de::Error::custom)?;
        T::deserialize(deserializer).map(Nested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_serialization::PLATFORM_BINCODE_CONFIG;

    /// A value holding values of its own kind, as an object of properties or a list of rules
    /// does: a list in JSON, and in bytes.
    #[derive(Debug, PartialEq, Encode, Decode, DecodeUntrusted, Serialize, Deserialize)]
    struct Chain(Vec<Nested<Chain>>);

    fn chain(depth: usize) -> Chain {
        let mut chain = Chain(vec![]);
        for _ in 0..depth {
            chain = Chain(vec![Nested(chain)]);
        }
        chain
    }

    /// The JSON of a chain `depth` values deep, written without the bound.
    fn json_of(depth: usize) -> serde_json::Value {
        let mut json = serde_json::Value::Array(vec![]);
        for _ in 0..depth {
            json = serde_json::Value::Array(vec![json]);
        }
        json
    }

    /// The bytes of a chain `depth` values deep, written without the bound.
    fn bytes_of(depth: usize) -> Vec<u8> {
        let mut bytes = vec![1; depth];
        bytes.push(0);
        bytes
    }

    fn decoded(bytes: &[u8]) -> Result<Chain, DecodeError> {
        bincode::borrow_decode_from_slice_untrusted::<Chain, _>(bytes, PLATFORM_BINCODE_CONFIG)
            .map(|(chain, _)| chain)
    }

    /// An unoptimized build nests to the bound in more stack than a test thread has.
    fn on_a_large_stack(checks: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(checks)
            .expect("expected the thread to start")
            .join()
            .expect("expected the checks to pass");
    }

    #[test]
    fn should_hold_bytes_to_the_bound_in_both_directions() {
        on_a_large_stack(|| {
            let at_the_bound = chain(MAX_DEFINITION_DEPTH);
            let bytes = bincode::encode_to_vec(&at_the_bound, PLATFORM_BINCODE_CONFIG)
                .expect("expected a chain at the bound to encode");
            assert_eq!(bytes, bytes_of(MAX_DEFINITION_DEPTH));
            assert_eq!(
                decoded(&bytes).expect("expected it to decode"),
                at_the_bound
            );

            let error =
                bincode::encode_to_vec(chain(MAX_DEFINITION_DEPTH + 1), PLATFORM_BINCODE_CONFIG)
                    .expect_err("expected encoding to refuse a chain past the bound");
            assert!(error.to_string().contains("nesting depth"), "{error}");
            let error = decoded(&bytes_of(MAX_DEFINITION_DEPTH + 1))
                .expect_err("expected decoding to refuse a chain past the bound");
            assert!(error.to_string().contains("nesting depth"), "{error}");

            // The depth is back to zero: the next ones on this thread work
            assert!(decoded(&bytes).is_ok());
            assert!(bincode::encode_to_vec(&at_the_bound, PLATFORM_BINCODE_CONFIG).is_ok());
        });
    }

    #[test]
    fn should_hold_json_to_the_bound_in_both_directions() {
        on_a_large_stack(|| {
            let at_the_bound = chain(MAX_DEFINITION_DEPTH);
            let json = serde_json::to_value(&at_the_bound)
                .expect("expected a chain at the bound to write");
            assert_eq!(json, json_of(MAX_DEFINITION_DEPTH));
            assert_eq!(
                serde_json::from_value::<Chain>(json).expect("expected it to read"),
                at_the_bound
            );

            let past_the_bound = chain(MAX_DEFINITION_DEPTH + 1);
            let error = serde_json::to_value(&past_the_bound)
                .expect_err("expected writing to refuse a chain past the bound");
            assert!(error.to_string().contains("nesting depth"), "{error}");
            let error = serde_json::from_value::<Chain>(json_of(MAX_DEFINITION_DEPTH + 1))
                .expect_err("expected reading to refuse JSON past the bound");
            assert!(error.to_string().contains("nesting depth"), "{error}");
        });
    }
}
