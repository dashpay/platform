use crate::drive::Drive;
use dpp::prelude::TimestampMillis;

impl Drive {
    /// Each block has an entry of its own. Saturating: a block time near the end of u64 must not
    /// panic, and an entry that never expires only ever moves the limit towards the gross cap.
    #[inline(always)]
    pub(super) fn withdrawal_flow_expiration_v0(
        &self,
        block_time_ms: TimestampMillis,
        counted_for_ms: TimestampMillis,
    ) -> TimestampMillis {
        block_time_ms.saturating_add(counted_for_ms)
    }
}
