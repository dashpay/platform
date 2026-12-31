use crate::error::execution::ExecutionError;

use crate::error::Error;
use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::signing_key_bounds::SigningKeyBounds;
use crate::execution::types::signing_key_limits::SigningKeyLimits;
use crate::execution::types::state_transition_execution_context::v0::StateTransitionExecutionContextV0;
use derive_more::From;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::validation::operations::ProtocolValidationOperation;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use dpp::ProtocolError;

/// V0 module
pub mod v0;

#[derive(Debug, Clone, From)]
/// The state transition execution context
pub enum StateTransitionExecutionContext {
    /// Version 0
    V0(StateTransitionExecutionContextV0),
}

/// The trait defining state transition execution context methods for v0
pub trait StateTransitionExecutionContextMethodsV0 {
    /// Record the wire lengths before validation can produce a paid refusal.
    fn set_archive_bytes(&mut self, bytes: ArchiveBytes);
    /// Read the recorded lengths for the signer balance check.
    fn archive_bytes(&self) -> ArchiveBytes;
    /// Include a witness slot whose size was resolved during validation.
    fn add_declared_witness_bytes(&mut self, bytes: u64) -> Result<(), Error>;
    /// Price the recorded lengths, or return zero when the fee is disabled.
    fn archive_fee(&self, platform_version: &PlatformVersion) -> Result<Credits, Error>;

    /// Add an operation to the state transition execution context
    fn add_operation(&mut self, operation: ValidationOperation);
    /// Add operations to the state transition execution context
    fn add_operations(&mut self, operations: Vec<ValidationOperation>);
    /// Add dpp operations to the state transition execution context
    fn add_dpp_operations(&mut self, operations: Vec<ProtocolValidationOperation>);
    /// Consume the operations of the context
    fn operations_consume(self) -> Vec<ValidationOperation>;
    /// Returns a slice of operations, does not consume the context
    fn operations_slice(&self) -> &[ValidationOperation];

    /// Are we in a dry run?
    fn in_dry_run(&self) -> bool;
    /// Set us to be in a dry run
    fn enable_dry_run(&mut self);
    /// Set us not to be in a dry run
    fn disable_dry_run(&mut self);

    /// Get the fee costs of all operations in the execution context
    fn fee_cost(&self, platform_version: &PlatformVersion) -> Result<FeeResult, Error>;

    /// The usage limits of the key that signed the state transition, when it has any
    fn signing_key_limits(&self) -> Option<SigningKeyLimits>;
    /// Record the usage limits of the key that signed the state transition
    fn set_signing_key_limits(&mut self, signing_key_limits: SigningKeyLimits);

    /// What the transition has been charged so far for matching texts against patterns
    fn pattern_match_fee(&self) -> Credits;
    /// Record what the transition has been charged so far for matching texts against patterns
    fn set_pattern_match_fee(&mut self, pattern_match_fee: Credits);

    /// The contract bounds of the key that signed the call of a contract, when it has any
    fn signing_key_bounds(&self) -> Option<&SigningKeyBounds>;
    /// Record the contract bounds of the key that signed the call of a contract
    fn set_signing_key_bounds(&mut self, signing_key_bounds: SigningKeyBounds);

    /// What the block has had contracts do
    fn contract_work(&self) -> &ContractWork;
    /// Count the units of this state transition with those of its block
    fn set_contract_work(&mut self, contract_work: ContractWork);

    /// Set the most processing the operations may cost
    fn set_fee_limit(&mut self, fee_limit: Credits);
    /// Fails with `ExecutionError::TooExpensive` once the operations cost more than they may. Work
    /// that a single write can ask for many times checks it as it goes: the references of a
    /// document, and the commitments that compete with one.
    fn check_fee_limit(&self, platform_version: &PlatformVersion) -> Result<(), Error>;
}

impl StateTransitionExecutionContextMethodsV0 for StateTransitionExecutionContext {
    fn pattern_match_fee(&self) -> Credits {
        let Self::V0(ctx) = self;
        ctx.pattern_match_fee
    }

    fn set_pattern_match_fee(&mut self, pattern_match_fee: Credits) {
        let Self::V0(ctx) = self;
        ctx.pattern_match_fee = pattern_match_fee;
    }

