use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::HashBlockCount;
use dpp::version::PlatformVersion;

mod v0;
mod v1;

/// The whole SHA-256 blocks a hash of `byte_len` bytes is charged for, as the count of a
/// `ValidationOperation::SingleSha256` or `DoubleSha256`.
///
/// # Parameters
///
/// - `byte_len`: the length of what is hashed.
/// - `platform_version`: selects the generation
///   (`drive_abci.validation_and_processing.sha256_block_count`).
///
/// # Returns
///
/// - The count: version 0 narrows `byte_len` to 16 bits before dividing it by the block size,
///   right for every length up to 65,535 bytes and wrapping past it, as the call sites did
///   before this was a method; version 1 (protocol version 16) divides first and holds the
///   count at `u16::MAX`.
pub fn sha256_block_count(
    byte_len: usize,
    platform_version: &PlatformVersion,
) -> Result<HashBlockCount, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .sha256_block_count
    {
        0 => Ok(v0::sha256_block_count_v0(byte_len)),
        1 => Ok(v1::sha256_block_count_v1(byte_len)),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "sha256_block_count".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both generations count every length up to 65,535 bytes alike. Past it version 0, which
    /// protocol version 15 selects, wraps (65,536 bytes count as none, 81,920 as 256 blocks),
    /// and version 1, which protocol version 16 selects, counts the whole blocks (1,024 and
    /// 1,280), holding at `u16::MAX`.
    #[test]
    fn should_count_whole_blocks_of_the_full_length_from_protocol_version_16() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        for byte_len in [0, 63, 64, 20_480, 65_535] {
            assert_eq!(
                sha256_block_count(byte_len, version_15).expect("counts"),
                sha256_block_count(byte_len, version_16).expect("counts"),
                "{byte_len} bytes"
            );
        }
        assert_eq!(
            sha256_block_count(65_535, version_16).expect("counts"),
            1_023
        );

        assert_eq!(sha256_block_count(65_536, version_15).expect("counts"), 0);
        assert_eq!(sha256_block_count(81_920, version_15).expect("counts"), 256);

        assert_eq!(
            sha256_block_count(65_536, version_16).expect("counts"),
            1_024
        );
        assert_eq!(
            sha256_block_count(81_920, version_16).expect("counts"),
            1_280
        );
        assert_eq!(
            sha256_block_count(usize::MAX, version_16).expect("counts"),
            u16::MAX
        );
    }
}
