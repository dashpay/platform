use bincode::{Decode, Encode};

pub mod v1;
pub mod v2;

/// Rates for the bytes a transition occupies in a block.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeArchiveVersion {
    /// Credits per transaction byte charged by archive method version 0.
    pub transaction_credit_per_byte: u64,
    /// Credits per declared witness byte charged by archive method version 0.
    pub witness_credit_per_byte: u64,
    /// Flat encoded length per P2SH entry in a version 0 split witness.
    pub p2sh_witness_entry_billable_bytes: u64,
}
