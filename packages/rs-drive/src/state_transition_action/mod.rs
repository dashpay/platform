/// contract
pub mod contract;
/// identity
pub mod identity;

/// system
pub mod system;
// TODO: Must crate only but we need to remove of use it first
pub mod action_convert_to_operations;
/// address funds
pub mod address_funds;
/// documents_batch
pub mod batch;
/// shielded
pub mod shielded;

use crate::state_transition_action::address_funds::address_credit_withdrawal::AddressCreditWithdrawalTransitionAction;
use crate::state_transition_action::address_funds::address_funding_from_asset_lock::AddressFundingFromAssetLockTransitionAction;
use crate::state_transition_action::address_funds::address_funds_transfer::AddressFundsTransferTransitionAction;
use crate::state_transition_action::batch::BatchTransitionAction;
use crate::state_transition_action::contract::contract_fee_claim::ContractFeeClaimTransitionAction;
use crate::state_transition_action::contract::contract_user_moderation::ContractUserModerationTransitionAction;
use crate::state_transition_action::contract::data_contract_create::DataContractCreateTransitionAction;
use crate::state_transition_action::contract::data_contract_update::DataContractUpdateTransitionAction;
use crate::state_transition_action::contract::smart_contract::SmartContractTransitionAction;
use crate::state_transition_action::identity::identity_create::IdentityCreateTransitionAction;
use crate::state_transition_action::identity::identity_create_from_addresses::IdentityCreateFromAddressesTransitionAction;
use crate::state_transition_action::identity::identity_credit_transfer::IdentityCreditTransferTransitionAction;
use crate::state_transition_action::identity::identity_credit_transfer_to_addresses::IdentityCreditTransferToAddressesTransitionAction;
use crate::state_transition_action::identity::identity_credit_withdrawal::IdentityCreditWithdrawalTransitionAction;
use crate::state_transition_action::identity::identity_key_limits_update::IdentityKeyLimitsUpdateTransitionAction;
use crate::state_transition_action::identity::identity_topup::IdentityTopUpTransitionAction;
use crate::state_transition_action::identity::identity_topup_from_addresses::IdentityTopUpFromAddressesTransitionAction;
use crate::state_transition_action::identity::identity_update::IdentityUpdateTransitionAction;
use crate::state_transition_action::identity::masternode_vote::MasternodeVoteTransitionAction;
use crate::state_transition_action::shielded::identity_create_from_shielded_pool::IdentityCreateFromShieldedPoolTransitionAction;
use crate::state_transition_action::shielded::identity_top_up_from_shielded_pool::IdentityTopUpFromShieldedPoolTransitionAction;
use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
use crate::state_transition_action::shielded::shield::ShieldTransitionAction;
use crate::state_transition_action::shielded::shield_from_asset_lock::ShieldFromAssetLockTransitionAction;
use crate::state_transition_action::shielded::shield_from_identity::ShieldFromIdentityTransitionAction;
use crate::state_transition_action::shielded::shielded_transfer::ShieldedTransferTransitionAction;
use crate::state_transition_action::shielded::shielded_withdrawal::ShieldedWithdrawalTransitionAction;
use crate::state_transition_action::shielded::token_purchase_from_shielded_pool::TokenPurchaseFromShieldedPoolTransitionAction;
use crate::state_transition_action::shielded::token_shielded_transfer_with_shielded_fee::TokenShieldedTransferWithShieldedFeeTransitionAction;
use crate::state_transition_action::shielded::token_unshield_with_shielded_fee::TokenUnshieldWithShieldedFeeTransitionAction;
use crate::state_transition_action::shielded::unshield::UnshieldTransitionAction;
use crate::state_transition_action::system::bump_address_input_nonces_action::{
    BumpAddressInputNonceActionAccessorsV0, BumpAddressInputNoncesAction,
};
use crate::state_transition_action::system::bump_identity_data_contract_nonce_action::{
    BumpIdentityDataContractNonceAction, BumpIdentityDataContractNonceActionAccessorsV0,
};
use crate::state_transition_action::system::bump_identity_nonce_action::{
    BumpIdentityNonceAction, BumpIdentityNonceActionAccessorsV0,
};
use crate::state_transition_action::system::partially_use_asset_lock_action::{
    PartiallyUseAssetLockAction, PartiallyUseAssetLockActionAccessorsV0,
};
use derive_more::From;
use dpp::prelude::UserFeeIncrease;

