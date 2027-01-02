use derive_more::From;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use state_transitions::document::batch_transition::batched_transition::document_transition::DocumentTransition;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use platform_value::{BinaryData, Identifier};
pub use state_transition_types::*;

use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(all(feature = "state-transition-signing", feature = "core_key_wallet"))]
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature};
#[cfg(feature = "state-transition-signing")]
use dashcore::signer;
#[cfg(feature = "state-transition-validation")]
use dashcore::signer::double_sha;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformSerialize, PlatformSignable, PlatformSplitContent,
};
use platform_version::version::feature_initial_protocol_versions::{
    CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION, CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION,
    EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION, PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION,
    PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    SMART_CONTRACT_INITIAL_PROTOCOL_VERSION, YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::{
    PlatformVersion, ProtocolVersion, ALL_VERSIONS, INITIAL_PROTOCOL_VERSION, LATEST_VERSION,
};

#[cfg(any(
    feature = "state-transition-signing",
    feature = "state-transition-validation"
))]
use crate::BlsModule;
use crate::ProtocolError;

mod state_transition_types;

pub mod state_transition_factory;

pub mod errors;
#[cfg(feature = "state-transition-validation")]
use crate::util::ecdsa;
#[cfg(feature = "state-transition-validation")]
use crate::util::ecdsa_p384;
use crate::util::hash::{hash_double_to_vec, hash_single};
#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
use crate::util::ml_dsa_44;
#[cfg(feature = "state-transition-validation")]
use crate::util::ml_dsa_65;
#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
use crate::util::ml_dsa_65_ecdsa_p384;
#[cfg(feature = "state-transition-validation")]
use crate::util::slh_dsa_sha2_128s;

mod emergency_switches;
mod platform_addresses;
pub mod proof_result;
mod serialization;
mod signable_content;
pub mod split_form;
pub mod state_transitions;
mod traits;
#[cfg(feature = "state-transition-validation")]
mod verify_identity_signed_signature;

// pub mod state_transition_fee;

pub use signable_content::{
    decode_state_transition_content_prefix_untrusted_in_version,
    decode_state_transition_content_untrusted_in_version,
};

use crate::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
#[cfg(feature = "state-transition-validation")]
use crate::consensus::basic::UnsupportedFeatureError;
#[cfg(feature = "state-transition-signing")]
use crate::consensus::signature::InvalidSignaturePublicKeySecurityLevelError;
#[cfg(feature = "state-transition-signing")]
use crate::consensus::signature::{
    ContractBoundedKeyNonBatchError, ContractBoundedKeyOutOfBoundsError,
};
#[cfg(feature = "state-transition-validation")]
use crate::consensus::signature::{InvalidStateTransitionSignatureError, SignatureError};
#[cfg(feature = "state-transition-validation")]
use crate::consensus::ConsensusError;
pub use traits::*;

use crate::address_funds::PlatformAddress;
use crate::data_contract::config::fee_shares::{
    ContractFeeShares, CONTRACT_FEE_SHARES_FEATURE_NAME,
};
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
#[cfg(feature = "state-transition-signing")]
use crate::identity::identity_public_key::contract_bounds::BatchedTransitionBoundsCheck;
#[cfg(feature = "state-transition-signing")]
use crate::identity::identity_public_key::{
    ecdsa_hash160_private_key_matches, ecdsa_p384_private_key, ecdsa_secp256k1_private_key_matches,
    ml_dsa_65_ecdsa_p384_private_key,
};
#[cfg(feature = "state-transition-signing")]
use crate::identity::signer::Signer;
use crate::identity::state_transition::OptionallyAssetLockProved;
#[cfg(feature = "state-transition-signing")]
use crate::identity::IdentityPublicKey;
#[cfg(feature = "state-transition-signing")]
use crate::identity::KeyType;
use crate::identity::Purpose;
use crate::identity::{KeyID, SecurityLevel};
use crate::prelude::{AddressNonce, AssetLockProof, UserFeeIncrease};
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::serialization::{PlatformDeserializableUntrusted, Signable};
use crate::state_transition::address_credit_withdrawal_transition::{
    AddressCreditWithdrawalTransition, AddressCreditWithdrawalTransitionSignable,
};
use crate::state_transition::address_funding_from_asset_lock_transition::{
    AddressFundingFromAssetLockTransition, AddressFundingFromAssetLockTransitionSignable,
};
use crate::state_transition::address_funds_transfer_transition::{
    AddressFundsTransferTransition, AddressFundsTransferTransitionSignable,
};
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::TokenClaimToPoolTransition;
use crate::state_transition::batch_transition::{
    BatchTransition, BatchTransitionSignable, BatchTransitionSplitContent,
};
use crate::state_transition::contract_fee_claim_transition::{
    ContractFeeClaimTransition, ContractFeeClaimTransitionSignable,
};
use crate::state_transition::contract_user_moderation_transition::{
    ContractUserModerationTransition, ContractUserModerationTransitionSignable,
};
use crate::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use crate::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionSignable,
};
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionSignable,
};
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::errors::InvalidIdentityPublicKeyTypeError;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::errors::InvalidSignaturePublicKeyError;
use crate::state_transition::errors::StateTransitionError::StateTransitionIsNotActiveError;
#[cfg(feature = "state-transition-validation")]
use crate::state_transition::errors::StateTransitionIsNotSignedError;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::errors::WrongPublicKeyPurposeError;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_addresses_transition::{
    IdentityCreateFromAddressesTransition, IdentityCreateFromAddressesTransitionSignable,
};
use crate::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::{
    IdentityCreateFromShieldedPoolTransition, IdentityCreateFromShieldedPoolTransitionSignable,
    IdentityCreateFromShieldedPoolTransitionSplitContent,
};
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::{
    IdentityCreateTransition, IdentityCreateTransitionSignable,
};
use crate::state_transition::identity_credit_transfer_to_addresses_transition::{
    IdentityCreditTransferToAddressesTransition,
    IdentityCreditTransferToAddressesTransitionSignable,
};
use crate::state_transition::identity_credit_transfer_transition::{
    IdentityCreditTransferTransition, IdentityCreditTransferTransitionSignable,
};
use crate::state_transition::identity_credit_withdrawal_transition::{
    IdentityCreditWithdrawalTransition, IdentityCreditWithdrawalTransitionSignable,
};
use crate::state_transition::identity_key_limits_update_transition::{
    IdentityKeyLimitsUpdateTransition, IdentityKeyLimitsUpdateTransitionSignable,
};
use crate::state_transition::identity_top_up_from_shielded_pool_transition::{
    IdentityTopUpFromShieldedPoolTransition, IdentityTopUpFromShieldedPoolTransitionSignable,
    IdentityTopUpFromShieldedPoolTransitionSplitContent,
};
use crate::state_transition::identity_topup_from_addresses_transition::{
    IdentityTopUpFromAddressesTransition, IdentityTopUpFromAddressesTransitionSignable,
};
use crate::state_transition::identity_topup_transition::{
    IdentityTopUpTransition, IdentityTopUpTransitionSignable,
};
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::{
    IdentityUpdateTransition, IdentityUpdateTransitionSignable,
};
use crate::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use crate::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use crate::state_transition::masternode_vote_transition::MasternodeVoteTransitionSignable;
use crate::state_transition::private_document_create_from_shielded_pool_transition::{
    PrivateDocumentCreateFromShieldedPoolTransition,
    PrivateDocumentCreateFromShieldedPoolTransitionSignable,
    PrivateDocumentCreateFromShieldedPoolTransitionSplitContent,
};
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::shield_from_asset_lock_transition::{
    ShieldFromAssetLockTransition, ShieldFromAssetLockTransitionSignable,
    ShieldFromAssetLockTransitionSplitContent,
};
use crate::state_transition::shield_from_identity_transition::{
    ShieldFromIdentityTransition, ShieldFromIdentityTransitionSignable,
    ShieldFromIdentityTransitionSplitContent,
};
use crate::state_transition::shield_transition::{
    ShieldTransition, ShieldTransitionSignable, ShieldTransitionSplitContent,
};
use crate::state_transition::shielded_transfer_transition::{
    ShieldedTransferTransition, ShieldedTransferTransitionSignable,
    ShieldedTransferTransitionSplitContent,
};
use crate::state_transition::shielded_withdrawal_transition::{
    ShieldedWithdrawalTransition, ShieldedWithdrawalTransitionSignable,
    ShieldedWithdrawalTransitionSplitContent,
};
use crate::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::smart_contract_transition::SmartContractAction;
use crate::state_transition::smart_contract_transition::{
    SmartContractTransition, SmartContractTransitionSignable,
};
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::state_transitions::document::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use crate::state_transition::state_transitions::ensure_carried_definitions_in_one_form;
use crate::state_transition::token_purchase_from_shielded_pool_transition::{
    TokenPurchaseFromShieldedPoolTransition, TokenPurchaseFromShieldedPoolTransitionSignable,
    TokenPurchaseFromShieldedPoolTransitionSplitContent,
};
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::{
    TokenShieldedTransferWithShieldedFeeTransition,
    TokenShieldedTransferWithShieldedFeeTransitionSignable,
    TokenShieldedTransferWithShieldedFeeTransitionSplitContent,
};
use crate::state_transition::token_unshield_with_shielded_fee_transition::{
    TokenUnshieldWithShieldedFeeTransition, TokenUnshieldWithShieldedFeeTransitionSignable,
    TokenUnshieldWithShieldedFeeTransitionSplitContent,
};
use crate::state_transition::unshield_transition::{
    UnshieldTransition, UnshieldTransitionSignable, UnshieldTransitionSplitContent,
};
use crate::voting::emergency_switch::EmergencySwitch;
use crate::voting::vote_polls::VotePoll;
use crate::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use crate::voting::votes::Vote;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_version::version::feature_initial_protocol_versions::TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION;
use state_transitions::document::batch_transition::batched_transition::token_transition::TokenTransition;
pub use state_transitions::*;

pub type GetDataContractSecurityLevelRequirementFn =
    fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>;

macro_rules! call_method {
    ($state_transition:expr, $method:ident, $args:tt ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method($args),
            StateTransition::DataContractUpdate(st) => st.$method($args),
            StateTransition::ContractUserModeration(st) => st.$method($args),
            StateTransition::ContractFeeClaim(st) => st.$method($args),
            StateTransition::SmartContract(st) => st.$method($args),
            StateTransition::Batch(st) => st.$method($args),
            StateTransition::IdentityCreate(st) => st.$method($args),
            StateTransition::IdentityTopUp(st) => st.$method($args),
            StateTransition::IdentityCreditWithdrawal(st) => st.$method($args),
            StateTransition::IdentityUpdate(st) => st.$method($args),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method($args),
            StateTransition::IdentityCreditTransfer(st) => st.$method($args),
            StateTransition::MasternodeVote(st) => st.$method($args),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method($args),
            StateTransition::IdentityCreateFromAddresses(st) => st.$method($args),
            StateTransition::IdentityTopUpFromAddresses(st) => st.$method($args),
            StateTransition::AddressFundsTransfer(st) => st.$method($args),
            StateTransition::AddressFundingFromAssetLock(st) => st.$method($args),
            StateTransition::AddressCreditWithdrawal(st) => st.$method($args),
            StateTransition::Shield(st) => st.$method($args),
            StateTransition::ShieldedTransfer(st) => st.$method($args),
            StateTransition::Unshield(st) => st.$method($args),
            StateTransition::IdentityTopUpFromShieldedPool(st) => st.$method($args),
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => st.$method($args),
            StateTransition::TokenUnshieldWithShieldedFee(st) => st.$method($args),
            StateTransition::TokenPurchaseFromShieldedPool(st) => st.$method($args),
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => st.$method($args),
            StateTransition::ShieldFromAssetLock(st) => st.$method($args),
            StateTransition::ShieldedWithdrawal(st) => st.$method($args),
            StateTransition::IdentityCreateFromShieldedPool(st) => st.$method($args),
            StateTransition::ShieldFromIdentity(st) => st.$method($args),
        }
    };
    ($state_transition:expr, $method:ident ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method(),
            StateTransition::DataContractUpdate(st) => st.$method(),
            StateTransition::ContractUserModeration(st) => st.$method(),
            StateTransition::ContractFeeClaim(st) => st.$method(),
            StateTransition::SmartContract(st) => st.$method(),
            StateTransition::Batch(st) => st.$method(),
            StateTransition::IdentityCreate(st) => st.$method(),
            StateTransition::IdentityTopUp(st) => st.$method(),
            StateTransition::IdentityCreditWithdrawal(st) => st.$method(),
            StateTransition::IdentityUpdate(st) => st.$method(),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method(),
            StateTransition::IdentityCreditTransfer(st) => st.$method(),
            StateTransition::MasternodeVote(st) => st.$method(),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method(),
            StateTransition::IdentityCreateFromAddresses(st) => st.$method(),
            StateTransition::IdentityTopUpFromAddresses(st) => st.$method(),
            StateTransition::AddressFundsTransfer(st) => st.$method(),
            StateTransition::AddressFundingFromAssetLock(st) => st.$method(),
            StateTransition::AddressCreditWithdrawal(st) => st.$method(),
            StateTransition::Shield(st) => st.$method(),
            StateTransition::ShieldedTransfer(st) => st.$method(),
            StateTransition::Unshield(st) => st.$method(),
            StateTransition::IdentityTopUpFromShieldedPool(st) => st.$method(),
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => st.$method(),
            StateTransition::TokenUnshieldWithShieldedFee(st) => st.$method(),
            StateTransition::TokenPurchaseFromShieldedPool(st) => st.$method(),
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => st.$method(),
            StateTransition::ShieldFromAssetLock(st) => st.$method(),
            StateTransition::ShieldedWithdrawal(st) => st.$method(),
            StateTransition::IdentityCreateFromShieldedPool(st) => st.$method(),
            StateTransition::ShieldFromIdentity(st) => st.$method(),
        }
    };
}

macro_rules! call_getter_method_identity_signed {
    ($state_transition:expr, $method:ident, $args:tt ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => Some(st.$method($args)),
            StateTransition::DataContractUpdate(st) => Some(st.$method($args)),
            StateTransition::ContractUserModeration(st) => Some(st.$method($args)),
            StateTransition::ContractFeeClaim(st) => Some(st.$method($args)),
            StateTransition::SmartContract(st) => Some(st.$method($args)),
            StateTransition::Batch(st) => Some(st.$method($args)),
            StateTransition::IdentityCreate(_) => None,
            StateTransition::IdentityTopUp(_) => None,
            StateTransition::IdentityCreditWithdrawal(st) => Some(st.$method($args)),
            StateTransition::IdentityUpdate(st) => Some(st.$method($args)),
            StateTransition::IdentityKeyLimitsUpdate(st) => Some(st.$method($args)),
            StateTransition::IdentityCreditTransfer(st) => Some(st.$method($args)),
            StateTransition::MasternodeVote(st) => Some(st.$method($args)),
            StateTransition::IdentityCreditTransferToAddresses(st) => Some(st.$method($args)),
            StateTransition::IdentityCreateFromAddresses(_) => None,
            StateTransition::IdentityTopUpFromAddresses(_) => None,
            StateTransition::AddressFundsTransfer(_) => None,
            StateTransition::AddressFundingFromAssetLock(_) => None,
            StateTransition::AddressCreditWithdrawal(_) => None,
            StateTransition::Shield(_) => None,
            StateTransition::ShieldedTransfer(_) => None,
            StateTransition::Unshield(_) => None,
            StateTransition::IdentityTopUpFromShieldedPool(_) => None,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => None,
            StateTransition::TokenUnshieldWithShieldedFee(_) => None,
            StateTransition::TokenPurchaseFromShieldedPool(_) => None,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromAssetLock(_) => None,
            StateTransition::ShieldedWithdrawal(_) => None,
            StateTransition::IdentityCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromIdentity(st) => Some(st.$method($args)),
        }
    };
    ($state_transition:expr, $method:ident ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => Some(st.$method()),
            StateTransition::DataContractUpdate(st) => Some(st.$method()),
            StateTransition::ContractUserModeration(st) => Some(st.$method()),
            StateTransition::ContractFeeClaim(st) => Some(st.$method()),
            StateTransition::SmartContract(st) => Some(st.$method()),
            StateTransition::Batch(st) => Some(st.$method()),
            StateTransition::IdentityCreate(_) => None,
            StateTransition::IdentityTopUp(_) => None,
            StateTransition::IdentityCreditWithdrawal(st) => Some(st.$method()),
            StateTransition::IdentityUpdate(st) => Some(st.$method()),
            StateTransition::IdentityKeyLimitsUpdate(st) => Some(st.$method()),
            StateTransition::IdentityCreditTransfer(st) => Some(st.$method()),
            StateTransition::MasternodeVote(st) => Some(st.$method()),
            StateTransition::IdentityCreditTransferToAddresses(st) => Some(st.$method()),
            StateTransition::IdentityCreateFromAddresses(_) => None,
            StateTransition::IdentityTopUpFromAddresses(_) => None,
            StateTransition::AddressFundsTransfer(_) => None,
            StateTransition::AddressFundingFromAssetLock(_) => None,
            StateTransition::AddressCreditWithdrawal(_) => None,
            StateTransition::Shield(_) => None,
            StateTransition::ShieldedTransfer(_) => None,
            StateTransition::Unshield(_) => None,
            StateTransition::IdentityTopUpFromShieldedPool(_) => None,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => None,
            StateTransition::TokenUnshieldWithShieldedFee(_) => None,
            StateTransition::TokenPurchaseFromShieldedPool(_) => None,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromAssetLock(_) => None,
            StateTransition::ShieldedWithdrawal(_) => None,
            StateTransition::IdentityCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromIdentity(st) => Some(st.$method()),
        }
    };
}

macro_rules! call_method_identity_signed {
    ($state_transition:expr, $method:ident, $args:tt ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method($args),
            StateTransition::DataContractUpdate(st) => st.$method($args),
            StateTransition::ContractUserModeration(st) => st.$method($args),
            StateTransition::ContractFeeClaim(st) => st.$method($args),
            StateTransition::SmartContract(st) => st.$method($args),
            StateTransition::Batch(st) => st.$method($args),
            StateTransition::IdentityCreate(_st) => {}
            StateTransition::IdentityTopUp(_st) => {}
            StateTransition::IdentityCreditWithdrawal(st) => st.$method($args),
            StateTransition::IdentityUpdate(st) => st.$method($args),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method($args),
            StateTransition::IdentityCreditTransfer(st) => st.$method($args),
            StateTransition::MasternodeVote(st) => st.$method($args),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method($args),
            StateTransition::IdentityCreateFromAddresses(_) => {}
            StateTransition::IdentityTopUpFromAddresses(_) => {}
            StateTransition::AddressFundsTransfer(_) => {}
            StateTransition::AddressFundingFromAssetLock(_) => {}
            StateTransition::AddressCreditWithdrawal(_) => {}
            StateTransition::Shield(_) => {}
            StateTransition::ShieldedTransfer(_) => {}
            StateTransition::Unshield(_) => {}
            StateTransition::IdentityTopUpFromShieldedPool(_) => {}
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => {}
            StateTransition::TokenUnshieldWithShieldedFee(_) => {}
            StateTransition::TokenPurchaseFromShieldedPool(_) => {}
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
            StateTransition::ShieldFromAssetLock(_) => {}
            StateTransition::ShieldedWithdrawal(_) => {}
            StateTransition::IdentityCreateFromShieldedPool(_) => {}
            StateTransition::ShieldFromIdentity(st) => st.$method($args),
        }
    };
    ($state_transition:expr, $method:ident ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method(),
            StateTransition::DataContractUpdate(st) => st.$method(),
            StateTransition::ContractUserModeration(st) => st.$method(),
            StateTransition::ContractFeeClaim(st) => st.$method(),
            StateTransition::SmartContract(st) => st.$method(),
            StateTransition::Batch(st) => st.$method(),
            StateTransition::IdentityCreate(st) => {}
            StateTransition::IdentityTopUp(st) => {}
            StateTransition::IdentityCreditWithdrawal(st) => st.$method(),
            StateTransition::IdentityUpdate(st) => st.$method(),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method(),
            StateTransition::IdentityCreditTransfer(st) => st.$method(),
            StateTransition::MasternodeVote(st) => st.$method(),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method(),
            StateTransition::IdentityCreateFromAddresses(_) => {}
            StateTransition::IdentityTopUpFromAddresses(_) => {}
            StateTransition::AddressFundsTransfer(_) => {}
            StateTransition::AddressFundingFromAssetLock(_) => {}
            StateTransition::AddressCreditWithdrawal(_) => {}
            StateTransition::Shield(_) => {}
            StateTransition::ShieldedTransfer(_) => {}
            StateTransition::Unshield(_) => {}
            StateTransition::IdentityTopUpFromShieldedPool(_) => {}
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => {}
            StateTransition::TokenUnshieldWithShieldedFee(_) => {}
            StateTransition::TokenPurchaseFromShieldedPool(_) => {}
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
            StateTransition::ShieldFromAssetLock(_) => {}
            StateTransition::ShieldedWithdrawal(_) => {}
            StateTransition::IdentityCreateFromShieldedPool(_) => {}
            StateTransition::ShieldFromIdentity(st) => st.$method(),
        }
    };
}