    fn set_archive_bytes(&mut self, bytes: ArchiveBytes) {
        let Self::V0(ctx) = self;
        ctx.archive_bytes = bytes;
    }

    fn archive_bytes(&self) -> ArchiveBytes {
        let Self::V0(ctx) = self;
        ctx.archive_bytes
    }

    fn add_declared_witness_bytes(&mut self, bytes: u64) -> Result<(), Error> {
        let Self::V0(ctx) = self;
        ctx.archive_bytes.declared_witness_bytes = ctx
            .archive_bytes
            .declared_witness_bytes
            .checked_add(bytes)
            .ok_or(ProtocolError::Overflow("declared witness length overflow"))?;
        Ok(())
    }

    fn archive_fee(&self, platform_version: &PlatformVersion) -> Result<Credits, Error> {
        let Self::V0(ctx) = self;
        Ok(archive_fee(ctx.archive_bytes, platform_version)?)
    }

    fn add_operation(&mut self, operation: ValidationOperation) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.operations.push(operation),
        }
    }

    fn add_operations(&mut self, operations: Vec<ValidationOperation>) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.operations.extend(operations),
        }
    }

    fn add_dpp_operations(&mut self, operations: Vec<ProtocolValidationOperation>) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0
                .operations
                .extend(operations.into_iter().map(ValidationOperation::Protocol)),
        }
    }

    fn operations_consume(self) -> Vec<ValidationOperation> {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.operations,
        }
    }

    fn operations_slice(&self) -> &[ValidationOperation] {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.operations.as_slice(),
        }
    }

    fn in_dry_run(&self) -> bool {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.dry_run,
        }
    }

    fn enable_dry_run(&mut self) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.dry_run = true,
        }
    }

    fn disable_dry_run(&mut self) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.dry_run = false,
        }
    }
    fn fee_cost(&self, platform_version: &PlatformVersion) -> Result<FeeResult, Error> {
        match self {
            StateTransitionExecutionContext::V0(v0) => {
                let mut fee_result = FeeResult::default();
                ValidationOperation::add_many_to_fee_result(
                    v0.operations.as_slice(),
                    &mut fee_result,
                    platform_version,
                )?;
                Ok(fee_result)
            }
        }
    }

    fn signing_key_limits(&self) -> Option<SigningKeyLimits> {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.signing_key_limits,
        }
    }

    fn set_signing_key_limits(&mut self, signing_key_limits: SigningKeyLimits) {
        match self {
            StateTransitionExecutionContext::V0(v0) => {
                v0.signing_key_limits = Some(signing_key_limits)
            }
        }
    }

    fn signing_key_bounds(&self) -> Option<&SigningKeyBounds> {
        let Self::V0(ctx) = self;
        ctx.signing_key_bounds.as_ref()
    }

    fn set_signing_key_bounds(&mut self, signing_key_bounds: SigningKeyBounds) {
        let Self::V0(ctx) = self;
        ctx.signing_key_bounds = Some(signing_key_bounds);
    }

    fn contract_work(&self) -> &ContractWork {
        match self {
            StateTransitionExecutionContext::V0(v0) => &v0.contract_work,
        }
    }

    fn set_contract_work(&mut self, contract_work: ContractWork) {
        match self {
            StateTransitionExecutionContext::V0(v0) => v0.contract_work = contract_work,
        }
    }

    fn set_fee_limit(&mut self, fee_limit: Credits) {
        let Self::V0(ctx) = self;
        ctx.fee_limit = Some(fee_limit);
    }

    fn check_fee_limit(&self, platform_version: &PlatformVersion) -> Result<(), Error> {
        let Self::V0(ctx) = self;
        match ctx.fee_limit {
            Some(limit) if self.fee_cost(platform_version)?.processing_fee > limit => {
                Err(ExecutionError::TooExpensive.into())
            }
            _ => Ok(()),
        }
    }
}

impl DefaultForPlatformVersion for StateTransitionExecutionContext {
    type Error = ExecutionError;

