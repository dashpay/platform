use super::action::{ContractMethodCall, SmartContractAction};
use super::asset::{is_valid_amount, ContractAmount, ContractRight, MAX_AMOUNT};
use super::network_action::ContractNetworkAction;
use crate::consensus::basic::smart_contract::InvalidSmartContractTransitionError;
use crate::consensus::basic::UnsupportedFeatureError;
use crate::consensus::ConsensusError;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::BinaryData;
use platform_version::version::system_limits::smart_contracts::SmartContractLimits;
use platform_version::version::PlatformVersion;

impl SmartContractAction {
    /// Checks what can be checked of the action without the contract: its sizes, its names and
    /// its amounts. The modules and the manifest it may carry are checked by the node.
    pub fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let Some(limits) = &platform_version.system_limits.smart_contracts else {
            return SimpleConsensusValidationResult::new_with_error(
                UnsupportedFeatureError::new(
                    "smart contracts".to_string(),
                    platform_version.protocol_version,
                )
                .into(),
            );
        };
        match self.broken_rule(limits) {
            Some(reason) => SimpleConsensusValidationResult::new_with_error(ConsensusError::from(
                InvalidSmartContractTransitionError::new(self.name().to_string(), reason),
            )),
            None => SimpleConsensusValidationResult::new(),
        }
    }

    fn broken_rule(&self, limits: &SmartContractLimits) -> Option<String> {
        match self {
            SmartContractAction::Call(call) => call_rule(call, limits),
            SmartContractAction::StoreCode(upload) => {
                if upload.modules.is_empty() {
                    return Some("it carries no module".to_string());
                }
                modules_rule(&upload.modules, limits)
            }
            SmartContractAction::Deploy(deployment) => modules_rule(&deployment.modules, limits),
            SmartContractAction::CancelPendingVersion { version }
            | SmartContractAction::SetVersionStatus { version, .. } => version_rule(*version),
            SmartContractAction::CancelJob { .. } => None,
            SmartContractAction::Deposit(deposit) => {
                if deposit.amounts.is_empty() {
                    return Some("it gives nothing".to_string());
                }
                name_rule("bucket", &deposit.bucket, limits)
                    .or_else(|| amounts_rule("deposits", &deposit.amounts, limits))
            }
            SmartContractAction::ProposeNetworkAction { network_action } => match network_action {
                ContractNetworkAction::Freeze
                | ContractNetworkAction::Unfreeze
                | ContractNetworkAction::Wipe => None,
                ContractNetworkAction::RecoverTokens { recovery } => {
                    name_rule("bucket", &recovery.bucket, limits)
                        .or_else(|| amount_rule(recovery.amount))
                }
            },
        }
    }
}

fn call_rule(call: &ContractMethodCall, limits: &SmartContractLimits) -> Option<String> {
    let max_arguments = limits.call.max_argument_bytes as usize;
    let rights: Vec<ContractAmount> = call
        .rights
        .iter()
        .map(|ContractRight::Pull { amount }| *amount)
        .collect();
    name_rule("method", &call.method, limits)
        .or_else(|| call.version.and_then(version_rule))
        .or_else(|| {
            (call.arguments.len() > max_arguments)
                .then(|| format!("its arguments take more than {max_arguments} bytes"))
        })
        .or_else(|| {
            (call.max_units == 0 || call.max_units > limits.call.max_units).then(|| {
                format!(
                    "a call may use between 1 and {} computation units",
                    limits.call.max_units
                )
            })
        })
        .or_else(|| amounts_rule("deposits", &call.deposits, limits))
        .or_else(|| amounts_rule("rights", &rights, limits))
}

fn modules_rule(modules: &[BinaryData], limits: &SmartContractLimits) -> Option<String> {
    let max_modules = usize::from(limits.version.max_modules);
    if modules.len() > max_modules {
        return Some(format!("it carries more than {max_modules} modules"));
    }
    modules
        .iter()
        .any(|module| module.is_empty())
        .then(|| "a module is empty".to_string())
}

fn version_rule(version: u32) -> Option<String> {
    (version == 0).then(|| "versions are counted from 1".to_string())
}

fn name_rule(what: &str, name: &str, limits: &SmartContractLimits) -> Option<String> {
    let max_bytes = usize::from(limits.version.max_name_bytes);
    (name.is_empty() || name.len() > max_bytes)
        .then(|| format!("the name of a {what} takes between 1 and {max_bytes} bytes"))
}

