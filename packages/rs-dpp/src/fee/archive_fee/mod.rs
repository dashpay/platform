//! Fees for the transaction and witness bytes a block carries.
mod v0;

use super::Credits;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use v0::archive_fee_v0;

/// Bytes billed for one state transition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArchiveBytes {
    /// Transaction length on the wire, including any split envelope.
    pub tx_bytes: u64,
    /// Encoded length declared by split slots, zero for legacy transactions.
    pub declared_witness_bytes: u64,
}

impl ArchiveBytes {
    /// Legacy transitions carry all bytes in the transaction, with no separate witness.
    pub const fn legacy(tx_bytes: u64) -> Self {
        Self {
            tx_bytes,
            declared_witness_bytes: 0,
        }
    }
}

/// Calculate the non-refundable archive fee.
///
/// # Parameters
/// - `bytes` supplies the two independently priced lengths.
/// - `platform_version` selects the method and rates.
///
/// # Returns
/// Zero when disabled, otherwise the fee in credits or an error for overflow
/// or an unknown method version.
pub fn archive_fee(
    bytes: ArchiveBytes,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.archive_fee {
        None => Ok(0),
        Some(0) => archive_fee_v0(bytes, platform_version),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "archive_fee".into(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::{archive_fee, ArchiveBytes};
    use crate::ProtocolError;
    use platform_version::version::mocks::{
        v2_test::TEST_PLATFORM_V2, v3_test::TEST_PLATFORM_V3, v4_test::TEST_PLATFORM_V4,
        v6_test::TEST_PLATFORM_V6, v7_test::TEST_PLATFORM_V7, v8_test::TEST_PLATFORM_V8,
    };
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_charge_archive_fee_only_when_enabled() {
        let bytes = ArchiveBytes {
            tx_bytes: 123,
            declared_witness_bytes: 456,
        };
        for version in [
            PlatformVersion::get(15).unwrap(),
            &TEST_PLATFORM_V2,
            &TEST_PLATFORM_V3,
            &TEST_PLATFORM_V4,
        ] {
            assert_eq!(version.dpp.methods.archive_fee, None);
            assert_eq!(archive_fee(bytes, version).unwrap(), 0);
        }
        for version in [
            PlatformVersion::latest(),
            &TEST_PLATFORM_V6,
            &TEST_PLATFORM_V7,
            &TEST_PLATFORM_V8,
        ] {
            let registered = PlatformVersion::get(version.protocol_version).unwrap();
            assert_eq!(
                archive_fee(bytes, registered).unwrap(),
                123 * 6_750 + 456 * 844
            );
        }
        let mut version = PlatformVersion::latest().clone();
        version.dpp.methods.archive_fee = None;
        assert_eq!(archive_fee(bytes, &version).unwrap(), 0);
        version.dpp.methods.archive_fee = Some(1);
        assert!(matches!(
            archive_fee(bytes, &version),
            Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
        ));
    }

    #[test]
    fn should_check_archive_fee_products_and_sum() {
        for (tx_bytes, declared_witness_bytes) in
            [(u64::MAX, 0), (0, u64::MAX), (u64::MAX / 6_750, 10)]
        {
            let bytes = ArchiveBytes {
                tx_bytes,
                declared_witness_bytes,
            };
            assert!(matches!(
                archive_fee(bytes, PlatformVersion::latest()),
                Err(ProtocolError::Overflow("archive fee overflow"))
            ));
        }
    }
}
