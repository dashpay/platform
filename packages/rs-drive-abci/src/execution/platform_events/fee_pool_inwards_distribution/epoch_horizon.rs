use crate::error::execution::ExecutionError;
use dpp::fee::epoch::PERPETUAL_STORAGE_ERAS;

pub(in crate::execution::platform_events) const HORIZON_ERROR: &str =
    "the epoch horizon passes the last representable epoch";

/// The distribution curve divides by the era length and indexes epochs in u16.
pub(in crate::execution::platform_events) fn checked_epoch_span(
    epochs_per_era: u16,
) -> Result<u16, ExecutionError> {
    if epochs_per_era == 0 {
        return Err(ExecutionError::CorruptedCodeExecution(
            "epochs_per_era must be positive",
        ));
    }
    epochs_per_era
        .checked_mul(PERPETUAL_STORAGE_ERAS)
        .ok_or(ExecutionError::Overflow(HORIZON_ERROR))
}
