use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::{
    SharePurchaseTransitionAction, SharePurchaseTransitionActionAccessorsV0,
};
use crate::util::batch::drive_op_batch::ContractFeePotOperationType;
use crate::util::batch::DriveOperation::{ContractFeePotOperation, IdentityOperation};
use crate::util::batch::{DriveOperation, IdentityOperationType};
use dpp::block::epoch::Epoch;
use dpp::data_contract::config::fee_shares::{FeeShareHoldingAfterTransfer, FeeShareOfferChange};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl DriveHighLevelBatchOperationConverter for SharePurchaseTransitionAction {
    /// The operations of a purchase of fee shares: the buyer's contract nonce, the two
    /// holdings and the seller's offer as the purchase leaves them, and the price out of the
    /// buyer's balance and into the seller's. All of it is one Drive batch.
    ///
    /// * With the offer and the holdings read and settled, the seller's holding is written,
    ///   or removed when it has no shares left and nothing unclaimed, the buyer's is written,
    ///   and the offer is written with what is left of it, or removed when nothing is. The
    ///   price is the shares at the seller's price.
    /// * Built without reading the state, the action holds nothing to write. Its operations
    ///   describe a write of each holding and of the offer for an estimate, and are an error
    ///   when applied; the price is the shares at the price of the offer the mempool read.
    ///
    /// The buyer and the seller are different identities: a purchase from the signer is
    /// refused before an action is built.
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
            .share_purchase_transition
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

                let seller_id = self.seller_id();
                let price = self.price();

                match self.settlement() {
                    Some(settlement) => {
                        ops.push(ContractFeePotOperation(match settlement.seller {
                            FeeShareHoldingAfterTransfer::Updated(holding) => {
                                ContractFeePotOperationType::SetFeeShareHolding {
                                    contract_id,
                                    identity_id: seller_id,
                                    holding,
                                }
                            }
                            FeeShareHoldingAfterTransfer::Removed => {
                                ContractFeePotOperationType::RemoveFeeShareHolding {
                                    contract_id,
                                    identity_id: seller_id,
                                }
                            }
                        }));
                        ops.push(ContractFeePotOperation(
                            ContractFeePotOperationType::SetFeeShareHolding {
                                contract_id,
                                identity_id: owner_id,
                                holding: settlement.buyer,
                            },
                        ));
                        ops.push(ContractFeePotOperation(match settlement.offer {
                            FeeShareOfferChange::Updated(offer) => {
                                ContractFeePotOperationType::SetFeeShareOffer {
                                    contract_id,
                                    seller_id,
                                    offer,
                                }
                            }
                            FeeShareOfferChange::Removed => {
                                ContractFeePotOperationType::RemoveFeeShareOffer {
                                    contract_id,
                                    seller_id,
                                }
                            }
                        }));
                    }
                    None => {
                        for identity_id in [seller_id, owner_id] {
                            ops.push(ContractFeePotOperation(
                                ContractFeePotOperationType::EstimateFeeShareHoldingWrite {
                                    contract_id,
                                    identity_id,
                                },
                            ));
                        }
                        ops.push(ContractFeePotOperation(
                            ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                                contract_id,
                                seller_id,
                                removal: false,
                            },
                        ));
                    }
                }

                // The price leaves the buyer's balance for the seller's, as the price of a
                // token direct purchase does: the same two operations, which
                // `apply_drive_operations` merges with any other write of either balance in
                // the batch.
                ops.push(IdentityOperation(
                    IdentityOperationType::RemoveFromIdentityBalance {
                        identity_id: owner_id.to_buffer(),
                        balance_to_remove: price,
                    },
                ));
                ops.push(IdentityOperation(
                    IdentityOperationType::AddToIdentityBalance {
                        identity_id: seller_id.to_buffer(),
                        added_balance: price,
                    },
                ));

                Ok(ops)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "SharePurchaseTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "SharePurchaseTransitionAction::into_high_level_batch_drive_operations"
                    .to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
