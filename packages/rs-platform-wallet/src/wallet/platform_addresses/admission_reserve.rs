//! What a transfer between Platform addresses has to leave where its fee is taken, for the
//! network to admit it.
//!
//! Drive admits a transition on its own estimate of the fee, made before anything is applied:
//! every address the transfer touches is counted as a new row, and the processing as its worst
//! case. That is more than the fee then charged, and more than `estimate_min_fee`, which
//! validation holds a transition to. The wallet cannot run Drive's estimate, so the figures
//! below follow it; `admission_reserve_tests` runs both and fails when they part.

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::version::PlatformVersion;

/// The bytes Drive's estimate counts for the row of an address with a 20-byte hash.
const ESTIMATED_ROW_BYTES: u64 = 225;
/// The same for a `P2pqkh` address, whose hash is 32 bytes.
const ESTIMATED_P2PQKH_ROW_BYTES: u64 = 249;

/// Bounds on the processing part of Drive's estimate, from above. What they leave beyond it
/// stays on the paying row: it is not charged.
const PROCESSING: Credits = 3_500_000;
const PROCESSING_PER_INPUT: Credits = 200_000;
const PROCESSING_PER_P2PQKH_INPUT: Credits = 400_000;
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
        bytes.saturating_add(if address.is_p2pqkh() {
            ESTIMATED_P2PQKH_ROW_BYTES
        } else {
            ESTIMATED_ROW_BYTES
        })
    });
    bytes.saturating_mul(per_byte)
}

/// What the row paying the fee of a transfer from `inputs` to `outputs` has to hold for it,
/// before the archive fee: no less than Drive's estimate, and no less than the version's
/// minimum fee.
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

#[cfg(test)]
mod admission_reserve_tests;