    fn default_for_platform_version(
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        match platform_version
            .drive_abci
            .structs
            .state_transition_execution_context
        {
            0 => Ok(StateTransitionExecutionContextV0::default().into()),
            version => Err(ExecutionError::UnknownVersionMismatch {
                method: "DataContract::from_json_object".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
    use crate::execution::types::execution_operation::RetrieveIdentityInfo;
    use dpp::identity::KeyType;
    use dpp::validation::operations::ProtocolValidationOperation;
    use dpp::version::DefaultForPlatformVersion;

    #[test]
    fn should_accumulate_declared_lengths_without_wrapping_or_charging_when_disabled() {
        let mut ctx = make_context();
        ctx.set_archive_bytes(ArchiveBytes {
            tx_bytes: 10,
            declared_witness_bytes: 0,
        });
        ctx.add_declared_witness_bytes(5).unwrap();
        ctx.add_declared_witness_bytes(7).unwrap();
        assert_eq!(
            ctx.archive_fee(PlatformVersion::get(15).unwrap()).unwrap(),
            0
        );
        let expected = archive_fee(
            ArchiveBytes {
                tx_bytes: 10,
                declared_witness_bytes: 12,
            },
            PlatformVersion::latest(),
        )
        .unwrap();
        assert_eq!(
            ctx.archive_fee(PlatformVersion::latest()).unwrap(),
            expected
        );
        assert!(ctx.add_declared_witness_bytes(u64::MAX).is_err());
        assert_eq!(
            ctx.archive_fee(PlatformVersion::latest()).unwrap(),
            expected
        );
    }

    fn make_context() -> StateTransitionExecutionContext {
        StateTransitionExecutionContext::default_for_platform_version(PlatformVersion::latest())
            .unwrap()
    }

    #[test]
    fn default_context_starts_with_no_operations() {
        let ctx = make_context();
        assert!(ctx.operations_slice().is_empty());
    }

    #[test]
    fn default_context_not_in_dry_run() {
        let ctx = make_context();
        assert!(!ctx.in_dry_run());
    }

    #[test]
    fn enable_disable_dry_run() {
        let mut ctx = make_context();
        ctx.enable_dry_run();
        assert!(ctx.in_dry_run());
        ctx.disable_dry_run();
        assert!(!ctx.in_dry_run());
    }

    #[test]
    fn add_operation_increases_count() {
        let mut ctx = make_context();
        ctx.add_operation(ValidationOperation::SingleSha256(1));
        assert_eq!(ctx.operations_slice().len(), 1);
    }

    #[test]
    fn add_operations_batch() {
        let mut ctx = make_context();
        ctx.add_operations(vec![
            ValidationOperation::SingleSha256(1),
            ValidationOperation::DoubleSha256(2),
        ]);
        assert_eq!(ctx.operations_slice().len(), 2);
    }

    #[test]
    fn add_dpp_operations_wraps_in_protocol() {
        let mut ctx = make_context();
        ctx.add_dpp_operations(vec![
            ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(50),
        ]);
        assert_eq!(ctx.operations_slice().len(), 1);
        assert!(matches!(
            ctx.operations_slice()[0],
            ValidationOperation::Protocol(_)
        ));
    }

    #[test]
    fn operations_consume_returns_all_operations() {
        let mut ctx = make_context();
        ctx.add_operation(ValidationOperation::Ripemd160(1));
        ctx.add_operation(ValidationOperation::SingleSha256(2));
        let ops = ctx.operations_consume();
        assert_eq!(ops.len(), 2);
    }

    #[test]
    fn fee_cost_empty_context_returns_zero() {
        let ctx = make_context();
        let fee = ctx.fee_cost(PlatformVersion::latest()).unwrap();
        assert_eq!(fee.processing_fee, 0);
        assert_eq!(fee.storage_fee, 0);
    }

    #[test]
    fn fee_cost_with_operations_returns_nonzero() {
        let mut ctx = make_context();
        ctx.add_operation(ValidationOperation::SignatureVerification(
            SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1),
        ));
        ctx.add_operation(ValidationOperation::RetrieveIdentity(
            RetrieveIdentityInfo::only_balance(),
        ));
        let fee = ctx.fee_cost(PlatformVersion::latest()).unwrap();
        assert!(fee.processing_fee > 0);
    }

    #[test]
    fn from_v0_conversion() {
        let v0 = StateTransitionExecutionContextV0::default();
        let ctx: StateTransitionExecutionContext = v0.into();
        assert!(!ctx.in_dry_run());
        assert!(ctx.operations_slice().is_empty());
    }
}
