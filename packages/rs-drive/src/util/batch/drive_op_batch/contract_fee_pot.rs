use crate::drive::contract::fee_pots::types::{ContractFeeShareHolding, ContractFeeShareOffer};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::batch::drive_op_batch::DriveLowLevelOperationConverter;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::balances::credits::Credits;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::identifier::Identifier;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

/// Operations on the fee pots a contract's document action fees accumulate in, and on the fee
/// shares that divide a contract's owner pot between their holders.
///
/// Neither `AddToPot` nor `DeductFromPot` creates or destroys credits: the batch that carries
/// one also moves the same credits out of, or into, identity balances. The fee shares
/// operations hold no credits at all: a holding and what was paid out are records.
#[derive(Clone, Debug)]
pub enum ContractFeePotOperationType {
    /// Adds credits to a pot. The new total is computed from the committed one, so
    /// `apply_drive_operations` merges every write of one pot in a batch into one.
    AddToPot {
        /// The contract the pot belongs to.
        contract_id: Identifier,
        /// The pot.
        pot: ContractFeePot,
        /// The credits to add.
        amount: Credits,
    },
    /// Takes credits out of a pot.
    DeductFromPot {
        /// The contract the pot belongs to.
        contract_id: Identifier,
        /// The pot.
        pot: ContractFeePot,
        /// The credits to take out.
        amount: Credits,
    },
    /// Records the claim that paid a pot out.
    SetLastClaim {
        /// The contract the pot belongs to.
        contract_id: Identifier,
        /// The pot.
        pot: ContractFeePot,
        /// The claim: its epoch, its block time and who claimed.
        last_claim: ContractFeePotLastClaim,
    },
    /// Writes one identity's holding of a contract's fee shares, as given. Two writes of one
    /// holding in a batch would keep only the last, so `apply_drive_operations` refuses a
    /// batch that writes or removes one holding more than once.
    SetFeeShareHolding {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The holder.
        identity_id: Identifier,
        /// The holding to store.
        holding: ContractFeeShareHolding,
    },
    /// Removes one identity's holding of a contract's fee shares: one left with no shares and
    /// nothing unclaimed.
    RemoveFeeShareHolding {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The holder.
        identity_id: Identifier,
    },
    /// Adds to what a contract's shareholders were paid out of its owner pot. The new total is
    /// computed from the committed one, so `apply_drive_operations` merges every such write of
    /// one contract in a batch into one.
    AddToFeeSharesPaidOut {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The credits paid out.
        amount: Credits,
    },
    /// Describes the write of one identity's holding of a contract's fee shares for an
    /// estimate, where what the holding becomes is not known because the state was not read:
    /// the mempool estimates a transfer of fee shares this way. It writes nothing and applying
    /// it is an error.
    EstimateFeeShareHoldingWrite {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The holder.
        identity_id: Identifier,
    },
    /// Writes one identity's offer of a contract's fee shares for sale, as given. Two writes
    /// of one offer in a batch would keep only the last, so `apply_drive_operations` refuses a
    /// batch that writes or removes one offer more than once.
    SetFeeShareOffer {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The identity offering the shares.
        seller_id: Identifier,
        /// The offer to store.
        offer: ContractFeeShareOffer,
    },
    /// Removes one identity's offer of a contract's fee shares for sale: one it withdrew, one
    /// that was bought up, or one of a seller left with no shares.
    RemoveFeeShareOffer {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The identity whose offer is removed.
        seller_id: Identifier,
    },
    /// Describes the write of one identity's offer of a contract's fee shares for sale for
    /// an estimate, where what becomes of the offer is not known because the state was not
    /// read: the mempool estimates the fee share transitions this way. It writes nothing and
    /// applying it is an error.
    EstimateFeeShareOfferWrite {
        /// The contract the fee shares belong to.
        contract_id: Identifier,
        /// The identity whose offer is written.
        seller_id: Identifier,
        /// Whether the write estimated is the removal of the offer (a withdrawal) or its
        /// replacement, which is estimated as a new offer, the write that costs the most.
        removal: bool,
    },
}

impl DriveLowLevelOperationConverter for ContractFeePotOperationType {
    fn into_low_level_drive_operations(
        self,
        drive: &Drive,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        _block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match self {
            ContractFeePotOperationType::AddToPot {
                contract_id,
                pot,
                amount,
            } => drive.add_to_contract_fee_pot_operations(
                contract_id,
                pot,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            ContractFeePotOperationType::DeductFromPot {
                contract_id,
                pot,
                amount,
            } => drive.deduct_from_contract_fee_pot_operations(
                contract_id,
                pot,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            ContractFeePotOperationType::SetLastClaim {
                contract_id,
                pot,
                last_claim,
            } => drive.set_contract_last_fee_claim_operations(
                contract_id,
                pot,
                &last_claim,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            ContractFeePotOperationType::SetFeeShareHolding {
                contract_id,
                identity_id,
                holding,
            } => drive.set_contract_fee_share_holding_operations(
                contract_id,
                identity_id,
                &holding,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            ContractFeePotOperationType::RemoveFeeShareHolding {
                contract_id,
                identity_id,
            } => drive.remove_contract_fee_share_holding_operations(
                contract_id,
                identity_id,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            ContractFeePotOperationType::AddToFeeSharesPaidOut {
                contract_id,
                amount,
            } => drive.add_to_contract_fee_shares_paid_out_operations(
                contract_id,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            ContractFeePotOperationType::EstimateFeeShareHoldingWrite {
                contract_id,
                identity_id,
            } => {
                if estimated_costs_only_with_layer_info.is_none() {
                    return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                        "the write of a fee share holding that was not read can be estimated \
                         and not applied",
                    )));
                }
                // A holding has one size whatever it holds, and the estimate of its write is
                // that of a new one, which costs the most.
                drive.set_contract_fee_share_holding_operations(
                    contract_id,
                    identity_id,
                    &ContractFeeShareHolding::default(),
                    estimated_costs_only_with_layer_info,
                    platform_version,
                )
            }
            ContractFeePotOperationType::SetFeeShareOffer {
                contract_id,
                seller_id,
                offer,
            } => drive.set_contract_fee_share_offer_operations(
                contract_id,
                seller_id,
                &offer,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            ContractFeePotOperationType::RemoveFeeShareOffer {
                contract_id,
                seller_id,
            } => drive.remove_contract_fee_share_offer_operations(
                contract_id,
                seller_id,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                contract_id,
                seller_id,
                removal,
            } => {
                if estimated_costs_only_with_layer_info.is_none() {
                    return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                        "the write of a fee share offer that was not read can be estimated and \
                         not applied",
                    )));
                }
                if removal {
                    drive.remove_contract_fee_share_offer_operations(
                        contract_id,
                        seller_id,
                        estimated_costs_only_with_layer_info,
                        transaction,
                        platform_version,
                    )
                } else {
                    // An offer has one size whatever it holds, and the estimate of its write
                    // is that of a new one, which costs the most.
                    drive.set_contract_fee_share_offer_operations(
                        contract_id,
                        seller_id,
                        &ContractFeeShareOffer {
                            shares: 1,
                            price_per_share: 1,
                        },
                        estimated_costs_only_with_layer_info,
                        platform_version,
                    )
                }
            }
        }
    }
}
