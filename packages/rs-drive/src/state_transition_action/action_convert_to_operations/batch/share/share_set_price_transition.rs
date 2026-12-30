use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::{
    ShareSetPriceTransitionAction, ShareSetPriceTransitionActionAccessorsV0,
};
use crate::util::batch::drive_op_batch::ContractFeePotOperationType;
use crate::util::batch::DriveOperation::{ContractFeePotOperation, IdentityOperation};
use crate::util::batch::{DriveOperation, IdentityOperationType};
use dpp::block::epoch::Epoch;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl DriveHighLevelBatchOperationConverter for ShareSetPriceTransitionAction {
    /// The operations of a `setPrice` of fee shares: the signer's contract nonce, then its
    /// offer of shares for sale. No shares and no credits move.
    ///
    /// * Judged against the state, the offer is written in place of the one the signer has,
    ///   or the one it has is removed for a withdrawal.
    /// * Built without reading the state, the action was not judged. Its operation describes
    ///   the write of the offer, or its removal, for an estimate, and is an error when applied
    ///   (`EstimateFeeShareOfferWrite`).
    fn into_high_level_batch_drive_operations<'b>(
        self,
        _epoch: &Epoch,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'b>>, Error> {
        match platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .share_set_price_transition
        {
            Some(0) => {
                let contract_id = self.data_contract_id();

                let mut ops = vec![IdentityOperation(
                    IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: owner_id.into_buffer(),
                        contract_id: contract_id.into_buffer(),
                        nonce: self.identity_contract_nonce(),
                    },
                )];

                ops.push(ContractFeePotOperation(
                    match (self.judged_against_state(), self.offer()) {
                        (true, Some(offer)) => ContractFeePotOperationType::SetFeeShareOffer {
                            contract_id,
                            seller_id: owner_id,
                            offer,
                        },
                        (true, None) => ContractFeePotOperationType::RemoveFeeShareOffer {
                            contract_id,
                            seller_id: owner_id,
                        },
                        (false, offer) => ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                            contract_id,
                            seller_id: owner_id,
                            removal: offer.is_none(),
                        },
                    },
                ));

                Ok(ops)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "ShareSetPriceTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "ShareSetPriceTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
