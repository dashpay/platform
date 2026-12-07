use crate::execution::types::execution_operation::{HashBlockCount, SHA256_BLOCK_SIZE};

/// The length narrowed to 16 bits, then divided by the block size: what the call sites
/// computed before this was a method, kept for the protocol versions that ran it.
#[inline(always)]
pub(super) fn sha256_block_count_v0(byte_len: usize) -> HashBlockCount {
    byte_len as u16 / SHA256_BLOCK_SIZE
}
