//! What each protocol version gives a call.

use crate::budget::Budget;
use crate::runtime::RuntimeLimits;
use dashvm_validation::line_table_bytes;
use platform_version::version::PlatformVersion;

impl RuntimeLimits {
    /// The bounds and prices of a protocol version. `None` before smart contracts exist.
    pub fn of(platform_version: &PlatformVersion) -> Option<Self> {
        let call = &platform_version
            .system_limits
            .smart_contracts
            .as_ref()?
            .call;
        let fees = &platform_version.fee_version.smart_contract;
        Some(Self {
            host_call_units: fees.host_call_units,
            request_item_units: fees.request_item_units,
            module_entry_units: fees.module_entry_units,
            byte_units: fees.units.copied_byte,
            copy_units: fees.units.far_memory,
            line_table_bytes: line_table_bytes(&fees.units),
            request_bytes: call.max_request_bytes,
            return_bytes: call.max_return_bytes,
            message_bytes: call.max_message_bytes,
        })
    }
}

impl Budget {
    /// What a call starts with that may use `units` computation units. `None` before smart
    /// contracts exist.
    pub fn of(platform_version: &PlatformVersion, units: u64) -> Option<Self> {
        let call = &platform_version
            .system_limits
            .smart_contracts
            .as_ref()?
            .call;
        Some(Self {
            units,
            stack: call.max_stack_bytes,
            frames: call.max_frames,
            pages: call.max_memory_pages,
            instances: call.max_instances,
        })
    }
}
