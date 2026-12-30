use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use crate::util::batch::DriveOperation;
use dpp::block::epoch::Epoch;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;

impl DriveHighLevelBatchOperationConverter for ShareTransitionAction {
    fn into_high_level_batch_drive_operations<'b>(
        self,
        epoch: &Epoch,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'b>>, Error> {
        match self {
            ShareTransitionAction::TransferAction(action) => {
                action.into_high_level_batch_drive_operations(epoch, owner_id, platform_version)
            }
            ShareTransitionAction::SetPriceAction(action) => {
                action.into_high_level_batch_drive_operations(epoch, owner_id, platform_version)
            }
            ShareTransitionAction::PurchaseAction(action) => {
                action.into_high_level_batch_drive_operations(epoch, owner_id, platform_version)
            }
        }
    }
}