fn amount_rule(amount: u64) -> Option<String> {
    (!is_valid_amount(amount)).then(|| format!("an amount is between 1 and {MAX_AMOUNT}"))
}

fn amounts_rule(
    what: &str,
    amounts: &[ContractAmount],
    limits: &SmartContractLimits,
) -> Option<String> {
    let max_amounts = usize::from(limits.call.max_amounts);
    if amounts.len() > max_amounts {
        return Some(format!("it has more than {max_amounts} {what}"));
    }
    if !amounts.windows(2).all(|pair| pair[0].asset < pair[1].asset) {
        return Some(format!("its {what} do not name each asset once, in order"));
    }
    amounts.iter().find_map(|amount| amount_rule(amount.amount))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_contract::action::{ContractCodeUpload, ContractDeposit};
    use crate::smart_contract::asset::ContractAsset;
    use platform_value::Identifier;

    fn is_valid(action: SmartContractAction) -> bool {
        action
            .validate_structure(PlatformVersion::latest())
            .is_valid()
    }

    fn call(change: impl FnOnce(&mut ContractMethodCall)) -> SmartContractAction {
        let mut call = ContractMethodCall {
            method: "increment".to_string(),
            version: None,
            arguments: BinaryData::default(),
            deposits: vec![],
            rights: vec![],
            max_units: 1_000,
            max_fee: 1_000,
        };
        change(&mut call);
        SmartContractAction::Call(call)
    }

    fn credits(amount: u64) -> ContractAmount {
        ContractAmount {
            asset: ContractAsset::Credits,
            amount,
        }
    }

    fn token(id: u8) -> ContractAmount {
        ContractAmount {
            asset: ContractAsset::Token {
                token_id: Identifier::new([id; 32]),
            },
            amount: 1,
        }
    }

    #[test]
    fn should_accept_a_call_that_breaks_no_rule() {
        assert!(is_valid(call(|_| {})));
        assert!(is_valid(call(|call| {
            call.version = Some(1);
            call.deposits = vec![credits(1), token(1), token(2)];
            call.rights = vec![ContractRight::Pull { amount: token(3) }];
        })));
    }

    #[test]
    fn should_refuse_a_call_that_breaks_a_rule() {
        let limits = PlatformVersion::latest()
            .system_limits
            .smart_contracts
            .expect("should have limits");
        assert!(!is_valid(call(|call| call.method.clear())));
        assert!(!is_valid(call(|call| call.method = "m".repeat(65))));
        assert!(!is_valid(call(|call| call.version = Some(0))));
        assert!(!is_valid(call(|call| call.max_units = 0)));
        assert!(!is_valid(call(
            |call| call.max_units = limits.call.max_units + 1
        )));
        assert!(!is_valid(call(|call| {
            call.arguments = vec![0; limits.call.max_argument_bytes as usize + 1].into()
        })));
        assert!(!is_valid(call(|call| call.deposits = vec![credits(0)])));
        assert!(!is_valid(call(
            |call| call.deposits = vec![credits(u64::MAX)]
        )));
        assert!(!is_valid(call(
            |call| call.deposits = vec![token(1), token(1)]
        )));
        assert!(!is_valid(call(
            |call| call.deposits = vec![token(2), token(1)]
        )));
        assert!(!is_valid(call(
            |call| call.deposits = (0..17).map(token).collect()
        )));
    }

    #[test]
    fn should_refuse_uploads_and_deposits_of_nothing() {
        let store = |modules| SmartContractAction::StoreCode(ContractCodeUpload { modules });
        assert!(is_valid(store(vec![vec![0].into()])));
        assert!(!is_valid(store(vec![])));
        assert!(!is_valid(store(vec![BinaryData::default()])));
        let deposit = |bucket: &str, amounts| {
            SmartContractAction::Deposit(ContractDeposit {
                bucket: bucket.to_string(),
                amounts,
            })
        };
        assert!(is_valid(deposit("main", vec![credits(1)])));
        assert!(!is_valid(deposit("main", vec![])));
        assert!(!is_valid(deposit("", vec![credits(1)])));
    }

    #[test]
    fn should_refuse_every_action_before_smart_contracts_exist() {
        let before = PlatformVersion::get(16).expect("should have protocol version 16");
        assert!(!call(|_| {}).validate_structure(before).is_valid());
    }
}