#[cfg(feature = "state-transition-signing")]
macro_rules! call_errorable_method_identity_signed {
    ($state_transition:expr, $method:ident, $( $arg:expr ),* ) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method($( $arg ),*),
            StateTransition::DataContractUpdate(st) => st.$method($( $arg ),*),
            StateTransition::ContractUserModeration(st) => st.$method($( $arg ),*),
            StateTransition::ContractFeeClaim(st) => st.$method($( $arg ),*),
            StateTransition::SmartContract(st) => st.$method($( $arg ),*),
            StateTransition::Batch(st) => st.$method($( $arg ),*),
            StateTransition::IdentityCreate(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUp(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityCreditWithdrawal(st) => st.$method($( $arg ),*),
            StateTransition::IdentityUpdate(st) => st.$method($( $arg ),*),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method($( $arg ),*),
            StateTransition::IdentityCreditTransfer(st) => st.$method($( $arg ),*),
            StateTransition::MasternodeVote(st) => st.$method($( $arg ),*),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method($( $arg ),*),
            StateTransition::IdentityCreateFromAddresses(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create from addresses can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUpFromAddresses(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up from addresses can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressFundsTransfer(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address funds transfer can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressFundingFromAssetLock(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address funding from asset lock can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressCreditWithdrawal(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address credit withdrawal can not be called for identity signing".to_string(),
            )),
            StateTransition::Shield(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shield transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldedTransfer(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shielded transfer transition can not be called for identity signing".to_string(),
            )),
            StateTransition::Unshield(_) => Err(ProtocolError::CorruptedCodeExecution(
                "unshield transition can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUpFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token shielded transfer with shielded fee transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenUnshieldWithShieldedFee(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token unshield with shielded fee transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenPurchaseFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token purchase from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "private document create from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldFromAssetLock(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shield from asset lock transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldedWithdrawal(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shielded withdrawal transition can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityCreateFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldFromIdentity(st) => st.$method($( $arg ),*),
        }
    };
    ($state_transition:expr, $method:ident) => {
        match $state_transition {
            StateTransition::DataContractCreate(st) => st.$method(),
            StateTransition::DataContractUpdate(st) => st.$method(),
            StateTransition::ContractUserModeration(st) => st.$method(),
            StateTransition::ContractFeeClaim(st) => st.$method(),
            StateTransition::SmartContract(st) => st.$method(),
            StateTransition::Batch(st) => st.$method(),
            StateTransition::IdentityCreate(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUp(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityCreditWithdrawal(st) => st.$method(),
            StateTransition::IdentityUpdate(st) => st.$method(),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.$method(),
            StateTransition::IdentityCreditTransfer(st) => st.$method(),
            StateTransition::MasternodeVote(st) => st.$method(),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.$method(),
            StateTransition::IdentityCreateFromAddresses(st) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create from addresses can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUpFromAddresses(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up from addresses can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressFundsTransfer(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address funds transfer can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressFundingFromAssetLock(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address funding from asset lock can not be called for identity signing".to_string(),
            )),
            StateTransition::AddressCreditWithdrawal(_) => Err(ProtocolError::CorruptedCodeExecution(
                "address credit withdrawal can not be called for identity signing".to_string(),
            )),
            StateTransition::Shield(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shield transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldedTransfer(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shielded transfer transition can not be called for identity signing".to_string(),
            )),
            StateTransition::Unshield(_) => Err(ProtocolError::CorruptedCodeExecution(
                "unshield transition can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityTopUpFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity top up from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token shielded transfer with shielded fee transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenUnshieldWithShieldedFee(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token unshield with shielded fee transition can not be called for identity signing".to_string(),
            )),
            StateTransition::TokenPurchaseFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "token purchase from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "private document create from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldFromAssetLock(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shield from asset lock transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldedWithdrawal(_) => Err(ProtocolError::CorruptedCodeExecution(
                "shielded withdrawal transition can not be called for identity signing".to_string(),
            )),
            StateTransition::IdentityCreateFromShieldedPool(_) => Err(ProtocolError::CorruptedCodeExecution(
                "identity create from shielded pool transition can not be called for identity signing".to_string(),
            )),
            StateTransition::ShieldFromIdentity(st) => st.$method(),
        }
    };
}

/// Byte budget of a serialized [`StateTransition`], as the `limit` of its `platform_serialize`
/// attribute below declares it; the attribute takes a literal, so the number is repeated here.
pub const STATE_TRANSITION_MAX_ENCODED_BYTES: usize = 112_000;

/// The bincode variant tag of a smart contract transition.
pub const SMART_CONTRACT_TRANSITION_TAG: u8 = 30;

/// The first byte is the bincode variant tag. Only the one-byte encodings of a contract
/// create (0) and update (1) get the contract limit, and that of a smart contract transition
/// (30), which carries code, its own. This does not validate the encoding.
pub fn state_transition_size_limit(bytes: &[u8], platform_version: &PlatformVersion) -> u64 {
    let limits = &platform_version.system_limits;
    match bytes.first() {
        Some(&SMART_CONTRACT_TRANSITION_TAG) => limits
            .smart_contracts
            .map_or(limits.max_state_transition_size, |limits| {
                limits.max_state_transition_size
            }),
        Some(0 | 1) => {
            platform_version
                .system_limits
                .max_contract_state_transition_size
        }
        _ => platform_version.system_limits.max_state_transition_size,
    }
}

/// Checks a tagged transition against the same wire limit as Drive before broadcasting.
pub fn validate_state_transition_bytes_size(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<(), StateTransitionMaxSizeExceededError> {
    check_size(
        bytes.len() as u64,
        state_transition_size_limit(bytes, platform_version),
    )
}

/// Checks a predicted size for a non-contract transition. Use
/// [`validate_state_transition_bytes_size`] when the serialized bytes are available.
pub fn validate_state_transition_size(
    size_bytes: u64,
    platform_version: &PlatformVersion,
) -> Result<(), StateTransitionMaxSizeExceededError> {
    check_size(
        size_bytes,
        platform_version.system_limits.max_state_transition_size,
    )
}

fn check_size(
    size_bytes: u64,
    max_size_bytes: u64,
) -> Result<(), StateTransitionMaxSizeExceededError> {
    if size_bytes > max_size_bytes {
        return Err(StateTransitionMaxSizeExceededError::new(
            size_bytes,
            max_size_bytes,
        ));
    }
    Ok(())
}

#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformSignable,
    PlatformSplitContent,
    From,
    PartialEq,
    DecodeUntrusted,
)]
// Its untrusted decoders are written below, not derived: they hold a transition carrying typed
// definitions to the one form it encodes to.
//
// `tag = "$type"` matches the system-field convention: every serde-injected
// discriminator key in this crate carries a `$` prefix so it never collides
// with user-data field names. Discriminates between **semantically
// different variants** of the same kind (rather than **versions** of one
// logical type, which use `tag = "$formatVersion"`).
//
// `$type` here is at the OUTERMOST level — there's no flatten path that
// would put it next to a base's `document_type_name` (renamed to `$type`
// in the wire). Inner umbrellas (`DocumentTransition`, `TokenTransition`)
// use `$action` instead because they DO flatten the document base.
//
// Was previously `serde(untagged)`, which made deserialize ambiguous (each
// variant tried in order until one matched structurally). The new
// self-describing wire shape is `{"$type": "dataContractCreate", ...inner
// fields...}`.
//
// The binary wire path (`PlatformSerialize`) is unchanged — only JSON/Value
// consumers see the new shape, and there are no rs-drive / rs-drive-abci /
// rs-sdk callers that route the umbrella through to_json/to_object today.
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
#[platform_serialize(unversioned)] //versioned directly, no need to use platform_version
#[platform_serialize(limit = 112000)]
pub enum StateTransition {
    DataContractCreate(DataContractCreateTransition),
    DataContractUpdate(DataContractUpdateTransition),
    #[platform_split]
    Batch(BatchTransition),
    IdentityCreate(IdentityCreateTransition),
    IdentityTopUp(IdentityTopUpTransition),
    IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition),
    IdentityUpdate(IdentityUpdateTransition),
    IdentityCreditTransfer(IdentityCreditTransferTransition),
    MasternodeVote(MasternodeVoteTransition),
    IdentityCreditTransferToAddresses(IdentityCreditTransferToAddressesTransition),
    IdentityCreateFromAddresses(IdentityCreateFromAddressesTransition),
    IdentityTopUpFromAddresses(IdentityTopUpFromAddressesTransition),
    AddressFundsTransfer(AddressFundsTransferTransition),
    AddressFundingFromAssetLock(AddressFundingFromAssetLockTransition),
    AddressCreditWithdrawal(AddressCreditWithdrawalTransition),
    #[platform_split]
    Shield(ShieldTransition),
    #[platform_split]
    ShieldedTransfer(ShieldedTransferTransition),
    #[platform_split]
    Unshield(UnshieldTransition),
    #[platform_split]
    ShieldFromAssetLock(ShieldFromAssetLockTransition),
    #[platform_split]
    ShieldedWithdrawal(ShieldedWithdrawalTransition),
    #[platform_split]
    IdentityCreateFromShieldedPool(IdentityCreateFromShieldedPoolTransition),
    #[platform_split]
    ShieldFromIdentity(ShieldFromIdentityTransition),
    #[platform_split]
    IdentityTopUpFromShieldedPool(IdentityTopUpFromShieldedPoolTransition),
    IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition),
    ContractUserModeration(ContractUserModerationTransition),
    ContractFeeClaim(ContractFeeClaimTransition),
    #[platform_split]
    TokenShieldedTransferWithShieldedFee(TokenShieldedTransferWithShieldedFeeTransition),
    #[platform_split]
    TokenUnshieldWithShieldedFee(TokenUnshieldWithShieldedFeeTransition),
    #[platform_split]
    TokenPurchaseFromShieldedPool(TokenPurchaseFromShieldedPoolTransition),
    #[platform_split]
    PrivateDocumentCreateFromShieldedPool(PrivateDocumentCreateFromShieldedPoolTransition),
    SmartContract(SmartContractTransition),
}

/// The decoders `PlatformDeserializeUntrusted` derived, each also holding a contract transition
/// carrying typed definitions to the one form it encodes to, on the bytes it was read from
/// ([`ensure_carried_definitions_in_one_form`]). Every other transition decodes as the derive
/// decoded it, bytes after it included. The derive read only the first `platform_serialize`
/// attribute (`unversioned`), not the `limit` after it, so neither decoder applied a byte budget,
/// and neither does here.
impl PlatformDeserializableUntrusted for StateTransition {
    fn deserialize_from_bytes_untrusted_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        Self::deserialize_from_bytes_untrusted_no_limit_with_bytes_len(data)
    }

    fn deserialize_from_bytes_untrusted_no_limit_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        let (state_transition, consumed): (Self, usize) =
            bincode::decode_from_slice_untrusted(data, PLATFORM_BINCODE_CONFIG).map_err(|e| {
                ProtocolError::PlatformDeserializationError(format!(
                    "unable to deserialize StateTransition : {}",
                    e
                ))
            })?;
        ensure_carried_definitions_in_one_form(
            &state_transition,
            state_transition.carried_contract(),
            data.get(..consumed).unwrap_or_default(),
        )?;
        Ok((state_transition, consumed))
    }
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for StateTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for StateTransition {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;

    /// Round-trip a StateTransition through both JSON and Value, asserting:
    /// 1. The wire emits `{"$type": "<expected_tag>", ...}` (umbrella's
    ///    `tag = "$type", rename_all = "camelCase"` is correctly applied).
    /// 2. Round-trip preserves the variant.
    /// 3. Round-trip preserves structural equality (PartialEq on the inner).
    ///
    /// Inner field shapes are covered by each inner type's dedicated
    /// `*_with_full_wire_shape` test — this helper only exercises the
    /// umbrella's tag-dispatch boundary. The risk it catches: an inner
    /// variant whose serde body conflicts with the umbrella's `"$type"` key,
    /// or a serde rename that resolves to something other than the
    /// expected camelCase form.
    ///
    /// `lossy_json_int_variants`: when true, the JSON-side equality assertion
    /// runs after `normalize_integer_variants_for_json_round_trip` on both
    /// sides. Required for variants that embed a `DataContract` —
    /// `document_schemas` carry sized integer variants (`U32`/`I32`) that
    /// JSON's single Number type cannot preserve. See commit 7397c73f31.
    fn assert_umbrella_round_trip_inner(
        original: StateTransition,
        expected_type_tag: &str,
        lossy_json_int_variants: bool,
    ) {
        use crate::serialization::{JsonConvertible, ValueConvertible};

        // JSON
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json["$type"], expected_type_tag,
            "json type tag for {expected_type_tag}",
        );
        let recovered = StateTransition::from_json(json).expect("from_json round-trip");
        assert_eq!(
            std::mem::discriminant(&original),
            std::mem::discriminant(&recovered),
            "json round-trip variant for {expected_type_tag}",
        );
        if lossy_json_int_variants {
            use crate::tests::utils::normalize_integer_variants_for_json_round_trip;
            let mut original_canon = original.to_object().expect("to_object");
            let mut recovered_canon = recovered.to_object().expect("to_object");
            normalize_integer_variants_for_json_round_trip(&mut original_canon);
            normalize_integer_variants_for_json_round_trip(&mut recovered_canon);
            assert_eq!(
                original_canon, recovered_canon,
                "json round-trip equality (modulo int-variant) for {expected_type_tag}",
            );
        } else {
            assert_eq!(
                original, recovered,
                "json round-trip equality for {expected_type_tag}"
            );
        }

        // Value
        let value = original.to_object().expect("to_object");
        let map = value.as_map().expect("Value::Map");
        let tag = map
            .iter()
            .find(|(k, _)| k.as_text() == Some("$type"))
            .map(|(_, v)| v)
            .unwrap_or_else(|| panic!("type tag missing for {expected_type_tag}"));
        assert_eq!(
            *tag,
            platform_value::Value::Text(expected_type_tag.to_string()),
            "value type tag for {expected_type_tag}",
        );
        let recovered = StateTransition::from_object(value).expect("from_object round-trip");
        assert_eq!(
            std::mem::discriminant(&original),
            std::mem::discriminant(&recovered),
            "value round-trip variant for {expected_type_tag}",
        );
        assert_eq!(
            original, recovered,
            "value round-trip equality for {expected_type_tag}"
        );
    }

    fn assert_umbrella_round_trip(original: StateTransition, expected_type_tag: &str) {
        assert_umbrella_round_trip_inner(original, expected_type_tag, false);
    }

    /// Variant of `assert_umbrella_round_trip` for transitions that embed a
    /// `DataContract` (`DataContractCreate`, `DataContractUpdate`). JSON's
    /// single Number type collapses sized-int variants in the embedded
    /// `document_schemas` tree, so the JSON-side equality assertion is
    /// run modulo integer-variant normalization. The Value path keeps its
    /// strict bit-exact assertion (platform_value preserves sized ints).
    fn assert_umbrella_round_trip_lossy_json_int_variants(
        original: StateTransition,
        expected_type_tag: &str,
    ) {
        assert_umbrella_round_trip_inner(original, expected_type_tag, true);
    }

    // Per-variant umbrella round-trip tests. Inner fixtures are reused from
    // each transition's own `json_convertible_tests::fixture()` (made
    // `pub(crate)` for this purpose) — keeps the umbrella tests in sync
    // with the inner-type tests automatically.

    #[test]
    fn umbrella_data_contract_create() {
        let inner = crate::state_transition::data_contract_create_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip_lossy_json_int_variants(
            StateTransition::DataContractCreate(inner),
            "dataContractCreate",
        );
    }

    #[test]
    fn umbrella_data_contract_update() {
        let inner = crate::state_transition::data_contract_update_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip_lossy_json_int_variants(
            StateTransition::DataContractUpdate(inner),
            "dataContractUpdate",
        );
    }

    #[test]
    fn umbrella_batch() {
        let inner = crate::state_transition::batch_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::Batch(inner), "batch");
    }

    #[test]
    fn umbrella_identity_create() {
        let inner =
            crate::state_transition::identity_create_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::IdentityCreate(inner), "identityCreate");
    }

    #[test]
    fn umbrella_identity_top_up() {
        let inner =
            crate::state_transition::identity_topup_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::IdentityTopUp(inner), "identityTopUp");
    }

    #[test]
    fn umbrella_identity_credit_withdrawal() {
        let inner = crate::state_transition::identity_credit_withdrawal_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityCreditWithdrawal(inner),
            "identityCreditWithdrawal",
        );
    }

    #[test]
    fn umbrella_identity_update() {
        let inner =
            crate::state_transition::identity_update_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::IdentityUpdate(inner), "identityUpdate");
    }

    #[test]
    fn umbrella_identity_key_limits_update() {
        let inner = crate::state_transition::identity_key_limits_update_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityKeyLimitsUpdate(inner),
            "identityKeyLimitsUpdate",
        );
    }

    #[test]
    fn umbrella_round_trip_contract_user_moderation() {
        let inner = crate::state_transition::contract_user_moderation_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::ContractUserModeration(inner),
            "contractUserModeration",
        );
    }

    #[test]
    fn umbrella_round_trip_contract_fee_claim() {
        let inner =
            crate::state_transition::contract_fee_claim_transition::json_convertible_tests::fixture(
            );
        assert_umbrella_round_trip(StateTransition::ContractFeeClaim(inner), "contractFeeClaim");
    }

    #[test]
    fn umbrella_round_trip_smart_contract() {
        let inner =
            crate::state_transition::smart_contract_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::SmartContract(inner), "smartContract");
    }

    #[test]
    fn umbrella_identity_credit_transfer() {
        let inner = crate::state_transition::identity_credit_transfer_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityCreditTransfer(inner),
            "identityCreditTransfer",
        );
    }

    #[test]
    fn umbrella_masternode_vote() {
        let inner =
            crate::state_transition::masternode_vote_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::MasternodeVote(inner), "masternodeVote");
    }

    #[test]
    fn umbrella_identity_credit_transfer_to_addresses() {
        let inner = crate::state_transition::identity_credit_transfer_to_addresses_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityCreditTransferToAddresses(inner),
            "identityCreditTransferToAddresses",
        );
    }

    #[test]
    fn umbrella_identity_create_from_addresses() {
        let inner = crate::state_transition::identity_create_from_addresses_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityCreateFromAddresses(inner),
            "identityCreateFromAddresses",
        );
    }

    #[test]
    fn umbrella_identity_top_up_from_addresses() {
        let inner = crate::state_transition::identity_topup_from_addresses_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityTopUpFromAddresses(inner),
            "identityTopUpFromAddresses",
        );
    }

    #[test]
    fn umbrella_address_funds_transfer() {
        let inner = crate::state_transition::address_funds_transfer_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::AddressFundsTransfer(inner),
            "addressFundsTransfer",
        );
    }

    #[test]
    fn umbrella_address_funding_from_asset_lock() {
        let inner = crate::state_transition::address_funding_from_asset_lock_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::AddressFundingFromAssetLock(inner),
            "addressFundingFromAssetLock",
        );
    }

    #[test]
    fn umbrella_address_credit_withdrawal() {
        let inner = crate::state_transition::address_credit_withdrawal_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::AddressCreditWithdrawal(inner),
            "addressCreditWithdrawal",
        );
    }

    #[test]
    fn umbrella_shield() {
        let inner = crate::state_transition::shield_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::Shield(inner), "shield");
    }

    #[test]
    fn umbrella_shielded_transfer() {
        let inner =
            crate::state_transition::shielded_transfer_transition::json_convertible_tests::fixture(
            );
        assert_umbrella_round_trip(StateTransition::ShieldedTransfer(inner), "shieldedTransfer");
    }

    #[test]
    fn umbrella_unshield() {
        let inner = crate::state_transition::unshield_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(StateTransition::Unshield(inner), "unshield");
    }

    #[test]
    fn umbrella_shield_from_asset_lock() {
        let inner = crate::state_transition::shield_from_asset_lock_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::ShieldFromAssetLock(inner),
            "shieldFromAssetLock",
        );
    }

    #[test]
    fn umbrella_shielded_withdrawal() {
        let inner = crate::state_transition::shielded_withdrawal_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::ShieldedWithdrawal(inner),
            "shieldedWithdrawal",
        );
    }

    #[test]
    fn umbrella_identity_create_from_shielded_pool() {
        let inner = crate::state_transition::identity_create_from_shielded_pool_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityCreateFromShieldedPool(inner),
            "identityCreateFromShieldedPool",
        );
    }

    #[test]
    fn umbrella_identity_top_up_from_shielded_pool() {
        let inner = crate::state_transition::identity_top_up_from_shielded_pool_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::IdentityTopUpFromShieldedPool(inner),
            "identityTopUpFromShieldedPool",
        );
    }
    #[test]
    fn umbrella_token_shielded_transfer_with_shielded_fee() {
        let inner = crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::TokenShieldedTransferWithShieldedFee(inner),
            "tokenShieldedTransferWithShieldedFee",
        );
    }
    #[test]
    fn umbrella_token_unshield_with_shielded_fee() {
        let inner = crate::state_transition::token_unshield_with_shielded_fee_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::TokenUnshieldWithShieldedFee(inner),
            "tokenUnshieldWithShieldedFee",
        );
    }
    #[test]
    fn umbrella_token_purchase_from_shielded_pool() {
        let inner = crate::state_transition::token_purchase_from_shielded_pool_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::TokenPurchaseFromShieldedPool(inner),
            "tokenPurchaseFromShieldedPool",
        );
    }
    #[test]
    fn umbrella_private_document_create_from_shielded_pool() {
        let inner = crate::state_transition::private_document_create_from_shielded_pool_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::PrivateDocumentCreateFromShieldedPool(inner),
            "privateDocumentCreateFromShieldedPool",
        );
    }

    #[test]
    fn umbrella_shield_from_identity() {
        let inner = crate::state_transition::shield_from_identity_transition::json_convertible_tests::fixture();
        assert_umbrella_round_trip(
            StateTransition::ShieldFromIdentity(inner),
            "shieldFromIdentity",
        );
    }

    /// Every kind decodes from its untagged bytes (the inner transition serialized on its own)
    /// into the same transition, and from its tagged bytes exactly.
    #[test]
    fn every_kind_decodes_untagged_and_exactly() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};

        let transitions = [
            StateTransition::DataContractCreate(crate::state_transition::data_contract_create_transition::json_convertible_tests::fixture()),
            StateTransition::DataContractUpdate(crate::state_transition::data_contract_update_transition::json_convertible_tests::fixture()),
            StateTransition::Batch(crate::state_transition::batch_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreate(crate::state_transition::identity_create_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityTopUp(crate::state_transition::identity_topup_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreditWithdrawal(crate::state_transition::identity_credit_withdrawal_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityUpdate(crate::state_transition::identity_update_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityKeyLimitsUpdate(crate::state_transition::identity_key_limits_update_transition::json_convertible_tests::fixture()),
            StateTransition::ContractUserModeration(crate::state_transition::contract_user_moderation_transition::json_convertible_tests::fixture()),
            StateTransition::ContractFeeClaim(crate::state_transition::contract_fee_claim_transition::json_convertible_tests::fixture()),
            StateTransition::SmartContract(crate::state_transition::smart_contract_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreditTransfer(crate::state_transition::identity_credit_transfer_transition::json_convertible_tests::fixture()),
            StateTransition::MasternodeVote(crate::state_transition::masternode_vote_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreditTransferToAddresses(crate::state_transition::identity_credit_transfer_to_addresses_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreateFromAddresses(crate::state_transition::identity_create_from_addresses_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityTopUpFromAddresses(crate::state_transition::identity_topup_from_addresses_transition::json_convertible_tests::fixture()),
            StateTransition::AddressFundsTransfer(crate::state_transition::address_funds_transfer_transition::json_convertible_tests::fixture()),
            StateTransition::AddressFundingFromAssetLock(crate::state_transition::address_funding_from_asset_lock_transition::json_convertible_tests::fixture()),
            StateTransition::AddressCreditWithdrawal(crate::state_transition::address_credit_withdrawal_transition::json_convertible_tests::fixture()),
            StateTransition::Shield(crate::state_transition::shield_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldedTransfer(crate::state_transition::shielded_transfer_transition::json_convertible_tests::fixture()),
            StateTransition::Unshield(crate::state_transition::unshield_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldFromAssetLock(crate::state_transition::shield_from_asset_lock_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldedWithdrawal(crate::state_transition::shielded_withdrawal_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityCreateFromShieldedPool(crate::state_transition::identity_create_from_shielded_pool_transition::json_convertible_tests::fixture()),
            StateTransition::IdentityTopUpFromShieldedPool(crate::state_transition::identity_top_up_from_shielded_pool_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldFromIdentity(crate::state_transition::shield_from_identity_transition::json_convertible_tests::fixture()),
        ];
        for transition in transitions {
            let tagged = transition.serialize_to_bytes().expect("serializes");
            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted_exact(&tagged).expect("tagged"),
                transition
            );
            match &transition {
                StateTransition::DataContractCreate(_) => assert_eq!(tagged[0], 0),
                StateTransition::DataContractUpdate(_) => assert_eq!(tagged[0], 1),
                _ => assert!(tagged[0] > 1),
            }
            // The variant tags are all below 251, so bincode's varint writes them in one byte.
            let untagged = &tagged[1..];
            assert_eq!(
                StateTransition::deserialize_untagged_untrusted_exact(
                    transition.state_transition_type(),
                    untagged
                )
                .unwrap_or_else(|e| panic!("{} untagged: {e}", transition.name())),
                transition
            );
        }
    }
}

impl OptionallyAssetLockProved for StateTransition {
    fn optional_asset_lock_proof(&self) -> Option<&AssetLockProof> {
        match self {
            StateTransition::IdentityCreate(st) => st.optional_asset_lock_proof(),
            StateTransition::IdentityTopUp(st) => st.optional_asset_lock_proof(),
            StateTransition::ShieldFromAssetLock(st) => st.optional_asset_lock_proof(),
            _ => None,
        }
    }
}

/// The state transition signing options
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct StateTransitionSigningOptions {
    /// This will allow signing with any security level for debugging purposes
    pub allow_signing_with_any_security_level: bool,
    /// This will allow signing with any purpose for debugging purposes
    pub allow_signing_with_any_purpose: bool,
}

/// The protocol version the newest key type among `keys` exists from, when one of them is of a
/// type Platform did not start with (`KeyType::initial_protocol_version`): 16 for an ML_DSA_65,
/// an ML_KEM_768, an ML_KEM_1024, an SLH_DSA_SHA2_128S, an ML_DSA_65_HASH256, an ECDSA_P384, an
/// ML_DSA_65_ECDSA_P384, an ML_DSA_44, an ML_KEM_768_ECDH_P384 or an
/// ML_DSA_65_ECDSA_P384_HASH256 key.
fn later_key_type_initial_protocol_version(
    keys: &[IdentityPublicKeyInCreation],
) -> Option<ProtocolVersion> {
    keys.iter()
        .map(|key| key.key_type().initial_protocol_version())
        .max()
        .filter(|initial_protocol_version| *initial_protocol_version > INITIAL_PROTOCOL_VERSION)
}

/// The active range of a transition carrying `keys`: from the protocol version its newest key
/// type exists from when one of them is of a type added after the first protocol version (16
/// for an ML_DSA_65, an ML_KEM_768, an ML_KEM_1024, an SLH_DSA_SHA2_128S, an ML_DSA_65_HASH256,
/// an ECDSA_P384, an ML_DSA_65_ECDSA_P384, an ML_DSA_44, an ML_KEM_768_ECDH_P384 or an
/// ML_DSA_65_ECDSA_P384_HASH256 key), from protocol version 14 when one of them is bound to a
/// contract group or is a version 1 key (the format that can carry a budget or an expiry),
/// `otherwise` when none is.
///
/// Binaries from before protocol version 16 cannot decode those key types, so an earlier
/// version must reject the transition without charging as they do. This is also what keeps the
/// key types out of every identity before 16: a transition is the only way a key gets there.
fn active_version_range_for_keys_in_creation(
    keys: &[IdentityPublicKeyInCreation],
    otherwise: RangeInclusive<ProtocolVersion>,
) -> RangeInclusive<ProtocolVersion> {
    if let Some(initial_protocol_version) = later_key_type_initial_protocol_version(keys) {
        initial_protocol_version..=LATEST_VERSION
    } else if IdentityPublicKeyInCreation::first_bound_to_a_contract_group(keys).is_some()
        || IdentityPublicKeyInCreation::first_in_version_1_format(keys).is_some()
    {
        14..=LATEST_VERSION
    } else {
        otherwise
    }
}

impl IdentityPublicKeyInCreation {
    /// The protocol versions at which an identity create funded by an asset lock
    /// (`StateTransition::IdentityCreate`) carrying `keys` is active, the range
    /// [`StateTransition::active_version_range`] gives it: a transition carrying a key the
    /// network's version does not admit yet (a key type added after the first protocol
    /// version, a key bound to a contract group, a version 1 key) is refused without charging.
    /// The one rule a client checks the keys of a registration against before it funds one.
    pub fn identity_create_active_version_range(
        keys: &[IdentityPublicKeyInCreation],
    ) -> RangeInclusive<ProtocolVersion> {
        active_version_range_for_keys_in_creation(keys, ALL_VERSIONS)
    }
}

/// The active range of a transition carrying `contract`: from protocol version 14 when its
/// config is version 2 (the format that can declare moderation), otherwise whatever the
/// contract's own format admits. Binaries from before protocol version 14 cannot decode a
/// version 2 config, so an earlier version must reject the transition without charging as they
/// do; admitting it would also store a moderated contract whose list trees the earlier storage
/// writer never creates.
///
/// Format version 2, the stored format, is active at no protocol version, whatever its config:
/// only state holds it, and decoding a contract transition refuses one carrying it.
///
/// Format version 3, which carries the document types as typed definitions, is active from
/// protocol version 16 (`CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION`), whatever its config:
/// binaries from before it cannot decode the format, so an earlier version rejects it without
/// charging, as they do. From that version a contract is registered and updated from its
/// definitions only, so formats 0 and 1, which carry JSON schemas, are active up to the version
/// before it, whatever their config.
///
/// A config of version 3 carries the contract's shared roles, which only document permissions
/// read. Protocol version 16 admits them, and format version 3 is the one a transition carries
/// from that version, so a format 3 contract is active from it whatever its config. Formats 0
/// and 1 carrying one are active at no protocol version: those formats are active only below
/// protocol version 16, whose binaries could not decode the config.
fn active_version_range_for_contract(
    contract: &DataContractInSerializationFormat,
) -> RangeInclusive<ProtocolVersion> {
    let last_version_carrying_schemas = CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION - 1;
    match contract {
        DataContractInSerializationFormat::V2(_) => NO_VERSION,
        DataContractInSerializationFormat::V3(_) => {
            CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        }
        _ if matches!(contract.config(), DataContractConfig::V3(_)) => NO_VERSION,
        _ if matches!(contract.config(), DataContractConfig::V2(_)) => {
            14..=last_version_carrying_schemas
        }
        DataContractInSerializationFormat::V0(_) => {
            *ALL_VERSIONS.start()..=last_version_carrying_schemas
        }
        DataContractInSerializationFormat::V1(_) => 9..=last_version_carrying_schemas,
    }
}

impl DataContractInSerializationFormat {
    /// Whether a contract create or update transition carrying this contract is active at
    /// `protocol_version` as far as the contract's format goes: formats 0 and 1 through protocol
    /// version 15 (a version 2 config from 14), format 3 from 16, the stored format 2 at none.
    /// This is the format's part of [`StateTransition::active_version_range`], which a node
    /// holds a decoded transition to; it does not need the `validation` feature, so a client
    /// can ask it before sending.
    pub fn is_carried_by_a_transition_at(&self, protocol_version: ProtocolVersion) -> bool {
        active_version_range_for_contract(self).contains(&protocol_version)
    }
}

/// The active range of a format no state transition may carry: it contains no protocol
/// version.
#[allow(clippy::reversed_empty_ranges)]
const NO_VERSION: RangeInclusive<ProtocolVersion> = 1..=0;

/// The active range of a batch carrying a fee share item: from the version fee shares start
/// at.
const FEE_SHARE_ITEM_VERSIONS: RangeInclusive<ProtocolVersion> =
    CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION;

fn batch_carries_a_version_1_claim_to_pool(batch: &BatchTransition) -> bool {
    batch.transitions_iter().any(|transition| {
        matches!(
            transition,
            BatchedTransitionRef::Token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::V1(_)
            ))
        )
    })
}

/// Whether a document transition of `batch_transition` has a base of version 2 or later, the
/// format that can carry an action fee agreement.
fn batch_carries_a_version_2_document_base(batch_transition: &BatchTransition) -> bool {
    batch_transition
        .transitions_iter()
        .any(|transition| match transition {
            BatchedTransitionRef::Document(document_transition) => {
                document_transition.base().feature_version() >= 2
            }
            BatchedTransitionRef::Token(_) | BatchedTransitionRef::Share(_) => false,
        })
}

/// Whether `batch` carries a fee share item, the `share` kind of batched transition.
fn batch_carries_a_share_transition(batch: &BatchTransition) -> bool {
    batch
        .transitions_iter()
        .any(|transition| matches!(transition, BatchedTransitionRef::Share(_)))
}

impl StateTransition {
    /// Decodes a transition from bytes that arrived from outside this node and refuses one
    /// whose version is not active at `platform_version`. Bytes left over after the transition
    /// are ignored; [`Self::deserialize_from_bytes_untrusted_exact_in_version`] refuses them.
    pub fn deserialize_from_bytes_untrusted_in_version(
        bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::decode_untrusted_in_version(
            bytes,
            StateTransition::deserialize_from_bytes_untrusted,
            platform_version,
        )
    }

    /// [`Self::deserialize_from_bytes_untrusted_in_version`] that also refuses bytes left over
    /// after the transition, as a `PlatformDeserializationError`. Leftover bytes are checked
    /// before the transition's active version range.
    pub fn deserialize_from_bytes_untrusted_exact_in_version(
        bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::decode_untrusted_in_version(
            bytes,
            StateTransition::deserialize_from_bytes_untrusted_exact,
            platform_version,
        )
    }

    #[allow(unused_variables)]
    fn decode_untrusted_in_version(
        bytes: &[u8],
        decode: fn(&[u8]) -> Result<Self, ProtocolError>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let max_value_depth = platform_version
            .system_limits
            .max_document_value_depth
            .map(usize::from);
        // The decoder holds a transition carrying typed definitions to the one form it encodes
        // to, as every untrusted decoder of a transition does
        let state_transition =
            platform_value::with_value_decode_depth_limit(max_value_depth, || decode(bytes))?;
        #[cfg(all(feature = "state-transitions", feature = "validation"))]
        {
            state_transition.check_active_version(platform_version)?;
            Ok(state_transition)
        }
        // A build without `validation` holds a contract create or update to its active range,
        // the range the validating build holds every transition to: the format of the contract
        // it carries (from protocol version 16 a network takes format version 3 and refuses 0
        // and 1) and the create's own generation (generation 1 from protocol version 14). It
        // refuses them with the error the validating build gives. This also refuses what was
        // inactive before format version 3 existed (format 1 below protocol version 9, a
        // version 2 config or a generation 1 create below 14), which builds without
        // `validation` decoded until then; that is intended. Every other transition decodes as
        // it did.
        //
        // It holds a transition registering a key of a type added after the first protocol
        // version (every type from ML_DSA_65 on, all from 16) to its active range in the same
        // way. Before those key types existed their number did not decode in any build, so a
        // build without `validation` refused such bytes at every version; it now refuses them
        // below 16, as a network does, and decodes them from 16. A key set without such a key
        // decodes as it did.
        //
        // A nested version 1 claim to pool did not decode in earlier binaries. Even without
        // `validation`, refuse it below protocol version 16 and leave version 0 unchanged.
        //
        // A fee share item of a batch did not decode in earlier binaries either. Even without
        // `validation`, refuse a batch carrying one wherever fee shares are not selected.
        //
        // dpp's own tests always build with `validation` (its dev-dependency on itself enables
        // it), so this branch is tested from `packages/rs-dpp-default-features-tests`, which CI
        // builds on its own, without the feature: at every protocol version, the contract
        // formats and create generations, every key type and platform address type added
        // later, and a format 1 batch decoding at every version.
        #[cfg(not(all(feature = "state-transitions", feature = "validation")))]
        {
            let registers_a_later_key_type =
                later_key_type_initial_protocol_version(state_transition.public_keys_in_creation())
                    .is_some();
            // And a transition naming a platform address of a type added after platform
            // addresses started, or carrying a witness that spends from one (a P2pqkh address,
            // from 16), in the same way: before the address type existed its number did not
            // decode in any build, so a build without `validation` refused such bytes at every
            // version; it now refuses them below 16, as a network does, and decodes them from
            // 16.
            let names_a_later_address_type = state_transition
                .later_address_type_initial_protocol_version()
                .is_some();
            // And a private document create of version 1, which names its targets (from 16), in
            // the same way: before that version existed it did not decode in any build; it now
            // refuses it below 16, as a network does, and decodes it from 16. Version 0
            // decodes as it did.
            let is_a_later_private_create_version = matches!(
                state_transition,
                StateTransition::PrivateDocumentCreateFromShieldedPool(
                    PrivateDocumentCreateFromShieldedPoolTransition::V1(_)
                )
            );
            if state_transition.carried_contract().is_none()
                && !registers_a_later_key_type
                && !names_a_later_address_type
                && !is_a_later_private_create_version
                && !matches!(&state_transition, StateTransition::Batch(batch) if batch_carries_a_version_1_claim_to_pool(batch))
                && !state_transition.carries_a_share_transition()
            {
                return Ok(state_transition);
            }
            state_transition.check_active_version(platform_version)?;
            Ok(state_transition)
        }
    }

    pub(crate) fn check_active_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let active_version_range = self.active_version_range();
        // Mock protocols exercise features outside the active ranges of network versions.
        if !(active_version_range.contains(&platform_version.protocol_version)
            || platform_version.protocol_version > 268435456)
        {
            return Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError {
                    state_transition_type: self.name(),
                    active_version_range,
                    current_protocol_version: platform_version.protocol_version,
                },
            ));
        }
        // A contract declaring fee shares is active only where the version tables select them
        // (`validate_fee_shares`), which is from protocol version 16. Nothing changes below
        // it: only a version 3 config holds fee shares, and the range above has already
        // refused every transition carrying one there (format 3 starts at 16, formats 0 and 1
        // carry a version 3 config at no version).
        //
        // So is a batch carrying a fee share item. The range above has already refused it on
        // every protocol version up to 15, with the outcome of software that cannot decode
        // the item, and every protocol version from 16 selects fee shares; this refuses it
        // under a mock version, which the range does not bind, that does not select them.
        if (self.declares_fee_shares() || self.carries_a_share_transition())
            && !ContractFeeShares::is_active_at(platform_version)
        {
            return Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError {
                    state_transition_type: CONTRACT_FEE_SHARES_FEATURE_NAME.to_string(),
                    active_version_range: CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION
                        ..=ProtocolVersion::MAX,
                    current_protocol_version: platform_version.protocol_version,
                },
            ));
        }
        Ok(())
    }

    /// Whether this is a contract create or update whose contract declares fee shares
    /// (`config.feeShares`).
    fn declares_fee_shares(&self) -> bool {
        self.carried_contract()
            .is_some_and(|contract| contract.config().fee_shares().is_some())
    }

    /// Whether this is a batch carrying a fee share item.
    fn carries_a_share_transition(&self) -> bool {
        matches!(self, StateTransition::Batch(batch) if batch_carries_a_share_transition(batch))
    }

    /// The contract a create or update transition carries, `None` for every other transition.
    fn carried_contract(&self) -> Option<&DataContractInSerializationFormat> {
        match self {
            StateTransition::DataContractCreate(transition) => Some(transition.data_contract()),
            StateTransition::DataContractUpdate(transition) => Some(transition.data_contract()),
            _ => None,
        }
    }

    /// The protocol versions this transition is active at: a node refuses it, without
    /// charging, at every other, as software that cannot decode it does.
    ///
    /// A transition that names a platform address of a type added after platform addresses
    /// started, or carries a witness that spends from one (a `P2pqkh` address, from protocol
    /// version 16), is active from that type's version at the earliest, whatever the rest of
    /// it admits.
    pub fn active_version_range(&self) -> RangeInclusive<ProtocolVersion> {
        let active_version_range = self.active_version_range_without_address_types();
        match self.later_address_type_initial_protocol_version() {
            Some(initial_protocol_version) => {
                (*active_version_range.start()).max(initial_protocol_version)
                    ..=*active_version_range.end()
            }
            None => active_version_range,
        }
    }

    /// [`Self::active_version_range`] as the transition's own format, its contract, its keys
    /// and its vote decide it, before the address types it names are looked at.
    fn active_version_range_without_address_types(&self) -> RangeInclusive<ProtocolVersion> {
        match self {
            StateTransition::DataContractCreate(data_contract_create_transition) => {
                match data_contract_create_transition {
                    // Version 1 carries contract groups, which exist from protocol version 14.
                    // The embedded contract format alone would admit it at 9 and above, where
                    // the group data would be silently dropped. Within 14 and later, the
                    // contract's format still decides: it is active nowhere for the stored
                    // format, and from 14 for every other.
                    DataContractCreateTransition::V1(_) => {
                        let contract = active_version_range_for_contract(
                            data_contract_create_transition.data_contract(),
                        );
                        (*contract.start()).max(14)..=(*contract.end()).min(LATEST_VERSION)
                    }
                    DataContractCreateTransition::V0(_) => active_version_range_for_contract(
                        data_contract_create_transition.data_contract(),
                    ),
                }
            }
            StateTransition::DataContractUpdate(data_contract_update_transition) => {
                active_version_range_for_contract(data_contract_update_transition.data_contract())
            }
            StateTransition::Batch(batch_transition) => {
                // A fee share item (the `share` kind) exists where the version tables select fee
                // shares, which is from the version named here (16). Binaries from before the
                // kind cannot decode it, so an earlier version rejects the batch without
                // charging, exactly as they do. It is asked first: no other member is from a
                // later version, so the batch is active where this one is.
                if batch_carries_a_share_transition(batch_transition) {
                    return FEE_SHARE_ITEM_VERSIONS;
                }
                // Earlier binaries cannot decode a nested V1 claim. Below protocol version 16
                // both that decode failure and this range check give an unpaid InvalidEncoding in a block.
                if batch_carries_a_version_1_claim_to_pool(batch_transition) {
                    return TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION;
                }
                // Version 2 of the document base (the action fee agreement) exists from
                // protocol version 14. Binaries from before it cannot decode one, so an
                // earlier version rejects the batch without charging, exactly as they do.
                if batch_carries_a_version_2_document_base(batch_transition) {
                    return 14..=LATEST_VERSION;
                }
                match batch_transition {
                    BatchTransition::V0(_) => ALL_VERSIONS,
                    BatchTransition::V1(_) => 9..=LATEST_VERSION,
                }
            }
            // A key bound to a contract group, and a version 1 key, exist from protocol version
            // 14, and an ML_DSA_65, ML_KEM_768, ML_KEM_1024, SLH_DSA_SHA2_128S, ML_DSA_65_HASH256,
            // ECDSA_P384, ML_DSA_65_ECDSA_P384, ML_DSA_44, ML_KEM_768_ECDH_P384 or
            // ML_DSA_65_ECDSA_P384_HASH256 key from 16, so a transition carrying one is inactive
            // before that: an earlier version rejects it without charging, exactly as a binary
            // that cannot decode it does.
            StateTransition::IdentityCreate(st) => {
                IdentityPublicKeyInCreation::identity_create_active_version_range(st.public_keys())
            }
            StateTransition::IdentityUpdate(st) => {
                active_version_range_for_keys_in_creation(st.public_keys_to_add(), ALL_VERSIONS)
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                active_version_range_for_keys_in_creation(st.public_keys(), 11..=LATEST_VERSION)
            }
            StateTransition::IdentityCreateFromShieldedPool(st) => {
                active_version_range_for_keys_in_creation(st.public_keys(), 12..=LATEST_VERSION)
            }
            // A vote that names a yes/no poll, as a yes/no vote or as a resource vote, exists
            // from protocol version 15. Binaries from before it cannot decode one, so an earlier
            // version rejects it without charging, exactly as they do, and no masternode vote
            // validator selected before 15 ever sees a yes/no poll.
            StateTransition::MasternodeVote(masternode_vote) => match masternode_vote.vote() {
                Vote::ResourceVote(resource_vote) => match resource_vote.vote_poll() {
                    VotePoll::ContestedDocumentResourceVotePoll(_) => ALL_VERSIONS,
                    VotePoll::YesNoVotePoll(_) => {
                        YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
                    }
                },
                Vote::YesNoVote(_) => YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
                // A vote on an emergency switch exists from protocol version 16, in the same
                // way: an earlier version rejects it without charging, and no masternode vote
                // validator selected before 16 ever sees one. The switch that stops smart
                // contracts came with them.
                Vote::EmergencySwitchVote(vote) => match vote.switch() {
                    EmergencySwitch::SmartContracts => {
                        SMART_CONTRACT_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
                    }
                    _ => EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
                },
                // A vote in a poll about a smart contract, from protocol version 17, in the
                // same way.
                Vote::ContractVote(_) => SMART_CONTRACT_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
            },
            // From protocol version 14 the bundle must bind its kind and its asset lock, which
            // only version 1 does. Version 0 is refused there on its version byte, before any
            // proof is verified: uncharged, with its asset lock left unspent, so a version 0 still
            // waiting when 14 activates costs its sender nothing. There is no window in which 14
            // accepts version 0.
            StateTransition::ShieldFromAssetLock(st) => match st {
                ShieldFromAssetLockTransition::V0(_) => 12..=13,
                ShieldFromAssetLockTransition::V1(_) => 14..=LATEST_VERSION,
            },
            // Version 0 appends to bucket 0 wherever the type is active. Version 1 names a
            // bucket, which exists from protocol version 16: an earlier version refuses it
            // uncharged, before any proof is verified, as software that cannot decode it does.
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => match st {
                PrivateDocumentCreateFromShieldedPoolTransition::V0(_) => {
                    PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION
                        ..=LATEST_VERSION
                }
                PrivateDocumentCreateFromShieldedPoolTransition::V1(_) => {
                    PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
                }
            },
            // These types are active in a range their contents cannot change, defined once on the
            // type. Each is named here so a new type cannot compile without a range decision. The
            // fallback is unreachable, since the type answers for every one of them; it would keep
            // a gap inactive, never active.
            StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_) => self
                .state_transition_type()
                .fixed_active_version_range()
                .unwrap_or(NO_VERSION),
        }
    }

    pub fn is_identity_signed(&self) -> bool {
        !matches!(
            self,
            StateTransition::IdentityCreate(_)
                | StateTransition::IdentityTopUp(_)
                | StateTransition::Shield(_)
                | StateTransition::ShieldedTransfer(_)
                | StateTransition::Unshield(_)
                | StateTransition::ShieldFromAssetLock(_)
                | StateTransition::ShieldedWithdrawal(_)
                | StateTransition::IdentityCreateFromShieldedPool(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_)
                | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                | StateTransition::TokenUnshieldWithShieldedFee(_)
                | StateTransition::TokenPurchaseFromShieldedPool(_)
                | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        )
    }

    /// The credits the asset lock of this state transition has to hold before the transition is
    /// processed: its minimum fee, raised from protocol version 16 by the `user_fee_increase` it
    /// carries. An error for a transition no asset lock funds.
    pub fn required_asset_lock_balance_for_processing_start(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match platform_version
            .dpp
            .state_transitions
            .min_fee_with_user_fee_increase
        {
            0 => self.required_asset_lock_balance_for_processing_start_v0(platform_version),
            1 => self.required_asset_lock_balance_for_processing_start_v1(platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "required_asset_lock_balance_for_processing_start".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    fn required_asset_lock_balance_for_processing_start_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match self {
            StateTransition::IdentityCreate(st) => {
                st.calculate_min_required_fee(platform_version)
            }
            StateTransition::IdentityTopUp(st) => {
                st.calculate_min_required_fee(platform_version)
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.calculate_min_required_fee(platform_version)
            }
            StateTransition::ShieldFromAssetLock(st) => {
                st.calculate_min_required_fee(platform_version)
            }
            st => Err(ProtocolError::CorruptedCodeExecution(format!("{} is not an asset lock transaction, but we are calling required_asset_lock_balance_for_processing_start", st.name()))),
        }
    }

    fn required_asset_lock_balance_for_processing_start_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match self {
            StateTransition::IdentityCreate(st) => {
                st.calculate_min_required_fee_with_user_fee_increase(platform_version)
            }
            StateTransition::IdentityTopUp(st) => {
                st.calculate_min_required_fee_with_user_fee_increase(platform_version)
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.calculate_min_required_fee_with_user_fee_increase(platform_version)
            }
            // It carries no fee increase
            StateTransition::ShieldFromAssetLock(st) => {
                st.calculate_min_required_fee(platform_version)
            }
            st => Err(ProtocolError::CorruptedCodeExecution(format!("{} is not an asset lock transaction, but we are calling required_asset_lock_balance_for_processing_start", st.name()))),
        }
    }

    fn hash(&self, skip_signature: bool) -> Result<Vec<u8>, ProtocolError> {
        if skip_signature {
            Ok(hash_double_to_vec(self.signable_bytes()?))
        } else {
            Ok(hash_double_to_vec(
                crate::serialization::PlatformSerializable::serialize_to_bytes(self)?,
            ))
        }
    }

    /// Returns state transition name
    pub fn name(&self) -> String {
        match self {
            Self::DataContractCreate(_) => "DataContractCreate".to_string(),
            Self::DataContractUpdate(_) => "DataContractUpdate".to_string(),
            Self::ContractUserModeration(_) => "ContractUserModeration".to_string(),
            Self::ContractFeeClaim(_) => "ContractFeeClaim".to_string(),
            Self::SmartContract(st) => format!("SmartContract({})", st.action()),
            Self::Batch(batch_transition) => {
                let mut document_transition_types = vec![];
                for transition in batch_transition.transitions_iter() {
                    let document_transition_name = match transition {
                        BatchedTransitionRef::Document(DocumentTransition::Create(_)) => "Create",
                        BatchedTransitionRef::Document(DocumentTransition::Replace(_)) => "Replace",
                        BatchedTransitionRef::Document(DocumentTransition::Delete(_)) => "Delete",
                        // Protocols through 14 publish no erase bounds, so their accepted batches
                        // never reach this arm.
                        BatchedTransitionRef::Document(DocumentTransition::Erase(_)) => "Erase",
                        BatchedTransitionRef::Document(DocumentTransition::Transfer(_)) => {
                            "Transfer"
                        }
                        BatchedTransitionRef::Document(DocumentTransition::UpdatePrice(_)) => {
                            "UpdatePrice"
                        }
                        BatchedTransitionRef::Document(DocumentTransition::Purchase(_)) => {
                            "Purchase"
                        }
                        BatchedTransitionRef::Document(DocumentTransition::IndexOnlyDelete(_)) => {
                            "IndexOnlyDelete"
                        }
                        BatchedTransitionRef::Token(TokenTransition::Transfer(_)) => {
                            "TokenTransfer"
                        }
                        BatchedTransitionRef::Token(TokenTransition::Mint(_)) => "TokenMint",
                        BatchedTransitionRef::Token(TokenTransition::Burn(_)) => "TokenBurn",
                        BatchedTransitionRef::Token(TokenTransition::Freeze(_)) => "TokenFreeze",
                        BatchedTransitionRef::Token(TokenTransition::Unfreeze(_)) => {
                            "TokenUnfreeze"
                        }
                        BatchedTransitionRef::Token(TokenTransition::DestroyFrozenFunds(_)) => {
                            "TokenDestroyFrozenFunds"
                        }
                        BatchedTransitionRef::Token(TokenTransition::EmergencyAction(_)) => {
                            "TokenEmergencyAction"
                        }
                        BatchedTransitionRef::Token(TokenTransition::ConfigUpdate(_)) => {
                            "TokenConfigUpdate"
                        }
                        BatchedTransitionRef::Token(TokenTransition::Claim(_)) => "TokenClaim",
                        BatchedTransitionRef::Token(TokenTransition::DirectPurchase(_)) => {
                            "TokenDirectPurchase"
                        }
                        BatchedTransitionRef::Token(
                            TokenTransition::SetPriceForDirectPurchase(_),
                        ) => "SetPriceForDirectPurchase",
                        BatchedTransitionRef::Token(TokenTransition::Shield(_)) => "TokenShield",
                        BatchedTransitionRef::Token(TokenTransition::Unshield(_)) => {
                            "TokenUnshield"
                        }
                        BatchedTransitionRef::Token(TokenTransition::ShieldedTransfer(_)) => {
                            "TokenShieldedTransfer"
                        }
                        BatchedTransitionRef::Token(TokenTransition::MintToPool(_)) => {
                            "TokenMintToPool"
                        }
                        BatchedTransitionRef::Token(TokenTransition::BurnFromPool(_)) => {
                            "TokenBurnFromPool"
                        }
                        BatchedTransitionRef::Token(TokenTransition::ClaimToPool(_)) => {
                            "TokenClaimToPool"
                        }
                        BatchedTransitionRef::Token(TokenTransition::DirectPurchaseToPool(_)) => {
                            "TokenDirectPurchaseToPool"
                        }
                        BatchedTransitionRef::Share(ShareTransition::Transfer(_)) => {
                            "ShareTransfer"
                        }
                        BatchedTransitionRef::Share(ShareTransition::SetPrice(_)) => {
                            "ShareSetPrice"
                        }
                        BatchedTransitionRef::Share(ShareTransition::Purchase(_)) => {
                            "SharePurchase"
                        }
                    };
                    document_transition_types.push(document_transition_name);
                }
                format!("DocumentsBatch([{}])", document_transition_types.join(", "))
            }
            Self::IdentityCreate(_) => "IdentityCreate".to_string(),
            Self::IdentityTopUp(_) => "IdentityTopUp".to_string(),
            Self::IdentityCreditWithdrawal(_) => "IdentityCreditWithdrawal".to_string(),
            Self::IdentityUpdate(_) => "IdentityUpdate".to_string(),
            Self::IdentityKeyLimitsUpdate(_) => "IdentityKeyLimitsUpdate".to_string(),
            Self::IdentityCreditTransfer(_) => "IdentityCreditTransfer".to_string(),
            Self::MasternodeVote(_) => "MasternodeVote".to_string(),
            Self::IdentityCreditTransferToAddresses(_) => {
                "IdentityCreditTransferToAddresses".to_string()
            }
            Self::IdentityCreateFromAddresses(_) => "IdentityCreateFromAddresses".to_string(),
            Self::IdentityTopUpFromAddresses(_) => "IdentityTopUpFromAddresses".to_string(),
            Self::AddressFundsTransfer(_) => "AddressFundsTransfer".to_string(),
            Self::AddressFundingFromAssetLock(_) => "AddressFundingFromAssetLock".to_string(),
            Self::AddressCreditWithdrawal(_) => "AddressCreditWithdrawal".to_string(),
            Self::Shield(_) => "Shield".to_string(),
            Self::ShieldedTransfer(_) => "ShieldedTransfer".to_string(),
            Self::Unshield(_) => "Unshield".to_string(),
            Self::IdentityTopUpFromShieldedPool(_) => "IdentityTopUpFromShieldedPool".to_string(),
            Self::TokenShieldedTransferWithShieldedFee(_) => {
                "TokenShieldedTransferWithShieldedFee".to_string()
            }
            Self::TokenUnshieldWithShieldedFee(_) => "TokenUnshieldWithShieldedFee".to_string(),
            Self::TokenPurchaseFromShieldedPool(_) => "TokenPurchaseFromShieldedPool".to_string(),
            Self::PrivateDocumentCreateFromShieldedPool(_) => {
                "PrivateDocumentCreateFromShieldedPool".to_string()
            }
            Self::ShieldFromAssetLock(_) => "ShieldFromAssetLock".to_string(),
            Self::ShieldedWithdrawal(_) => "ShieldedWithdrawal".to_string(),
            Self::IdentityCreateFromShieldedPool(_) => "IdentityCreateFromShieldedPool".to_string(),
            Self::ShieldFromIdentity(_) => "ShieldFromIdentity".to_string(),
        }
    }

    /// returns the signature as a byte-array
    pub fn signature(&self) -> Option<&BinaryData> {
        match self {
            StateTransition::DataContractCreate(st) => Some(st.signature()),
            StateTransition::DataContractUpdate(st) => Some(st.signature()),
            StateTransition::ContractUserModeration(st) => Some(st.signature()),
            StateTransition::ContractFeeClaim(st) => Some(st.signature()),
            StateTransition::SmartContract(st) => Some(st.signature()),
            StateTransition::Batch(st) => Some(st.signature()),
            StateTransition::IdentityCreate(st) => Some(st.signature()),
            StateTransition::IdentityTopUp(st) => Some(st.signature()),
            StateTransition::IdentityCreditWithdrawal(st) => Some(st.signature()),
            StateTransition::IdentityUpdate(st) => Some(st.signature()),
            StateTransition::IdentityKeyLimitsUpdate(st) => Some(st.signature()),
            StateTransition::IdentityCreditTransfer(st) => Some(st.signature()),
            StateTransition::MasternodeVote(st) => Some(st.signature()),
            StateTransition::IdentityCreditTransferToAddresses(st) => Some(st.signature()),
            StateTransition::IdentityCreateFromAddresses(_) => None,
            StateTransition::IdentityTopUpFromAddresses(_) => None,
            StateTransition::AddressFundsTransfer(_) => None,
            StateTransition::AddressFundingFromAssetLock(st) => Some(st.signature()),
            StateTransition::AddressCreditWithdrawal(_) => None,
            StateTransition::Shield(_) => None,
            StateTransition::ShieldedTransfer(_) => None,
            StateTransition::Unshield(_) => None,
            StateTransition::IdentityTopUpFromShieldedPool(_) => None,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => None,
            StateTransition::TokenUnshieldWithShieldedFee(_) => None,
            StateTransition::TokenPurchaseFromShieldedPool(_) => None,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromAssetLock(st) => Some(st.signature()),
            StateTransition::ShieldedWithdrawal(_) => None,
            StateTransition::IdentityCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromIdentity(st) => Some(st.signature()),
        }
    }

    /// returns the number of private keys
    pub fn required_number_of_private_keys(&self) -> u16 {
        match self {
            StateTransition::IdentityCreateFromAddresses(st) => st.inputs().len() as u16,
            StateTransition::IdentityTopUpFromAddresses(st) => st.inputs().len() as u16,
            StateTransition::AddressFundsTransfer(st) => st.inputs().len() as u16,
            StateTransition::AddressCreditWithdrawal(st) => st.inputs().len() as u16,
            StateTransition::Shield(st) => st.inputs().len() as u16,
            StateTransition::ShieldedTransfer(_) => 0,
            StateTransition::Unshield(_) => 0,
            StateTransition::IdentityTopUpFromShieldedPool(_) => 0,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => 0,
            StateTransition::TokenUnshieldWithShieldedFee(_) => 0,
            StateTransition::TokenPurchaseFromShieldedPool(_) => 0,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => 0,
            StateTransition::ShieldFromAssetLock(_) => 0,
            StateTransition::ShieldedWithdrawal(_) => 0,
            StateTransition::IdentityCreateFromShieldedPool(_) => 0,
            _ => 1,
        }
    }

    /// returns the fee_increase additional percentage multiplier, it affects only processing costs
    pub fn user_fee_increase(&self) -> UserFeeIncrease {
        match self {
            StateTransition::DataContractCreate(st) => st.user_fee_increase(),
            StateTransition::DataContractUpdate(st) => st.user_fee_increase(),
            StateTransition::ContractUserModeration(st) => st.user_fee_increase(),
            StateTransition::ContractFeeClaim(st) => st.user_fee_increase(),
            StateTransition::SmartContract(st) => st.user_fee_increase(),
            StateTransition::Batch(st) => st.user_fee_increase(),
            StateTransition::IdentityCreate(st) => st.user_fee_increase(),
            StateTransition::IdentityTopUp(st) => st.user_fee_increase(),
            StateTransition::IdentityCreditWithdrawal(st) => st.user_fee_increase(),
            StateTransition::IdentityUpdate(st) => st.user_fee_increase(),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.user_fee_increase(),
            StateTransition::IdentityCreditTransfer(st) => st.user_fee_increase(),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.user_fee_increase(),
            StateTransition::IdentityCreateFromAddresses(st) => st.user_fee_increase(),
            StateTransition::IdentityTopUpFromAddresses(st) => st.user_fee_increase(),
            StateTransition::AddressFundsTransfer(st) => st.user_fee_increase(),
            StateTransition::AddressFundingFromAssetLock(st) => st.user_fee_increase(),
            StateTransition::AddressCreditWithdrawal(st) => st.user_fee_increase(),
            StateTransition::Shield(st) => st.user_fee_increase(),
            // These transitions don't support user fee adjustment
            StateTransition::ShieldFromAssetLock(_) => 0,
            StateTransition::MasternodeVote(_) => 0,
            StateTransition::ShieldedTransfer(_) => 0,
            StateTransition::Unshield(_) => 0,
            StateTransition::IdentityTopUpFromShieldedPool(_) => 0,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => 0,
            StateTransition::TokenUnshieldWithShieldedFee(_) => 0,
            StateTransition::TokenPurchaseFromShieldedPool(_) => 0,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => 0,
            StateTransition::ShieldedWithdrawal(_) => 0,
            StateTransition::IdentityCreateFromShieldedPool(_) => 0,
            StateTransition::ShieldFromIdentity(st) => st.user_fee_increase(),
        }
    }

    /// Calculates the estimated minimum fee required for this state transition.
    ///
    /// The fee is calculated based on the number of inputs, outputs, and any
    /// transition-specific costs (e.g., key creation costs for identity creation).
    ///
    /// # Arguments
    ///
    /// * `platform_version` - The platform version containing fee configuration.
    ///
    /// # Returns
    ///
    /// The estimated fee in credits.
    fn calculate_estimated_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        call_method!(self, calculate_min_required_fee, platform_version)
    }

    /// The id the network knows this transition by when it is sent with its signatures inside:
    /// the SHA-256 of its serialized bytes.
    ///
    /// A transition does not know how it is sent. In the split form, where the signatures travel
    /// beside it, the network hashes other bytes, so for a transition signed for that form, or
    /// decoded from it, this is an id no node knows. Use
    /// [`RawStateTransition::id`](split_form::RawStateTransition::id) of the pair, which is right
    /// for both forms.
    pub fn transaction_id(&self) -> Result<[u8; 32], ProtocolError> {
        Ok(hash_single(
            crate::serialization::PlatformSerializable::serialize_to_bytes(self)?,
        ))
    }

    /// returns the signature as a byte-array
    pub fn signature_public_key_id(&self) -> Option<KeyID> {
        call_getter_method_identity_signed!(self, signature_public_key_id)
    }

    /// returns the key security level requirement for the state transition
    pub fn security_level_requirement(&self, purpose: Purpose) -> Option<Vec<SecurityLevel>> {
        call_getter_method_identity_signed!(self, security_level_requirement, purpose)
    }

    /// returns the key purpose requirement for the state transition
    pub fn purpose_requirement(&self) -> Option<Vec<Purpose>> {
        call_getter_method_identity_signed!(self, purpose_requirement)
    }

    /// returns the signature as a byte-array
    pub fn owner_id(&self) -> Option<Identifier> {
        match self {
            StateTransition::DataContractCreate(st) => Some(st.owner_id()),
            StateTransition::DataContractUpdate(st) => Some(st.owner_id()),
            StateTransition::ContractUserModeration(st) => Some(st.owner_id()),
            StateTransition::ContractFeeClaim(st) => Some(st.owner_id()),
            StateTransition::SmartContract(st) => Some(st.owner_id()),
            StateTransition::Batch(st) => Some(st.owner_id()),
            StateTransition::IdentityCreate(st) => Some(st.owner_id()),
            StateTransition::IdentityTopUp(st) => Some(st.owner_id()),
            StateTransition::IdentityCreditWithdrawal(st) => Some(st.owner_id()),
            StateTransition::IdentityUpdate(st) => Some(st.owner_id()),
            StateTransition::IdentityKeyLimitsUpdate(st) => Some(st.owner_id()),
            StateTransition::IdentityCreditTransfer(st) => Some(st.owner_id()),
            StateTransition::MasternodeVote(st) => Some(st.owner_id()),
            StateTransition::IdentityCreditTransferToAddresses(st) => Some(st.owner_id()),
            StateTransition::IdentityCreateFromAddresses(_) => None,
            StateTransition::IdentityTopUpFromAddresses(_) => None,
            StateTransition::AddressFundsTransfer(_) => None,
            StateTransition::AddressFundingFromAssetLock(_) => None,
            StateTransition::AddressCreditWithdrawal(_) => None,
            StateTransition::Shield(_) => None,
            StateTransition::ShieldedTransfer(_) => None,
            StateTransition::Unshield(_) => None,
            StateTransition::IdentityTopUpFromShieldedPool(_) => None,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => None,
            StateTransition::TokenUnshieldWithShieldedFee(_) => None,
            StateTransition::TokenPurchaseFromShieldedPool(_) => None,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromAssetLock(_) => None,
            StateTransition::ShieldedWithdrawal(_) => None,
            StateTransition::IdentityCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromIdentity(st) => Some(st.owner_id()),
        }
    }

    /// returns the signature as a byte-array
    pub fn inputs(&self) -> Option<&BTreeMap<PlatformAddress, (AddressNonce, Credits)>> {
        match self {
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_) => None,
            StateTransition::IdentityCreateFromAddresses(st) => Some(st.inputs()),
            StateTransition::IdentityTopUpFromAddresses(st) => Some(st.inputs()),
            StateTransition::AddressFundsTransfer(st) => Some(st.inputs()),
            StateTransition::AddressFundingFromAssetLock(st) => Some(st.inputs()),
            StateTransition::AddressCreditWithdrawal(st) => Some(st.inputs()),
            StateTransition::Shield(st) => Some(st.inputs()),
            StateTransition::ShieldedTransfer(_) => None,
            StateTransition::Unshield(_) => None,
            StateTransition::IdentityTopUpFromShieldedPool(_) => None,
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => None,
            StateTransition::TokenUnshieldWithShieldedFee(_) => None,
            StateTransition::TokenPurchaseFromShieldedPool(_) => None,
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromAssetLock(_) => None,
            StateTransition::ShieldedWithdrawal(_) => None,
            StateTransition::IdentityCreateFromShieldedPool(_) => None,
            StateTransition::ShieldFromIdentity(_) => None,
        }
    }

    /// returns the state transition type
    pub fn state_transition_type(&self) -> StateTransitionType {
        call_method!(self, state_transition_type)
    }

    /// returns the unique identifiers for the state transition
    pub fn unique_identifiers(&self) -> Vec<String> {
        call_method!(self, unique_identifiers)
    }

    /// set a new signature
    pub fn set_signature(&mut self, signature: BinaryData) -> bool {
        match self {
            StateTransition::DataContractCreate(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::DataContractUpdate(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::ContractUserModeration(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::ContractFeeClaim(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::SmartContract(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::Batch(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityCreate(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityTopUp(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityCreditWithdrawal(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityUpdate(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityKeyLimitsUpdate(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityCreditTransfer(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::MasternodeVote(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_) => false,
            StateTransition::ShieldFromIdentity(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::ShieldFromAssetLock(st) => {
                st.set_signature(signature);
                true
            }
            StateTransition::AddressCreditWithdrawal(_) => false,
        }
    }

    /// set fee multiplier
    pub fn set_user_fee_increase(&mut self, user_fee_increase: UserFeeIncrease) {
        match self {
            StateTransition::DataContractCreate(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::DataContractUpdate(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::ContractUserModeration(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::ContractFeeClaim(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::SmartContract(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::Batch(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::IdentityCreate(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::IdentityTopUp(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::IdentityCreditWithdrawal(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::IdentityUpdate(st) => st.set_user_fee_increase(user_fee_increase),
            StateTransition::IdentityKeyLimitsUpdate(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::IdentityCreditTransfer(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::IdentityTopUpFromAddresses(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::AddressFundsTransfer(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::AddressCreditWithdrawal(st) => {
                st.set_user_fee_increase(user_fee_increase)
            }
            StateTransition::Shield(st) => st.set_user_fee_increase(user_fee_increase),
            // These transitions don't support user fee adjustment — no-op
            StateTransition::ShieldFromAssetLock(_) => {}
            StateTransition::MasternodeVote(_) => {}
            StateTransition::ShieldedTransfer(_) => {}
            StateTransition::Unshield(_) => {}
            StateTransition::IdentityTopUpFromShieldedPool(_) => {}
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => {}
            StateTransition::TokenUnshieldWithShieldedFee(_) => {}
            StateTransition::TokenPurchaseFromShieldedPool(_) => {}
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
            StateTransition::ShieldedWithdrawal(_) => {}
            StateTransition::IdentityCreateFromShieldedPool(_) => {}
            StateTransition::ShieldFromIdentity(st) => st.set_user_fee_increase(user_fee_increase),
        }
    }

    /// set a new signature
    pub fn set_signature_public_key_id(&mut self, public_key_id: KeyID) {
        call_method_identity_signed!(self, set_signature_public_key_id, public_key_id)
    }

    #[cfg(feature = "state-transition-signing")]
    pub async fn sign_external<S: Signer<IdentityPublicKey>>(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
    ) -> Result<(), ProtocolError> {
        self.sign_external_with_options(
            identity_public_key,
            signer,
            get_data_contract_security_level_requirement,
            StateTransitionSigningOptions::default(),
        )
        .await
    }

    #[cfg(feature = "state-transition-signing")]
    pub async fn sign_external_with_options<S: Signer<IdentityPublicKey>>(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        options: StateTransitionSigningOptions,
    ) -> Result<(), ProtocolError> {
        self.verify_external_signing_key(
            identity_public_key,
            get_data_contract_security_level_requirement,
            options,
        )?;
        let data = self.signable_bytes()?;
        self.set_signature(signer.sign(identity_public_key, data.as_slice()).await?);
        self.set_signature_public_key_id(identity_public_key.id());
        Ok(())
    }

    /// Checks that `identity_public_key` may sign this transition: its contract bounds, its
    /// purpose and security level for the transition's kind, and that it is enabled.
    #[cfg(feature = "state-transition-signing")]
    fn verify_external_signing_key(
        &self,
        identity_public_key: &IdentityPublicKey,
        get_data_contract_security_level_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        options: StateTransitionSigningOptions,
    ) -> Result<(), ProtocolError> {
        self.verify_identity_key_bounds(identity_public_key)?;
        match self {
            StateTransition::DataContractCreate(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::DataContractUpdate(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::ContractUserModeration(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::ContractFeeClaim(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::SmartContract(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::Batch(st) => {
                let allowed_key_purposes = st.purpose_requirement();
                if !options.allow_signing_with_any_purpose
                    && !allowed_key_purposes.contains(&identity_public_key.purpose())
                {
                    return Err(ProtocolError::WrongPublicKeyPurposeError(
                        WrongPublicKeyPurposeError::new(
                            identity_public_key.purpose(),
                            allowed_key_purposes,
                        ),
                    ));
                }
                if !options.allow_signing_with_any_security_level {
                    let security_level_requirement = st.combined_security_level_requirement(
                        get_data_contract_security_level_requirement,
                    )?;
                    if !security_level_requirement.contains(&identity_public_key.security_level()) {
                        return Err(ProtocolError::InvalidSignaturePublicKeySecurityLevelError(
                            InvalidSignaturePublicKeySecurityLevelError::new(
                                identity_public_key.security_level(),
                                security_level_requirement,
                            ),
                        ));
                    }
                }
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityCreditWithdrawal(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityUpdate(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityKeyLimitsUpdate(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityCreditTransfer(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityCreate(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity create can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::IdentityTopUp(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity top up can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::MasternodeVote(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
            StateTransition::IdentityCreateFromAddresses(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity create from addresses can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::IdentityTopUpFromAddresses(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity top up from addresses can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::AddressFundsTransfer(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "address funds transfer transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::AddressFundingFromAssetLock(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "address funding from asset lock transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::AddressCreditWithdrawal(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "address credit withdrawal transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::Shield(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "shield transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::ShieldedTransfer(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "shielded transfer transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::Unshield(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "unshield transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::IdentityTopUpFromShieldedPool(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity top up from shielded pool transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "token shielded transfer with shielded fee transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::TokenUnshieldWithShieldedFee(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "token unshield with shielded fee transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::TokenPurchaseFromShieldedPool(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "token purchase from shielded pool transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "private document create from shielded pool transition can not be called for identity signing".to_string(),
                ))
            }
            StateTransition::ShieldFromAssetLock(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "shield from asset lock transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::ShieldedWithdrawal(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "shielded withdrawal transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::IdentityCreateFromShieldedPool(_) => {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "identity create from shielded pool transition can not be called for identity signing"
                        .to_string(),
                ))
            }
            StateTransition::ShieldFromIdentity(st) => {
                st.verify_public_key_level_and_purpose(identity_public_key, options)?;
                st.verify_public_key_is_enabled(identity_public_key)?;
            }
        }
        Ok(())
    }

    /// A contract-bound AUTHENTICATION key may only sign a Batch whose members are all inside
    /// its bounds, or the call of a contract inside them. Consensus enforces the same rule from
    /// the stored key; checking here saves the round trip when the signing API is handed the key
    /// metadata. A contract group bound, and the tokens a call hands over, are left to consensus,
    /// which reads the group's memberships and the contract of each token.
    #[cfg(feature = "state-transition-signing")]
    fn verify_identity_key_bounds(
        &self,
        identity_public_key: &IdentityPublicKey,
    ) -> Result<(), ProtocolError> {
        use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;

        let Some(bounds) = identity_public_key
            .contract_bounds()
            .filter(|_| identity_public_key.purpose() == Purpose::AUTHENTICATION)
        else {
            return Ok(());
        };
        let inside = match self {
            StateTransition::Batch(batch) => batch.transitions_iter().all(|member| {
                bounds.check_batched_transition(member) != BatchedTransitionBoundsCheck::Denied
            }),
            StateTransition::SmartContract(transition)
                if matches!(transition.action(), SmartContractAction::Call(_)) =>
            {
                bounds.check_contract_call(transition.data_contract_id())
                    != BatchedTransitionBoundsCheck::Denied
            }
            _ => {
                return Err(ProtocolError::ConsensusError(Box::new(
                    ContractBoundedKeyNonBatchError::new(identity_public_key.id()).into(),
                )))
            }
        };
        if !inside {
            return Err(ProtocolError::ConsensusError(Box::new(
                ContractBoundedKeyOutOfBoundsError::new(identity_public_key.id()).into(),
            )));
        }
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    pub fn sign(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        private_key: &[u8],
        bls: &impl BlsModule,
    ) -> Result<(), ProtocolError> {
        self.sign_with_options(
            identity_public_key,
            private_key,
            bls,
            StateTransitionSigningOptions::default(),
        )
    }

    #[cfg(feature = "state-transition-signing")]
    pub fn sign_with_options(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        private_key: &[u8],
        bls: &impl BlsModule,
        options: StateTransitionSigningOptions,
    ) -> Result<(), ProtocolError> {
        self.verify_identity_key_bounds(identity_public_key)?;
        call_errorable_method_identity_signed!(
            self,
            verify_public_key_level_and_purpose,
            identity_public_key,
            options
        )?;
        call_errorable_method_identity_signed!(
            self,
            verify_public_key_is_enabled,
            identity_public_key
        )?;

        match identity_public_key.key_type() {
            KeyType::ECDSA_SECP256K1 => {
                // Matched by its point, as the identity holds the key compressed (33 bytes) or
                // uncompressed (65 bytes): the one check `IdentityPublicKey::check_private_key`
                // makes too, with the same errors.
                if !ecdsa_secp256k1_private_key_matches(
                    identity_public_key.data().as_slice(),
                    private_key,
                )? {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }

                self.sign_by_private_key(private_key, identity_public_key.key_type(), bls)
            }
            KeyType::ECDSA_HASH160 => {
                // The one check `IdentityPublicKey::check_private_key` makes too, with the same
                // errors: `PrivateKeySizeError` for a private key that is not 32 bytes.
                if !ecdsa_hash160_private_key_matches(
                    identity_public_key.data().as_slice(),
                    private_key,
                )? {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                self.sign_by_private_key(private_key, identity_public_key.key_type(), bls)
            }
            KeyType::BLS12_381 => {
                let public_key = bls.private_key_to_public_key(private_key)?;

                if public_key != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                self.sign_by_private_key(private_key, identity_public_key.key_type(), bls)
            }
            KeyType::ML_DSA_65 => {
                let seed = ml_dsa_65::seed_from_private_key(private_key)?;

                if ml_dsa_65::public_key_from_seed(seed).as_slice()
                    != identity_public_key.data().as_slice()
                {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                self.sign_by_private_key(private_key, identity_public_key.key_type(), bls)
            }
            KeyType::SLH_DSA_SHA2_128S => {
                // The key pair is generated once, for the comparison and for the signature:
                // generating it costs about a tenth of signing.
                let key_pair = slh_dsa_sha2_128s::KeyPair::from_seed(
                    slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
                );

                if key_pair.public_key().as_slice() != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                let data = self.signable_bytes()?;
                self.sign_with_slh_dsa_sha2_128s_key_pair(&key_pair, &data)
            }
            KeyType::ML_DSA_65_HASH256 => {
                let seed = ml_dsa_65::seed_from_private_key(private_key)?;

                if ml_dsa_65::public_key_hash_from_seed(seed).as_slice()
                    != identity_public_key.data().as_slice()
                {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                self.sign_by_private_key(private_key, identity_public_key.key_type(), bls)
            }
            KeyType::ECDSA_P384 => {
                // The key pair is made once, for the comparison and for the signature.
                let key_pair =
                    ecdsa_p384::KeyPair::from_private_key(ecdsa_p384_private_key(private_key)?)
                        .map_err(|e| ProtocolError::Generic(e.to_string()))?;

                if key_pair.public_key().as_slice() != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                let data = self.signable_bytes()?;
                self.sign_with_ecdsa_p384_key_pair(&key_pair, &data)
            }
            KeyType::ML_DSA_65_ECDSA_P384 => {
                // The key pair is made once, for the comparison and for the signature.
                let key_pair = ml_dsa_65_ecdsa_p384::KeyPair::from_private_key(
                    ml_dsa_65_ecdsa_p384_private_key(private_key)?,
                )
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;

                if key_pair.public_key().as_slice() != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                let data = self.signable_bytes()?;
                self.sign_with_ml_dsa_65_ecdsa_p384_key_pair(&key_pair, &data)
            }
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                // The key pair is made once, for the comparison and for the signature.
                let key_pair = ml_dsa_65_ecdsa_p384::KeyPair::from_private_key(
                    ml_dsa_65_ecdsa_p384_private_key(private_key)?,
                )
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;

                if key_pair.public_key_hash().as_slice() != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                let data = self.signable_bytes()?;
                self.sign_with_ml_dsa_65_ecdsa_p384_key_pair_and_carry_the_key(&key_pair, &data)
            }
            KeyType::ML_DSA_44 => {
                // The seed is expanded once, for the comparison and for the signature:
                // expanding it costs about what signing does.
                let key_pair =
                    ml_dsa_44::KeyPair::from_seed(ml_dsa_44::seed_from_private_key(private_key)?);

                if key_pair.public_key().as_slice() != identity_public_key.data().as_slice() {
                    return Err(ProtocolError::InvalidSignaturePublicKeyError(
                        InvalidSignaturePublicKeyError::new(identity_public_key.data().to_vec()),
                    ));
                }
                let data = self.signable_bytes()?;
                self.sign_with_ml_dsa_44_key_pair(&key_pair, &data)
            }

            // the default behavior from
            // https://github.com/dashevo/platform/blob/6b02b26e5cd3a7c877c5fdfe40c4a4385a8dda15/packages/js-dpp/lib/stateTransition/AbstractStateTransitionIdentitySigned.js#L108
            // is to return the error for the BIP13_SCRIPT_HASH
            // An ML-KEM key encapsulates and cannot sign, by itself or in the composite with a
            // P-384 key exchange.
            KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => {
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(identity_public_key.key_type()),
                ))
            }
        }?;

        self.set_signature_public_key_id(identity_public_key.id());

        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs data with the private key
    pub fn sign_by_private_key(
        &mut self,
        private_key: &[u8],
        key_type: KeyType,
        bls: &impl BlsModule,
    ) -> Result<(), ProtocolError> {
        let data = self.signable_bytes()?;
        match key_type {
            KeyType::BLS12_381 => {
                if !self.set_signature(bls.sign(&data, private_key)?.into()) {
                    return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                        needed: self.required_number_of_private_keys(),
                        using: 1,
                        msg: "failed to set BLS signature",
                    });
                }
            }

            // https://github.com/dashevo/platform/blob/9c8e6a3b6afbc330a6ab551a689de8ccd63f9120/packages/js-dpp/lib/stateTransition/AbstractStateTransition.js#L169
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                let signature = signer::sign(&data, private_key)?;
                if !self.set_signature(signature.to_vec().into()) {
                    return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                        needed: self.required_number_of_private_keys(),
                        using: 1,
                        msg: "failed to set ECDSA signature",
                    });
                };
            }

            KeyType::ML_DSA_65 => {
                let signature =
                    ml_dsa_65::sign(&data, ml_dsa_65::seed_from_private_key(private_key)?)
                        .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                if !self.set_signature(signature.into()) {
                    return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                        needed: self.required_number_of_private_keys(),
                        using: 1,
                        msg: "failed to set ML-DSA-65 signature",
                    });
                };
            }

            KeyType::SLH_DSA_SHA2_128S => {
                let key_pair = slh_dsa_sha2_128s::KeyPair::from_seed(
                    slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
                );
                self.sign_with_slh_dsa_sha2_128s_key_pair(&key_pair, &data)?;
            }

            // The identity holds only the hash of the public key, and a signature does not give
            // the key back, so the signature field carries the key in front of the signature.
            KeyType::ML_DSA_65_HASH256 => {
                let signature = ml_dsa_65::sign_with_public_key(
                    &data,
                    ml_dsa_65::seed_from_private_key(private_key)?,
                )
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                if !self.set_signature(signature.into()) {
                    return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                        needed: self.required_number_of_private_keys(),
                        using: 1,
                        msg: "failed to set ML-DSA-65 signature with its public key",
                    });
                };
            }

            KeyType::ECDSA_P384 => {
                let key_pair =
                    ecdsa_p384::KeyPair::from_private_key(ecdsa_p384_private_key(private_key)?)
                        .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                self.sign_with_ecdsa_p384_key_pair(&key_pair, &data)?;
            }

            KeyType::ML_DSA_65_ECDSA_P384 => {
                let key_pair = ml_dsa_65_ecdsa_p384::KeyPair::from_private_key(
                    ml_dsa_65_ecdsa_p384_private_key(private_key)?,
                )
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                self.sign_with_ml_dsa_65_ecdsa_p384_key_pair(&key_pair, &data)?;
            }

            // The public key in front of the signature, as for an ML_DSA_65_HASH256 key.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                let key_pair = ml_dsa_65_ecdsa_p384::KeyPair::from_private_key(
                    ml_dsa_65_ecdsa_p384_private_key(private_key)?,
                )
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                self.sign_with_ml_dsa_65_ecdsa_p384_key_pair_and_carry_the_key(&key_pair, &data)?;
            }

            KeyType::ML_DSA_44 => {
                let key_pair =
                    ml_dsa_44::KeyPair::from_seed(ml_dsa_44::seed_from_private_key(private_key)?);
                self.sign_with_ml_dsa_44_key_pair(&key_pair, &data)?;
            }

            // the default behavior from
            // https://github.com/dashevo/platform/blob/6b02b26e5cd3a7c877c5fdfe40c4a4385a8dda15/packages/js-dpp/lib/stateTransition/AbstractStateTransition.js#L187
            // is to return the error for the BIP13_SCRIPT_HASH
            // An ML-KEM key encapsulates and cannot sign, by itself or in the composite with a
            // P-384 key exchange.
            KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => {
                return Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key_type),
                ))
            }
        };
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs `signable_bytes`, the signable bytes of this transition, with an ML_DSA_44 key
    /// pair the caller expanded, so that a caller who also compares its public key expands the
    /// seed once and the bytes are encoded once.
    fn sign_with_ml_dsa_44_key_pair(
        &mut self,
        key_pair: &ml_dsa_44::KeyPair,
        signable_bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        let signature = key_pair
            .sign(signable_bytes)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        if !self.set_signature(signature.into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set ML-DSA-44 signature",
            });
        };
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs `signable_bytes`, the signable bytes of this transition, with an
    /// SLH_DSA_SHA2_128S key pair the caller generated, so that a caller who also compares
    /// its public key generates the pair once and the bytes are encoded once.
    fn sign_with_slh_dsa_sha2_128s_key_pair(
        &mut self,
        key_pair: &slh_dsa_sha2_128s::KeyPair,
        signable_bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        let signature = key_pair
            .sign(signable_bytes)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        if !self.set_signature(signature.into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set SLH-DSA-SHA2-128s signature",
            });
        };
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs `signable_bytes`, the signable bytes of this transition, with an ECDSA_P384 key
    /// pair the caller made, so that a caller who also compares its public key makes the pair
    /// once and the bytes are encoded once.
    fn sign_with_ecdsa_p384_key_pair(
        &mut self,
        key_pair: &ecdsa_p384::KeyPair,
        signable_bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        let signature = key_pair
            .sign(signable_bytes)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        if !self.set_signature(signature.into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set ECDSA P-384 signature",
            });
        };
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs `signable_bytes`, the signable bytes of this transition, with an
    /// ML_DSA_65_ECDSA_P384 key pair the caller made, as an identity key signs, so that a
    /// caller who also compares its public key makes the pair once and the bytes are encoded
    /// once.
    fn sign_with_ml_dsa_65_ecdsa_p384_key_pair(
        &mut self,
        key_pair: &ml_dsa_65_ecdsa_p384::KeyPair,
        signable_bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        let signature = key_pair
            .sign(signable_bytes)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        if !self.set_signature(signature.into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set ML-DSA-65 + ECDSA P-384 signature",
            });
        };
        Ok(())
    }

    #[cfg(feature = "state-transition-signing")]
    /// Signs `signable_bytes`, the signable bytes of this transition, with the key pair behind
    /// an ML_DSA_65_ECDSA_P384_HASH256 key: the signature field carries the public key in front
    /// of the signature, which is made under the context string of that key type.
    fn sign_with_ml_dsa_65_ecdsa_p384_key_pair_and_carry_the_key(
        &mut self,
        key_pair: &ml_dsa_65_ecdsa_p384::KeyPair,
        signable_bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        let signature = key_pair
            .sign_with_public_key(signable_bytes)
            .map_err(|e| ProtocolError::Generic(e.to_string()))?;
        if !self.set_signature(signature.into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set ML-DSA-65 + ECDSA P-384 signature with its public key",
            });
        };
        Ok(())
    }

    /// Sign `self.signable_bytes()` with an external Core-wallet signer and
    /// store the resulting Core-ECDSA signature in the transition's wrapper
    /// signature field.
    ///
    /// # Position in the signing-primitive family
    ///
    /// This is a **primitive** in the same family as
    /// [`Self::sign_by_private_key`] — it performs no validation of the
    /// transition variant, the key, or the relationship between them. It is
    /// the external-custody sibling of `sign_by_private_key`:
    ///
    /// | Primitive | Key source | Validation |
    /// |---|---|---|
    /// | [`Self::sign_by_private_key`] | raw `&[u8]` in host memory | none |
    /// | `sign_with_core_signer` | external signer (HSM / hardware wallet / secure enclave / remote signing service), key reached via BIP32 [`DerivationPath`] | none |
    ///
    /// Both produce **byte-identical** wrapper signatures over the same
    /// digest when given the same underlying private key (proven by
    /// `sign_with_signer_matches_sign_by_private_key_byte_for_byte` in this
    /// file's tests). The only difference is where the key bytes live: in
    /// host memory vs inside the signer's trust boundary. The signer
    /// performs the derive + sign + zeroise sequence atomically; this
    /// function never sees raw key material, only a 32-byte digest and the
    /// resulting signature.
    ///
    /// # Scope (what the BIP32 path means)
    ///
    /// The `path` parameter selects a key in the signer's Core wallet
    /// (BIP32-derived). For that path's signature to be **meaningful** the
    /// transition's wrapper signature field must itself carry a Core-key
    /// signature. Today that is exactly the four asset-lock-signed
    /// variants — `IdentityCreate`, `IdentityTopUp`,
    /// `AddressFundingFromAssetLock`, `ShieldFromAssetLock` — where the
    /// wrapper signature is the asset-lock proof signed by the credit
    /// output's Core key.
    ///
    /// For identity-signed variants (`DataContractCreate`, `Batch`,
    /// `IdentityCreditTransfer`, etc.) the wrapper signature is an
    /// identity-key signature paired with a `signature_public_key_id`,
    /// and the right external-signer entry point is [`Self::sign_external`]
    /// with a [`Signer<IdentityPublicKey>`](crate::identity::signer::Signer).
    /// Calling `sign_with_core_signer` on such a variant compiles and
    /// produces a structurally valid 65-byte signature, but the signature
    /// is **semantically meaningless** — Platform validation will reject
    /// the transition because the signature doesn't match the expected
    /// identity public key and `signature_public_key_id` isn't set. The
    /// same caveat applies to misusing `sign_by_private_key`, the sibling
    /// primitive — both rely on the caller passing a key the wrapper
    /// signature is *meant* to carry.
    ///
    /// # Wire-format parity with `sign_by_private_key`
    ///
    /// The byte layout of the stored signature mirrors
    /// `dashcore::signer::sign`:
    ///
    /// 1. `digest = double_sha256(self.signable_bytes()?)`
    /// 2. `signer.sign_ecdsa(path, digest).await` → non-recoverable
    ///    `(EcdsaSignature, EcdsaPublicKey)`.
    /// 3. Recover the recovery id by trying all four candidates against the
    ///    returned public key. Byte parity requires a signer that uses the
    ///    same deterministic nonce without low-R grinding.
    /// 4. Serialise as a 65-byte compact recoverable signature with the
    ///    `compressed` prefix convention used by Core signatures — i.e.
    ///    `[recovery_id + 27 + 4, r (32) || s (32)]`.
    ///
    /// # Errors
    ///
    /// - Returns [`ProtocolError::ExternalSignerError`] wrapping the signer's
    ///   `Display` error when the underlying signer fails.
    /// - Returns [`ProtocolError::ExternalSignerError`] if no recovery id
    ///   matches the public key returned by the signer — this should be
    ///   unreachable for a conformant signer (invariant violation by a
    ///   non-conformant signer) but is surfaced rather than panicked on.
    /// - Returns [`ProtocolError::Generic`] if the SHA-256 transform did not
    ///   yield a 32-byte digest (defensive — should never happen).
    /// - Returns [`ProtocolError::InvalidVerificationWrongNumberOfElements`] if
    ///   `set_signature` rejects the result (matches `sign_by_private_key`).
    #[cfg(all(feature = "state-transition-signing", feature = "core_key_wallet"))]
    pub async fn sign_with_core_signer<S: ::key_wallet::signer::Signer>(
        &mut self,
        path: &::key_wallet::bip32::DerivationPath,
        signer: &S,
    ) -> Result<(), ProtocolError> {
        let data = self.signable_bytes()?;
        // Pre-image transform matches `dashcore::signer::sign`: double-SHA256
        // of the signable bytes is the actual ECDSA message digest.
        let data_hash = signer::double_sha(&data);
        let digest: [u8; 32] = data_hash.as_slice().try_into().map_err(|_| {
            ProtocolError::Generic("double_sha did not return 32 bytes".to_string())
        })?;

        let (signature, public_key) = signer
            .sign_ecdsa(path, digest)
            .await
            .map_err(|e| ProtocolError::ExternalSignerError(format!("signer failed: {}", e)))?;

        // The signer returns a non-recoverable signature, but the stored form is the 65-byte
        // recoverable compact signature, so find the recovery id (0..3) whose recovered key is the
        // one the signer returned; the signer's `r || s` bytes are kept as they are. Byte parity
        // with `dashcore::signer::sign` needs the same deterministic nonce without low-R grinding,
        // plus low-S: Core `sign_recoverable` meets that contract, `sign` grinds low-R.
        let mut found = None;
        for id in 0..4 {
            let candidate = match EcdsaRecSignature::from_parts(signature, id, true) {
                Ok(candidate) => candidate,
                Err(_) => continue,
            };
            if EcdsaPublicKey::recover(&digest, &candidate).is_ok_and(|key| key == public_key) {
                found = Some(candidate);
                break;
            }
        }
        let recoverable = found.ok_or_else(|| {
            // Invariant violation by a non-conformant signer: the
            // signature returned does not correspond to the public
            // key the signer claims. Surface as ExternalSignerError
            // (NOT Generic) so callers can distinguish signer-side
            // failures from protocol-level invariants.
            ProtocolError::ExternalSignerError(
                "signer returned a signature whose recovery id does not match the returned public key".to_string(),
            )
        })?;

        let compact_65 = recoverable.to_bytes();

        if !self.set_signature(compact_65.to_vec().into()) {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "failed to set ECDSA signature",
            });
        }
        Ok(())
    }

    #[cfg(feature = "state-transition-validation")]
    fn verify_ecdsa_hash_160_signature_by_public_key_hash(
        &self,
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        let data_hash = double_sha(data);
        ecdsa::verify_hash_signature(
            &data_hash,
            signature.as_slice(),
            public_key_hash,
            platform_version,
        )?
        .map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an ECDSA signature with the public key
    fn verify_ecdsa_signature_by_public_key(&self, public_key: &[u8]) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ecdsa::verify_data_signature(&data, signature.as_slice(), public_key).map_err(|e| {
            // TODO: it shouldn't respond with consensus error

            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an ML-DSA-65 signature over the signable bytes with the public key
    fn verify_ml_dsa_65_signature_by_public_key(
        &self,
        public_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ml_dsa_65::verify_data_signature(&data, signature.as_slice(), public_key).map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an ML-DSA-44 signature over the signable bytes with the public key
    fn verify_ml_dsa_44_signature_by_public_key(
        &self,
        public_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ml_dsa_44::verify_data_signature(&data, signature.as_slice(), public_key).map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an SLH-DSA-SHA2-128s signature over the signable bytes with the public key
    fn verify_slh_dsa_sha2_128s_signature_by_public_key(
        &self,
        public_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        slh_dsa_sha2_128s::verify_data_signature(&data, signature.as_slice(), public_key).map_err(
            |e| {
                ProtocolError::from(ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(
                        InvalidStateTransitionSignatureError::new(e.to_string()),
                    ),
                ))
            },
        )
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an ECDSA P-384 signature over the signable bytes with the public key. A key
    /// that is not a compressed point of the curve, a signature of the wrong size, a malformed
    /// one, one with its `s` in the upper half of the range and one that does not verify are
    /// all refused as an invalid signature.
    fn verify_ecdsa_p384_signature_by_public_key(
        &self,
        public_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ecdsa_p384::verify_data_signature(&data, signature.as_slice(), public_key).map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies an ML-DSA-65 + ECDSA P-384 composite signature over the signable bytes with the
    /// public key, as an identity key signs. A key or a signature of the wrong size, a key
    /// whose P-384 half is not a compressed point of the curve, and a signature either half of
    /// which is malformed or does not verify are all refused as an invalid signature. The sizes
    /// are checked before the key is read: reading its ML-DSA-65 half expands the key's matrix.
    fn verify_ml_dsa_65_ecdsa_p384_signature_by_public_key(
        &self,
        public_key: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ml_dsa_65_ecdsa_p384::verify_data_signature(&data, signature.as_slice(), public_key)
            .map_err(|e| {
                ProtocolError::from(ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(
                        InvalidStateTransitionSignatureError::new(e.to_string()),
                    ),
                ))
            })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies the signature of an ML_DSA_65_HASH256 key: the signature field carries an
    /// ML-DSA-65 public key followed by a signature, the key must have `public_key_hash` as its
    /// SHA-256, and the signature must be that key's over the signable bytes. A field of any
    /// other size, a key with another hash and a signature that does not verify are all refused
    /// as an invalid signature.
    fn verify_ml_dsa_65_signature_by_public_key_hash(
        &self,
        public_key_hash: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ml_dsa_65::verify_data_signature_with_public_key(
            &data,
            signature.as_slice(),
            public_key_hash,
        )
        .map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies the signature of an ML_DSA_65_ECDSA_P384_HASH256 key: the signature field carries
    /// a composite public key followed by a composite signature, the key must have
    /// `public_key_hash` as its SHA-256, and both halves of the signature must be that key's over
    /// the signable bytes, under the context string of the key type. A field of any other size, a
    /// key with another hash and a signature that does not verify are all refused as an invalid
    /// signature.
    fn verify_ml_dsa_65_ecdsa_p384_signature_by_public_key_hash(
        &self,
        public_key_hash: &[u8],
    ) -> Result<(), ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }
        let data = self.signable_bytes()?;
        ml_dsa_65_ecdsa_p384::verify_data_signature_with_public_key(
            &data,
            signature.as_slice(),
            public_key_hash,
        )
        .map_err(|e| {
            ProtocolError::from(ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(
                    InvalidStateTransitionSignatureError::new(e.to_string()),
                ),
            ))
        })
    }

    #[cfg(feature = "state-transition-validation")]
    /// Verifies a BLS signature with the public key: `Ok(false)` when the signature is well
    /// formed but does not verify, an error when the key or the signature cannot be read
    fn verify_bls_signature_by_public_key<T: BlsModule>(
        &self,
        public_key: &[u8],
        bls: &T,
    ) -> Result<bool, ProtocolError> {
        let Some(signature) = self.signature() else {
            return Err(ProtocolError::InvalidVerificationWrongNumberOfElements {
                needed: self.required_number_of_private_keys(),
                using: 1,
                msg: "This state transition type should a single signature",
            });
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }

        let data = self.signable_bytes()?;

        bls.verify_signature(signature.as_slice(), &data, public_key)
            .map_err(|e| {
                // TODO: it shouldn't respond with consensus error
                ProtocolError::from(ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(
                        InvalidStateTransitionSignatureError::new(e.to_string()),
                    ),
                ))
            })
    }
}

#[cfg(feature = "state-transition-validation")]
impl StateTransitionStructureValidation for StateTransition {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> crate::validation::SimpleConsensusValidationResult {
        match self {
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_) => {
                crate::validation::SimpleConsensusValidationResult::new_with_error(
                    UnsupportedFeatureError::new(
                        "structure validation for identity-based state transitions".to_string(),
                        platform_version.protocol_version,
                    )
                    .into(),
                )
            }
            StateTransition::IdentityCreditTransferToAddresses(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::IdentityCreateFromAddresses(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::IdentityTopUpFromAddresses(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::AddressFundsTransfer(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::AddressFundingFromAssetLock(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::AddressCreditWithdrawal(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::Shield(transition) => transition.validate_structure(platform_version),
            StateTransition::ShieldedTransfer(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::Unshield(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::IdentityTopUpFromShieldedPool(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::TokenUnshieldWithShieldedFee(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::TokenPurchaseFromShieldedPool(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::ShieldFromAssetLock(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::ShieldedWithdrawal(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::IdentityCreateFromShieldedPool(transition) => {
                transition.validate_structure(platform_version)
            }
            StateTransition::ShieldFromIdentity(transition) => {
                transition.validate_structure(platform_version)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_allow_a_full_contract_and_its_largest_grouped_envelope() {
        let version = PlatformVersion::latest();
        assert_eq!(version.dpp.contract_versions.max_serialized_size, 100_000);
        assert_eq!(STATE_TRANSITION_MAX_ENCODED_BYTES, 112_000);
        assert!(
            version.dpp.contract_versions.max_serialized_size as u64 + 11_249
                <= version.system_limits.max_contract_state_transition_size
        );
    }

    #[test]
    fn should_choose_the_wire_limit_by_tag_and_active_protocol_version() {
        for protocol in 1..=LATEST_VERSION {
            let version = PlatformVersion::get(protocol).unwrap();
            let limits = &version.system_limits;
            let general = limits.max_state_transition_size;
            let contract = limits.max_contract_state_transition_size;
            let smart_contract = limits
                .smart_contracts
                .map_or(general, |limits| limits.max_state_transition_size);
            assert_eq!(
                smart_contract > general,
                protocol >= SMART_CONTRACT_INITIAL_PROTOCOL_VERSION
            );
            assert!(smart_contract <= STATE_TRANSITION_MAX_ENCODED_BYTES as u64);
            assert!(contract >= general && contract <= STATE_TRANSITION_MAX_ENCODED_BYTES as u64);
            if protocol <= 15 {
                assert_eq!((general, contract), (20_480, 20_480));
                assert_eq!(version.dpp.contract_versions.max_serialized_size, 65_000);
                assert!(
                    version
                        .drive_abci
                        .methods
                        .state_transition_processing
                        .decode_raw_state_transitions
                        < 2
                );
            } else {
                assert_eq!((general, contract), (65_535, 112_000));
                assert_eq!(
                    version
                        .drive_abci
                        .methods
                        .state_transition_processing
                        .decode_raw_state_transitions,
                    2
                );
            }
            assert_eq!(state_transition_size_limit(&[], version), general);
            assert_eq!(state_transition_size_limit(&[251, 0, 0], version), general);
            for tag in 0..=u8::MAX {
                let limit = match tag {
                    0 | 1 => contract,
                    SMART_CONTRACT_TRANSITION_TAG => smart_contract,
                    _ => general,
                };
                let mut bytes = vec![tag; limit as usize];
                assert_eq!(state_transition_size_limit(&bytes, version), limit);
                validate_state_transition_bytes_size(&bytes, version).unwrap();
                bytes.push(0);
                let error = validate_state_transition_bytes_size(&bytes, version).unwrap_err();
                assert_eq!(error.actual_size_bytes(), limit + 1);
                assert_eq!(error.max_size_bytes(), limit);
            }
        }
    }

    /// At every protocol version the limit itself passes, and one byte more is refused with both
    /// numbers reported as they are.
    #[test]
    fn should_refuse_only_a_transition_larger_than_the_limit() {
        for protocol_version in 1..=LATEST_VERSION {
            let platform_version = PlatformVersion::get(protocol_version).expect("known version");
            let max_size = platform_version.system_limits.max_state_transition_size;

            assert!(validate_state_transition_size(0, platform_version).is_ok());
            assert!(validate_state_transition_size(max_size, platform_version).is_ok());
            let error = validate_state_transition_size(max_size + 1, platform_version)
                .expect_err("one byte over the limit is refused");
            assert_eq!(error.actual_size_bytes(), max_size + 1);
            assert_eq!(error.max_size_bytes(), max_size);
        }
    }

    // -----------------------------------------------------------------------
    // StateTransitionSigningOptions tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_signing_options_default() {
        let opts = StateTransitionSigningOptions::default();
        assert!(!opts.allow_signing_with_any_security_level);
        assert!(!opts.allow_signing_with_any_purpose);
    }

    #[test]
    fn test_signing_options_equality() {
        let a = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: true,
            allow_signing_with_any_purpose: false,
        };
        let b = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: true,
            allow_signing_with_any_purpose: false,
        };
        assert_eq!(a, b);
    }

    #[test]
    fn test_signing_options_inequality() {
        let a = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: true,
            allow_signing_with_any_purpose: false,
        };
        let b = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: false,
            allow_signing_with_any_purpose: false,
        };
        assert_ne!(a, b);
    }

    #[test]
    #[allow(clippy::clone_on_copy)]
    fn test_signing_options_clone() {
        let original = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: true,
            allow_signing_with_any_purpose: true,
        };
        let cloned = original.clone();
        assert_eq!(original, cloned);
    }

    #[test]
    fn test_signing_options_copy() {
        let original = StateTransitionSigningOptions {
            allow_signing_with_any_security_level: true,
            allow_signing_with_any_purpose: false,
        };
        let copied = original;
        assert_eq!(original, copied);
    }

    #[test]
    fn test_signing_options_debug() {
        let opts = StateTransitionSigningOptions::default();
        let debug_str = format!("{:?}", opts);
        assert!(debug_str.contains("StateTransitionSigningOptions"));
        assert!(debug_str.contains("allow_signing_with_any_security_level"));
        assert!(debug_str.contains("allow_signing_with_any_purpose"));
    }

    // -----------------------------------------------------------------------
    // StateTransition enum accessor / mutator / classification tests
    //
    // These exercise the non-trivial match arms across the large enum, using
    // the IdentityCreditTransfer, MasternodeVote, IdentityCreditWithdrawal and
    // DataContractCreate variants as representative signed / unsigned /
    // voting / contract cases. They intentionally do NOT use `sign`/`verify`
    // (those go through BLS/ECDSA and have their own coverage elsewhere).
    // -----------------------------------------------------------------------
    use crate::identity::core_script::CoreScript;
    use crate::identity::{Purpose, SecurityLevel};
    use crate::prelude::Identifier;
    use crate::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use crate::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use crate::state_transition::identity_credit_withdrawal_transition::v0::IdentityCreditWithdrawalTransitionV0;
    use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use crate::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use crate::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use crate::withdrawal::Pooling;

    fn sample_transfer_st() -> StateTransition {
        let v0 = IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([1u8; 32]),
            recipient_id: Identifier::from([2u8; 32]),
            amount: 1_000,
            nonce: 7,
            user_fee_increase: 3,
            signature_public_key_id: 11,
            signature: BinaryData::new(vec![0u8; 65]),
        };
        StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(v0))
    }

    fn sample_masternode_vote_st() -> StateTransition {
        let v0 = MasternodeVoteTransitionV0 {
            pro_tx_hash: Identifier::from([3u8; 32]),
            voter_identity_id: Identifier::from([4u8; 32]),
            vote: Default::default(),
            nonce: 2,
            signature_public_key_id: 5,
            signature: BinaryData::new(vec![9u8; 10]),
        };
        StateTransition::MasternodeVote(MasternodeVoteTransition::V0(v0))
    }

    fn sample_withdrawal_st() -> StateTransition {
        let v0 = IdentityCreditWithdrawalTransitionV0 {
            identity_id: Identifier::from([5u8; 32]),
            amount: 42,
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            output_script: CoreScript::from_bytes(vec![0x76, 0xa9]),
            nonce: 4,
            user_fee_increase: 1,
            signature_public_key_id: 3,
            signature: BinaryData::new(vec![8u8; 65]),
        };
        StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V0(v0))
    }

    #[test]
    fn test_name_returns_variant_names() {
        assert_eq!(sample_transfer_st().name(), "IdentityCreditTransfer");
        assert_eq!(sample_masternode_vote_st().name(), "MasternodeVote");
        assert_eq!(sample_withdrawal_st().name(), "IdentityCreditWithdrawal");
    }

    #[test]
    fn test_state_transition_type_matches_variant() {
        assert_eq!(
            sample_transfer_st().state_transition_type(),
            StateTransitionType::IdentityCreditTransfer
        );
        assert_eq!(
            sample_masternode_vote_st().state_transition_type(),
            StateTransitionType::MasternodeVote
        );
        assert_eq!(
            sample_withdrawal_st().state_transition_type(),
            StateTransitionType::IdentityCreditWithdrawal
        );
    }

    #[test]
    fn test_is_identity_signed_excludes_asset_lock_and_shielded() {
        assert!(sample_transfer_st().is_identity_signed());
        assert!(sample_masternode_vote_st().is_identity_signed());
        assert!(sample_withdrawal_st().is_identity_signed());
    }

    #[test]
    fn test_signature_accessor() {
        let st = sample_transfer_st();
        let sig = st.signature().expect("transfer should expose signature");
        assert_eq!(sig.len(), 65);

        let st = sample_masternode_vote_st();
        let sig = st.signature().expect("masternode vote has signature");
        assert_eq!(sig.as_slice(), &[9u8; 10]);
    }

    #[test]
    fn test_owner_id_accessor() {
        let transfer = sample_transfer_st();
        assert_eq!(transfer.owner_id(), Some(Identifier::from([1u8; 32])));

        let vote = sample_masternode_vote_st();
        assert_eq!(vote.owner_id(), Some(Identifier::from([4u8; 32])));

        let withdraw = sample_withdrawal_st();
        assert_eq!(withdraw.owner_id(), Some(Identifier::from([5u8; 32])));
    }

    #[test]
    fn test_signature_public_key_id_accessor() {
        assert_eq!(sample_transfer_st().signature_public_key_id(), Some(11));
        assert_eq!(
            sample_masternode_vote_st().signature_public_key_id(),
            Some(5)
        );
        assert_eq!(sample_withdrawal_st().signature_public_key_id(), Some(3));
    }

    #[test]
    fn test_user_fee_increase_for_various_variants() {
        // Transfer exposes its internal value.
        assert_eq!(sample_transfer_st().user_fee_increase(), 3);
        // Masternode vote returns 0 unconditionally.
        assert_eq!(sample_masternode_vote_st().user_fee_increase(), 0);
        // Withdrawal exposes its internal value.
        assert_eq!(sample_withdrawal_st().user_fee_increase(), 1);
    }

    #[test]
    fn test_set_signature_returns_true_for_supported() {
        let mut st = sample_transfer_st();
        let ok = st.set_signature(BinaryData::new(vec![0xaa; 65]));
        assert!(ok);
        assert_eq!(st.signature().unwrap().as_slice(), &[0xaa; 65]);
    }

    #[test]
    fn test_set_user_fee_increase_updates_value() {
        let mut st = sample_transfer_st();
        st.set_user_fee_increase(42);
        assert_eq!(st.user_fee_increase(), 42);

        // Masternode vote ignores the setter (documented no-op) — still reads 0.
        let mut vote = sample_masternode_vote_st();
        vote.set_user_fee_increase(99);
        assert_eq!(vote.user_fee_increase(), 0);
    }

    #[test]
    fn test_set_signature_public_key_id() {
        let mut st = sample_transfer_st();
        st.set_signature_public_key_id(1234);
        assert_eq!(st.signature_public_key_id(), Some(1234));
    }

    #[test]
    fn test_required_number_of_private_keys_default() {
        // Non asset-lock transitions always require 1 key.
        assert_eq!(sample_transfer_st().required_number_of_private_keys(), 1);
        assert_eq!(
            sample_masternode_vote_st().required_number_of_private_keys(),
            1
        );
        assert_eq!(sample_withdrawal_st().required_number_of_private_keys(), 1);
    }

    #[test]
    fn test_inputs_none_for_legacy_variants() {
        // All these variants have no PlatformAddress inputs.
        assert!(sample_transfer_st().inputs().is_none());
        assert!(sample_masternode_vote_st().inputs().is_none());
        assert!(sample_withdrawal_st().inputs().is_none());
    }

    #[test]
    fn test_active_version_range_legacy_transitions() {
        // These all report ALL_VERSIONS per the mod.rs table.
        assert_eq!(sample_transfer_st().active_version_range(), ALL_VERSIONS);
        assert_eq!(
            sample_masternode_vote_st().active_version_range(),
            ALL_VERSIONS
        );
        assert_eq!(sample_withdrawal_st().active_version_range(), ALL_VERSIONS);
    }

    /// Both vote kinds can name a yes/no poll: a yes/no vote, and a resource vote (which
    /// protocol version 15 refuses as naming no contested poll). Before 15 neither decodes, so
    /// the masternode vote validators selected there never meet a yes/no poll.
    #[test]
    fn should_make_a_masternode_vote_on_a_yes_no_poll_active_from_protocol_version_15() {
        use crate::serialization::PlatformSerializable;
        use crate::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
        use crate::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
        use crate::voting::vote_polls::yes_no_vote_poll::{
            YesNoMinimumVotingPower, YesNoVotePoll, YesNoVotePollPurpose,
        };
        use crate::voting::votes::resource_vote::v0::ResourceVoteV0;
        use crate::voting::votes::resource_vote::ResourceVote;
        use crate::voting::votes::yes_no_vote::v0::YesNoVoteV0;
        use crate::voting::votes::yes_no_vote::YesNoVote;

        let vote_poll = YesNoVotePoll {
            purpose: YesNoVotePollPurpose::DecisionProposal {
                document_id: Identifier::from([7u8; 32]),
            },
            supermajority_numerator: 2,
            supermajority_denominator: 3,
            minimum_voting_power: YesNoMinimumVotingPower::Absolute { voting_power: 400 },
        };
        let votes = [
            Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
                vote_poll_id: vote_poll
                    .unique_id(PlatformVersion::latest())
                    .expect("poll id"),
                vote_choice: YesNoAbstainVoteChoice::Yes,
            })),
            Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
                vote_poll: VotePoll::YesNoVotePoll(vote_poll),
                resource_vote_choice: ResourceVoteChoice::Abstain,
            })),
        ];
        let version_14 = PlatformVersion::get(14).expect("protocol version 14");
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");

        for vote in votes {
            let v0 = MasternodeVoteTransitionV0 {
                pro_tx_hash: Identifier::from([3u8; 32]),
                voter_identity_id: Identifier::from([4u8; 32]),
                vote,
                nonce: 2,
                signature_public_key_id: 5,
                signature: BinaryData::new(vec![9u8; 10]),
            };
            let state_transition =
                StateTransition::MasternodeVote(MasternodeVoteTransition::V0(v0));
            assert_eq!(
                state_transition.active_version_range(),
                YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
            );

            let bytes = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize the vote");
            assert!(matches!(
                StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_14),
                Err(ProtocolError::StateTransitionError(
                    StateTransitionIsNotActiveError { .. }
                ))
            ));
            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15)
                    .expect("expected the vote to be active at 15"),
                state_transition
            );
        }
    }

    #[test]
    fn should_admit_a_vote_on_a_switch_from_the_version_the_switch_exists_in() {
        use crate::voting::votes::emergency_switch_vote::EmergencySwitchVote;

        for switch in [
            EmergencySwitch::StopTransfersToCore,
            EmergencySwitch::SmartContracts,
        ] {
            let transition = StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                MasternodeVoteTransitionV0 {
                    pro_tx_hash: Default::default(),
                    voter_identity_id: Default::default(),
                    vote: Vote::EmergencySwitchVote(EmergencySwitchVote::new(switch, true)),
                    nonce: 1,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
            ));
            for protocol_version in 1..=LATEST_VERSION {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected the version");
                assert_eq!(
                    transition
                        .active_version_range()
                        .contains(&protocol_version),
                    switch
                        .exists(platform_version)
                        .expect("expected the switches"),
                    "{switch:?} in protocol version {protocol_version}"
                );
            }
        }
    }

    /// A vote on an emergency switch does not decode before protocol version 16, so the
    /// masternode vote validators selected before it never meet one.
    #[test]
    fn should_make_a_masternode_vote_on_an_emergency_switch_active_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::voting::votes::emergency_switch_vote::EmergencySwitchVote;

        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let version_16 = PlatformVersion::get(16).expect("protocol version 16");
        let state_transition = StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
            MasternodeVoteTransitionV0 {
                pro_tx_hash: Identifier::from([3u8; 32]),
                voter_identity_id: Identifier::from([4u8; 32]),
                vote: Vote::EmergencySwitchVote(EmergencySwitchVote::new(
                    EmergencySwitch::StopTransfersToCore,
                    true,
                )),
                nonce: 2,
                signature_public_key_id: 5,
                signature: BinaryData::new(vec![9u8; 10]),
            },
        ));
        assert_eq!(
            state_transition.active_version_range(),
            EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );

        let bytes = state_transition
            .serialize_to_bytes()
            .expect("expected to serialize the vote");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected the vote to be active at 16"),
            state_transition
        );
    }

    #[test]
    fn test_unique_identifiers_non_empty() {
        let ids = sample_transfer_st().unique_identifiers();
        assert_eq!(ids.len(), 1);
        assert!(!ids[0].is_empty());
    }

    #[test]
    fn test_required_asset_lock_balance_rejects_non_asset_lock() {
        let platform_version = PlatformVersion::latest();
        let st = sample_transfer_st();
        let err = st
            .required_asset_lock_balance_for_processing_start(platform_version)
            .expect_err("credit transfer is not an asset lock state transition");
        match err {
            ProtocolError::CorruptedCodeExecution(msg) => {
                assert!(
                    msg.contains("is not an asset lock transaction"),
                    "unexpected error message: {msg}"
                );
            }
            other => panic!("expected CorruptedCodeExecution, got {other:?}"),
        }
    }

    #[test]
    fn test_security_level_requirement_for_transfer() {
        // IdentityCreditTransfer requires CRITICAL at TRANSFER purpose.
        let st = sample_transfer_st();
        let levels = st
            .security_level_requirement(Purpose::TRANSFER)
            .expect("transfer state transition should return a requirement");
        assert_eq!(levels, vec![SecurityLevel::CRITICAL]);
    }

    #[test]
    fn test_purpose_requirement_for_transfer() {
        let st = sample_transfer_st();
        let purposes = st
            .purpose_requirement()
            .expect("transfer state transition should have a purpose");
        assert_eq!(purposes, vec![Purpose::TRANSFER]);
    }

    #[test]
    fn test_optional_asset_lock_proof_none_for_transfer() {
        let st = sample_transfer_st();
        assert!(st.optional_asset_lock_proof().is_none());
    }

    // -----------------------------------------------------------------------
    // Enum construction: From<V0 / outer enum> → StateTransition
    // -----------------------------------------------------------------------

    #[test]
    fn test_from_outer_enum_into_state_transition() {
        let outer: IdentityCreditTransferTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default());
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::IdentityCreditTransfer(_)));
    }

    #[test]
    fn test_from_masternode_vote_outer_into_state_transition() {
        let outer: MasternodeVoteTransition =
            MasternodeVoteTransition::V0(MasternodeVoteTransitionV0::default());
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::MasternodeVote(_)));
    }

    // -----------------------------------------------------------------------
    // Serialization round-trip: platform serialize / deserialize via enum.
    // Exercises the top-level `StateTransition` (de)serialize glue.
    // -----------------------------------------------------------------------

    #[test]
    fn test_state_transition_platform_serialize_roundtrip() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
        let original = sample_transfer_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize should succeed");
        let restored = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            .expect("deserialize should succeed");
        assert_eq!(original, restored);
    }

    #[test]
    fn test_deserialize_from_bytes_in_version_succeeds_for_latest() {
        use crate::serialization::PlatformSerializable;
        let original = sample_transfer_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize succeeds");
        let restored = StateTransition::deserialize_from_bytes_untrusted_in_version(
            &bytes,
            PlatformVersion::latest(),
        )
        .expect("deserialize_from_bytes_in_version should succeed");
        assert_eq!(original, restored);
    }

    #[test]
    fn should_refuse_bytes_after_the_transition_only_in_the_exact_in_version_decoder() {
        use crate::serialization::PlatformSerializable;
        let original = sample_transfer_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize succeeds");
        let platform_version = PlatformVersion::latest();

        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &bytes,
                platform_version
            )
            .expect("the exact bytes decode"),
            original
        );

        for left_over in [1usize, 100] {
            let mut padded = bytes.clone();
            padded.extend(std::iter::repeat_n(0xAB, left_over));

            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted_in_version(
                    &padded,
                    platform_version
                )
                .expect("the loose decoder ignores the suffix"),
                original
            );
            match StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &padded,
                platform_version,
            ) {
                Err(ProtocolError::PlatformDeserializationError(message)) => assert!(
                    message.contains(&format!("{left_over} bytes left over")),
                    "unexpected message: {message}"
                ),
                other => panic!("expected a deserialization error, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_transaction_id_is_deterministic() {
        let st = sample_transfer_st();
        let a = st.transaction_id().expect("hash should succeed");
        let b = st.transaction_id().expect("hash should succeed");
        assert_eq!(a, b);
        assert_eq!(a.len(), 32);
    }

    #[test]
    fn test_transaction_id_changes_on_signature_change() {
        let mut st = sample_transfer_st();
        let before = st.transaction_id().expect("hash should succeed");
        st.set_signature(BinaryData::new(vec![0xbb; 65]));
        let after = st.transaction_id().expect("hash should succeed");
        // Different signatures produce a different serialized form.
        assert_ne!(before, after);
    }

    #[test]
    fn test_clone_preserves_inner_state() {
        let st = sample_transfer_st();
        let cloned = st.clone();
        assert_eq!(st, cloned);
    }

    // -----------------------------------------------------------------------
    // Additional coverage: enum arms that weren't previously exercised.
    //
    // The tests below intentionally target variants the earlier tests did not
    // touch (DataContractCreate, DataContractUpdate, Batch, IdentityCreate,
    // IdentityTopUp, IdentityUpdate, shielded / address variants) to cover
    // the remaining match-arm branches in accessor / mutator / classification
    // methods.
    // -----------------------------------------------------------------------

    use crate::data_contract::serialized_version::DataContractInSerializationFormat;
    use crate::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use crate::state_transition::batch_transition::document_delete_transition::{
        DocumentDeleteTransition, DocumentDeleteTransitionV0,
    };
    use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
    use crate::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV0,
        DataContractCreateTransitionV1,
    };
    use crate::state_transition::data_contract_update_transition::{
        DataContractUpdateTransition, DataContractUpdateTransitionV0,
    };
    use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use crate::state_transition::identity_create_transition::IdentityCreateTransition;
    use crate::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
    use crate::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use crate::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use crate::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
    use crate::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
    use crate::state_transition::unshield_transition::v0::UnshieldTransitionV0;
    use crate::state_transition::unshield_transition::UnshieldTransition;

    /// Build a DataContractInSerializationFormat from a crate-private v0
    /// constructor via the public TryFromPlatformVersioned impl and DataContract V1.
    fn sample_data_contract_in_serialization_format() -> DataContractInSerializationFormat {
        use platform_version::TryIntoPlatformVersioned;

        sample_data_contract()
            .try_into_platform_versioned(PlatformVersion::latest())
            .expect("expected to serialize a trivial contract")
    }

    use crate::data_contract::DataContract;

    /// A trivial contract with no document type.
    fn sample_data_contract() -> DataContract {
        use crate::data_contract::config::v0::DataContractConfigV0;
        use crate::data_contract::config::DataContractConfig;
        use crate::data_contract::v1::DataContractV1;
        use std::collections::BTreeMap;

        DataContract::V1(DataContractV1 {
            id: Identifier::from([9u8; 32]),
            version: 1,
            owner_id: Identifier::from([7u8; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::V0(DataContractConfigV0 {
                can_be_deleted: false,
                readonly: false,
                keeps_history: false,
                documents_keep_history_contract_default: false,
                documents_mutable_contract_default: false,
                documents_can_be_deleted_contract_default: false,
                requires_identity_encryption_bounded_key: None,
                requires_identity_decryption_bounded_key: None,
            }),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: Vec::new(),
            description: None,
        })
    }

    fn sample_data_contract_create_st() -> StateTransition {
        StateTransition::DataContractCreate(DataContractCreateTransition::V0(
            DataContractCreateTransitionV0 {
                data_contract: sample_data_contract_in_serialization_format(),
                identity_nonce: 1,
                user_fee_increase: 5,
                signature_public_key_id: 2,
                signature: BinaryData::new(vec![0xAB; 65]),
            },
        ))
    }

    fn sample_data_contract_create_v1_st() -> StateTransition {
        StateTransition::DataContractCreate(DataContractCreateTransition::V1(
            DataContractCreateTransitionV1 {
                data_contract: sample_data_contract_in_serialization_format(),
                identity_nonce: 1,
                contract_group: None,
                contract_group_memberships: vec![],
                user_fee_increase: 5,
                signature_public_key_id: 2,
                signature: BinaryData::new(vec![0xAB; 65]),
            },
        ))
    }

    fn sample_data_contract_update_st() -> StateTransition {
        StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
            DataContractUpdateTransitionV0 {
                identity_contract_nonce: 4,
                data_contract: sample_data_contract_in_serialization_format(),
                user_fee_increase: 9,
                signature_public_key_id: 6,
                signature: BinaryData::new(vec![0xCD; 65]),
            },
        ))
    }

    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_refuse_only_a_contract_bound_authentication_key_for_a_non_batch_transition() {
        use crate::consensus::signature::ContractBoundedKeyNonBatchError;
        use crate::identity::contract_bounds::ContractBounds;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use strum::IntoEnumIterator;

        let every_bounds = [
            None,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([2; 32]),
            }),
            Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from([2; 32]),
                document_type_name: "preorder".to_string(),
            }),
            Some(ContractBounds::ContractGroup {
                id: Identifier::from([3; 32]),
            }),
        ];
        let transfer = sample_transfer_st();
        for purpose in Purpose::iter() {
            for contract_bounds in &every_bounds {
                let key: IdentityPublicKey = IdentityPublicKeyV0 {
                    id: 7,
                    purpose,
                    contract_bounds: contract_bounds.clone(),
                    ..Default::default()
                }
                .into();
                let expected = purpose != Purpose::AUTHENTICATION || contract_bounds.is_none();
                assert_eq!(
                    key.can_sign_non_batch(),
                    expected,
                    "{purpose:?} {contract_bounds:?}"
                );
                match transfer.verify_identity_key_bounds(&key) {
                    Ok(()) => assert!(expected, "{purpose:?} {contract_bounds:?}"),
                    Err(ProtocolError::ConsensusError(error)) => {
                        assert!(!expected, "{purpose:?} {contract_bounds:?}");
                        assert_eq!(*error, ContractBoundedKeyNonBatchError::new(7).into());
                    }
                    Err(other) => panic!("{purpose:?} {contract_bounds:?}: {other:?}"),
                }
            }
        }
    }

    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_let_a_contract_bound_authentication_key_sign_only_a_call_of_its_contract() {
        use crate::identity::contract_bounds::ContractBounds;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use crate::smart_contract::action::{ContractDeposit, ContractMethodCall};
        use crate::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;

        let contract_id = Identifier::from([2; 32]);
        let transition = |action| {
            let transition: SmartContractTransition = SmartContractTransitionV0 {
                data_contract_id: contract_id,
                owner_id: Default::default(),
                identity_contract_nonce: 1,
                action,
                user_fee_increase: 0,
                signature_public_key_id: 7,
                signature: Default::default(),
            }
            .into();
            StateTransition::from(transition)
        };
        let call = transition(SmartContractAction::Call(ContractMethodCall {
            method: "count.add".to_string(),
            version: None,
            arguments: Default::default(),
            deposits: vec![],
            rights: vec![],
            max_units: 1,
            max_fee: 1,
        }));
        let deposit = transition(SmartContractAction::Deposit(ContractDeposit {
            bucket: "main".to_string(),
            amounts: vec![],
        }));
        let refusal = |transition: &StateTransition, bounds: ContractBounds| {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: 7,
                purpose: Purpose::AUTHENTICATION,
                contract_bounds: Some(bounds),
                ..Default::default()
            }
            .into();
            match transition.verify_identity_key_bounds(&key) {
                Ok(()) => None,
                Err(ProtocolError::ConsensusError(error)) => Some(*error),
                Err(other) => panic!("expected a refusal, got {other:?}"),
            }
        };

        for allowed in [
            ContractBounds::SingleContract { id: contract_id },
            // Platform reads whether the group holds the contract.
            ContractBounds::ContractGroup {
                id: Identifier::from([3; 32]),
            },
        ] {
            assert_eq!(refusal(&call, allowed.clone()), None);
            assert_eq!(
                refusal(&deposit, allowed),
                Some(ContractBoundedKeyNonBatchError::new(7).into())
            );
        }
        for denied in [
            ContractBounds::SingleContract {
                id: Identifier::from([3; 32]),
            },
            ContractBounds::SingleContractDocumentType {
                id: contract_id,
                document_type_name: "preorder".to_string(),
            },
        ] {
            assert_eq!(
                refusal(&call, denied),
                Some(ContractBoundedKeyOutOfBoundsError::new(7).into())
            );
        }
    }

    #[cfg(all(feature = "state-transition-signing", feature = "bls-signatures"))]
    #[test]
    fn should_enforce_contract_bounds_before_private_key_signing() {
        use crate::consensus::signature::{
            ContractBoundedKeyNonBatchError, ContractBoundedKeyOutOfBoundsError,
        };
        use crate::identity::contract_bounds::ContractBounds;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let private_key = [1; 32];
        let bls = crate::bls::native_bls::NativeBlsModule;
        // `sample_batch_st_with_delete` deletes a "preorder" document of contract [2; 32].
        let mut key = IdentityPublicKeyV0 {
            id: 7,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_SECP256K1,
            data: get_compressed_public_ec_key(&private_key)
                .unwrap()
                .to_vec()
                .into(),
            contract_bounds: Some(ContractBounds::SingleContract {
                id: Identifier::from([2; 32]),
            }),
            ..Default::default()
        };
        sample_batch_st_with_delete()
            .sign(&key.clone().into(), &private_key, &bls)
            .expect("a batch inside the bounds must sign");
        key.contract_bounds = Some(ContractBounds::SingleContractDocumentType {
            id: Identifier::from([2; 32]),
            document_type_name: "preorder".to_string(),
        });
        sample_batch_st_with_delete()
            .sign(&key.clone().into(), &private_key, &bls)
            .expect("a batch of the bound document type must sign");

        let err = sample_transfer_st()
            .sign(&key.clone().into(), &private_key, &bls)
            .unwrap_err();
        assert!(matches!(err, ProtocolError::ConsensusError(error)
            if *error == ContractBoundedKeyNonBatchError::new(key.id).into()));

        for denied in [
            ContractBounds::SingleContract {
                id: Identifier::from([3; 32]),
            },
            ContractBounds::SingleContractDocumentType {
                id: Identifier::from([2; 32]),
                document_type_name: "other".to_string(),
            },
        ] {
            key.contract_bounds = Some(denied.clone());
            let mut transition = sample_batch_st_with_delete();
            let original = transition.clone();
            let err = transition
                .sign(&key.clone().into(), &private_key, &bls)
                .unwrap_err();
            assert!(
                matches!(err, ProtocolError::ConsensusError(error)
                if *error == ContractBoundedKeyOutOfBoundsError::new(key.id).into()),
                "{denied:?}"
            );
            assert_eq!(
                transition, original,
                "rejection must preserve the transition"
            );
        }

        key.contract_bounds = None;
        sample_batch_st_with_delete()
            .sign(&key.into(), &private_key, &bls)
            .expect("unbounded keys must still sign");
    }

    // Generation 1 of `verify_identity_signed_signature` (protocol version 14) refuses a
    // BLS12_381 signature that does not verify; generation 0 keeps accepting it for replay.
    #[cfg(all(feature = "state-transition-signing", feature = "bls-signatures"))]
    #[test]
    fn should_refuse_a_bls_signature_that_does_not_verify_from_protocol_version_14() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [7; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::BLS12_381,
            data: bls
                .private_key_to_public_key(&private_key)
                .expect("a valid BLS private key")
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");

        // The same transfer signed by another BLS key, and 96 bytes that are not a compressed
        // curve point
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 32], KeyType::BLS12_381, &bls)
            .expect("another key signs the transfer");
        let mut not_a_point = signed.clone();
        not_a_point.set_signature(BinaryData::new(vec![0; 96]));

        let latest = PlatformVersion::latest();
        let last_without_the_check = PlatformVersion::get(13).expect("protocol version 13");
        for platform_version in [latest, last_without_the_check] {
            signed
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect("a signature by the key verifies");
        }

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (not_a_point, "not a curve point"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, latest)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(e)
                ) if e.message() == "BLS12_381 signature does not verify")),
                "{label}: {error:?}"
            );
            transition
                .verify_identity_signed_signature(&key, &bls, last_without_the_check)
                .expect("protocol version 13 replays as it ran");
        }
    }

    /// An ECDSA key the identity holds uncompressed (65 bytes) signs a transition with its
    /// private key, as the compressed key does, and another private key is refused.
    #[test]
    #[cfg(all(
        feature = "state-transition-signing",
        feature = "state-transition-validation"
    ))]
    fn should_sign_with_an_ecdsa_key_held_uncompressed() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dashcore::crypto::ecdsa::EcdsaSecretKey;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let point = EcdsaSecretKey::from_bytes(&private_key)
            .expect("a valid scalar")
            .public_key();
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_SECP256K1,
            data: point.to_uncompressed().to_vec().into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the uncompressed key signs the transfer");
        assert_eq!(signed.signature_public_key_id(), Some(11));
        assert!(matches!(
            sample_transfer_st().sign(&key, &[2; 32], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        // A secret of the wrong length gets the size error `check_private_key` gives too.
        assert!(matches!(
            sample_transfer_st().sign(&key, &[1; 31], &bls),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }

    // An ECDSA_HASH160 key is checked as `IdentityPublicKey::check_private_key` checks it, with
    // the same errors: a private key of the wrong length is a size error, one that is not the
    // key's (a valid scalar or not) is the wrong public key.
    #[test]
    #[cfg(all(
        feature = "state-transition-signing",
        feature = "state-transition-validation"
    ))]
    fn should_check_an_ecdsa_hash160_private_key_as_check_private_key_does() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use crate::util::hash::ripemd160_sha256;
        use dashcore::crypto::ecdsa::EcdsaSecretKey;
        use dashcore::Network;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let point = EcdsaSecretKey::from_bytes(&private_key)
            .expect("a valid scalar")
            .public_key();
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_HASH160,
            data: ripemd160_sha256(point.to_compressed().as_slice())
                .to_vec()
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        assert_eq!(signed.signature_public_key_id(), Some(11));
        key.check_private_key(&private_key, Network::Testnet)
            .expect("the private key is the key's");

        // Another scalar, and 32 bytes above the curve order that are no scalar at all
        for not_the_keys in [[2; 32], [0xFF; 32]] {
            assert!(matches!(
                sample_transfer_st().sign(&key, &not_the_keys, &bls),
                Err(ProtocolError::InvalidSignaturePublicKeyError(_))
            ));
            assert!(matches!(
                key.check_private_key(&not_the_keys, Network::Testnet),
                Err(ProtocolError::InvalidSignaturePublicKeyError(_))
            ));
        }
        assert!(matches!(
            sample_transfer_st().sign(&key, &[1; 31], &bls),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
        assert!(matches!(
            key.check_private_key(&[1; 31], Network::Testnet),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }

    // An ML_DSA_65 key signs the signable bytes themselves, and only its own signature over them
    // verifies. The private key is the 32 byte seed the key pair is expanded from.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ml_dsa_65_key_and_verify_only_its_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65,
            data: ml_dsa_65::public_key_from_seed(&private_key).into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        assert_eq!(
            signed.signature().expect("a signed transfer").len(),
            ml_dsa_65::SIGNATURE_SIZE
        );
        assert_eq!(signed.signature_public_key_id(), Some(11));

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        // The same transfer signed by another ML_DSA_65 key, a signature of the right size that
        // is not well formed, and a signature of the size an ECDSA key makes
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 32], KeyType::ML_DSA_65, &bls)
            .expect("another key signs the transfer");
        let mut not_well_formed = signed.clone();
        not_well_formed.set_signature(BinaryData::new(vec![0xff; ml_dsa_65::SIGNATURE_SIZE]));
        let mut of_ecdsa_size = signed.clone();
        of_ecdsa_size.set_signature(BinaryData::new(vec![1; 65]));

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (not_well_formed, "not well formed"),
            (of_ecdsa_size, "of the size of an ECDSA signature"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // A private key that is not the key's own is refused before anything is signed.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 32], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
    }

    // An ML_DSA_44 key signs the signable bytes themselves, and only its own signature over them
    // verifies: not that of another ML_DSA_44 key, and not that of the ML_DSA_65 key the same
    // seed expands into. The private key is the 32 byte seed the key pair is expanded from.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ml_dsa_44_key_and_verify_only_its_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_44,
            data: ml_dsa_44::public_key_from_seed(&private_key).into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        assert_eq!(
            signed.signature().expect("a signed transfer").len(),
            ml_dsa_44::SIGNATURE_SIZE
        );
        assert_eq!(signed.signature_public_key_id(), Some(11));

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        // The same transfer signed by another ML_DSA_44 key, by the ML_DSA_65 key of the same
        // seed, a signature of the right size that is not well formed, and a signature of the
        // size an ECDSA key makes
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 32], KeyType::ML_DSA_44, &bls)
            .expect("another key signs the transfer");
        let mut by_the_ml_dsa_65_key_of_the_seed = signed.clone();
        by_the_ml_dsa_65_key_of_the_seed
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65, &bls)
            .expect("the ML_DSA_65 key of the seed signs the transfer");
        let mut not_well_formed = signed.clone();
        not_well_formed.set_signature(BinaryData::new(vec![0xff; ml_dsa_44::SIGNATURE_SIZE]));
        let mut of_ecdsa_size = signed.clone();
        of_ecdsa_size.set_signature(BinaryData::new(vec![1; 65]));

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (
                by_the_ml_dsa_65_key_of_the_seed,
                "signed by the ML_DSA_65 key of the same seed",
            ),
            (not_well_formed, "not well formed"),
            (of_ecdsa_size, "of the size of an ECDSA signature"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // The signature does not verify under the ML_DSA_65 key of the same seed either.
        let ml_dsa_65_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65,
            data: ml_dsa_65::public_key_from_seed(&private_key).into(),
            ..Default::default()
        }
        .into();
        assert!(signed
            .verify_identity_signed_signature(&ml_dsa_65_key, &bls, platform_version)
            .is_err());

        // A private key that is not the key's own is refused before anything is signed, and so
        // is one that is not a 32 byte seed.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 32], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        assert!(matches!(
            unsigned.sign(&key, &[1; 31], &bls),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }

    // An SLH_DSA_SHA2_128S key signs the signable bytes themselves, and only its own signature
    // over them verifies. The private key is the 32 byte seed the key pair is generated from.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_slh_dsa_sha2_128s_key_and_verify_only_its_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::SLH_DSA_SHA2_128S,
            data: slh_dsa_sha2_128s::public_key_from_seed(&private_key).into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        assert_eq!(
            signed.signature().expect("a signed transfer").len(),
            slh_dsa_sha2_128s::SIGNATURE_SIZE
        );
        assert_eq!(signed.signature_public_key_id(), Some(11));

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        // The same transfer signed by another SLH_DSA_SHA2_128S key, a signature of the right
        // size that the key did not make, and signatures of the sizes an ML_DSA_65 key and an
        // ECDSA key make
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 32], KeyType::SLH_DSA_SHA2_128S, &bls)
            .expect("another key signs the transfer");
        let mut not_made_by_a_key = signed.clone();
        not_made_by_a_key.set_signature(BinaryData::new(vec![
            0xff;
            slh_dsa_sha2_128s::SIGNATURE_SIZE
        ]));
        let mut of_ml_dsa_65_size = signed.clone();
        of_ml_dsa_65_size.set_signature(BinaryData::new(vec![1; ml_dsa_65::SIGNATURE_SIZE]));
        let mut of_ecdsa_size = signed.clone();
        of_ecdsa_size.set_signature(BinaryData::new(vec![1; 65]));

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (not_made_by_a_key, "not made by a key"),
            (of_ml_dsa_65_size, "of the size of an ML_DSA_65 signature"),
            (of_ecdsa_size, "of the size of an ECDSA signature"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // A private key that is not the key's own is refused before anything is signed.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 32], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
    }

    // An ML_DSA_65_ECDSA_P384 key signs the signable bytes with both halves, and only its own
    // composite signature over them verifies: neither half alone, nor the halves of another key.
    // The private key is the 32 byte seed followed by the 48 byte scalar.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ml_dsa_65_ecdsa_p384_key_and_verify_only_its_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 12,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            data: ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key")
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        let signature = signed.signature().expect("a signed transfer").to_vec();
        assert_eq!(signature.len(), ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE);
        assert_eq!(signed.signature_public_key_id(), Some(12));

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        // The same transfer signed by another key of the type; this key's ML-DSA-65 half with
        // the other key's P-384 half, and the other way round; a signature of the right size no
        // key made; and the signatures each half's own key type makes alone.
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 80], KeyType::ML_DSA_65_ECDSA_P384, &bls)
            .expect("another key signs the transfer");
        let other = by_another_key.signature().expect("signed").to_vec();
        let mut ml_dsa_65_half_only = signed.clone();
        ml_dsa_65_half_only.set_signature(BinaryData::new(
            [
                &signature[..ml_dsa_65::SIGNATURE_SIZE],
                &other[ml_dsa_65::SIGNATURE_SIZE..],
            ]
            .concat(),
        ));
        let mut p384_half_only = signed.clone();
        p384_half_only.set_signature(BinaryData::new(
            [
                &other[..ml_dsa_65::SIGNATURE_SIZE],
                &signature[ml_dsa_65::SIGNATURE_SIZE..],
            ]
            .concat(),
        ));
        let mut not_made_by_a_key = signed.clone();
        not_made_by_a_key.set_signature(BinaryData::new(vec![
            0x11;
            ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE
        ]));
        let mut of_ml_dsa_65_size = signed.clone();
        of_ml_dsa_65_size.set_signature(BinaryData::new(
            signature[..ml_dsa_65::SIGNATURE_SIZE].to_vec(),
        ));
        let mut of_ecdsa_p384_size = signed.clone();
        of_ecdsa_p384_size.set_signature(BinaryData::new(
            signature[ml_dsa_65::SIGNATURE_SIZE..].to_vec(),
        ));

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (ml_dsa_65_half_only, "only the ML-DSA-65 half is the key's"),
            (p384_half_only, "only the P-384 half is the key's"),
            (not_made_by_a_key, "not made by a key"),
            (of_ml_dsa_65_size, "the ML-DSA-65 half alone"),
            (of_ecdsa_p384_size, "the P-384 half alone"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // A private key that is not the key's own is refused before anything is signed, and so
        // is one of another size.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 80], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        assert!(matches!(
            unsigned.sign(&key, &[1; 48], &bls),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 48
            })
        ));
    }

    // The chain the legacy JavaScript SDK signs a withdrawal through with a composite key its
    // wallet derives: the key derived from the mnemonic (wasm-dpp's
    // `deriveHardenedIdentityPrivateKey`), its public key data (`publicKeyDataFromPrivateKey`),
    // and the transition signed with the key (`StateTransition.sign`). The signature verifies
    // under the key; the key at another slot is refused before anything is signed.
    #[cfg(all(feature = "state-transition-signing", feature = "core_key_wallet"))]
    #[test]
    fn should_sign_a_withdrawal_with_the_composite_key_a_wallet_derives() {
        use crate::dashcore::Network;
        use crate::identity::identity_public_key::hardened_derivation::derive_hardened_identity_private_key;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use key_wallet::Mnemonic;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let seed = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("valid mnemonic")
        .to_seed("");
        let derive = |key_index| {
            derive_hardened_identity_private_key(
                &seed,
                Network::Testnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                0,
                key_index,
            )
            .expect("the wallet derives the composite key")
        };
        let private_key = derive(3);
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            data: KeyType::ML_DSA_65_ECDSA_P384
                .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                .expect("the composite public key")
                .into(),
            ..Default::default()
        }
        .into();

        let mut withdrawal = sample_withdrawal_st();
        withdrawal
            .sign(&key, &private_key, &bls)
            .expect("the derived key signs the withdrawal");
        assert_eq!(
            withdrawal.signature().expect("signed").len(),
            ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE
        );
        withdrawal
            .verify_identity_signed_signature(&key, &bls, PlatformVersion::latest())
            .expect("the signature verifies under the key");

        assert!(matches!(
            sample_withdrawal_st().sign(&key, &derive(4), &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
    }

    // An ECDSA_P384 key signs the SHA-384 of the signable bytes, and only its own signature
    // over them verifies, in the form with the lower `s`. The private key is the 48 byte
    // scalar.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ecdsa_p384_key_and_verify_only_its_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; ecdsa_p384::PRIVATE_KEY_SIZE];
        // A transfer key, as signing a transfer asks for one: this is about the signature, and
        // where an ECDSA_P384 key may be registered is decided where keys are added.
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_P384,
            data: ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key")
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        let signature = signed.signature().expect("a signed transfer").to_vec();
        assert_eq!(signature.len(), ecdsa_p384::SIGNATURE_SIZE);
        assert_eq!(signed.signature_public_key_id(), Some(11));

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        // The order of the curve, to turn the signature into its form with the upper `s`.
        let order = hex::decode(
            "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf\
             581a0db248b0a77aecec196accc52973",
        )
        .expect("expected hex");
        let mut upper_s = signature[..48].to_vec();
        let mut borrow = 0i16;
        let mut s_complement = vec![0u8; 48];
        for i in (0..48).rev() {
            let difference = order[i] as i16 - signature[48 + i] as i16 - borrow;
            borrow = (difference < 0) as i16;
            s_complement[i] = difference.rem_euclid(256) as u8;
        }
        upper_s.extend_from_slice(&s_complement);

        // The same transfer signed by another ECDSA_P384 key, the key's own signature in its
        // other form, a signature of the right size that the key did not make, and signatures
        // of the sizes an ECDSA_SECP256K1 key and an ML_DSA_65 key make.
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 48], KeyType::ECDSA_P384, &bls)
            .expect("another key signs the transfer");
        let mut with_the_upper_s = signed.clone();
        with_the_upper_s.set_signature(BinaryData::new(upper_s));
        let mut not_made_by_a_key = signed.clone();
        not_made_by_a_key.set_signature(BinaryData::new(vec![0x11; ecdsa_p384::SIGNATURE_SIZE]));
        let mut of_ecdsa_size = signed.clone();
        of_ecdsa_size.set_signature(BinaryData::new(vec![1; 65]));
        let mut of_ml_dsa_65_size = signed.clone();
        of_ml_dsa_65_size.set_signature(BinaryData::new(vec![1; ml_dsa_65::SIGNATURE_SIZE]));

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (with_the_upper_s, "the key's own signature with the upper s"),
            (not_made_by_a_key, "not made by a key"),
            (of_ecdsa_size, "of the size of an ECDSA_SECP256K1 signature"),
            (of_ml_dsa_65_size, "of the size of an ML_DSA_65 signature"),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // A private key that is not the key's own is refused before anything is signed, and so
        // is one of another size.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 48], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        assert!(matches!(
            unsigned.sign(&key, &[1; 32], &bls),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 48,
                got: 32
            })
        ));
    }

    // An ML_DSA_65_HASH256 key signs by putting its public key in front of the signature, as
    // the identity holds only the key's hash. The signature field must be exactly a key with
    // that hash followed by that key's signature over the signable bytes.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ml_dsa_65_hash256_key_and_verify_only_its_key_and_signature() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let public_key = ml_dsa_65::public_key_from_seed(&private_key);
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65_HASH256,
            data: ml_dsa_65::public_key_hash_from_seed(&private_key)
                .to_vec()
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");
        let signature = signed.signature().expect("a signed transfer").to_vec();
        assert_eq!(signature.len(), 5261);
        assert_eq!(signature.len(), ml_dsa_65::SIGNATURE_WITH_PUBLIC_KEY_SIZE);
        assert_eq!(signature[..ml_dsa_65::PUBLIC_KEY_SIZE], public_key);
        assert_eq!(signed.signature_public_key_id(), Some(11));

        // The part after the key is not the signature the ML_DSA_65 key of the same seed makes:
        // the hashed key signs under its own context string.
        let mut signed_by_the_full_key = sample_transfer_st();
        signed_by_the_full_key
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65, &bls)
            .expect("the full key signs the transfer");
        let signature_alone = signed_by_the_full_key
            .signature()
            .expect("a signed transfer")
            .to_vec();
        assert_eq!(signature_alone.len(), ml_dsa_65::SIGNATURE_SIZE);
        assert_ne!(signature[ml_dsa_65::PUBLIC_KEY_SIZE..], signature_alone);
        let mut full_key_signature_behind_the_key = public_key.clone();
        full_key_signature_behind_the_key.extend_from_slice(&signature_alone);

        let platform_version = PlatformVersion::latest();
        signed
            .verify_identity_signed_signature(&key, &bls, platform_version)
            .expect("a signature by the key verifies");

        let with_signature = |bytes: Vec<u8>| {
            let mut transition = signed.clone();
            transition.set_signature(BinaryData::new(bytes));
            transition
        };
        // Signed by another key pair, which carries its own public key
        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 32], KeyType::ML_DSA_65_HASH256, &bls)
            .expect("another key signs the transfer");
        // The right key in front of another key's signature
        let mut spliced = public_key.clone();
        spliced.extend_from_slice(
            &by_another_key
                .signature()
                .expect("a signed transfer")
                .as_slice()[ml_dsa_65::PUBLIC_KEY_SIZE..],
        );
        let mut altered = signature.clone();
        altered[ml_dsa_65::PUBLIC_KEY_SIZE + 100] ^= 0x01;
        let mut altered_key = signature.clone();
        altered_key[100] ^= 0x01;
        let mut one_byte_more = signature.clone();
        one_byte_more.push(0);

        for (transition, label) in [
            (by_another_key, "signed by another key"),
            (with_signature(spliced), "another key's signature"),
            (with_signature(altered), "an altered signature"),
            (with_signature(altered_key), "an altered public key"),
            (
                with_signature(signature_alone),
                "the full key's signature without the public key",
            ),
            (
                with_signature(full_key_signature_behind_the_key),
                "the full key's signature behind the public key",
            ),
            (
                with_signature(signature[ml_dsa_65::PUBLIC_KEY_SIZE..].to_vec()),
                "its own signature without the public key",
            ),
            (
                with_signature(public_key.clone()),
                "the public key without a signature",
            ),
            (
                with_signature(signature[1..].to_vec()),
                "one byte less than a key and a signature",
            ),
            (
                with_signature(one_byte_more),
                "one byte more than a key and a signature",
            ),
            (
                with_signature(vec![0xff; 5261]),
                "bytes of the right size that are no key of the hash",
            ),
            (
                with_signature(vec![1; 65]),
                "of the size of an ECDSA signature",
            ),
        ] {
            let error = transition
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // The other way round: the same key pair registered as an ML_DSA_65 key under the same
        // id does not take the hashed key's signature with the public key taken off. The id of
        // the signing key is not part of what is signed, so only the context string keeps a
        // signature with the key it was made for.
        let full_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65,
            data: public_key.clone().into(),
            ..Default::default()
        }
        .into();
        signed_by_the_full_key.set_signature_public_key_id(11);
        signed_by_the_full_key
            .verify_identity_signed_signature(&full_key, &bls, platform_version)
            .expect("the full key's own signature verifies");
        let error = with_signature(signature[ml_dsa_65::PUBLIC_KEY_SIZE..].to_vec())
            .verify_identity_signed_signature(&full_key, &bls, platform_version)
            .expect_err("the hashed key's signature under the full key");
        assert!(
            matches!(&error, ProtocolError::ConsensusError(consensus_error)
            if matches!(&**consensus_error, ConsensusError::SignatureError(
                SignatureError::InvalidStateTransitionSignatureError(_)
            ))),
            "{error:?}"
        );

        // A private key that is not the hashed key's own is refused before anything is signed.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&key, &[8; 32], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
    }

    // An ML_DSA_65_ECDSA_P384_HASH256 key signs by putting its composite public key in front of
    // the signature. The signature field must be exactly a key with the stored hash followed by
    // both halves of that key's signature over the signable bytes, made under the context string
    // of the hashed key type.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_sign_with_an_ml_dsa_65_ecdsa_p384_hash256_key_and_verify_only_its_key_and_signature()
    {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dashcore::Network;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let platform_version = PlatformVersion::latest();
        let hashed_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        let full_type = KeyType::ML_DSA_65_ECDSA_P384;
        let private_key = [1; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let public_key = ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
            .expect("expected a public key");
        // One key pair in both forms under one id: a transition does not sign the id either.
        let key_of_type = |key_type: KeyType| -> IdentityPublicKey {
            IdentityPublicKeyV0 {
                id: 14,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                key_type,
                data: key_type
                    .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                    .expect("expected key data")
                    .into(),
                ..Default::default()
            }
            .into()
        };
        let hashed_key = key_of_type(hashed_type);
        let full_key = key_of_type(full_type);

        let mut signed = sample_transfer_st();
        signed
            .sign(&hashed_key, &private_key, &bls)
            .expect("the hashed key signs the transfer");
        let signature = signed.signature().expect("a signed transfer").to_vec();
        assert_eq!(signature.len(), 5406);
        assert_eq!(
            signature[..ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE],
            public_key
        );
        assert_eq!(signed.signature_public_key_id(), Some(14));
        signed
            .verify_identity_signed_signature(&hashed_key, &bls, platform_version)
            .expect("a signature by the key verifies");

        let mut signed_by_the_full_key = sample_transfer_st();
        signed_by_the_full_key
            .sign(&full_key, &private_key, &bls)
            .expect("the full key signs the transfer");
        signed_by_the_full_key
            .verify_identity_signed_signature(&full_key, &bls, platform_version)
            .expect("the full key's own signature verifies");
        let full_signature = signed_by_the_full_key
            .signature()
            .expect("a signed transfer")
            .to_vec();

        let mut by_another_key = signed.clone();
        by_another_key
            .sign_by_private_key(&[8; 80], hashed_type, &bls)
            .expect("another key signs the transfer");
        let other = by_another_key.signature().expect("signed").to_vec();
        // The hashed ML-DSA-65 key of the same seed.
        let mut by_ml_dsa_65_hash256 = signed.clone();
        by_ml_dsa_65_hash256
            .sign_by_private_key(&private_key[..32], KeyType::ML_DSA_65_HASH256, &bls)
            .expect("the hashed ML-DSA-65 key signs the transfer");
        let by_ml_dsa_65_hash256 = by_ml_dsa_65_hash256.signature().expect("signed").to_vec();

        let key_end = ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE;
        let ml_dsa_end = key_end + ml_dsa_65::SIGNATURE_SIZE;
        let altered = |position: usize| {
            let mut bytes = signature.clone();
            bytes[position] ^= 0x01;
            bytes
        };
        for (key, bytes, label) in [
            (&hashed_key, other.clone(), "another key and its signature"),
            (
                &hashed_key,
                [&signature[..key_end], &other[key_end..]].concat(),
                "another key's signature",
            ),
            (
                &hashed_key,
                [&signature[..ml_dsa_end], &other[ml_dsa_end..]].concat(),
                "another key's P-384 half",
            ),
            (&hashed_key, altered(100), "an altered ML-DSA-65 key"),
            (&hashed_key, altered(key_end - 1), "an altered P-384 key"),
            (
                &hashed_key,
                altered(key_end + 100),
                "an altered ML-DSA-65 half",
            ),
            (
                &hashed_key,
                altered(ml_dsa_end + 10),
                "an altered P-384 half",
            ),
            (
                &hashed_key,
                full_signature.clone(),
                "the full key's signature without the public key",
            ),
            (
                &hashed_key,
                [&public_key[..], &full_signature].concat(),
                "the full key's signature behind the public key",
            ),
            (
                &hashed_key,
                by_ml_dsa_65_hash256,
                "the signature of the hashed ML-DSA-65 key",
            ),
            (
                &hashed_key,
                signature[key_end..].to_vec(),
                "its signature without the public key",
            ),
            (&hashed_key, public_key.clone(), "the public key alone"),
            (&hashed_key, signature[1..].to_vec(), "one byte less"),
            (
                &hashed_key,
                [&signature[..], &[0]].concat(),
                "one byte more",
            ),
            (&hashed_key, vec![0xff; 5406], "bytes that are no key"),
            // The other way round: the hashed key's signature is not one of the full key.
            (
                &full_key,
                signature[key_end..].to_vec(),
                "the hashed key's signature under the full key",
            ),
            (
                &full_key,
                signature.clone(),
                "the hashed key's whole field under the full key",
            ),
        ] {
            let mut transition = signed.clone();
            transition.set_signature(BinaryData::new(bytes));
            let error = transition
                .verify_identity_signed_signature(key, &bls, platform_version)
                .expect_err(label);
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                ))),
                "{label}: {error:?}"
            );
        }

        // A private key that is not the hashed key's own is refused before anything is signed.
        let mut unsigned = sample_transfer_st();
        assert!(matches!(
            unsigned.sign(&hashed_key, &[8; 80], &bls),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        assert!(matches!(
            unsigned.sign(&hashed_key, &[1; 32], &bls),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
    }

    // An ECDSA_SECP256K1 signature whose S is in the upper half of the curve order is refused at
    // every protocol version, as every released Platform refuses it. Its low-S twin, the
    // signature the key made, verifies.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_refuse_a_high_s_ecdsa_signature_at_every_protocol_version() {
        use crate::dashcore::hashes::hash160;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [1; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 11,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_SECP256K1,
            data: get_compressed_public_ec_key(&private_key)
                .expect("a valid ECDSA private key")
                .to_vec()
                .into(),
            ..Default::default()
        }
        .into();

        let mut signed = sample_transfer_st();
        signed
            .sign(&key, &private_key, &bls)
            .expect("the key signs the transfer");

        // S replaced by `n - S` and the recovery parity flipped.
        let mut high_s = signed
            .signature()
            .expect("a signed transfer")
            .as_slice()
            .to_vec();
        let s: [u8; 32] = high_s[33..].try_into().expect("a 65-byte signature");
        let negated = secp256k1::SecretKey::from_secret_bytes(s)
            .expect("S is a valid scalar")
            .negate();
        high_s[33..].copy_from_slice(&negated.to_secret_bytes());
        high_s[0] = 27 + ((high_s[0] - 27) ^ 1);
        // A real twin: key recovery, which takes any S, recovers the key from it.
        crate::dashcore::signer::verify_hash_signature(
            &double_sha(signed.signable_bytes().expect("signable bytes")),
            &high_s,
            hash160::Hash::hash(key.data().as_slice()).as_byte_array(),
        )
        .expect("key recovery accepts the high-S twin");
        let mut malleated = signed.clone();
        malleated.set_signature(BinaryData::new(high_s));

        let platform_versions = [
            PlatformVersion::get(13).expect("protocol version 13"),
            PlatformVersion::get(14).expect("protocol version 14"),
            PlatformVersion::latest(),
        ];
        for platform_version in platform_versions {
            signed
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect("the signature the key made verifies");
            let error = malleated
                .verify_identity_signed_signature(&key, &bls, platform_version)
                .expect_err("its high-S twin is refused");
            assert!(
                matches!(&error, ProtocolError::ConsensusError(consensus_error)
                if matches!(&**consensus_error, ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(e)
                ) if e.message() == "signature verification failed")),
                "protocol version {}: {error:?}",
                platform_version.protocol_version
            );
        }
    }

    // An ECDSA_HASH160 key is checked by recovering the public key, which takes any S and either
    // header form. From protocol version 15 (`verify_hash_signature` 1) the two twins a third
    // party can derive from a valid signature, the high-S one and the one whose header names an
    // uncompressed key, are refused; protocol version 14 keeps accepting them for replay.
    // Masternode votes, signed by an ECDSA_HASH160 VOTING key, take the same path.
    #[cfg(feature = "state-transition-signing")]
    #[test]
    fn should_refuse_an_ecdsa_hash160_signature_twin_from_protocol_version_15() {
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use crate::tests::utils::{high_s_twin, uncompressed_header_twin};
        use crate::util::hash::ripemd160_sha256;
        use secp256k1::{PublicKey as SecpPublicKey, SecretKey};

        let bls = crate::bls::native_bls::NativeBlsModule;
        let private_key = [0x21; 32];
        let public_key = SecpPublicKey::from_secret_key(
            &SecretKey::from_secret_bytes(private_key).expect("a valid ECDSA private key"),
        );
        let key_hash = ripemd160_sha256(&public_key.serialize());

        let latest = PlatformVersion::latest();
        let last_without_the_check = PlatformVersion::get(14).expect("protocol version 14");

        for (transition, key_id, purpose, label) in [
            (sample_transfer_st(), 11, Purpose::TRANSFER, "transfer"),
            (
                sample_masternode_vote_st(),
                5,
                Purpose::VOTING,
                "masternode vote",
            ),
        ] {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: key_id,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ECDSA_HASH160,
                data: key_hash.to_vec().into(),
                ..Default::default()
            }
            .into();

            let mut signed = transition;
            signed
                .sign_by_private_key(&private_key, KeyType::ECDSA_HASH160, &bls)
                .expect("the key signs");
            let signature = signed.signature().expect("signed").to_vec();

            for platform_version in [latest, last_without_the_check] {
                signed
                    .verify_identity_signed_signature(&key, &bls, platform_version)
                    .unwrap_or_else(|e| {
                        panic!(
                            "{label}: the low-S signature verifies at protocol version {}: {e:?}",
                            platform_version.protocol_version
                        )
                    });
            }
            for (twin, twin_label) in [
                (high_s_twin(&signature), "high-S twin"),
                (
                    uncompressed_header_twin(&signature),
                    "uncompressed header twin",
                ),
            ] {
                let mut malleated = signed.clone();
                malleated.set_signature(BinaryData::new(twin));
                malleated
                    .verify_identity_signed_signature(&key, &bls, last_without_the_check)
                    .unwrap_or_else(|e| {
                        panic!("{label}: protocol version 14 accepts the {twin_label}: {e:?}")
                    });
                let error = malleated
                    .verify_identity_signed_signature(&key, &bls, latest)
                    .expect_err("the twin is refused");
                assert!(
                    matches!(&error, ProtocolError::ConsensusError(consensus_error)
                    if matches!(&**consensus_error, ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    ))),
                    "{label}, {twin_label}: {error:?}"
                );
            }
        }
    }

    fn sample_batch_st_with_delete() -> StateTransition {
        let base = DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from([1u8; 32]),
            identity_contract_nonce: 3,
            document_type_name: "preorder".to_string(),
            data_contract_id: Identifier::from([2u8; 32]),
        });
        let delete =
            DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base,
            }));
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: Identifier::from([8u8; 32]),
            transitions: vec![delete],
            user_fee_increase: 2,
            signature_public_key_id: 7,
            signature: BinaryData::new(vec![0xEE; 65]),
        }))
    }

    fn sample_batch_st_with_base(base: DocumentBaseTransition) -> StateTransition {
        let delete =
            DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base,
            }));
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: Identifier::from([8u8; 32]),
            transitions: vec![delete],
            user_fee_increase: 2,
            signature_public_key_id: 7,
            signature: BinaryData::new(vec![0xEE; 65]),
        }))
    }

    /// A config carrying shared roles (version 3) serves document permissions, which protocol
    /// version 16 admits. A transition carries it there in format version 3, the format a
    /// transition carries from that version, so it is active from 16. Formats 0 and 1 carrying
    /// one are active at no protocol version: those formats are active only below 16, where no
    /// binary decodes the config.
    #[test]
    fn should_activate_a_contract_transition_carrying_a_config_with_shared_roles_from_protocol_version_16_in_format_3(
    ) {
        use crate::data_contract::config::role::ContractRole;
        use crate::data_contract::config::v3::DataContractConfigV3;
        use crate::serialization::PlatformSerializable;
        use crate::version::TryIntoPlatformVersioned;
        let config = DataContractConfig::V3(DataContractConfigV3 {
            roles: [(
                "member".to_string(),
                platform_value::from_value::<ContractRole>(platform_value::platform_value!({
                    "$formatVersion": "0",
                    "documentType": "member",
                    "findBy": { "identityId": "." }
                }))
                .expect("the role reads"),
            )]
            .into(),
            ..DataContractConfigV3::default()
        });
        let carried: DataContractInSerializationFormat = sample_data_contract()
            .try_into_platform_versioned(PlatformVersion::latest())
            .expect("expected the contract to convert");
        let DataContractInSerializationFormat::V1(mut in_format_1) = carried else {
            panic!("the latest version writes the value form of a contract in format 1");
        };
        in_format_1.config = config.clone();
        // A contract without document types holds no schema: the latest version stores it, as
        // a transition carries it, as its typed definitions, format version 3
        let Ok(DataContractInSerializationFormat::V3(mut in_format_3)) =
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                &sample_data_contract(),
                PlatformVersion::latest(),
            )
        else {
            panic!("the latest version stores the contract in format 3");
        };
        in_format_3.config = config;
        let cases = [
            (
                DataContractInSerializationFormat::V1(in_format_1),
                NO_VERSION,
            ),
            (
                DataContractInSerializationFormat::V3(in_format_3),
                16..=LATEST_VERSION,
            ),
        ];
        for (carried, active) in cases {
            let transitions = [
                StateTransition::DataContractCreate(DataContractCreateTransition::V0(
                    DataContractCreateTransitionV0 {
                        data_contract: carried.clone(),
                        identity_nonce: 1,
                        user_fee_increase: 0,
                        signature_public_key_id: 2,
                        signature: BinaryData::new(vec![0xAB; 65]),
                    },
                )),
                StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
                    DataContractUpdateTransitionV0 {
                        identity_contract_nonce: 4,
                        data_contract: carried,
                        user_fee_increase: 0,
                        signature_public_key_id: 6,
                        signature: BinaryData::new(vec![0xCD; 65]),
                    },
                )),
            ];
            for transition in transitions {
                assert_eq!(transition.active_version_range(), active);
                let bytes = PlatformSerializable::serialize_to_bytes(&transition)
                    .expect("serialize succeeds");
                for protocol_version in 1..=LATEST_VERSION {
                    let platform_version =
                        PlatformVersion::get(protocol_version).expect("known version");
                    let decoded = StateTransition::deserialize_from_bytes_untrusted_in_version(
                        &bytes,
                        platform_version,
                    );
                    if active.contains(&protocol_version) {
                        assert!(
                            decoded.is_ok(),
                            "protocol version {protocol_version}: {decoded:?}"
                        );
                    } else {
                        // The refusal carries the transition's own range, from which a node
                        // reports the protocol version the transition needs: 16..=latest for
                        // format 3, so 16 at protocol versions 14 and 15, and an empty range
                        // for formats 0 and 1
                        assert!(
                            matches!(
                                &decoded,
                                Err(ProtocolError::StateTransitionError(
                                    StateTransitionIsNotActiveError {
                                        active_version_range,
                                        ..
                                    }
                                )) if *active_version_range == active
                            ),
                            "protocol version {protocol_version}: {decoded:?}"
                        );
                    }
                }
            }
        }
    }

    /// Fee shares exist from protocol version 16. A contract create or update declaring them
    /// decodes from 16, and every earlier version refuses the format 3 contract that carries
    /// it, as it always did: the same contract without fee shares is active from 16 too. A
    /// mock version built on protocol version 15, which the range does not bind, refuses it
    /// by its version tables, naming fee shares.
    #[test]
    fn should_refuse_a_contract_transition_declaring_fee_shares_as_not_active_before_protocol_version_16(
    ) {
        use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
        use crate::data_contract::config::fee_shares::ContractFeeShareAllocation;
        use crate::data_contract::config::v3::DataContractConfigV3;
        use crate::serialization::PlatformSerializable;
        use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;

        let Ok(DataContractInSerializationFormat::V3(mut in_format_3)) =
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                &sample_data_contract(),
                PlatformVersion::latest(),
            )
        else {
            panic!("the latest version stores the contract in format 3");
        };
        in_format_3.config = DataContractConfig::V3(DataContractConfigV3 {
            fee_shares: Some(ContractFeeShares::V0(ContractFeeSharesV0 {
                total: 100,
                locked_until: None,
                allocations: vec![ContractFeeShareAllocation {
                    identity: Identifier::from([7u8; 32]),
                    shares: 100,
                    release: None,
                }],
            })),
            ..DataContractConfigV3::default()
        });
        let carried = DataContractInSerializationFormat::V3(in_format_3);
        let transitions = [
            StateTransition::DataContractCreate(DataContractCreateTransition::V0(
                DataContractCreateTransitionV0 {
                    data_contract: carried.clone(),
                    identity_nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 2,
                    signature: BinaryData::new(vec![0xAB; 65]),
                },
            )),
            StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
                DataContractUpdateTransitionV0 {
                    identity_contract_nonce: 4,
                    data_contract: carried,
                    user_fee_increase: 0,
                    signature_public_key_id: 6,
                    signature: BinaryData::new(vec![0xCD; 65]),
                },
            )),
        ];
        for transition in transitions {
            // The range speaks for the format, which starts where fee shares do
            assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);
            assert_eq!(CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION, 16);
            let bytes =
                PlatformSerializable::serialize_to_bytes(&transition).expect("serialize succeeds");
            for protocol_version in 1..=LATEST_VERSION {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("known version");
                let decoded = StateTransition::deserialize_from_bytes_untrusted_in_version(
                    &bytes,
                    platform_version,
                );
                if protocol_version >= 16 {
                    assert_eq!(
                        decoded.expect("a version from 16 decodes the transition"),
                        transition,
                        "protocol version {protocol_version}"
                    );
                    continue;
                }
                let Err(ProtocolError::StateTransitionError(StateTransitionIsNotActiveError {
                    state_transition_type,
                    active_version_range,
                    current_protocol_version,
                })) = decoded
                else {
                    panic!("protocol version {protocol_version}: {decoded:?}");
                };
                // Refused for its format, as before fee shares existed
                assert_eq!(current_protocol_version, protocol_version);
                assert_eq!(state_transition_type, transition.name());
                assert_eq!(active_version_range, 16..=LATEST_VERSION);
            }

            let decoded = StateTransition::deserialize_from_bytes_untrusted_in_version(
                &bytes,
                &TEST_PLATFORM_V4,
            );
            let Err(ProtocolError::StateTransitionError(StateTransitionIsNotActiveError {
                state_transition_type,
                active_version_range,
                ..
            })) = decoded
            else {
                panic!("the mock version: {decoded:?}");
            };
            assert_eq!(state_transition_type, CONTRACT_FEE_SHARES_FEATURE_NAME);
            assert_eq!(
                *active_version_range.start(),
                CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION
            );
        }
    }

    // Format version 2 of a contract is the stored format, which only state holds. Software
    // without the format cannot decode a transition carrying one, so a contract transition's own
    // decoding refuses one too: every decoder of a transition, bincode at every protocol version
    // and serde.
    #[test]
    fn should_refuse_a_contract_transition_carrying_the_stored_format_in_every_decoder() {
        use crate::serialization::{
            PlatformDeserializableTrusted, PlatformDeserializableUntrusted, PlatformSerializable,
            Signable, SignableContent,
        };
        use crate::state_transition::state_transition_factory::StateTransitionFactory;

        // Refused at the contract's format tag, as an unknown variant
        fn assert_refused<T: std::fmt::Debug>(decoded: Result<T, ProtocolError>, decoder: &str) {
            let refusal = format!("{decoded:?}");
            assert!(
                decoded.is_err()
                    && refusal.contains("UnexpectedVariant")
                    && refusal.contains("TransitionContractFormat"),
                "{decoder}: {refusal}"
            );
        }

        // As protocol version 15 stores every contract. A later version stores this one, which
        // has no document type and so holds no schema, as its typed definitions, format version
        // 3: a format transitions carry
        let stored = DataContractInSerializationFormat::try_from_data_contract_for_storage(
            &sample_data_contract(),
            PlatformVersion::get(15).expect("expected protocol version 15"),
        )
        .expect("expected the contract to compile");
        assert!(matches!(stored, DataContractInSerializationFormat::V2(_)));
        assert!(matches!(
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                &sample_data_contract(),
                PlatformVersion::latest(),
            ),
            Ok(DataContractInSerializationFormat::V3(_))
        ));

        let transitions = [
            StateTransition::DataContractCreate(DataContractCreateTransition::V0(
                DataContractCreateTransitionV0 {
                    data_contract: stored.clone(),
                    identity_nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 2,
                    signature: BinaryData::new(vec![0xAB; 65]),
                },
            )),
            StateTransition::DataContractCreate(DataContractCreateTransition::V1(
                DataContractCreateTransitionV1 {
                    data_contract: stored.clone(),
                    identity_nonce: 1,
                    contract_group: None,
                    contract_group_memberships: vec![],
                    user_fee_increase: 0,
                    signature_public_key_id: 2,
                    signature: BinaryData::new(vec![0xAB; 65]),
                },
            )),
            StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
                DataContractUpdateTransitionV0 {
                    identity_contract_nonce: 4,
                    data_contract: stored,
                    user_fee_increase: 0,
                    signature_public_key_id: 6,
                    signature: BinaryData::new(vec![0xCD; 65]),
                },
            )),
        ];
        for transition in transitions {
            assert!(transition.active_version_range().is_empty());
            let bytes =
                PlatformSerializable::serialize_to_bytes(&transition).expect("serialize succeeds");
            assert_refused(
                StateTransition::deserialize_from_bytes_trusted(&bytes),
                "trusted",
            );
            assert_refused(
                StateTransition::deserialize_from_bytes_untrusted(&bytes),
                "untrusted",
            );
            assert_refused(
                StateTransition::deserialize_many_untrusted(std::slice::from_ref(&bytes)),
                "many",
            );
            assert_refused(StateTransitionFactory.create_from_buffer(&bytes), "factory");
            let untagged = match &transition {
                StateTransition::DataContractCreate(create) => {
                    PlatformSerializable::serialize_to_bytes(create)
                }
                StateTransition::DataContractUpdate(update) => {
                    PlatformSerializable::serialize_to_bytes(update)
                }
                other => panic!("expected a contract transition, got {other:?}"),
            }
            .expect("serialize succeeds");
            assert_refused(
                StateTransition::deserialize_untagged_untrusted_exact(
                    transition.state_transition_type(),
                    &untagged,
                ),
                "untagged",
            );
            // Serde (JSON, platform values) refuses it at its `$formatVersion`
            #[cfg(feature = "serde-conversion")]
            {
                let assert_refused_by_serde = |refusal: String, decoder: &str| {
                    assert!(
                        refusal.contains("unknown variant `2`"),
                        "{decoder}: {refusal}"
                    );
                };
                let json = serde_json::to_value(&transition).expect("serialize to JSON");
                assert_refused_by_serde(
                    serde_json::from_value::<StateTransition>(json)
                        .expect_err("expected JSON to refuse the stored format")
                        .to_string(),
                    "JSON",
                );
                let value = platform_value::to_value(&transition).expect("serialize to a value");
                assert_refused_by_serde(
                    platform_value::from_value::<StateTransition>(value)
                        .expect_err("expected a platform value to refuse the stored format")
                        .to_string(),
                    "platform value",
                );
            }
            for protocol_version in 1..=LATEST_VERSION {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("platform version exists");
                assert_refused(
                    StateTransition::deserialize_from_bytes_untrusted_in_version(
                        &bytes,
                        platform_version,
                    ),
                    "in version",
                );
                assert_refused(
                    StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                        &bytes,
                        platform_version,
                    ),
                    "exact in version",
                );
            }
            // The decoders of its signed bytes, the content a split form carries
            let content = transition.signable_bytes().expect("signable bytes");
            assert_refused(
                StateTransitionSignable::decode_signable_content_untrusted(&content),
                "content",
            );
            for protocol_version in 1..=LATEST_VERSION {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("platform version exists");
                assert_refused(
                    decode_state_transition_content_untrusted_in_version::<StateTransitionSignable>(
                        &content,
                        platform_version,
                    ),
                    "content in version",
                );
                assert_refused(
                    decode_state_transition_content_prefix_untrusted_in_version::<
                        StateTransitionSignable,
                    >(&content, platform_version),
                    "content prefix in version",
                );
            }
        }
    }

    // Version 2 of the document base carries the action fee agreement, which exists from
    // protocol version 14. Software from before it cannot decode the base, so new software
    // must refuse the batch while an earlier version is active; version 1, which every
    // version since 9 builds, stays active everywhere its batch is.
    #[test]
    fn should_not_activate_a_version_2_document_base_before_protocol_version_14() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
        use crate::state_transition::batch_transition::document_base_transition::v2::DocumentBaseTransitionV2;

        let version_1 =
            sample_batch_st_with_base(DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: Identifier::from([1u8; 32]),
                identity_contract_nonce: 3,
                document_type_name: "preorder".to_string(),
                data_contract_id: Identifier::from([2u8; 32]),
                token_payment_info: None,
            }));
        assert_eq!(version_1.active_version_range(), ALL_VERSIONS);

        let version_2 =
            sample_batch_st_with_base(DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
                id: Identifier::from([1u8; 32]),
                identity_contract_nonce: 3,
                document_type_name: "preorder".to_string(),
                data_contract_id: Identifier::from([2u8; 32]),
                token_payment_info: None,
                action_fee_agreement: None,
            }));
        assert_eq!(version_2.active_version_range(), 14..=LATEST_VERSION);

        let bytes =
            PlatformSerializable::serialize_to_bytes(&version_2).expect("serialize succeeds");
        let version_13 = PlatformVersion::get(13).expect("platform version 13 exists");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_13),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let recovered = StateTransition::deserialize_from_bytes_untrusted_in_version(
            &bytes,
            PlatformVersion::latest(),
        )
        .expect("expected protocol version 14 to decode a version 2 base");
        assert_eq!(recovered, version_2);
    }

    fn sample_format_1_batch_st_with_erase() -> StateTransition {
        use crate::state_transition::batch_transition::batched_transition::document_erase_transition::DocumentEraseTransitionV0;
        use crate::state_transition::batch_transition::batched_transition::{
            BatchedTransition, DocumentEraseTransition,
        };
        use crate::state_transition::batch_transition::BatchTransitionV1;

        let base = DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from([1u8; 32]),
            identity_contract_nonce: 3,
            document_type_name: "note".to_string(),
            data_contract_id: Identifier::from([2u8; 32]),
        });
        let erase =
            DocumentTransition::Erase(DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
                base,
            }));
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([8u8; 32]),
            transitions: vec![BatchedTransition::Document(erase)],
            user_fee_increase: 2,
            signature_public_key_id: 7,
            signature: BinaryData::new(vec![0xEE; 65]),
        }))
    }

    /// The erase kind rides in the shipped batch formats, so a format 1 batch
    /// carrying one keeps format 1's range and decodes under protocol 14 on
    /// software that knows the kind. Agreement with software that cannot
    /// decode it comes one step later: the basic-structure check refuses the
    /// kind wherever the active version publishes no bounds for it.
    #[cfg(all(feature = "state-transitions", feature = "validation"))]
    #[test]
    fn test_format_1_batch_with_erase_decodes_at_protocol_14_and_is_refused_by_structure() {
        use crate::consensus::basic::BasicError;
        use crate::consensus::ConsensusError;
        use crate::serialization::PlatformSerializable;

        let state_transition = sample_format_1_batch_st_with_erase();
        assert_eq!(
            state_transition.active_version_range(),
            9..=LATEST_VERSION,
            "format 1 arrived with tokens at protocol version 9; the erase kind does not move it"
        );
        let bytes = PlatformSerializable::serialize_to_bytes(&state_transition)
            .expect("serialize succeeds");

        let released = PlatformVersion::get(14).expect("protocol version 14 exists");
        let decoded =
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, released)
                .expect("a format 1 batch with an erase decodes under protocol version 14");
        assert_eq!(decoded.name(), "DocumentsBatch([Erase])");
        let StateTransition::Batch(batch) = decoded else {
            panic!("expected a batch, got {decoded:?}");
        };

        let is_unsupported_version = |error: &ConsensusError| {
            matches!(
                error,
                ConsensusError::BasicError(BasicError::UnsupportedVersionError(_))
            )
        };
        let result = batch
            .validate_base_structure(released)
            .expect("no protocol err");
        assert!(
            result.errors.iter().any(is_unsupported_version),
            "protocol version 14 must refuse the erase kind, got {:?}",
            result.errors
        );
        let result = batch
            .validate_base_structure(PlatformVersion::latest())
            .expect("no protocol err");
        assert!(
            !result.errors.iter().any(is_unsupported_version),
            "the latest protocol version must admit the erase kind, got {:?}",
            result.errors
        );
    }

    fn sample_batch_st_empty() -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: Identifier::from([1u8; 32]),
            transitions: vec![],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }))
    }

    fn sample_identity_create_st() -> StateTransition {
        StateTransition::IdentityCreate(IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
            identity_id: Identifier::from([3u8; 32]),
            ..Default::default()
        }))
    }

    fn sample_identity_top_up_st() -> StateTransition {
        StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            identity_id: Identifier::from([4u8; 32]),
            ..Default::default()
        }))
    }

    fn sample_identity_update_st() -> StateTransition {
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: Identifier::from([5u8; 32]),
            revision: 1,
            nonce: 2,
            add_public_keys: vec![],
            disable_public_keys: vec![],
            user_fee_increase: 11,
            signature_public_key_id: 33,
            signature: BinaryData::new(vec![0xFF; 65]),
        }))
    }

    fn sample_unshield_st() -> StateTransition {
        StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
            output_address: Default::default(),
            actions: vec![],
            unshielding_amount: 0,
            anchor: [0u8; 32],
            proof: vec![],
            binding_signature: [0u8; 64],
        }))
    }

    fn sample_shielded_transfer_st() -> StateTransition {
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
            ShieldedTransferTransitionV0 {
                actions: vec![],
                value_balance: 0,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
            },
        ))
    }

    fn sample_shielded_withdrawal_st() -> StateTransition {
        use crate::identity::core_script::CoreScript;
        use crate::withdrawal::Pooling;
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
            ShieldedWithdrawalTransitionV0 {
                actions: vec![],
                unshielding_amount: 0,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
                core_fee_per_byte: 1,
                pooling: Pooling::Never,
                output_script: CoreScript::from_bytes(vec![]),
            },
        ))
    }

    // --- name() covers all previously-untested arms, including the nested
    // match for Batch variants. ---
    #[test]
    fn test_name_for_newly_covered_variants() {
        assert_eq!(
            sample_data_contract_create_st().name(),
            "DataContractCreate"
        );
        assert_eq!(
            sample_data_contract_update_st().name(),
            "DataContractUpdate"
        );
        assert_eq!(sample_identity_create_st().name(), "IdentityCreate");
        assert_eq!(sample_identity_top_up_st().name(), "IdentityTopUp");
        assert_eq!(sample_identity_update_st().name(), "IdentityUpdate");
        assert_eq!(sample_unshield_st().name(), "Unshield");
        assert_eq!(sample_shielded_transfer_st().name(), "ShieldedTransfer");
        assert_eq!(sample_shielded_withdrawal_st().name(), "ShieldedWithdrawal");

        // Batch with a single Delete – exercises the nested DocumentTransition
        // match arm in `name()`.
        let batch_name = sample_batch_st_with_delete().name();
        assert_eq!(batch_name, "DocumentsBatch([Delete])");

        // Empty batch – still renders, with an empty list.
        let empty_name = sample_batch_st_empty().name();
        assert_eq!(empty_name, "DocumentsBatch([])");
    }

    // --- state_transition_type covers the call_method! dispatch. ---
    #[test]
    fn test_state_transition_type_for_newly_covered_variants() {
        assert_eq!(
            sample_data_contract_create_st().state_transition_type(),
            StateTransitionType::DataContractCreate
        );
        assert_eq!(
            sample_data_contract_update_st().state_transition_type(),
            StateTransitionType::DataContractUpdate
        );
        assert_eq!(
            sample_batch_st_with_delete().state_transition_type(),
            StateTransitionType::Batch
        );
        assert_eq!(
            sample_identity_create_st().state_transition_type(),
            StateTransitionType::IdentityCreate
        );
        assert_eq!(
            sample_identity_top_up_st().state_transition_type(),
            StateTransitionType::IdentityTopUp
        );
        assert_eq!(
            sample_identity_update_st().state_transition_type(),
            StateTransitionType::IdentityUpdate
        );
        assert_eq!(
            sample_unshield_st().state_transition_type(),
            StateTransitionType::Unshield
        );
        assert_eq!(
            sample_shielded_transfer_st().state_transition_type(),
            StateTransitionType::ShieldedTransfer
        );
        assert_eq!(
            sample_shielded_withdrawal_st().state_transition_type(),
            StateTransitionType::ShieldedWithdrawal
        );
    }

    // --- active_version_range uses different branches per transition
    // "group". Exercises the contract-format V1 branch for
    // DataContractCreate/Update (9..=15, the JSON schemas being carried up to the
    // version before typed definitions), the BatchTransitionV0 branch
    // (ALL_VERSIONS), and the shielded range (12..=LATEST).
    #[test]
    fn test_active_version_range_contract_and_shielded_branches() {
        // The samples carry the V1 contract serialization format, which restricts
        // the active range.
        let contract_v1_range = 9..=CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION - 1;
        assert_eq!(
            sample_data_contract_create_st().active_version_range(),
            contract_v1_range
        );
        let contract_v1_range = 9..=CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION - 1;
        assert_eq!(
            sample_data_contract_update_st().active_version_range(),
            contract_v1_range
        );
        // BatchTransition::V0 → ALL_VERSIONS
        assert_eq!(
            sample_batch_st_with_delete().active_version_range(),
            ALL_VERSIONS
        );
        // IdentityCreate/TopUp/Update are ALL_VERSIONS.
        assert_eq!(
            sample_identity_create_st().active_version_range(),
            ALL_VERSIONS
        );
        assert_eq!(
            sample_identity_top_up_st().active_version_range(),
            ALL_VERSIONS
        );
        assert_eq!(
            sample_identity_update_st().active_version_range(),
            ALL_VERSIONS
        );
        // Shielded variants report a shielded range (12..=LATEST_VERSION).
        let shielded_range = 12..=LATEST_VERSION;
        assert_eq!(
            sample_shielded_transfer_st().active_version_range(),
            shielded_range.clone()
        );
        assert_eq!(
            sample_unshield_st().active_version_range(),
            shielded_range.clone()
        );
        assert_eq!(
            sample_shielded_withdrawal_st().active_version_range(),
            shielded_range
        );
    }

    fn sample_identity_update_st_adding(
        public_key: crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
    ) -> StateTransition {
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: Identifier::from([5u8; 32]),
            revision: 1,
            nonce: 2,
            add_public_keys: vec![public_key],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![0xFF; 65]),
        }))
    }

    #[test]
    fn should_only_admit_an_ml_dsa_65_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        // A key and a proof of possession of the sizes the scheme gives them, so that decoding
        // shows both fit the limits untrusted bytes are read under.
        let ml_dsa_65_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_65,
            data: BinaryData::new(vec![2; 1952]),
            signature: BinaryData::new(vec![3; 3309]),
            ..Default::default()
        }
        .into();

        let transition = sample_identity_update_st_adding(ml_dsa_65_key.clone());
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        // The key type decides the range whatever the transition carrying the key allows.
        for otherwise in [ALL_VERSIONS, 11..=LATEST_VERSION, 12..=LATEST_VERSION] {
            assert_eq!(
                active_version_range_for_keys_in_creation(
                    std::slice::from_ref(&ml_dsa_65_key),
                    otherwise
                ),
                16..=LATEST_VERSION
            );
        }

        // Protocol version 15 refuses it while decoding, the way a binary that does not know
        // the key type does; protocol version 16 decodes it.
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an ML_DSA_65 key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_slh_dsa_sha2_128s_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        // A key and a proof of possession of the sizes the scheme gives them, so that decoding
        // shows the 7,856 byte signature fits the limits untrusted bytes are read under.
        let slh_dsa_sha2_128s_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::SLH_DSA_SHA2_128S,
            data: BinaryData::new(vec![2; 32]),
            signature: BinaryData::new(vec![3; 7856]),
            ..Default::default()
        }
        .into();

        let transition = sample_identity_update_st_adding(slh_dsa_sha2_128s_key.clone());
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        // The key type decides the range whatever the transition carrying the key allows.
        for otherwise in [ALL_VERSIONS, 11..=LATEST_VERSION, 12..=LATEST_VERSION] {
            assert_eq!(
                active_version_range_for_keys_in_creation(
                    std::slice::from_ref(&slh_dsa_sha2_128s_key),
                    otherwise
                ),
                16..=LATEST_VERSION
            );
        }

        // Protocol version 15 refuses it while decoding, the way a binary that does not know
        // the key type does; protocol version 16 decodes it.
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an SLH_DSA_SHA2_128S key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_ecdsa_p384_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        let ecdsa_p384_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ECDSA_P384,
            data: BinaryData::new(vec![2; ecdsa_p384::PUBLIC_KEY_SIZE]),
            signature: BinaryData::new(vec![3; ecdsa_p384::SIGNATURE_SIZE]),
            ..Default::default()
        }
        .into();

        let transition = sample_identity_update_st_adding(ecdsa_p384_key.clone());
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an ECDSA_P384 key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_ml_dsa_65_ecdsa_p384_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        let composite_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            data: BinaryData::new(vec![2; ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE]),
            signature: BinaryData::new(vec![3; ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE]),
            ..Default::default()
        }
        .into();

        let transition = sample_identity_update_st_adding(composite_key.clone());
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an ML_DSA_65_ECDSA_P384 key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_ml_dsa_44_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        let ml_dsa_44_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_44,
            data: BinaryData::new(vec![2; ml_dsa_44::PUBLIC_KEY_SIZE]),
            signature: BinaryData::new(vec![3; ml_dsa_44::SIGNATURE_SIZE]),
            ..Default::default()
        }
        .into();

        let transition = sample_identity_update_st_adding(ml_dsa_44_key.clone());
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        // The key type decides the range whatever the transition carrying the key allows.
        for otherwise in [ALL_VERSIONS, 11..=LATEST_VERSION, 12..=LATEST_VERSION] {
            assert_eq!(
                active_version_range_for_keys_in_creation(
                    std::slice::from_ref(&ml_dsa_44_key),
                    otherwise
                ),
                16..=LATEST_VERSION
            );
        }

        // Protocol version 15 refuses it while decoding, the way a binary that does not know
        // the key type does; protocol version 16 decodes it.
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an ML_DSA_44 key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_ml_dsa_65_ecdsa_p384_hash256_public_key_in_creation_from_protocol_version_16(
    ) {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        let hashed_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            data: BinaryData::new(vec![2; 32]),
            ..Default::default()
        }
        .into();

        // Signed with a key of the type as well, so that decoding shows a signature field of
        // 5,406 bytes fits the limits untrusted bytes are read under.
        let mut transition = sample_identity_update_st_adding(hashed_key.clone());
        transition.set_signature(BinaryData::new(vec![
            3;
            ml_dsa_65_ecdsa_p384::SIGNATURE_WITH_PUBLIC_KEY_SIZE
        ]));
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);
        for otherwise in [ALL_VERSIONS, 11..=LATEST_VERSION, 12..=LATEST_VERSION] {
            assert_eq!(
                active_version_range_for_keys_in_creation(
                    std::slice::from_ref(&hashed_key),
                    otherwise
                ),
                16..=LATEST_VERSION
            );
        }

        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode the key type"),
            transition
        );
    }

    #[test]
    fn should_only_admit_an_ml_dsa_65_hash256_public_key_in_creation_from_protocol_version_16() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

        let ml_dsa_65_hash256_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_65_HASH256,
            data: BinaryData::new(vec![2; 32]),
            ..Default::default()
        }
        .into();

        // Signed with a key of the type as well, so that decoding shows a signature field of
        // 5,261 bytes fits the limits untrusted bytes are read under.
        let mut transition = sample_identity_update_st_adding(ml_dsa_65_hash256_key.clone());
        transition.set_signature(BinaryData::new(vec![3; 5261]));
        assert_eq!(transition.active_version_range(), 16..=LATEST_VERSION);

        // The key type decides the range whatever the transition carrying the key allows.
        for otherwise in [ALL_VERSIONS, 11..=LATEST_VERSION, 12..=LATEST_VERSION] {
            assert_eq!(
                active_version_range_for_keys_in_creation(
                    std::slice::from_ref(&ml_dsa_65_hash256_key),
                    otherwise
                ),
                16..=LATEST_VERSION
            );
        }

        // Protocol version 15 refuses it while decoding, the way a binary that does not know
        // the key type does; protocol version 16 decodes it.
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_15),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_16)
                .expect("expected protocol version 16 to decode an ML_DSA_65_HASH256 key"),
            transition
        );
    }

    #[test]
    fn should_only_admit_a_version_1_public_key_in_creation_from_protocol_version_14() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
        use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;

        let version_0_key = IdentityPublicKeyInCreationV0 {
            id: 1,
            data: BinaryData::new(vec![2; 33]),
            ..Default::default()
        };
        let limited_key = IdentityPublicKeyInCreationV1::from_v0_with_limits(
            version_0_key.clone(),
            Some(1_000),
            None,
        );

        let plain = sample_identity_update_st_adding(version_0_key.into());
        assert_eq!(plain.active_version_range(), ALL_VERSIONS);

        let limited = sample_identity_update_st_adding(limited_key.into());
        assert_eq!(limited.active_version_range(), 14..=LATEST_VERSION);

        // Protocol version 13 refuses it while decoding, the way a binary that does not know
        // the version 1 key does; protocol version 14 decodes it.
        let bytes = limited.serialize_to_bytes().expect("expected to serialize");
        let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_13),
            Err(ProtocolError::StateTransitionError(
                StateTransitionIsNotActiveError { .. }
            ))
        ));
        let version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_14)
                .expect("expected protocol version 14 to decode a limited key"),
            limited
        );
    }

    // --- is_identity_signed exercises the inverted-match logic for the
    // shielded / identity-create / topup variants. ---
    #[test]
    fn test_is_identity_signed_false_for_identity_create_topup_and_shielded() {
        assert!(!sample_identity_create_st().is_identity_signed());
        assert!(!sample_identity_top_up_st().is_identity_signed());
        assert!(!sample_unshield_st().is_identity_signed());
        assert!(!sample_shielded_transfer_st().is_identity_signed());
        assert!(!sample_shielded_withdrawal_st().is_identity_signed());
    }

    // --- signature accessor for each arm that returns Some/None; previously
    // only IdentityCreditTransfer / MasternodeVote / IdentityCreditWithdrawal
    // were covered.
    #[test]
    fn test_signature_accessor_for_other_variants() {
        // Some(_) arms
        assert_eq!(
            sample_data_contract_create_st().signature().unwrap().len(),
            65
        );
        assert_eq!(
            sample_data_contract_update_st().signature().unwrap().len(),
            65
        );
        assert_eq!(sample_batch_st_with_delete().signature().unwrap().len(), 65);
        assert_eq!(sample_identity_update_st().signature().unwrap().len(), 65);

        // None arms for address / shielded variants.
        assert!(sample_unshield_st().signature().is_none());
        assert!(sample_shielded_transfer_st().signature().is_none());
        assert!(sample_shielded_withdrawal_st().signature().is_none());
    }

    // --- owner_id accessor for each arm.
    #[test]
    fn test_owner_id_accessor_for_other_variants() {
        assert_eq!(
            sample_data_contract_create_st().owner_id(),
            Some(Identifier::from([7u8; 32]))
        );
        assert_eq!(
            sample_data_contract_update_st().owner_id(),
            Some(Identifier::from([7u8; 32]))
        );
        assert_eq!(
            sample_batch_st_with_delete().owner_id(),
            Some(Identifier::from([8u8; 32]))
        );
        assert_eq!(
            sample_identity_update_st().owner_id(),
            Some(Identifier::from([5u8; 32]))
        );
        // These variants unconditionally return None.
        assert!(sample_unshield_st().owner_id().is_none());
        assert!(sample_shielded_transfer_st().owner_id().is_none());
        assert!(sample_shielded_withdrawal_st().owner_id().is_none());
    }

    // --- user_fee_increase accessor — includes arms that return 0
    // unconditionally (shielded/masternode) vs the variants' stored value.
    #[test]
    fn test_user_fee_increase_for_newly_covered_variants() {
        assert_eq!(sample_data_contract_create_st().user_fee_increase(), 5);
        assert_eq!(sample_data_contract_update_st().user_fee_increase(), 9);
        assert_eq!(sample_batch_st_with_delete().user_fee_increase(), 2);
        assert_eq!(sample_identity_update_st().user_fee_increase(), 11);
        // Unconditionally 0 for shielded.
        assert_eq!(sample_shielded_transfer_st().user_fee_increase(), 0);
        assert_eq!(sample_shielded_withdrawal_st().user_fee_increase(), 0);
        assert_eq!(sample_unshield_st().user_fee_increase(), 0);
    }

    // --- set_user_fee_increase for the no-op shielded arms and for the
    // transitions that actually do store the value.
    #[test]
    fn test_set_user_fee_increase_for_newly_covered_variants() {
        let mut st = sample_data_contract_create_st();
        st.set_user_fee_increase(42);
        assert_eq!(st.user_fee_increase(), 42);

        let mut st = sample_data_contract_update_st();
        st.set_user_fee_increase(13);
        assert_eq!(st.user_fee_increase(), 13);

        let mut st = sample_batch_st_with_delete();
        st.set_user_fee_increase(101);
        assert_eq!(st.user_fee_increase(), 101);

        let mut st = sample_identity_update_st();
        st.set_user_fee_increase(77);
        assert_eq!(st.user_fee_increase(), 77);

        // Shielded no-ops: value stays 0.
        let mut shielded = sample_shielded_transfer_st();
        shielded.set_user_fee_increase(99);
        assert_eq!(shielded.user_fee_increase(), 0);

        let mut withdrawal = sample_shielded_withdrawal_st();
        withdrawal.set_user_fee_increase(99);
        assert_eq!(withdrawal.user_fee_increase(), 0);

        let mut unshield = sample_unshield_st();
        unshield.set_user_fee_increase(99);
        assert_eq!(unshield.user_fee_increase(), 0);
    }

    // --- set_signature: exercises the `true` arms we didn't test before
    // (DataContractCreate/Update/Batch/IdentityUpdate) and the `false` arms
    // (shielded transitions).
    #[test]
    fn test_set_signature_false_for_shielded_and_identity_create_topup() {
        // `false` arms: shield*, shielded*, unshield, address* (no-op, returns false).
        let mut st = sample_unshield_st();
        assert!(!st.set_signature(BinaryData::new(vec![0xAB; 65])));
        let mut st = sample_shielded_transfer_st();
        assert!(!st.set_signature(BinaryData::new(vec![0xAB; 65])));
        let mut st = sample_shielded_withdrawal_st();
        assert!(!st.set_signature(BinaryData::new(vec![0xAB; 65])));
    }

    #[test]
    fn test_set_signature_true_for_newly_covered_variants() {
        let mut st = sample_data_contract_create_st();
        assert!(st.set_signature(BinaryData::new(vec![0x11; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x11; 65]);

        let mut st = sample_data_contract_update_st();
        assert!(st.set_signature(BinaryData::new(vec![0x22; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x22; 65]);

        let mut st = sample_batch_st_with_delete();
        assert!(st.set_signature(BinaryData::new(vec![0x33; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x33; 65]);

        let mut st = sample_identity_update_st();
        assert!(st.set_signature(BinaryData::new(vec![0x44; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x44; 65]);
    }

    // --- signature_public_key_id: identity-signed arms return Some, others
    // (shielded/identity-create/topup/address) return None.
    #[test]
    fn test_signature_public_key_id_returns_none_for_non_signed() {
        // IdentityCreate / IdentityTopUp / shielded / address variants are all
        // "not identity-signed" and return None.
        assert!(sample_identity_create_st()
            .signature_public_key_id()
            .is_none());
        assert!(sample_identity_top_up_st()
            .signature_public_key_id()
            .is_none());
        assert!(sample_unshield_st().signature_public_key_id().is_none());
        assert!(sample_shielded_transfer_st()
            .signature_public_key_id()
            .is_none());
        assert!(sample_shielded_withdrawal_st()
            .signature_public_key_id()
            .is_none());
    }

    #[test]
    fn test_signature_public_key_id_for_signed_variants() {
        assert_eq!(
            sample_data_contract_create_st().signature_public_key_id(),
            Some(2)
        );
        assert_eq!(
            sample_data_contract_update_st().signature_public_key_id(),
            Some(6)
        );
        assert_eq!(
            sample_batch_st_with_delete().signature_public_key_id(),
            Some(7)
        );
        assert_eq!(
            sample_identity_update_st().signature_public_key_id(),
            Some(33)
        );
    }

    // --- set_signature_public_key_id: no-op for IdentityCreate/TopUp and
    // shielded variants; updates for identity-signed variants. ---
    #[test]
    fn test_set_signature_public_key_id_noop_for_non_signed() {
        // These variants are not identity-signed; setter is a no-op in the
        // call_method_identity_signed! macro.
        let mut st = sample_identity_create_st();
        st.set_signature_public_key_id(100);
        assert_eq!(st.signature_public_key_id(), None);

        let mut st = sample_identity_top_up_st();
        st.set_signature_public_key_id(100);
        assert_eq!(st.signature_public_key_id(), None);

        let mut st = sample_unshield_st();
        st.set_signature_public_key_id(100);
        assert_eq!(st.signature_public_key_id(), None);
    }

    #[test]
    fn test_set_signature_public_key_id_updates_for_signed_variants() {
        let mut st = sample_data_contract_create_st();
        st.set_signature_public_key_id(42);
        assert_eq!(st.signature_public_key_id(), Some(42));

        let mut st = sample_batch_st_with_delete();
        st.set_signature_public_key_id(43);
        assert_eq!(st.signature_public_key_id(), Some(43));

        let mut st = sample_identity_update_st();
        st.set_signature_public_key_id(44);
        assert_eq!(st.signature_public_key_id(), Some(44));
    }

    // --- required_number_of_private_keys defaults to 1 for "signed" variants
    // and 0 for shielded ones.
    #[test]
    fn test_required_number_of_private_keys_various_variants() {
        assert_eq!(
            sample_data_contract_create_st().required_number_of_private_keys(),
            1
        );
        assert_eq!(
            sample_data_contract_update_st().required_number_of_private_keys(),
            1
        );
        assert_eq!(
            sample_batch_st_with_delete().required_number_of_private_keys(),
            1
        );
        assert_eq!(
            sample_identity_update_st().required_number_of_private_keys(),
            1
        );
        assert_eq!(
            sample_identity_create_st().required_number_of_private_keys(),
            1
        );
        // Shielded variants return 0 unconditionally.
        assert_eq!(
            sample_shielded_transfer_st().required_number_of_private_keys(),
            0
        );
        assert_eq!(
            sample_shielded_withdrawal_st().required_number_of_private_keys(),
            0
        );
        assert_eq!(sample_unshield_st().required_number_of_private_keys(), 0);
    }

    // --- inputs(): None for all these variants (covers the big
    // wildcard/None arm in the match).
    #[test]
    fn test_inputs_none_for_many_variants() {
        assert!(sample_data_contract_create_st().inputs().is_none());
        assert!(sample_data_contract_update_st().inputs().is_none());
        assert!(sample_batch_st_with_delete().inputs().is_none());
        assert!(sample_identity_create_st().inputs().is_none());
        assert!(sample_identity_top_up_st().inputs().is_none());
        assert!(sample_identity_update_st().inputs().is_none());
        // Shielded variants also return None for inputs().
        assert!(sample_unshield_st().inputs().is_none());
        assert!(sample_shielded_transfer_st().inputs().is_none());
        assert!(sample_shielded_withdrawal_st().inputs().is_none());
    }

    // --- optional_asset_lock_proof: None for everything that isn't
    // IdentityCreate / IdentityTopUp / ShieldFromAssetLock. The IdentityCreate
    // default contains the asset lock proof field, so this forwards to its
    // implementation.
    #[test]
    fn test_optional_asset_lock_proof_returns_none_for_wildcard_arms() {
        assert!(sample_data_contract_create_st()
            .optional_asset_lock_proof()
            .is_none());
        assert!(sample_data_contract_update_st()
            .optional_asset_lock_proof()
            .is_none());
        assert!(sample_batch_st_with_delete()
            .optional_asset_lock_proof()
            .is_none());
        assert!(sample_identity_update_st()
            .optional_asset_lock_proof()
            .is_none());
        assert!(sample_unshield_st().optional_asset_lock_proof().is_none());
        assert!(sample_shielded_transfer_st()
            .optional_asset_lock_proof()
            .is_none());
        assert!(sample_shielded_withdrawal_st()
            .optional_asset_lock_proof()
            .is_none());
    }

    // --- required_asset_lock_balance_for_processing_start returns an
    // CorruptedCodeExecution error for non asset-lock variants. Exercise
    // additional arms beyond what the original transfer test covered.
    #[test]
    fn test_required_asset_lock_balance_errors_for_other_non_asset_lock_variants() {
        let platform_version = PlatformVersion::latest();

        let cases: Vec<(&str, StateTransition)> = vec![
            ("DataContractCreate", sample_data_contract_create_st()),
            ("DataContractUpdate", sample_data_contract_update_st()),
            ("Batch", sample_batch_st_with_delete()),
            ("IdentityUpdate", sample_identity_update_st()),
            ("MasternodeVote", sample_masternode_vote_st()),
            ("Unshield", sample_unshield_st()),
            ("ShieldedTransfer", sample_shielded_transfer_st()),
            ("ShieldedWithdrawal", sample_shielded_withdrawal_st()),
        ];

        for (label, st) in cases {
            let err = st
                .required_asset_lock_balance_for_processing_start(platform_version)
                .expect_err(&format!("expected error for {label}"));
            match err {
                ProtocolError::CorruptedCodeExecution(msg) => {
                    assert!(
                        msg.contains("is not an asset lock transaction"),
                        "unexpected error for {label}: {msg}"
                    );
                }
                other => panic!("expected CorruptedCodeExecution for {label}, got {other:?}"),
            }
        }
    }

    // --- unique_identifiers: covers the call_method! dispatch for arms
    // beyond credit transfer. Each variant's `unique_identifiers`
    // implementation returns a non-empty vector; the individual identifier
    // strings may be empty for some variants whose IDs are encoded as empty
    // (this method simply shouldn't panic or short-circuit).
    #[test]
    fn test_unique_identifiers_non_empty_for_other_variants() {
        for st in [
            sample_data_contract_create_st(),
            sample_data_contract_update_st(),
            sample_batch_st_with_delete(),
            sample_identity_create_st(),
            sample_identity_top_up_st(),
            sample_identity_update_st(),
        ] {
            let ids = st.unique_identifiers();
            assert!(!ids.is_empty(), "unique_identifiers should not be empty");
        }
    }

    // --- security_level_requirement returns None for identity-create/topup
    // and for every shielded/address variant. This hits the None arms in
    // call_getter_method_identity_signed!.
    #[test]
    fn test_security_level_requirement_returns_none_for_non_signed_variants() {
        let purpose = Purpose::AUTHENTICATION;
        assert!(sample_identity_create_st()
            .security_level_requirement(purpose)
            .is_none());
        assert!(sample_identity_top_up_st()
            .security_level_requirement(purpose)
            .is_none());
        assert!(sample_unshield_st()
            .security_level_requirement(purpose)
            .is_none());
        assert!(sample_shielded_transfer_st()
            .security_level_requirement(purpose)
            .is_none());
        assert!(sample_shielded_withdrawal_st()
            .security_level_requirement(purpose)
            .is_none());
    }

    #[test]
    fn test_purpose_requirement_returns_none_for_non_signed_variants() {
        assert!(sample_identity_create_st().purpose_requirement().is_none());
        assert!(sample_identity_top_up_st().purpose_requirement().is_none());
        assert!(sample_unshield_st().purpose_requirement().is_none());
        assert!(sample_shielded_transfer_st()
            .purpose_requirement()
            .is_none());
        assert!(sample_shielded_withdrawal_st()
            .purpose_requirement()
            .is_none());
    }

    // --- From impls: each From<Outer> → StateTransition uses `derive_more::From`.
    #[test]
    fn test_from_outer_data_contract_create_into_state_transition() {
        let outer: DataContractCreateTransition =
            DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                data_contract: sample_data_contract_in_serialization_format(),
                identity_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            });
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::DataContractCreate(_)));
    }

    #[test]
    fn test_from_outer_data_contract_update_into_state_transition() {
        let outer: DataContractUpdateTransition =
            DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
                identity_contract_nonce: 2,
                data_contract: sample_data_contract_in_serialization_format(),
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            });
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::DataContractUpdate(_)));
    }

    #[test]
    fn test_from_outer_batch_into_state_transition() {
        let outer: BatchTransition = BatchTransition::V0(BatchTransitionV0::default());
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::Batch(_)));
    }

    #[test]
    fn test_from_outer_identity_create_into_state_transition() {
        let outer: IdentityCreateTransition =
            IdentityCreateTransition::V0(IdentityCreateTransitionV0::default());
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::IdentityCreate(_)));
    }

    #[test]
    fn test_from_outer_identity_update_into_state_transition() {
        let outer: IdentityUpdateTransition =
            IdentityUpdateTransition::V0(IdentityUpdateTransitionV0::default());
        let st: StateTransition = outer.into();
        assert!(matches!(st, StateTransition::IdentityUpdate(_)));
    }

    // --- transaction_id + clone for additional variants — triggers the
    // serialize path for each arm.
    #[test]
    fn test_transaction_id_and_clone_for_identity_update() {
        let st = sample_identity_update_st();
        let id_a = st.transaction_id().expect("hash should succeed");
        let cloned = st.clone();
        let id_b = cloned.transaction_id().expect("hash should succeed");
        assert_eq!(id_a, id_b);
        assert_eq!(id_a.len(), 32);
    }

    #[test]
    fn test_transaction_id_and_clone_for_data_contract_create() {
        let st = sample_data_contract_create_st();
        let id_a = st.transaction_id().expect("hash should succeed");
        let cloned = st.clone();
        let id_b = cloned.transaction_id().expect("hash should succeed");
        assert_eq!(id_a, id_b);
        assert_eq!(id_a.len(), 32);
    }

    // --- serialize round-trip for variants beyond credit transfer. ---
    #[test]
    fn test_serialize_roundtrip_identity_update() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
        let original = sample_identity_update_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize should succeed");
        let restored = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            .expect("deserialize should succeed");
        assert_eq!(original, restored);
    }

    #[test]
    fn test_serialize_roundtrip_data_contract_update() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
        let original = sample_data_contract_update_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize should succeed");
        let restored = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            .expect("deserialize should succeed");
        assert_eq!(original, restored);
    }

    #[test]
    fn test_serialize_roundtrip_batch_empty() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
        let original = sample_batch_st_empty();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize should succeed");
        let restored = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            .expect("deserialize should succeed");
        assert_eq!(original, restored);
    }

    // --- deserialize_from_bytes_in_version error path: craft bytes for a
    // variant whose `active_version_range()` starts at 11 or 12 and then
    // attempt to deserialize them with a PlatformVersion whose protocol
    // version is below that range. Exercises the
    // `StateTransitionIsNotActiveError` arm.
    // ---
    #[cfg(all(feature = "state-transitions", feature = "validation"))]
    #[test]
    fn test_deserialize_from_bytes_in_version_returns_not_active_error() {
        use crate::serialization::PlatformSerializable;

        // ShieldedTransfer has active_version_range = 12..=LATEST_VERSION.
        let original = sample_shielded_transfer_st();
        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize succeeds");

        // Find a real PlatformVersion whose protocol_version is < 12 so the
        // range check rejects it. PlatformVersion::get(1) corresponds to
        // protocol version 1 which is guaranteed below any shielded range.
        let low_version = PlatformVersion::get(1).expect("platform version 1 exists");
        assert!(
            low_version.protocol_version < 12,
            "expected sub-12 version for this test, got {}",
            low_version.protocol_version
        );

        let err = StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, low_version)
            .expect_err("expected StateTransitionIsNotActiveError for sub-12 protocol");
        match err {
            ProtocolError::StateTransitionError(
                crate::state_transition::errors::StateTransitionError::StateTransitionIsNotActiveError {
                    state_transition_type,
                    active_version_range,
                    current_protocol_version,
                },
            ) => {
                assert_eq!(state_transition_type, "ShieldedTransfer");
                assert_eq!(current_protocol_version, low_version.protocol_version);
                assert!(active_version_range.start() >= &12);
            }
            other => panic!("expected StateTransitionIsNotActiveError, got {other:?}"),
        }
    }

    /// The exact decoder keeps the active version check: exact bytes of a transition that is
    /// not active yet are refused as not active, not as left over bytes.
    #[cfg(all(feature = "state-transitions", feature = "validation"))]
    #[test]
    fn should_refuse_an_inactive_transition_in_the_exact_in_version_decoder() {
        use crate::serialization::PlatformSerializable;

        // ShieldedTransfer has active_version_range = 12..=LATEST_VERSION.
        let bytes = PlatformSerializable::serialize_to_bytes(&sample_shielded_transfer_st())
            .expect("serialize succeeds");
        let low_version = PlatformVersion::get(1).expect("platform version 1 exists");

        assert!(matches!(
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&bytes, low_version),
            Err(ProtocolError::StateTransitionError(
                crate::state_transition::errors::StateTransitionError::StateTransitionIsNotActiveError { .. }
            ))
        ));
    }

    // A `ShieldFromAssetLock` is refused on its version byte at decode, before any proof work:
    // version 0 (whose bundle binds nothing) up to protocol version 13 only, version 1 (whose
    // bundle binds its kind and asset lock) from 14 only.
    #[cfg(all(feature = "state-transitions", feature = "validation"))]
    #[test]
    fn should_decode_each_shield_from_asset_lock_version_only_where_it_is_active() {
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;

        let v0 = sample_shield_from_asset_lock_st();
        let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(body)) = &v0
        else {
            panic!("expected a version 0 shield from asset lock");
        };
        let v1 = StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
            ShieldFromAssetLockTransitionV1 {
                asset_lock_proof: body.asset_lock_proof.clone(),
                actions: body.actions.clone(),
                value_balance: body.value_balance,
                anchor: body.anchor,
                proof: body.proof.clone(),
                binding_signature: body.binding_signature,
                surplus_output: body.surplus_output,
                signature: body.signature.clone(),
            },
        ));
        assert_eq!(v0.active_version_range(), 12..=13);
        assert_eq!(v1.active_version_range(), 14..=LATEST_VERSION);

        let decodes_at = |transition: &StateTransition, protocol_version: u32| {
            let bytes =
                PlatformSerializable::serialize_to_bytes(transition).expect("serialize succeeds");
            let platform_version =
                PlatformVersion::get(protocol_version).expect("known protocol version");
            match StateTransition::deserialize_from_bytes_untrusted_in_version(
                &bytes,
                platform_version,
            ) {
                Ok(decoded) => {
                    assert_eq!(&decoded, transition);
                    true
                }
                Err(ProtocolError::StateTransitionError(
                    crate::state_transition::errors::StateTransitionError::StateTransitionIsNotActiveError {
                        current_protocol_version,
                        ..
                    },
                )) => {
                    assert_eq!(current_protocol_version, protocol_version);
                    false
                }
                Err(other) => panic!("unexpected decode error: {other:?}"),
            }
        };

        for protocol_version in [12, 13] {
            assert!(decodes_at(&v0, protocol_version));
            assert!(!decodes_at(&v1, protocol_version));
        }
        assert!(
            !decodes_at(&v0, 14),
            "protocol version 14 must refuse version 0"
        );
        assert!(decodes_at(&v1, 14));
    }

    // A version 1 data contract create carries contract groups, which only exist from
    // protocol version 14. Below that a node must reject it rather than create the
    // contract and drop the group data.
    #[test]
    fn test_data_contract_create_v1_is_not_active_before_protocol_version_14() {
        use crate::serialization::PlatformSerializable;

        let original = sample_data_contract_create_v1_st();
        // Up to the version before transitions carry typed definitions: the sample carries
        // the JSON schemas
        assert_eq!(
            original.active_version_range(),
            14..=CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION - 1
        );

        let bytes =
            PlatformSerializable::serialize_to_bytes(&original).expect("serialize succeeds");

        let version_13 = PlatformVersion::get(13).expect("platform version 13 exists");
        let err = StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_13)
            .expect_err("expected StateTransitionIsNotActiveError at protocol version 13");
        match err {
            ProtocolError::StateTransitionError(
                crate::state_transition::errors::StateTransitionError::StateTransitionIsNotActiveError {
                    active_version_range,
                    current_protocol_version,
                    ..
                },
            ) => {
                assert_eq!(current_protocol_version, 13);
                assert_eq!(*active_version_range.start(), 14);
            }
            other => panic!("expected StateTransitionIsNotActiveError, got {other:?}"),
        }

        let version_14 = PlatformVersion::get(14).expect("platform version 14 exists");
        StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_14)
            .expect("a version 1 create is active at protocol version 14");
    }

    #[test]
    fn should_gate_identity_transitions_carrying_a_contract_group_bound_key_to_protocol_version_14()
    {
        use crate::identity::contract_bounds::ContractBounds;
        use crate::identity::{KeyType, Purpose, SecurityLevel};
        use crate::serialization::PlatformSerializable;
        use crate::state_transition::errors::StateTransitionError;
        use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
        use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;

        let key = |contract_bounds| {
            IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
                id: 1,
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds,
                read_only: false,
                data: BinaryData::new(vec![2u8; 33]),
                signature: BinaryData::default(),
            })
        };
        let contract_bound = Some(ContractBounds::SingleContract {
            id: Identifier::from([9u8; 32]),
        });
        let group_bound = Some(ContractBounds::ContractGroup {
            id: Identifier::from([9u8; 32]),
        });
        let create = |bounds| {
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0 {
                    identity_id: Identifier::from([3u8; 32]),
                    public_keys: vec![key(bounds)],
                    ..Default::default()
                },
            ))
        };
        let update = |bounds| {
            let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(mut v0)) =
                sample_identity_update_st()
            else {
                panic!("expected a version 0 identity update");
            };
            v0.add_public_keys = vec![key(bounds)];
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(v0))
        };

        assert_eq!(
            create(contract_bound.clone()).active_version_range(),
            ALL_VERSIONS
        );
        assert_eq!(
            create(group_bound.clone()).active_version_range(),
            14..=LATEST_VERSION
        );
        assert_eq!(update(contract_bound).active_version_range(), ALL_VERSIONS);
        assert_eq!(
            update(group_bound.clone()).active_version_range(),
            14..=LATEST_VERSION
        );

        let bytes = PlatformSerializable::serialize_to_bytes(&update(group_bound))
            .expect("serialize succeeds");
        let version_13 = PlatformVersion::get(13).expect("platform version 13 exists");
        let err = StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_13)
            .expect_err("a contract group bound key is not active at protocol version 13");
        assert!(
            matches!(
                err,
                ProtocolError::StateTransitionError(
                    StateTransitionError::StateTransitionIsNotActiveError { .. }
                )
            ),
            "{err:?}"
        );
        let version_14 = PlatformVersion::get(14).expect("platform version 14 exists");
        StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, version_14)
            .expect("a contract group bound key is active at protocol version 14");
    }

    // -----------------------------------------------------------------------
    // Additional coverage: variants not yet exercised.
    //
    // The tests below target:
    //   * IdentityCreditWithdrawal::V1 (previously only V0 was covered).
    //   * IdentityCreditTransferToAddresses (its own top-level arm).
    //   * AddressFundingFromAssetLock (identity-signed + asset-lock arm).
    //   * AddressCreditWithdrawal (not identity-signed, address-funds arm).
    //   * ShieldFromAssetLock (asset-lock, non-identity-signed).
    //   * Batch with a token transition (nested enum, previously only Delete).
    // -----------------------------------------------------------------------

    use crate::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
    use crate::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
    use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use crate::withdrawal::Pooling as WithdrawalPooling;

    fn sample_withdrawal_v1_st() -> StateTransition {
        let v1 = IdentityCreditWithdrawalTransitionV1 {
            identity_id: Identifier::from([12u8; 32]),
            amount: 777,
            core_fee_per_byte: 2,
            pooling: WithdrawalPooling::Standard,
            output_script: None,
            nonce: 9,
            user_fee_increase: 4,
            signature_public_key_id: 21,
            signature: BinaryData::new(vec![0x12; 65]),
        };
        StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V1(v1))
    }

    fn sample_credit_transfer_to_addresses_st() -> StateTransition {
        let v0 = IdentityCreditTransferToAddressesTransitionV0 {
            identity_id: Identifier::from([13u8; 32]),
            ..Default::default()
        };
        StateTransition::IdentityCreditTransferToAddresses(
            IdentityCreditTransferToAddressesTransition::V0(v0),
        )
    }

    fn sample_address_credit_withdrawal_st() -> StateTransition {
        use crate::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
        StateTransition::AddressCreditWithdrawal(AddressCreditWithdrawalTransition::V0(
            AddressCreditWithdrawalTransitionV0::default(),
        ))
    }

    fn sample_shield_from_asset_lock_st() -> StateTransition {
        use crate::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
            ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: Default::default(),
                actions: vec![],
                value_balance: 100,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: BinaryData::new(vec![0x55; 65]),
            },
        ))
    }

    // ---------- IdentityCreditWithdrawal V1 accessors ----------

    #[test]
    fn test_withdrawal_v1_name_and_type() {
        let st = sample_withdrawal_v1_st();
        assert_eq!(st.name(), "IdentityCreditWithdrawal");
        assert_eq!(
            st.state_transition_type(),
            StateTransitionType::IdentityCreditWithdrawal
        );
    }

    #[test]
    fn test_withdrawal_v1_is_identity_signed_true() {
        assert!(sample_withdrawal_v1_st().is_identity_signed());
    }

    #[test]
    fn test_withdrawal_v1_signature_and_owner_and_key_id() {
        let st = sample_withdrawal_v1_st();
        // signature accessor -> Some
        let sig = st.signature().expect("V1 withdrawal has a signature");
        assert_eq!(sig.as_slice(), &[0x12; 65]);
        // owner_id delegates to identity_id
        assert_eq!(st.owner_id(), Some(Identifier::from([12u8; 32])));
        assert_eq!(st.signature_public_key_id(), Some(21));
        assert_eq!(st.user_fee_increase(), 4);
    }

    #[test]
    fn test_withdrawal_v1_set_signature_and_fee_and_key_id() {
        let mut st = sample_withdrawal_v1_st();
        assert!(st.set_signature(BinaryData::new(vec![0x99; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x99; 65]);

        st.set_user_fee_increase(33);
        assert_eq!(st.user_fee_increase(), 33);

        st.set_signature_public_key_id(64);
        assert_eq!(st.signature_public_key_id(), Some(64));
    }

    #[test]
    fn test_withdrawal_v1_serialize_roundtrip_via_state_transition() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
        let original = sample_withdrawal_v1_st();
        let bytes = PlatformSerializable::serialize_to_bytes(&original).expect("serialize ok");
        let restored =
            StateTransition::deserialize_from_bytes_untrusted(&bytes).expect("deserialize ok");
        assert_eq!(original, restored);
        // The restored variant must still be V1, not V0 — exercises the
        // feature-version dispatch in deserialize.
        match restored {
            StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V1(
                _,
            )) => {}
            other => panic!("expected V1 inner variant, got: {:?}", other),
        }
    }

    #[test]
    fn test_withdrawal_v1_transaction_id_differs_from_v0() {
        // V0 and V1 carry different serialized forms → distinct transaction ids.
        let v0 = sample_withdrawal_st();
        let v1 = sample_withdrawal_v1_st();
        let id_v0 = v0.transaction_id().expect("v0 hash");
        let id_v1 = v1.transaction_id().expect("v1 hash");
        assert_ne!(id_v0, id_v1);
    }

    #[test]
    fn test_withdrawal_v1_required_asset_lock_balance_errors() {
        let err = sample_withdrawal_v1_st()
            .required_asset_lock_balance_for_processing_start(PlatformVersion::latest())
            .expect_err("withdrawal is not an asset lock ST");
        matches!(err, ProtocolError::CorruptedCodeExecution(_));
    }

    // ---------- IdentityCreditTransferToAddresses ----------

    #[test]
    fn test_credit_transfer_to_addresses_name_and_type() {
        let st = sample_credit_transfer_to_addresses_st();
        assert_eq!(st.name(), "IdentityCreditTransferToAddresses");
        assert_eq!(
            st.state_transition_type(),
            StateTransitionType::IdentityCreditTransferToAddresses
        );
    }

    #[test]
    fn test_credit_transfer_to_addresses_signature_some_and_owner_some() {
        let st = sample_credit_transfer_to_addresses_st();
        assert!(st.signature().is_some(), "has a signature field");
        assert_eq!(st.owner_id(), Some(Identifier::from([13u8; 32])));
    }

    #[test]
    fn test_credit_transfer_to_addresses_is_identity_signed_true() {
        // Not in the "not identity signed" list → should be true.
        assert!(sample_credit_transfer_to_addresses_st().is_identity_signed());
    }

    #[test]
    fn test_credit_transfer_to_addresses_inputs_none_active_range_11_latest() {
        let st = sample_credit_transfer_to_addresses_st();
        assert!(st.inputs().is_none());
        // Per mod.rs table: this variant is in the 11..=LATEST_VERSION group.
        let range = st.active_version_range();
        assert_eq!(*range.start(), 11);
        assert_eq!(*range.end(), LATEST_VERSION);
    }

    #[test]
    fn test_credit_transfer_to_addresses_set_signature_returns_true() {
        let mut st = sample_credit_transfer_to_addresses_st();
        let ok = st.set_signature(BinaryData::new(vec![0x77; 65]));
        assert!(ok);
        assert_eq!(st.signature().unwrap().as_slice(), &[0x77; 65]);
    }

    #[test]
    fn test_credit_transfer_to_addresses_from_outer_enum() {
        let outer = IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0::default(),
        );
        let st: StateTransition = outer.into();
        assert!(matches!(
            st,
            StateTransition::IdentityCreditTransferToAddresses(_)
        ));
    }

    #[test]
    fn test_credit_transfer_to_addresses_user_fee_increase_setter() {
        let mut st = sample_credit_transfer_to_addresses_st();
        st.set_user_fee_increase(55);
        assert_eq!(st.user_fee_increase(), 55);
    }

    // ---------- AddressCreditWithdrawal ----------

    #[test]
    fn test_address_credit_withdrawal_name_type_and_accessors() {
        let st = sample_address_credit_withdrawal_st();
        assert_eq!(st.name(), "AddressCreditWithdrawal");
        assert_eq!(
            st.state_transition_type(),
            StateTransitionType::AddressCreditWithdrawal
        );
        // signature is None for AddressCreditWithdrawal (see mod.rs arm).
        assert!(st.signature().is_none());
        // owner_id is None for every address-* variant.
        assert!(st.owner_id().is_none());
        // inputs → Some (delegated to inner struct's inputs map, may be empty).
        assert!(st.inputs().is_some());
    }

    #[test]
    fn test_address_credit_withdrawal_set_signature_returns_false() {
        let mut st = sample_address_credit_withdrawal_st();
        assert!(!st.set_signature(BinaryData::new(vec![0xAB; 65])));
    }

    #[test]
    fn test_address_credit_withdrawal_is_identity_signed_true() {
        // Per mod.rs: `is_identity_signed` is !matches!(identity_create/topup/shield*/unshield/shielded*)
        // so address-* variants return true — even though signature() returns None.
        assert!(sample_address_credit_withdrawal_st().is_identity_signed());
    }

    #[test]
    fn test_address_credit_withdrawal_active_range_is_11_latest() {
        let range = sample_address_credit_withdrawal_st().active_version_range();
        assert_eq!(*range.start(), 11);
        assert_eq!(*range.end(), LATEST_VERSION);
    }

    // ---------- ShieldFromAssetLock ----------

    #[test]
    fn test_shield_from_asset_lock_name_type_and_accessors() {
        let st = sample_shield_from_asset_lock_st();
        assert_eq!(st.name(), "ShieldFromAssetLock");
        assert_eq!(
            st.state_transition_type(),
            StateTransitionType::ShieldFromAssetLock
        );
        // signature IS present on ShieldFromAssetLock — Some arm.
        let sig = st
            .signature()
            .expect("shield-from-asset-lock has signature");
        assert_eq!(sig.as_slice(), &[0x55; 65]);
        // owner_id is always None for shielded-* arms.
        assert!(st.owner_id().is_none());
    }

    #[test]
    fn test_shield_from_asset_lock_is_not_identity_signed() {
        assert!(!sample_shield_from_asset_lock_st().is_identity_signed());
    }

    #[test]
    fn test_shield_from_asset_lock_optional_asset_lock_proof_some() {
        // Critical: this is one of the THREE arms where optional_asset_lock_proof
        // actually forwards to Some(_). Other Some arms are covered by
        // IdentityCreate and IdentityTopUp which have default asset lock proof.
        let st = sample_shield_from_asset_lock_st();
        assert!(st.optional_asset_lock_proof().is_some());
    }

    #[test]
    fn test_shield_from_asset_lock_user_fee_increase_is_zero_and_setter_noop() {
        let mut st = sample_shield_from_asset_lock_st();
        assert_eq!(st.user_fee_increase(), 0);
        st.set_user_fee_increase(123);
        // Set is a no-op per mod.rs table.
        assert_eq!(st.user_fee_increase(), 0);
    }

    #[test]
    fn test_shield_from_asset_lock_set_signature_returns_true() {
        let mut st = sample_shield_from_asset_lock_st();
        assert!(st.set_signature(BinaryData::new(vec![0x44; 65])));
        assert_eq!(st.signature().unwrap().as_slice(), &[0x44; 65]);
    }

    #[test]
    fn test_shield_from_asset_lock_required_asset_lock_balance_succeeds() {
        // This is the only arm besides IdentityCreate/TopUp/AddressFundingFromAssetLock
        // that returns Ok from required_asset_lock_balance_for_processing_start.
        let st = sample_shield_from_asset_lock_st();
        let result = st.required_asset_lock_balance_for_processing_start(PlatformVersion::latest());
        assert!(
            result.is_ok(),
            "ShieldFromAssetLock should return Ok, got {:?}",
            result
        );
    }

    #[test]
    fn test_shield_from_asset_lock_version_0_active_range_12_to_13() {
        // Version 0's bundle binds nothing; protocol version 14 admits only version 1.
        let range = sample_shield_from_asset_lock_st().active_version_range();
        assert_eq!(range, 12..=13);
    }

    // ---------- Batch with Token transition exercises TokenTransfer arm
    //            in the name() nested match. ----------

    #[test]
    fn test_batch_with_token_transfer_name_contains_token_transfer() {
        use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition as TT;
        use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
        use crate::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
        use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
        use crate::state_transition::batch_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
        use crate::state_transition::batch_transition::token_transfer_transition::TokenTransferTransition;
        use crate::state_transition::batch_transition::BatchTransitionV1;

        let base = TokenBaseTransition::V0(TokenBaseTransitionV0 {
            identity_contract_nonce: 1,
            token_contract_position: 0,
            data_contract_id: Identifier::from([1u8; 32]),
            token_id: Identifier::from([2u8; 32]),
            using_group_info: None,
        });
        let token_transfer = TokenTransferTransition::V0(TokenTransferTransitionV0 {
            base,
            amount: 100,
            recipient_id: Identifier::from([3u8; 32]),
            public_note: None,
            shared_encrypted_note: None,
            private_encrypted_note: None,
        });

        // BatchTransitionV1 is used for tokens. Build a single-token batch.
        let batch = BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([9u8; 32]),
            transitions: vec![BatchedTransition::Token(TT::Transfer(token_transfer))],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![0u8; 65]),
        });
        let st = StateTransition::Batch(batch);

        assert_eq!(st.name(), "DocumentsBatch([TokenTransfer])");
    }

    // -----------------------------------------------------------------------
    // Cross-variant consistency: transaction_id is a 32-byte blake3/sha256 hash
    // of the serialized form. Make sure it's stable across clones for the newly
    // covered variants too.
    // -----------------------------------------------------------------------

    #[test]
    fn test_transaction_id_length_32_for_new_variants() {
        for st in [
            sample_withdrawal_v1_st(),
            sample_credit_transfer_to_addresses_st(),
            sample_shield_from_asset_lock_st(),
        ] {
            let id = st.transaction_id().expect("hash");
            assert_eq!(id.len(), 32);
        }
    }

    // -----------------------------------------------------------------------
    // Clone-and-equality coverage for newly added variants (PartialEq via
    // derived impl, exercises the top-level enum's PartialEq arms).
    // -----------------------------------------------------------------------

    #[test]
    fn test_clone_eq_for_new_variants() {
        let cases = [
            sample_withdrawal_v1_st(),
            sample_credit_transfer_to_addresses_st(),
            sample_address_credit_withdrawal_st(),
            sample_shield_from_asset_lock_st(),
        ];
        for st in cases {
            let cloned = st.clone();
            assert_eq!(st, cloned, "clone must be equal for {}", st.name());
        }
    }

    // -----------------------------------------------------------------------
    // unique_identifiers() for address-* variants: the implementation
    // dispatches via call_method! and each variant returns a non-empty Vec.
    // -----------------------------------------------------------------------

    #[test]
    fn test_unique_identifiers_for_address_and_shielded_variants() {
        // The address variants compute identifiers from their `inputs` map.
        // With a default (empty inputs) transition, unique_identifiers is empty
        // — that's fine, but we still want to exercise the call_method!
        // dispatch for these arms without panicking.
        for st in [
            sample_address_credit_withdrawal_st(),
            sample_shield_from_asset_lock_st(),
            sample_credit_transfer_to_addresses_st(),
            sample_withdrawal_v1_st(),
        ] {
            // Just calling unique_identifiers exercises the match arm; the
            // result may be empty for default-constructed inputs-based
            // variants, non-empty for identity-based ones.
            let _ids = st.unique_identifiers();
        }
        // For the identity-based variants the result IS non-empty.
        assert!(!sample_withdrawal_v1_st().unique_identifiers().is_empty());
        assert!(!sample_credit_transfer_to_addresses_st()
            .unique_identifiers()
            .is_empty());
    }

    // -----------------------------------------------------------------------
    // sign_with_core_signer byte-parity test
    //
    // Proves that `StateTransition::sign_with_core_signer` produces a
    // byte-identical signature to the legacy `sign_by_private_key` ECDSA path
    // when both are driven by the same underlying secret. This is the on-wire
    // contract the Swift / external-signer flow depends on: changing the
    // digest pre-image or the recoverable-compact encoding would silently
    // break asset-lock verification on testnet/mainnet, so we pin both shapes
    // here.
    // -----------------------------------------------------------------------
    #[cfg(all(
        feature = "state-transition-signing",
        feature = "core_key_wallet",
        feature = "bls-signatures"
    ))]
    #[tokio::test]
    async fn sign_with_core_signer_matches_sign_by_private_key_byte_for_byte() {
        use async_trait::async_trait;
        use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
        use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
        use key_wallet::signer::{ExtendedPubKeySigner, Signer as KwSigner, SignerMethod};
        use secp256k1::{self, rand, Message, PublicKey, SecretKey};

        /// Fixed-key in-memory signer used only by this test. Mirrors how a
        /// real KeychainSigner would behave: derive once, sign atomically,
        /// return non-recoverable `(Signature, PublicKey)`. The path is
        /// ignored — the wrapper holds exactly one key.
        #[derive(Debug)]
        struct FixedKeySigner {
            secret: SecretKey,
            public: PublicKey,
        }

        #[async_trait]
        impl KwSigner for FixedKeySigner {
            type Error = String;

            fn supported_methods(&self) -> &[SignerMethod] {
                &[SignerMethod::Digest]
            }

            async fn sign_ecdsa(
                &self,
                _path: &DerivationPath,
                sighash: [u8; 32],
            ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
                let msg = Message::from_digest(sighash);
                let sig = self.secret.sign_ecdsa(msg);
                Ok((sig.into(), self.public.into()))
            }

            async fn public_key(
                &self,
                _path: &DerivationPath,
            ) -> Result<EcdsaPublicKey, Self::Error> {
                Ok(self.public.into())
            }
        }

        #[async_trait]
        impl ExtendedPubKeySigner for FixedKeySigner {
            async fn extended_public_key(
                &self,
                _path: &DerivationPath,
            ) -> Result<ExtendedPubKey, Self::Error> {
                Err("FixedKeySigner does not derive extended public keys".to_string())
            }
        }

        // Generate a single random key. Using the same key on both sides is
        // load-bearing: the legacy path signs raw bytes, the signer path
        // derives + signs inside the trust boundary. If the digest pre-image
        // or compact-encoding differs, the bytes will diverge.
        let (secret_key, public_key) = secp256k1::generate_keypair(&mut rand::rng());
        let private_key_bytes = secret_key.to_secret_bytes();

        let signer = FixedKeySigner {
            secret: secret_key,
            public: public_key,
        };
        let path = DerivationPath::default();

        // Use a sample state transition that exercises signable_bytes() —
        // any signable ST works since we're only comparing the signature
        // bytes the two paths produce over the SAME `signable_bytes()`.
        let mut st_legacy = sample_transfer_st();
        let mut st_signer = sample_transfer_st();

        // Sanity: both copies must have identical signable_bytes before signing.
        assert_eq!(
            st_legacy.signable_bytes().expect("legacy signable_bytes"),
            st_signer.signable_bytes().expect("signer signable_bytes"),
            "signable_bytes pre-image must match across copies"
        );

        // Legacy path: raw &[u8] private key → 65-byte recoverable compact.
        // BLS is only used by `sign_by_private_key` when key_type is BLS12_381 —
        // for the ECDSA path it's unused, but the function signature requires
        // it, so we pass the NativeBlsModule that's already in the workspace.
        let bls = crate::bls::native_bls::NativeBlsModule;
        st_legacy
            .sign_by_private_key(&private_key_bytes, KeyType::ECDSA_HASH160, &bls)
            .expect("sign_by_private_key");

        // New signer-driven path: digest → external signer → recovered →
        // 65-byte recoverable compact. Byte-identical to the legacy result.
        st_signer
            .sign_with_core_signer(&path, &signer)
            .await
            .expect("sign_with_core_signer");

        let sig_legacy = st_legacy.signature().expect("legacy signature set");
        let sig_signer = st_signer.signature().expect("signer signature set");

        assert_eq!(
            sig_legacy.as_slice().len(),
            65,
            "legacy ECDSA signature must be 65 bytes (recoverable compact)"
        );
        assert_eq!(
            sig_signer.as_slice().len(),
            65,
            "signer ECDSA signature must be 65 bytes (recoverable compact)"
        );
        assert_eq!(
            sig_legacy.as_slice(),
            sig_signer.as_slice(),
            "sign_with_core_signer must produce byte-identical output to sign_by_private_key"
        );
    }
}
