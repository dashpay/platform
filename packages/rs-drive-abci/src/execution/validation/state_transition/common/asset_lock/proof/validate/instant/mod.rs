mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::common::asset_lock::proof::validate::instant::v0::InstantAssetLockProofValidationV0;
use crate::execution::validation::state_transition::common::asset_lock::proof::validate::AssetLockProofValidation;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::fee::Credits;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

impl AssetLockProofValidation for InstantAssetLockProof {
    fn validate<C: CoreRPCLike>(
        &self,
        platform_ref: &PlatformRef<C>,
        signable_bytes_hasher: &mut SignableBytesHasher,
        required_balance: Credits,
        validation_mode: ValidationMode,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<AssetLockValue>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .common_validation_methods
            .asset_locks
            .validate_instant_asset_lock_proof
        {
            0 => self.validate_instant_asset_lock_proof_v0(
                platform_ref,
                signable_bytes_hasher,
                required_balance,
                validation_mode,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "validate_instant_asset_lock_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::tests::fixtures::raw_instant_asset_lock_proof_fixture;
    use platform_version::version::FeatureVersion;

    #[test]
    fn should_refuse_an_unsigned_instant_lock_and_a_generation_it_does_not_know() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let fixture = raw_instant_asset_lock_proof_fixture(None, None);
        let mut instant_lock = fixture.instant_lock().clone();
        instant_lock.signature = [0; 96].into();
        let proof = InstantAssetLockProof::new(
            instant_lock,
            fixture.transaction().clone(),
            fixture.output_index(),
        );

        let mut platform_version = PlatformVersion::latest().clone();
        let mut validate = |generation| {
            platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .common_validation_methods
                .asset_locks
                .validate_instant_asset_lock_proof = generation;
            proof.validate(
                &platform_ref,
                &mut SignableBytesHasher::Bytes(vec![]),
                0,
                ValidationMode::Validator,
                None,
                &platform_version,
            )
        };

        assert_matches!(
            validate(0)
                .expect("expected a validation result")
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidInstantAssetLockProofSignatureError(_)
            )]
        );
        assert_matches!(
            validate(FeatureVersion::MAX),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: FeatureVersion::MAX,
                ..
            }))
        );
    }
}
