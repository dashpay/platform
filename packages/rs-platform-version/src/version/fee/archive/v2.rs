use super::FeeArchiveVersion;

pub const FEE_ARCHIVE_VERSION2: FeeArchiveVersion = FeeArchiveVersion {
    transaction_credit_per_byte: 6_750,
    witness_credit_per_byte: 844,
    p2sh_witness_entry_billable_bytes: 1_671,
};