/// ST action
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, From)]
pub enum StateTransitionAction {
    /// data contract create
    DataContractCreateAction(DataContractCreateTransitionAction),
    /// data contract update
    DataContractUpdateAction(DataContractUpdateTransitionAction),
    /// batch
    BatchAction(BatchTransitionAction),
    /// identity create
    IdentityCreateAction(IdentityCreateTransitionAction),
    /// identity create from addresses
    IdentityCreateFromAddressesAction(IdentityCreateFromAddressesTransitionAction),
    /// identity topup
    IdentityTopUpAction(IdentityTopUpTransitionAction),
    /// identity topup from addresses
    IdentityTopUpFromAddressesAction(IdentityTopUpFromAddressesTransitionAction),
    /// identity credit withdrawal
    IdentityCreditWithdrawalAction(IdentityCreditWithdrawalTransitionAction),
    /// identity update
    IdentityUpdateAction(IdentityUpdateTransitionAction),
    /// identity key limits update
    IdentityKeyLimitsUpdateAction(IdentityKeyLimitsUpdateTransitionAction),
    /// identity credit transfer
    IdentityCreditTransferAction(IdentityCreditTransferTransitionAction),
    /// identity credit transfer to addresses
    IdentityCreditTransferToAddressesAction(IdentityCreditTransferToAddressesTransitionAction),
    /// address funds transfer
    AddressFundsTransfer(AddressFundsTransferTransitionAction),
    /// address credit withdrawal
    AddressCreditWithdrawal(AddressCreditWithdrawalTransitionAction),
    /// address funding from asset lock
    AddressFundingFromAssetLock(AddressFundingFromAssetLockTransitionAction),
    /// masternode vote action
    MasternodeVoteAction(MasternodeVoteTransitionAction),
    /// bump identity nonce action
    /// this can only come in this form from identity state transitions that do not use asset locks
    /// it will also only happen if the state validation fails
    BumpIdentityNonceAction(BumpIdentityNonceAction),
    /// bump identity contract nonce action
    /// this can only come in this form from the document contract update state transition
    /// it will also only happen if the state validation fails
    BumpIdentityDataContractNonceAction(BumpIdentityDataContractNonceAction),
    /// partially use the asset lock for funding invalid asset lock transactions like
    /// identity top up and identity create
    PartiallyUseAssetLockAction(PartiallyUseAssetLockAction),
    /// partially use the asset lock for funding invalid asset lock transactions like
    /// identity top up and identity create
    BumpAddressInputNoncesAction(BumpAddressInputNoncesAction),
    /// shield (address -> shielded pool)
    ShieldAction(ShieldTransitionAction),
    /// shielded transfer (shielded -> shielded)
    ShieldedTransferAction(ShieldedTransferTransitionAction),
    /// unshield (shielded pool -> address)
    UnshieldAction(UnshieldTransitionAction),
    /// shield from asset lock (L1 asset lock -> shielded pool)
    ShieldFromAssetLockAction(ShieldFromAssetLockTransitionAction),
    /// shielded withdrawal (shielded pool -> L1 core address)
    ShieldedWithdrawalAction(ShieldedWithdrawalTransitionAction),
    /// identity create from shielded pool (shielded pool -> new identity)
    IdentityCreateFromShieldedPoolAction(IdentityCreateFromShieldedPoolTransitionAction),
    /// identity balance to shielded pool
    ShieldFromIdentityAction(ShieldFromIdentityTransitionAction),
    /// shielded pool to an existing identity's balance
    IdentityTopUpFromShieldedPoolAction(IdentityTopUpFromShieldedPoolTransitionAction),
    /// contract user moderation: one edit of a contract's banlist or suspension list
    ContractUserModerationAction(ContractUserModerationTransitionAction),
    /// contract fee claim: the payout of one of a contract's fee pots
    ContractFeeClaimAction(ContractFeeClaimTransitionAction),
    /// a transfer inside a token's shielded pool, fee paid from the credit pool
    TokenShieldedTransferWithShieldedFeeAction(
        TokenShieldedTransferWithShieldedFeeTransitionAction,
    ),
    /// tokens leaving a token's shielded pool into an identity balance, fee paid from the credit pool
    TokenUnshieldWithShieldedFeeAction(TokenUnshieldWithShieldedFeeTransitionAction),
    /// tokens bought out of the credit pool and minted into the token's shielded pool
    TokenPurchaseFromShieldedPoolAction(TokenPurchaseFromShieldedPoolTransitionAction),
    /// entries appended to a private document type's store, paid from the credit pool
    PrivateDocumentCreateFromShieldedPoolAction(
        PrivateDocumentCreateFromShieldedPoolTransitionAction,
    ),
    /// smart contract: a call, a deployment or another action on a contract's code
    SmartContractAction(SmartContractTransitionAction),
}

