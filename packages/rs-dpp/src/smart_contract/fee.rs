use crate::fee::Credits;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::fee::smart_contract::FeeSmartContractVersion;
use platform_version::version::fee::storage::FeeStorageVersion;
use platform_version::version::system_limits::smart_contracts::SmartContractVersionLimits;

const OVERFLOW: ProtocolError = ProtocolError::Overflow("the fee of a smart contract overflows");

/// How much code admission checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodeSize {
    /// The modules.
    pub modules: u64,
    /// The bytes of all of them.
    pub bytes: u64,
    /// The instructions all of them hold.
    pub operators: u64,
}

impl CodeSize {
    /// The size of modules whose instructions are not counted yet.
    pub fn of<'m>(modules: impl IntoIterator<Item = &'m BinaryData>) -> Self {
        modules
            .into_iter()
            .fold(Self::default(), |size, module| Self {
                modules: size.modules.saturating_add(1),
                bytes: size.bytes.saturating_add(module.len() as u64),
                ..size
            })
    }

    /// The most code one version can hold.
    pub fn most(limits: &SmartContractVersionLimits) -> Self {
        Self {
            modules: limits.max_modules.into(),
            bytes: limits.max_code_bytes.into(),
            operators: limits.max_operators.into(),
        }
    }

    /// What checking the code costs. Storing it costs what storage costs.
    pub fn admission_fee(&self, fees: &FeeSmartContractVersion) -> Result<Credits, ProtocolError> {
        [
            (self.modules, fees.module_base_fee),
            (self.bytes, fees.module_byte_fee),
            (self.operators, fees.module_operator_fee),
        ]
        .into_iter()
        .try_fold(0u64, |sum, (count, price)| {
            sum.checked_add(count.checked_mul(price)?)
        })
        .ok_or(OVERFLOW)
    }

    /// What to reserve for a version that names a module the transition does not carry: the most
    /// its admission can cost, and reading every byte of the stored modules from the state. A
    /// signer who holds this and the fee of the poll can pay for whatever the block finds.
    pub fn worst_case_stored_fee(
        limits: &SmartContractVersionLimits,
        fees: &FeeSmartContractVersion,
        storage: &FeeStorageVersion,
    ) -> Result<Credits, ProtocolError> {
        let reads = u64::from(limits.max_code_bytes)
            .checked_mul(storage.storage_load_credit_per_byte)
            .ok_or(OVERFLOW)?;
        Self::most(limits)
            .admission_fee(fees)?
            .checked_add(reads)
            .ok_or(OVERFLOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_reserve_the_most_admission_can_cost_and_the_read_of_every_stored_byte() {
        let version = PlatformVersion::latest();
        let limits = &version
            .system_limits
            .smart_contracts
            .as_ref()
            .expect("smart contracts are enabled")
            .version;
        let fees = &version.fee_version.smart_contract;
        let storage = &version.fee_version.storage;

        let reserved = CodeSize::worst_case_stored_fee(limits, fees, storage)
            .expect("the worst-case fee does not overflow");
        let admission = CodeSize::most(limits)
            .admission_fee(fees)
            .expect("the admission fee does not overflow");
        let reads = u64::from(limits.max_code_bytes) * storage.storage_load_credit_per_byte;

        assert_eq!(reserved, admission + reads);
        assert!(
            reserved > admission,
            "the read of the stored modules is reserved, not only the check"
        );
    }
}
