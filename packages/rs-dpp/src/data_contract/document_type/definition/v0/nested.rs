//! The decoding bound of the definition's recursive values. A definition arrives in a state
//! transition, so its bytes come from anyone: each level of nesting counts against a bound and
//! decoding refuses bytes nested deeper, before the stack runs out. Properties, the literals of
//! `enum`, `const` and `examples`, rules and their expressions, references and their conditions
//! all count against the one bound, [`MAX_DEFINITION_DECODE_DEPTH`].
//!
//! [`Nested`] changes neither the bytes nor the JSON: it encodes, and serializes, as the value it
//! holds.

use bincode::de::{BorrowDecoder, BorrowUntrustedDecoder, Decoder, UntrustedDecoder};
use bincode::error::DecodeError;
use bincode::{BorrowDecode, BorrowDecodeUntrusted, Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};
use std::cell::Cell;

/// The deepest nesting a definition may hold, across everything of it that nests. A value a
/// state transition carries decodes at most 256 levels deep (protocol version 15), and a schema
/// registration admits is far shallower (`max_depth`), so a definition of any document type a
/// schema can describe stays within the bound.
pub const MAX_DEFINITION_DECODE_DEPTH: usize = 128;

std::thread_local! {
    /// How many nested values of a definition this thread is decoding inside one another.
    static DEFINITION_DECODE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// A value of the definition that can hold values of its own kind: decoding it counts one level
/// against [`MAX_DEFINITION_DECODE_DEPTH`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Serialize, Deserialize)]
#[serde(transparent)]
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

/// Runs `decode` one level deeper than the value around it, refusing it past the bound. The
/// depth is restored however `decode` ends.
fn decode_nested<T>(decode: impl FnOnce() -> Result<T, DecodeError>) -> Result<T, DecodeError> {
    struct Leave;

    impl Drop for Leave {
        fn drop(&mut self) {
            DEFINITION_DECODE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
        }
    }

    let depth = DEFINITION_DECODE_DEPTH.with(|depth| depth.get()) + 1;
    if depth > MAX_DEFINITION_DECODE_DEPTH {
        return Err(DecodeError::OtherString(format!(
            "document type definition nesting depth {depth} exceeds the maximum of \
             {MAX_DEFINITION_DECODE_DEPTH}"
        )));
    }
    DEFINITION_DECODE_DEPTH.with(|current| current.set(depth));
    let _leave = Leave;
    decode()
}

impl<Context, T: Decode<Context>> Decode<Context> for Nested<T> {
    fn decode<D: Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, DecodeError> {
        decode_nested(|| T::decode(decoder)).map(Nested)
    }
}

impl<'de, Context, T: BorrowDecode<'de, Context>> BorrowDecode<'de, Context> for Nested<T> {
    fn borrow_decode<D: BorrowDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_nested(|| T::borrow_decode(decoder)).map(Nested)
    }
}

impl<Context, T: DecodeUntrusted<Context>> DecodeUntrusted<Context> for Nested<T> {
    fn decode_untrusted<D: UntrustedDecoder<Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_nested(|| T::decode_untrusted(decoder)).map(Nested)
    }
}

impl<'de, Context, T: BorrowDecodeUntrusted<'de, Context>> BorrowDecodeUntrusted<'de, Context>
    for Nested<T>
{
    fn borrow_decode_untrusted<D: BorrowUntrustedDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_nested(|| T::borrow_decode_untrusted(decoder)).map(Nested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_serialization::PLATFORM_BINCODE_CONFIG;

    /// A value holding one of its own kind, as a nested property or a rule does.
    #[derive(Debug, PartialEq, Encode, Decode, DecodeUntrusted)]
    struct Chain(Option<Box<Nested<Chain>>>);

    fn chain(depth: usize) -> Chain {
        let mut chain = Chain(None);
        for _ in 0..depth {
            chain = Chain(Some(Box::new(Nested(chain))));
        }
        chain
    }

    fn round_trip(depth: usize) -> Result<Chain, DecodeError> {
        let bytes = bincode::encode_to_vec(chain(depth), PLATFORM_BINCODE_CONFIG).expect("encodes");
        bincode::borrow_decode_from_slice_untrusted::<Chain, _>(&bytes, PLATFORM_BINCODE_CONFIG)
            .map(|(chain, _)| chain)
    }

    #[test]
    fn should_refuse_a_definition_nested_past_the_decoding_bound() {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                assert_eq!(
                    round_trip(MAX_DEFINITION_DECODE_DEPTH).expect("expected it to decode"),
                    chain(MAX_DEFINITION_DECODE_DEPTH)
                );
                let error = round_trip(MAX_DEFINITION_DECODE_DEPTH + 1)
                    .expect_err("expected decoding to refuse it");
                assert!(error.to_string().contains("nesting depth"), "{error}");
                // The depth is back to zero: the next decode on this thread works
                assert!(round_trip(MAX_DEFINITION_DECODE_DEPTH).is_ok());
            })
            .expect("expected the thread to start")
            .join()
            .expect("expected the checks to pass");
    }
}