impl StateTransitionAction {
    /// The fee multiplier for the action
    pub fn user_fee_increase(&self) -> UserFeeIncrease {
        match self {
            StateTransitionAction::DataContractCreateAction(action) => action.user_fee_increase(),
            StateTransitionAction::DataContractUpdateAction(action) => action.user_fee_increase(),
            StateTransitionAction::ContractUserModerationAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::ContractFeeClaimAction(action) => action.user_fee_increase(),
            StateTransitionAction::SmartContractAction(action) => action.user_fee_increase(),
            StateTransitionAction::BatchAction(action) => action.user_fee_increase(),
            StateTransitionAction::IdentityCreateAction(action) => action.user_fee_increase(),
            StateTransitionAction::IdentityTopUpAction(action) => action.user_fee_increase(),
            StateTransitionAction::IdentityCreditWithdrawalAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::IdentityUpdateAction(action) => action.user_fee_increase(),
            StateTransitionAction::IdentityKeyLimitsUpdateAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::IdentityCreditTransferAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::BumpIdentityNonceAction(action) => action.user_fee_increase(),
            StateTransitionAction::BumpIdentityDataContractNonceAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::PartiallyUseAssetLockAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::MasternodeVoteAction(_) => {
                UserFeeIncrease::default() // 0 (or none)
            }
            StateTransitionAction::IdentityCreateFromAddressesAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::IdentityTopUpFromAddressesAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::IdentityCreditTransferToAddressesAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::AddressFundsTransfer(action) => action.user_fee_increase(),
            StateTransitionAction::AddressCreditWithdrawal(action) => action.user_fee_increase(),
            StateTransitionAction::AddressFundingFromAssetLock(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::BumpAddressInputNoncesAction(action) => {
                action.user_fee_increase()
            }
            StateTransitionAction::ShieldAction(action) => action.user_fee_increase(),
            StateTransitionAction::ShieldedTransferAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
            StateTransitionAction::UnshieldAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
            StateTransitionAction::ShieldFromAssetLockAction(_) => {
                UserFeeIncrease::default() // 0 (fee comes from asset lock excess)
            }
            StateTransitionAction::ShieldedWithdrawalAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
            StateTransitionAction::IdentityCreateFromShieldedPoolAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
            StateTransitionAction::ShieldFromIdentityAction(action) => action.user_fee_increase(),
            StateTransitionAction::IdentityTopUpFromShieldedPoolAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
            StateTransitionAction::TokenShieldedTransferWithShieldedFeeAction(_)
            | StateTransitionAction::TokenUnshieldWithShieldedFeeAction(_)
            | StateTransitionAction::TokenPurchaseFromShieldedPoolAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signatures)
            }
            StateTransitionAction::PrivateDocumentCreateFromShieldedPoolAction(_) => {
                UserFeeIncrease::default() // 0 (fee is locked by Orchard binding signature)
            }
        }
    }
}
