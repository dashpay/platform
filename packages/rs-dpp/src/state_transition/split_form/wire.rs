use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;

pub const ENVELOPE_MARKER: u8 = 0xff;
pub const ENVELOPE_VERSION: u8 = 1;
pub const SPLIT_FORM_VERSION: u8 = 0;
pub(super) const ENVELOPE_LEN: usize = 2 + 32;

pub(super) fn invalid(message: &str) -> ProtocolError {
    ProtocolError::PlatformDeserializationError(message.into())
}

pub(super) fn invalid_write(message: &str) -> ProtocolError {
    ProtocolError::PlatformSerializationError(message.into())
}

/// Writers reuse the reader's validation, including its bounded content decoder.
pub(super) fn write_error(error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::PlatformDeserializationError(message) => {
            ProtocolError::PlatformSerializationError(message)
        }
        ProtocolError::PlatformSerializationError(_) => error,
        other => ProtocolError::PlatformSerializationError(other.to_string()),
    }
}

pub(super) fn put_varint(output: &mut Vec<u8>, value: u64) -> Result<(), ProtocolError> {
    bincode::encode_into_std_write(value, output, PLATFORM_BINCODE_CONFIG)
        .map_err(|e| ProtocolError::PlatformSerializationError(e.to_string()))?;
    Ok(())
}

pub(super) fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], ProtocolError> {
    let (value, rest) = input
        .split_at_checked(len)
        .ok_or_else(|| invalid("truncated split form"))?;
    *input = rest;
    Ok(value)
}

pub(super) fn byte(input: &mut &[u8]) -> Result<u8, ProtocolError> {
    let (&value, rest) = input
        .split_first()
        .ok_or_else(|| invalid("missing split-form field"))?;
    *input = rest;
    Ok(value)
}

/// Read one platform varint and require its unique shortest representation.
pub(super) fn varint(input: &mut &[u8]) -> Result<u64, ProtocolError> {
    let (value, read) = bincode::decode_from_slice::<u64, _>(input, PLATFORM_BINCODE_CONFIG)
        .map_err(|e| ProtocolError::PlatformDeserializationError(e.to_string()))?;
    let mut canonical = [0; 9];
    let written = bincode::encode_into_slice(value, &mut canonical, PLATFORM_BINCODE_CONFIG)
        .map_err(|e| ProtocolError::PlatformDeserializationError(e.to_string()))?;
    if canonical.get(..written) != Some(take(input, read)?) {
        return Err(invalid("non-canonical split-form varint"));
    }
    Ok(value)
}
