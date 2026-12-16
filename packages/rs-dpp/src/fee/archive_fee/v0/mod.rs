use super::ArchiveBytes;
use crate::fee::Credits;
use crate::version::PlatformVersion;
use crate::ProtocolError;

#[inline(always)]
pub(super) fn archive_fee_v0(
    bytes: ArchiveBytes,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let rates = &platform_version.fee_version.archive;
    let transaction = bytes
        .tx_bytes
        .checked_mul(rates.transaction_credit_per_byte);
    let witness = bytes
        .declared_witness_bytes
        .checked_mul(rates.witness_credit_per_byte);
    transaction
        .zip(witness)
        .and_then(|(tx, witness)| tx.checked_add(witness))
        .ok_or(ProtocolError::Overflow("archive fee overflow"))
}
