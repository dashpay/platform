use crate::execution::types::execution_operation::{HashBlockCount, SHA256_BLOCK_SIZE};

/// The whole blocks of the full length, held at `u16::MAX`.
#[inline(always)]
pub(super) fn sha256_block_count_v1(byte_len: usize) -> HashBlockCount {
    HashBlockCount::try_from(byte_len / usize::from(SHA256_BLOCK_SIZE))
        .unwrap_or(HashBlockCount::MAX)
}
