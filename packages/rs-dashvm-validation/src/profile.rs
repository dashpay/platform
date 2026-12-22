//! The numbers admission and metering use. Platform's version tables supply them.

use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use platform_version::version::system_limits::smart_contracts::{
    SmartContractModuleLimits, SmartContractVersionLimits,
};

/// The limits and prices of one protocol generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The limits of one module.
    pub module: SmartContractModuleLimits,
    /// The limits of the modules of one version together.
    pub bundle: SmartContractVersionLimits,
    /// What each kind of instruction costs.
    pub weights: FeeSmartContractUnits,
}

impl Profile {
    /// The profile for code that is stored. It was admitted once, and a later protocol version
    /// that admits less must still run it. The memory a module may grow to is the exception: it
    /// is part of the instrumented code, so no later version may lower it.
    pub fn for_stored_code(&self) -> Self {
        let none = u32::MAX;
        Self {
            module: SmartContractModuleLimits {
                max_instrumented_bytes: none,
                max_types: none,
                max_imports: none,
                max_functions: none,
                max_globals: none,
                max_exports: none,
                max_data_segments: none,
                max_element_segments: none,
                max_parameters: none,
                max_locals: none,
                max_operators_per_function: none,
                max_control_points_per_function: none,
                max_merged_values_per_function: none,
                max_nesting: none,
                max_table_entries: none,
                max_memory_pages: self.module.max_memory_pages,
            },
            ..*self
        }
    }
}
