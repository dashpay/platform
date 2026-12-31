use super::FeeArchiveVersion;

pub const FEE_ARCHIVE_VERSION1: FeeArchiveVersion = FeeArchiveVersion {
    transaction_credit_per_byte: 0,
    witness_credit_per_byte: 0,
    p2sh_witness_entry_billable_bytes: 0,
};
