use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
use crate::state_transition_action::contract::smart_contract::{
    SmartContractEffect, SmartContractTransitionAction, SmartContractTransitionActionV0,
};
use crate::util::batch::DriveOperation::{IdentityOperation, SmartContractOperation};
use crate::util::batch::{DriveOperation, IdentityOperationType};
use dpp::block::epoch::Epoch;
use dpp::version::PlatformVersion;

impl DriveHighLevelOperationConverter for SmartContractTransitionAction {
    /// The operations known before anything runs: an invocation has none but the nonce.
    fn into_high_level_drive_operations<'a>(
        self,
        _epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'a>>, Error> {
        match platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .smart_contract_transition
        {
            0 => {
                let SmartContractTransitionAction::V0(SmartContractTransitionActionV0 {
                    signer_id,
                    data_contract_id,
                    identity_contract_nonce,
                    effect,
                    ..
                }) = self;
                let mut operations = vec![IdentityOperation(
                    IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: signer_id.to_buffer(),
                        contract_id: data_contract_id.to_buffer(),
                        nonce: identity_contract_nonce,
                    },
                )];
                match effect {
                    SmartContractEffect::Records {
                        operations: records,
                        ..
                    } => operations.extend(records.into_iter().map(SmartContractOperation)),
                    SmartContractEffect::Invocation(_) => {}
                }
                Ok(operations)
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "SmartContractTransitionAction::into_high_level_drive_operations"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
