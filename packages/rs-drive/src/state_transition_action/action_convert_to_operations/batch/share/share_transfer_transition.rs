use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::{
    ShareTransferTransitionAction, ShareTransferTransitionActionAccessorsV0,
};
use crate::util::batch::drive_op_batch::ContractFeePotOperationType;
use crate::util::batch::DriveOperation::{ContractFeePotOperation, IdentityOperation};
use crate::util::batch::{DriveOperation, IdentityOperationType};
use dpp::block::epoch::Epoch;
use dpp::data_contract::config::fee_shares::{FeeShareHoldingAfterTransfer, FeeShareOfferChange};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl DriveHighLevelBatchOperationConverter for ShareTransferTransitionAction {
    /// The operations of a transfer of fee shares: the signer's contract nonce, then the two
    /// holdings as the transfer leaves them, and the signer's offer of shares for sale where
    /// the transfer leaves it with fewer shares than it offers. No credits move.
    ///
    /// * With the holdings read and settled, the sender's holding is written, or removed when
    ///   it has no shares left and nothing unclaimed, and the recipient's is written. The
    ///   sender's offer is written lowered, or removed, when the action says so.
    /// * Built without reading the state, the action holds no holdings to write. Its
    ///   operations describe a write of each holding and of the sender's offer for an
    ///   estimate, and are an error when applied (`EstimateFeeShareHoldingWrite`,
    ///   `EstimateFeeShareOfferWrite`).
    ///
    /// The two holdings are of different identities: a transfer to the signer is refused
    /// before an action is built.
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
            .share_transfer_transition
        {
            Some(0) => {
                let contract_id = self.data_contract_id();
                let recipient_id = self.recipient_id();

                let mut ops = vec![IdentityOperation(
                    IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: owner_id.into_buffer(),
                        contract_id: contract_id.into_buffer(),
                        nonce: self.identity_contract_nonce(),
                    },
                )];

                match self.settlement() {
                    Some(settlement) => {
                        ops.push(ContractFeePotOperation(match settlement.sender {
                            FeeShareHoldingAfterTransfer::Updated(holding) => {
                                ContractFeePotOperationType::SetFeeShareHolding {
                                    contract_id,
                                    identity_id: owner_id,
                                    holding,
                                }
                            }
                            FeeShareHoldingAfterTransfer::Removed => {
                                ContractFeePotOperationType::RemoveFeeShareHolding {
                                    contract_id,
                                    identity_id: owner_id,
                                }
                            }
                        }));
                        ops.push(ContractFeePotOperation(
                            ContractFeePotOperationType::SetFeeShareHolding {
                                contract_id,
                                identity_id: recipient_id,
                                holding: settlement.recipient,
                            },
                        ));
                        match self.sender_offer_change() {
                            Some(FeeShareOfferChange::Updated(offer)) => {
                                ops.push(ContractFeePotOperation(
                                    ContractFeePotOperationType::SetFeeShareOffer {
                                        contract_id,
                                        seller_id: owner_id,
                                        offer,
                                    },
                                ))
                            }
                            Some(FeeShareOfferChange::Removed) => {
                                ops.push(ContractFeePotOperation(
                                    ContractFeePotOperationType::RemoveFeeShareOffer {
                                        contract_id,
                                        seller_id: owner_id,
                                    },
                                ))
                            }
                            None => {}
                        }
                    }
                    None => {
                        for identity_id in [owner_id, recipient_id] {
                            ops.push(ContractFeePotOperation(
                                ContractFeePotOperationType::EstimateFeeShareHoldingWrite {
                                    contract_id,
                                    identity_id,
                                },
                            ));
                        }
                        // Whether the sender has an offer the transfer lowers is not known:
                        // the write of one is the most a block can make
                        ops.push(ContractFeePotOperation(
                            ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                                contract_id,
                                seller_id: owner_id,
                                removal: false,
                            },
                        ));
                    }
                }

                Ok(ops)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "ShareTransferTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "ShareTransferTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
