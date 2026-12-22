use crate::fee::Credits;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::fee::smart_contract::FeeSmartContractVersion;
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
}
