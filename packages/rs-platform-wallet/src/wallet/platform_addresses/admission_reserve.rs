//! What a transfer between Platform addresses has to leave where its fee is taken, for the
//! network to admit it.
//!
//! Drive admits a transition on its own estimate of the fee, made before anything is applied:
//! every address the transfer touches is counted as a new row, and the processing as its worst
//! case. That is more than the fee then charged, and more than `estimate_min_fee`, which
//! validation holds a transition to. The wallet cannot run Drive's estimate, so the figures
//! below follow it; the `platform-wallet-admission-tests` crate runs both and fails when they
//! part.

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::version::PlatformVersion;

#[cfg(any(test, feature = "test-utils"))]
use super::archive_reserve::archive_fee_of_size;

/// The bytes Drive's estimate counts for the row of an address with a 20-byte hash.
const ESTIMATED_ROW_BYTES: u64 = 225;
/// The same for a `P2pqkh` or `P2pqsh` address, whose hash is 32 bytes.
const ESTIMATED_POST_QUANTUM_ROW_BYTES: u64 = 249;

/// Bounds on the processing part of Drive's estimate, from above. What they leave beyond it
/// stays on the paying row: it is not charged.
const PROCESSING: Credits = 3_500_000;
const PROCESSING_PER_INPUT: Credits = 200_000;
/// For a `P2pqkh` input of the key type that costs most to verify, `ML_DSA_65_ECDSA_P384`.
/// Drive's estimate counts about 776,000 for one; the rest is room for a transfer of many.
const PROCESSING_PER_P2PQKH_INPUT: Credits = 1_000_000;
const PROCESSING_PER_OUTPUT: Credits = 200_000;

/// The storage part of Drive's estimate for a transfer touching `addresses`, its inputs and its
/// outputs: exact, and so the least the network asks for whatever the witnesses are.
pub(crate) fn transfer_storage_estimate<'a>(
    addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    platform_version: &PlatformVersion,
) -> Credits {
    let per_byte = platform_version
        .fee_version
        .storage
        .storage_disk_usage_credit_per_byte;
    let bytes = addresses.into_iter().fold(0u64, |bytes, address| {
        bytes.saturating_add(match address {
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) => ESTIMATED_ROW_BYTES,
            PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {
                ESTIMATED_POST_QUANTUM_ROW_BYTES
            }
        })
    });
    bytes.saturating_mul(per_byte)
}

/// What the row paying the fee of a transfer from `inputs` to `outputs` has to hold for it,
/// before the archive fee: no less than Drive's estimate, and no less than the version's
/// minimum fee.
///
/// An input is priced as a `P2pqkh` one or as a `P2pkh` one. The wallet selects no `P2sh` or
/// `P2pqsh` input; a selector that starts to select them needs their processing bounds added here, and
/// their shapes added to the tests that hold this to Drive's check.
pub(crate) fn transfer_admission_reserve<'a>(
    inputs: impl IntoIterator<Item = &'a PlatformAddress>,
    outputs: impl IntoIterator<Item = &'a PlatformAddress>,
    platform_version: &PlatformVersion,
) -> Credits {
    let inputs: Vec<_> = inputs.into_iter().collect();
    let outputs: Vec<_> = outputs.into_iter().collect();
    let processing = inputs.iter().fold(PROCESSING, |processing, input| {
        processing.saturating_add(if input.is_p2pqkh() {
            PROCESSING_PER_P2PQKH_INPUT
        } else {
            PROCESSING_PER_INPUT
        })
    });
    let processing =
        processing.saturating_add(PROCESSING_PER_OUTPUT.saturating_mul(outputs.len() as u64));
    let storage = transfer_storage_estimate(
        inputs.iter().chain(outputs.iter()).copied(),
        platform_version,
    );
    storage
        .saturating_add(processing)
        .max(AddressFundsTransferTransition::estimate_min_fee(
            inputs.len(),
            outputs.len(),
            platform_version,
        ))
}

/// All a transfer of `transfer_bytes` bytes from `inputs` to `outputs` has to leave where its fee
/// is taken, the archive fee included: what automatic input selection keeps. For the tests that
/// hold it to Drive's check.
#[cfg(any(test, feature = "test-utils"))]
pub fn transfer_fee_reserve<'a>(
    inputs: impl IntoIterator<Item = &'a PlatformAddress>,
    outputs: impl IntoIterator<Item = &'a PlatformAddress>,
    transfer_bytes: u64,
    platform_version: &PlatformVersion,
) -> Credits {
    transfer_admission_reserve(inputs, outputs, platform_version)
        .saturating_add(archive_fee_of_size(transfer_bytes, platform_version))
}
