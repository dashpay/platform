//! What the count of a transition consists of, written down once more, field by field.
//!
//! Every struct is taken apart with all of its fields, and no `match` has an arm for the rest. So a
//! new kind of transition, a new version or a new field does not build until somebody has decided how
//! it counts. A field of a fixed size is `_`. All others get a `Part`.

use super::static_cost;
use dpp::address_funds::{AddressWitness, P2pqshKeyWitness, PlatformAddress};
use dpp::contract_group::{
    ContractGroupMember, ContractGroupMembership, ContractGroupRegistration,
};
use dpp::dashcore::{InstantLock, OutPoint, Transaction, TxIn, TxOut};
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::associated_token::token_distribution_rules::v0::TokenDistributionRulesV0;
use dpp::data_contract::associated_token::token_distribution_rules::v1::TokenDistributionRulesV1;
use dpp::data_contract::associated_token::token_distribution_rules::TokenDistributionRules;
use dpp::data_contract::associated_token::token_pre_programmed_distribution::v0::TokenPreProgrammedDistributionV0;
use dpp::data_contract::associated_token::token_pre_programmed_distribution::TokenPreProgrammedDistribution;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerationDocument, ContractModerationReason,
    ContractModerators, ElectedModerators, InterimModerators,
};
use dpp::data_contract::config::v3::DataContractConfigV3;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::group::v0::GroupV0;
use dpp::data_contract::group::Group;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::group::GroupStateTransitionInfo;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::core_script::CoreScript;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::{AssetLockProof, InstantAssetLockProof};
use dpp::platform_value::{BinaryData, Identifier, Value};
use dpp::shielded::SerializedAction;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_base_transition::v1::DocumentBaseTransitionV1;
use dpp::state_transition::batch_transition::batched_transition::document_base_transition::v2::DocumentBaseTransitionV2;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::DocumentPurchaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionType;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::DocumentUpdatePriceTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentPurchaseTransition, DocumentTransferTransition, DocumentTransition,
    DocumentUpdatePriceTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
use dpp::state_transition::batch_transition::document_delete_transition::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::document_erase_transition::DocumentEraseTransitionV0;
use dpp::state_transition::batch_transition::document_index_only_delete_transition::DocumentIndexOnlyDeleteTransitionV0;
use dpp::state_transition::batch_transition::document_replace_transition::DocumentReplaceTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::SharePurchaseTransitionV0;
use dpp::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransition;
use dpp::state_transition::batch_transition::share_set_price_transition::v0::ShareSetPriceTransitionV0;
use dpp::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransition;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::ShareTransferTransitionV0;
use dpp::state_transition::batch_transition::share_transfer_transition::ShareTransferTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::TokenBurnFromPoolTransitionV0;
use dpp::state_transition::batch_transition::token_burn_transition::TokenBurnTransitionV0;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::{
    TokenClaimToPoolTransitionV0, TokenClaimToPoolTransitionV1,
};
use dpp::state_transition::batch_transition::token_claim_transition::TokenClaimTransitionV0;
use dpp::state_transition::batch_transition::token_config_update_transition::TokenConfigUpdateTransitionV0;
use dpp::state_transition::batch_transition::token_destroy_frozen_funds_transition::TokenDestroyFrozenFundsTransitionV0;
use dpp::state_transition::batch_transition::token_direct_purchase_to_pool_transition::TokenDirectPurchaseToPoolTransitionV0;
use dpp::state_transition::batch_transition::token_direct_purchase_transition::TokenDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::token_emergency_action_transition::TokenEmergencyActionTransitionV0;
use dpp::state_transition::batch_transition::token_freeze_transition::TokenFreezeTransitionV0;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::TokenSetPriceForDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::token_shield_transition::TokenShieldTransitionV0;
use dpp::state_transition::batch_transition::token_shielded_transfer_transition::TokenShieldedTransferTransitionV0;
use dpp::state_transition::batch_transition::token_transfer_transition::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::token_unfreeze_transition::TokenUnfreezeTransitionV0;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransitionV0;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1, DocumentCreateTransition,
    DocumentDeleteTransition, DocumentEraseTransition, DocumentIndexOnlyDeleteTransition,
    DocumentReplaceTransition, TokenBurnFromPoolTransition, TokenBurnTransition,
    TokenClaimToPoolTransition, TokenClaimTransition, TokenConfigUpdateTransition,
    TokenDestroyFrozenFundsTransition, TokenDirectPurchaseToPoolTransition,
    TokenDirectPurchaseTransition, TokenEmergencyActionTransition, TokenFreezeTransition,
    TokenMintToPoolTransition, TokenMintTransition, TokenSetPriceForDirectPurchaseTransition,
    TokenShieldTransition, TokenShieldedTransferTransition, TokenTransferTransition,
    TokenUnfreezeTransition, TokenUnshieldTransition,
};
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::{
    ContractFeeClaimTransition, ContractFeePot,
};
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::{
    ContractUserModerationAction, ContractUserModerationTransition,
};
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0, DataContractCreateTransitionV1,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::v0::IdentityCreditWithdrawalTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::{StateTransition, StateTransitionType};
use dpp::tests::fixtures::get_dashpay_contract_fixture;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_payment_info::v1::{TokenPaymentInfoV1, TokenShieldedPayment};
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::{OrderCosts, PlatformVersion};
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::emergency_switch_vote::v0::EmergencySwitchVoteV0;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
use dpp::voting::votes::yes_no_vote::YesNoVote;
use dpp::voting::votes::Vote;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::iter::successors;

/// The constants of `OrderCosts` that count something in a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Constant {
    Signature,
    CurveSignature,
    HashSignature,
    Address,
    IdentityKey,
    BatchMember,
    Contract,
    Bundle,
    BundleAction,
}

/// How the work counts that grows with a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// So many times one of the constants.
    Counted(Constant, usize),
    /// It is only decoded, hashed, compared or stored once, so its size counts.
    Kilobytes,
    /// It belongs to a contract, each kilobyte of which counts for more.
    ContractKilobytes,
    /// The block that runs it counts this from its state, in `read_cost_v0`.
    Reads(&'static str),
    /// It needs no count, for this reason.
    Free(&'static str),
}

impl Display for Part {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Part::Counted(constant, count) => write!(f, "{count} x {constant:?}"),
            Part::Kilobytes => write!(f, "its kilobytes"),
            Part::ContractKilobytes => write!(f, "its kilobytes as those of a contract"),
            Part::Reads(what) => write!(f, "the block counts {what}"),
            Part::Free(why) => write!(f, "free: {why}"),
        }
    }
}

const OWN_SIGNATURE: Part = Part::Free("one signature is part of every transition");
const FEW: Part = Part::Free("16 at most, which is little beside the rest of a contract");
const FEE_STRATEGY: Part = Part::Free("at most four steps, which name addresses that count");
const INDEX_LEVELS: Part = Part::Reads("the index levels, references and contracts of the type");
const PATTERNS: Part = Part::Reads("the steps of checking them against the patterns of the type");

/// All fields of the format in which a transition carries a contract. `add_contract` deals with those
/// that can grow.
const CONTRACT_FIELDS: [&str; 16] = [
    "id",
    "config",
    "version",
    "owner_id",
    "definitions",
    "document_definitions",
    "created_at",
    "updated_at",
    "created_at_block_height",
    "updated_at_block_height",
    "created_at_epoch",
    "updated_at_epoch",
    "groups",
    "tokens",
    "keywords",
    "description",
];

/// The fields of a transition whose length is not fixed.
#[derive(Debug, Default)]
struct Parts(Vec<(&'static str, Part)>);

impl Parts {
    fn of(transition: &StateTransition) -> Self {
        let mut parts = Self::default();
        parts.add_transition(transition);
        parts
    }

    fn add(&mut self, field: &'static str, part: Part) {
        self.0.push((field, part));
    }

    fn count(&mut self, field: &'static str, constant: Constant, count: usize) {
        self.add(field, Part::Counted(constant, count));
    }

    /// The sum of all parts, for a transition of `size` bytes.
    fn cost(&self, size: usize, costs: &OrderCosts) -> u64 {
        let OrderCosts {
            limit: _,
            rest_share: _,
            longest: _,
            transition,
            kilobyte,
            signature,
            curve_signature,
            hash_signature,
            address,
            identity_key,
            batch_member,
            // Only the block that runs it can count these.
            index_level_written: _,
            index_level_removed: _,
            reference: _,
            contract_loaded: _,
            contract_loaded_kilobyte: _,
            contract_property_built: _,
            contract_property_parsed: _,
            contracts_kept: _,
            contract_unpacked_kilobyte: _,
            candidate_compared: _,
            pattern_steps: _,
            document_kilobyte: _,
            document_elements: _,
            passes_of_a_change: _,
            passes_of_a_creation: _,
            passes_of_a_deletion: _,
            group_member: _,
            claimed_epoch: _,
            expiring_tree: _,
            expiring_weight: _,
            expiring_drawn_level: _,
            write_before_ranking_nanos: _,
            contract,
            contract_kilobyte,
            bundle,
            bundle_action,
        } = *costs;
        let kilobytes = size.div_ceil(1024) as u64;
        let mut cost = u64::from(transition) + kilobytes * u64::from(kilobyte);
        let mut addresses = 0_u64;
        for (_, part) in &self.0 {
            let Part::Counted(constant, count) = *part else {
                continue;
            };
            let count = count as u64;
            cost += match constant {
                Constant::Address => {
                    addresses += count;
                    0
                }
                Constant::Signature => count * u64::from(signature),
                Constant::CurveSignature => count * u64::from(curve_signature),
                Constant::HashSignature => count * u64::from(hash_signature),
                Constant::IdentityKey => count * u64::from(identity_key),
                Constant::BatchMember => count * u64::from(batch_member),
                Constant::Contract => {
                    count * (u64::from(contract) + kilobytes * u64::from(contract_kilobyte))
                }
                Constant::Bundle => count * u64::from(bundle),
                Constant::BundleAction => count * u64::from(bundle_action),
            };
        }
        // The two of a plain payment are part of every transition.
        cost + addresses.saturating_sub(2) * u64::from(address)
    }

    fn add_transition(&mut self, transition: &StateTransition) {
        match transition {
            StateTransition::DataContractCreate(create) => self.add_contract_create(create),
            StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
                DataContractUpdateTransitionV0 {
                    identity_contract_nonce: _,
                    data_contract,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                self.add_own_signature(signature);
                self.add_contract(data_contract);
            }
            StateTransition::Batch(batch) => self.add_batch(batch),
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0 {
                    public_keys,
                    asset_lock_proof,
                    user_fee_increase: _,
                    signature,
                    identity_id: _,
                },
            )) => {
                self.add_new_keys("public_keys", public_keys);
                self.add_asset_lock(asset_lock_proof);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                IdentityTopUpTransitionV0 {
                    asset_lock_proof,
                    identity_id: _,
                    user_fee_increase: _,
                    signature,
                },
            )) => {
                self.add_asset_lock(asset_lock_proof);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityCreditWithdrawal(withdrawal) => {
                self.add_identity_withdrawal(withdrawal)
            }
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    identity_id: _,
                    revision: _,
                    nonce: _,
                    add_public_keys,
                    disable_public_keys,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                self.add_new_keys("add_public_keys", add_public_keys);
                let disabled = disable_public_keys.len();
                self.count("disable_public_keys", Constant::IdentityKey, disabled);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
                IdentityCreditTransferTransitionV0 {
                    identity_id: _,
                    recipient_id: _,
                    amount: _,
                    nonce: _,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => self.add_own_signature(signature),
            StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                MasternodeVoteTransitionV0 {
                    pro_tx_hash: _,
                    voter_identity_id: _,
                    vote,
                    nonce: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                self.add_vote(vote);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityCreditTransferToAddresses(
                IdentityCreditTransferToAddressesTransition::V0(
                    IdentityCreditTransferToAddressesTransitionV0 {
                        identity_id: _,
                        recipient_addresses,
                        nonce: _,
                        user_fee_increase: _,
                        signature_public_key_id: _,
                        signature,
                    },
                ),
            ) => {
                let recipients = recipient_addresses.len();
                self.count("recipient_addresses", Constant::Address, recipients);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0 {
                        public_keys,
                        inputs,
                        output: _,
                        fee_strategy: _,
                        user_fee_increase: _,
                        input_witnesses,
                    },
                ),
            ) => {
                self.add_new_keys("public_keys", public_keys);
                self.count("inputs", Constant::Address, inputs.len());
                self.add("fee_strategy", FEE_STRATEGY);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::IdentityTopUpFromAddresses(
                IdentityTopUpFromAddressesTransition::V0(IdentityTopUpFromAddressesTransitionV0 {
                    inputs,
                    output: _,
                    identity_id: _,
                    fee_strategy: _,
                    user_fee_increase: _,
                    input_witnesses,
                }),
            ) => {
                self.count("inputs", Constant::Address, inputs.len());
                self.add("fee_strategy", FEE_STRATEGY);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                AddressFundsTransferTransitionV0 {
                    inputs,
                    outputs,
                    fee_strategy: _,
                    user_fee_increase: _,
                    input_witnesses,
                },
            )) => {
                self.count("inputs", Constant::Address, inputs.len());
                self.count("outputs", Constant::Address, outputs.len());
                self.add("fee_strategy", FEE_STRATEGY);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::AddressFundingFromAssetLock(
                AddressFundingFromAssetLockTransition::V0(
                    AddressFundingFromAssetLockTransitionV0 {
                        asset_lock_proof,
                        inputs,
                        outputs,
                        fee_strategy: _,
                        user_fee_increase: _,
                        signature,
                        input_witnesses,
                    },
                ),
            ) => {
                self.add_asset_lock(asset_lock_proof);
                self.count("inputs", Constant::Address, inputs.len());
                self.count("outputs", Constant::Address, outputs.len());
                self.add("fee_strategy", FEE_STRATEGY);
                self.add_own_signature(signature);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::AddressCreditWithdrawal(AddressCreditWithdrawalTransition::V0(
                AddressCreditWithdrawalTransitionV0 {
                    inputs,
                    output: _,
                    fee_strategy: _,
                    core_fee_per_byte: _,
                    pooling: _,
                    output_script: _,
                    user_fee_increase: _,
                    input_witnesses,
                },
            )) => {
                self.count("inputs", Constant::Address, inputs.len());
                self.add("fee_strategy", FEE_STRATEGY);
                self.count("withdrawal document", Constant::BatchMember, 1);
                self.add("output_script", Part::Kilobytes);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
                inputs,
                actions,
                amount: _,
                anchor: _,
                proof: _,
                binding_signature: _,
                fee_strategy: _,
                user_fee_increase: _,
                input_witnesses,
            })) => {
                self.count("inputs", Constant::Address, inputs.len());
                self.add_bundle(actions);
                self.add("fee_strategy", FEE_STRATEGY);
                self.add_witnesses(input_witnesses);
            }
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
                ShieldedTransferTransitionV0 {
                    actions,
                    value_balance: _,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                },
            )) => self.add_bundle(actions),
            StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
                output_address: _,
                actions,
                unshielding_amount: _,
                anchor: _,
                proof: _,
                binding_signature: _,
            })) => self.add_bundle(actions),
            StateTransition::ShieldFromAssetLock(shield) => match shield {
                ShieldFromAssetLockTransition::V0(ShieldFromAssetLockTransitionV0 {
                    asset_lock_proof,
                    actions,
                    value_balance: _,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    surplus_output: _,
                    signature,
                })
                | ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
                    asset_lock_proof,
                    actions,
                    value_balance: _,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    surplus_output: _,
                    signature,
                }) => {
                    self.add_asset_lock(asset_lock_proof);
                    self.add_bundle(actions);
                    self.add_own_signature(signature);
                }
            },
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
                ShieldedWithdrawalTransitionV0 {
                    actions,
                    unshielding_amount: _,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    core_fee_per_byte: _,
                    pooling: _,
                    output_script: _,
                },
            )) => {
                self.add_bundle(actions);
                self.count("withdrawal document", Constant::BatchMember, 1);
                self.add("output_script", Part::Kilobytes);
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(
                    IdentityCreateFromShieldedPoolTransitionV0 {
                        public_keys,
                        denomination: _,
                        actions,
                        anchor: _,
                        proof: _,
                        binding_signature: _,
                        send_to_address_on_creation_failure: _,
                        identity_id: _,
                    },
                ),
            ) => {
                self.add_new_keys("public_keys", public_keys);
                self.add_bundle(actions);
            }
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
                ShieldFromIdentityTransitionV0 {
                    identity_id: _,
                    amount: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    nonce: _,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                self.add_bundle(actions);
                self.add_own_signature(signature);
            }
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(
                    IdentityTopUpFromShieldedPoolTransitionV0 {
                        identity_id: _,
                        actions,
                        top_up_amount: _,
                        anchor: _,
                        proof: _,
                        binding_signature: _,
                    },
                ),
            ) => self.add_bundle(actions),
            StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
                IdentityKeyLimitsUpdateTransitionV0 {
                    identity_id: _,
                    nonce: _,
                    key_id: _,
                    total_budget: _,
                    expires_at: _,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => self.add_own_signature(signature),
            StateTransition::ContractUserModeration(ContractUserModerationTransition::V0(
                ContractUserModerationTransitionV0 {
                    owner_id: _,
                    data_contract_id: _,
                    identity_contract_nonce: _,
                    action,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                self.add_moderation(action);
                self.add_own_signature(signature);
            }
            StateTransition::ContractFeeClaim(ContractFeeClaimTransition::V0(
                ContractFeeClaimTransitionV0 {
                    owner_id: _,
                    data_contract_id: _,
                    identity_contract_nonce: _,
                    pot,
                    user_fee_increase: _,
                    signature_public_key_id: _,
                    signature,
                },
            )) => {
                match pot {
                    ContractFeePot::Owner => self.count("pot", Constant::Address, 3),
                    // It pays a share to each. These take the place of the two of a payment.
                    ContractFeePot::Moderators => self.count("pot", Constant::Address, 31),
                }
                self.add_own_signature(signature);
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(
                    TokenShieldedTransferWithShieldedFeeTransitionV0 {
                        data_contract_id: _,
                        token_contract_position: _,
                        token_id: _,
                        token_actions,
                        token_anchor: _,
                        token_proof: _,
                        token_binding_signature: _,
                        fee_actions,
                        fee_anchor: _,
                        fee_proof: _,
                        fee_binding_signature: _,
                        credit_amount: _,
                    },
                ),
            )
            | StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(
                    TokenUnshieldWithShieldedFeeTransitionV0 {
                        data_contract_id: _,
                        token_contract_position: _,
                        token_id: _,
                        recipient_id: _,
                        amount: _,
                        token_actions,
                        token_anchor: _,
                        token_proof: _,
                        token_binding_signature: _,
                        fee_actions,
                        fee_anchor: _,
                        fee_proof: _,
                        fee_binding_signature: _,
                        credit_amount: _,
                    },
                ),
            )
            | StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(
                    TokenPurchaseFromShieldedPoolTransitionV0 {
                        data_contract_id: _,
                        token_contract_position: _,
                        token_id: _,
                        token_count: _,
                        total_agreed_price: _,
                        token_actions,
                        token_anchor: _,
                        token_proof: _,
                        token_binding_signature: _,
                        fee_actions,
                        fee_anchor: _,
                        fee_proof: _,
                        fee_binding_signature: _,
                        credit_amount: _,
                    },
                ),
            ) => {
                self.add_bundle(token_actions);
                self.add_bundle(fee_actions);
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(create) => match create {
                PrivateDocumentCreateFromShieldedPoolTransition::V0(
                    PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                        data_contract_id: _,
                        document_type_name: _,
                        entries,
                        actions,
                        value_balance: _,
                        anchor: _,
                        proof: _,
                        binding_signature: _,
                    },
                ) => {
                    self.add_private_entries(entries);
                    self.add_bundle(actions);
                }
                PrivateDocumentCreateFromShieldedPoolTransition::V1(
                    PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                        targets,
                        actions,
                        value_balance: _,
                        anchor: _,
                        proof: _,
                        binding_signature: _,
                    },
                ) => {
                    for target in targets {
                        let PrivateDocumentEntriesTarget {
                            data_contract_id: _,
                            document_type_name: _,
                            bucket: _,
                            entries,
                        } = target;
                        self.add_private_entries(entries);
                    }
                    self.add_bundle(actions);
                }
            },
        }
    }

    fn add_own_signature(&mut self, signature: &BinaryData) {
        self.add("signature", OWN_SIGNATURE);
        self.add_signature(signature);
    }

    /// The kinds of keys whose signatures have 96 bytes take long to check, and so does SLH-DSA.
    fn add_signature(&mut self, signature: &BinaryData) {
        match signature.len() {
            96 => self.count("signature", Constant::CurveSignature, 1),
            7_856 => self.count("signature", Constant::HashSignature, 1),
            _ => {}
        }
    }

    /// The contract is that of the entries, and the type has no indexes.
    fn add_private_entries(&mut self, entries: &[BinaryData]) {
        self.add("targets", Part::Reads("the contract of each"));
        self.add("document_type_name", Part::Kilobytes);
        if !entries.is_empty() {
            self.add("entries", Part::Kilobytes);
        }
    }

    /// The proof has a length that follows from the number of actions.
    fn add_bundle(&mut self, actions: &[SerializedAction]) {
        self.count("proof", Constant::Bundle, 1);
        self.count("actions", Constant::BundleAction, actions.len());
        for action in actions {
            let SerializedAction {
                nullifier: _,
                rk: _,
                cmx: _,
                encrypted_note: _,
                cv_net: _,
                spend_auth_sig: _,
            } = action;
            self.add("encrypted_note", Part::Kilobytes);
        }
    }

    fn add_new_keys(&mut self, field: &'static str, keys: &[IdentityPublicKeyInCreation]) {
        self.count(field, Constant::IdentityKey, keys.len());
        for key in keys {
            let (bounds, signature) = match key {
                IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
                    id: _,
                    key_type: _,
                    purpose: _,
                    security_level: _,
                    contract_bounds,
                    read_only: _,
                    data: _,
                    signature,
                })
                | IdentityPublicKeyInCreation::V1(IdentityPublicKeyInCreationV1 {
                    id: _,
                    key_type: _,
                    purpose: _,
                    security_level: _,
                    contract_bounds,
                    read_only: _,
                    data: _,
                    total_budget: _,
                    expires_at: _,
                    signature,
                }) => (contract_bounds, signature),
            };
            self.add("key data", Part::Kilobytes);
            self.add(
                "key signature",
                Part::Free("one of each key, part of what a key counts"),
            );
            self.add_signature(signature);
            match bounds {
                None => {}
                Some(ContractBounds::SingleContract { id: _ })
                | Some(ContractBounds::ContractGroup { id: _ }) => {
                    self.add("contract_bounds", Part::Reads("the contract"));
                }
                Some(ContractBounds::SingleContractDocumentType {
                    id: _,
                    document_type_name: _,
                }) => {
                    self.add("contract_bounds", Part::Reads("the contract"));
                    self.add("contract_bounds.document_type_name", Part::Kilobytes);
                }
            }
        }
    }

    fn add_witnesses(&mut self, witnesses: &[AddressWitness]) {
        for witness in witnesses {
            match witness {
                AddressWitness::P2pkh { signature: _ } => {
                    self.count("signature of an address", Constant::Signature, 1);
                }
                AddressWitness::P2sh {
                    signatures,
                    redeem_script: _,
                } => {
                    let count = signatures.len();
                    self.count("signatures of an address", Constant::Signature, count);
                    // A signature is tried with each of 16 keys at most.
                    let reason = "nobody can pay to such an address any more";
                    self.add("redeem_script", Part::Free(reason));
                }
                AddressWitness::P2pqkh {
                    key_type: _,
                    public_key: _,
                    signature,
                    store_public_key: _,
                } => {
                    self.add_signature(signature);
                    self.count("signature of an address", Constant::Signature, 1);
                    self.add("public_key", Part::Kilobytes);
                }
                AddressWitness::P2pqkhStoredKey {
                    key_type: _,
                    signature,
                } => {
                    self.add_signature(signature);
                    self.count("signature of an address", Constant::Signature, 1);
                }
                AddressWitness::P2pqsh { threshold: _, keys } => {
                    let mut signing = 0;
                    for key in keys {
                        match key {
                            P2pqshKeyWitness::Hash {
                                key_type: _,
                                key_hash: _,
                            } => {}
                            P2pqshKeyWitness::Signature {
                                key_type: _,
                                public_key: _,
                                signature,
                            } => {
                                self.add_signature(signature);
                                signing += 1;
                            }
                        }
                    }
                    self.count("signatures of an address", Constant::Signature, signing);
                    self.add("keys", Part::Kilobytes);
                }
            }
        }
    }

    fn add_asset_lock(&mut self, proof: &AssetLockProof) {
        match proof {
            AssetLockProof::Instant(InstantAssetLockProof {
                instant_lock,
                transaction,
                output_index: _,
            }) => {
                let InstantLock {
                    version: _,
                    inputs: _,
                    txid: _,
                    cyclehash: _,
                    signature: _,
                } = instant_lock;
                let Transaction {
                    version: _,
                    lock_time: _,
                    input: _,
                    output: _,
                    special_transaction_payload: _,
                } = transaction;
                // It is checked against the quorums of two times at most.
                self.count("instant_lock.signature", Constant::CurveSignature, 2);
                self.add("instant_lock.inputs", Part::Kilobytes);
                self.add("transaction.input", Part::Kilobytes);
                self.add("transaction.output", Part::Kilobytes);
                self.add("transaction payload", Part::Kilobytes);
            }
            AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height: _,
                out_point: _,
                // Dash Core has to be asked for the transaction.
            }) => self.count("out_point", Constant::CurveSignature, 1),
        }
    }

    fn add_identity_withdrawal(&mut self, withdrawal: &IdentityCreditWithdrawalTransition) {
        self.count("withdrawal document", Constant::BatchMember, 1);
        match withdrawal {
            IdentityCreditWithdrawalTransition::V0(IdentityCreditWithdrawalTransitionV0 {
                identity_id: _,
                amount: _,
                core_fee_per_byte: _,
                pooling: _,
                output_script: _,
                nonce: _,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                self.add("output_script", Part::Kilobytes);
            }
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id: _,
                amount: _,
                core_fee_per_byte: _,
                pooling: _,
                output_script,
                nonce: _,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                match output_script {
                    Some(_) => self.add("output_script", Part::Kilobytes),
                    // It looks for one of the identity's transfer keys, of which it reads 257 at most.
                    None => self.count("no output_script", Constant::BatchMember, 1),
                }
            }
        }
    }

    fn add_vote(&mut self, vote: &Vote) {
        match vote {
            Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
                vote_poll,
                resource_vote_choice: _,
            })) => match vote_poll {
                VotePoll::ContestedDocumentResourceVotePoll(
                    ContestedDocumentResourceVotePoll {
                        contract_id: _,
                        document_type_name: _,
                        index_name: _,
                        index_values: _,
                    },
                ) => {
                    self.add("document_type_name", Part::Reads("the contract"));
                    self.add("index_name", Part::Kilobytes);
                    self.add(
                        "index_values",
                        Part::Free("they lead to one poll, and an index has few properties"),
                    );
                }
                VotePoll::YesNoVotePoll(_) => {}
            },
            Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
                vote_poll_id: _,
                vote_choice: _,
            })) => {}
            Vote::EmergencySwitchVote(EmergencySwitchVote::V0(EmergencySwitchVoteV0 {
                switch: _,
                flipped: _,
            })) => {}
        }
    }

    fn add_moderation(&mut self, action: &ContractUserModerationAction) {
        match action {
            ContractUserModerationAction::Ban {
                identity_id: _,
                reason,
            }
            | ContractUserModerationAction::Suspend {
                identity_id: _,
                until: _,
                reason,
            }
            | ContractUserModerationAction::Warn {
                identity_id: _,
                reason,
            } => self.add_reason(reason),
            ContractUserModerationAction::Unban { identity_id: _ }
            | ContractUserModerationAction::Unsuspend { identity_id: _ }
            | ContractUserModerationAction::ClearWarnings { identity_id: _ } => {}
            ContractUserModerationAction::DeleteDocument {
                document_type_name: _,
                document_id: _,
                reason,
            }
            | ContractUserModerationAction::DeleteSettledDocument {
                document_type_name: _,
                document_id: _,
                reason,
            } => {
                self.add("document_type_name", INDEX_LEVELS);
                self.add_reason(reason);
            }
            ContractUserModerationAction::RestoreDocument {
                document_type_name: _,
                document: _,
            } => {
                self.add("document_type_name", INDEX_LEVELS);
                self.add("document", Part::Kilobytes);
            }
            ContractUserModerationAction::ChangeDocumentFields {
                document_type_name: _,
                document_id: _,
                fields: _,
                reason,
            } => {
                self.add("document_type_name", INDEX_LEVELS);
                self.add("fields", INDEX_LEVELS);
                self.add(
                    "document_type_name",
                    Part::Reads("the steps of checking all strings that the type allows"),
                );
                self.add_reason(reason);
            }
            ContractUserModerationAction::ApproveTeamAction { action_id: _ } => {
                self.add(
                    "action_id",
                    Part::Reads("a deletion of the largest document, and all moderators"),
                );
            }
        }
    }

    fn add_reason(&mut self, reason: &ContractModerationReason) {
        let ContractModerationReason {
            code: _,
            text: _,
            documents,
            reason_document_id: _,
        } = reason;
        self.add("reason.text", Part::Kilobytes);
        for document in documents {
            let ContractModerationDocument {
                document_type_name: _,
                document_id: _,
            } = document;
            self.add("reason.documents", Part::Kilobytes);
        }
    }

    fn add_contract_create(&mut self, create: &DataContractCreateTransition) {
        match create {
            DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                data_contract,
                identity_nonce: _,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                self.add_contract(data_contract);
            }
            DataContractCreateTransition::V1(DataContractCreateTransitionV1 {
                data_contract,
                identity_nonce: _,
                contract_group,
                contract_group_memberships,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                self.add_contract(data_contract);
                if let Some(ContractGroupRegistration {
                    admins,
                    name: _,
                    description: _,
                }) = contract_group
                {
                    self.add("contract_group.name", Part::Kilobytes);
                    self.add("contract_group.description", Part::Kilobytes);
                    if !admins.is_empty() {
                        self.add("contract_group.admins", FEW);
                    }
                }
                for membership in contract_group_memberships {
                    let ContractGroupMembership {
                        contract_group_id: _,
                        member,
                    } = membership;
                    match member {
                        ContractGroupMember::Contract
                        | ContractGroupMember::DocumentType(_)
                        | ContractGroupMember::Token(_) => {}
                    }
                    self.add("contract_group_memberships", FEW);
                }
            }
        }
    }

    fn add_contract(&mut self, contract: &DataContractInSerializationFormat) {
        self.count("data_contract", Constant::Contract, 1);
        let contract = match contract {
            // No transition carries one of these formats any more.
            DataContractInSerializationFormat::V0(_)
            | DataContractInSerializationFormat::V1(_)
            | DataContractInSerializationFormat::V2(_) => return,
            DataContractInSerializationFormat::V3(contract) => contract,
        };
        // Its type has no name outside of its crate, so a test compares its fields with these.
        self.add_contract_config(&contract.config);
        self.add("definitions", Part::ContractKilobytes);
        if !contract.document_definitions.is_empty() {
            self.add("document_definitions", Part::ContractKilobytes);
            let named = Part::Reads("the size of each");
            self.add("contracts that document_definitions name", named);
        }
        for group in contract.groups.values() {
            let Group::V0(GroupV0 {
                members: _,
                required_power: _,
            }) = group;
            self.add("groups.members", Part::ContractKilobytes);
        }
        for token in contract.tokens.values() {
            self.add_token_configuration(token);
        }
        if !contract.keywords.is_empty() {
            self.add(
                "keywords",
                Part::Free("100 documents at most, which is less than any contract counts"),
            );
        }
        self.add(
            "description",
            Part::Free("one document, part of what a contract counts"),
        );
    }

    fn add_contract_config(&mut self, config: &DataContractConfig) {
        let config = match config {
            DataContractConfig::V0(_) | DataContractConfig::V1(_) => return,
            DataContractConfig::V2(config) => &DataContractConfigV3::from(config.clone()),
            DataContractConfig::V3(config) => config,
        };
        let DataContractConfigV3 {
            can_be_deleted: _,
            readonly: _,
            keeps_history: _,
            documents_keep_history_contract_default: _,
            documents_mutable_contract_default: _,
            documents_can_be_deleted_contract_default: _,
            requires_identity_encryption_bounded_key: _,
            requires_identity_decryption_bounded_key: _,
            sized_integer_types: _,
            moderation,
            roles: _,
            fee_shares,
        } = config;
        if let Some(ContractFeeShares::V0(ContractFeeSharesV0 {
            total: _,
            locked_until: _,
            allocations,
        })) = fee_shares
        {
            self.count(
                "config.fee_shares.allocations",
                Constant::Address,
                allocations.len(),
            );
        }
        self.add("config.roles", Part::ContractKilobytes);
        self.add("contracts in config.roles", Part::Reads("the contracts"));
        let Some(ContractModerationConfig {
            banlist: _,
            suspensions: _,
            moderators,
            warnings: _,
        }) = moderation
        else {
            return;
        };
        let named = match moderators {
            ContractModerators::ContractOwner => None,
            ContractModerators::AppointedModerators(moderators) => Some(moderators),
            ContractModerators::Elected(elected) => {
                let ElectedModerators {
                    join_window: _,
                    vote_window: _,
                    challenge_cool_down: _,
                    election_delay: _,
                    max_added_moderators: _,
                    moderated_document_types: _,
                    interim,
                    owner_protected: _,
                } = elected.as_ref();
                self.add("moderated_document_types", Part::ContractKilobytes);
                match interim {
                    InterimModerators::AppointedModerators(moderators) => Some(moderators),
                    InterimModerators::ContractOwner
                    | InterimModerators::NotYetUsable
                    | InterimModerators::NoModeration => None,
                }
            }
        };
        if named.is_some() {
            self.add("config.moderators", FEW);
        }
    }

    fn add_token_configuration(&mut self, token: &TokenConfiguration) {
        let base = match token {
            TokenConfiguration::V0(base)
            | TokenConfiguration::V1(TokenConfigurationV1 {
                base,
                has_shielded_pool: _,
                minimum_pool_notes_for_outgoing: _,
                minimum_pool_notes_for_outgoing_change_rules: _,
                transferable: _,
            }) => base,
        };
        let TokenConfigurationV0 {
            conventions: _,
            conventions_change_rules: _,
            base_supply: _,
            max_supply: _,
            keeps_history: _,
            start_as_paused: _,
            allow_transfer_to_frozen_balance: _,
            max_supply_change_rules: _,
            distribution_rules,
            marketplace_rules: _,
            manual_minting_rules: _,
            manual_burning_rules: _,
            freeze_rules: _,
            unfreeze_rules: _,
            destroy_frozen_funds_rules: _,
            emergency_action_rules: _,
            main_control_group: _,
            main_control_group_can_be_modified: _,
            description: _,
        } = base;
        self.add("tokens", Part::ContractKilobytes);
        self.add("tokens.conventions", Part::ContractKilobytes);
        self.add("tokens.description", Part::ContractKilobytes);
        let (perpetual, pre_programmed) = match distribution_rules {
            TokenDistributionRules::V0(TokenDistributionRulesV0 {
                perpetual_distribution,
                perpetual_distribution_rules: _,
                pre_programmed_distribution,
                new_tokens_destination_identity: _,
                new_tokens_destination_identity_rules: _,
                minting_allow_choosing_destination: _,
                minting_allow_choosing_destination_rules: _,
                change_direct_purchase_pricing_rules: _,
            })
            | TokenDistributionRules::V1(TokenDistributionRulesV1 {
                perpetual_distribution,
                perpetual_distribution_rules: _,
                pre_programmed_distribution,
                new_tokens_destination_identity: _,
                new_tokens_destination_identity_rules: _,
                minting_allow_choosing_destination: _,
                minting_allow_choosing_destination_rules: _,
                change_direct_purchase_pricing_rules: _,
                once_per_identity_distribution: _,
            }) => (perpetual_distribution, pre_programmed_distribution),
        };
        if perpetual.is_some() {
            self.add("tokens.perpetual_distribution", Part::ContractKilobytes);
        }
        if let Some(TokenPreProgrammedDistribution::V0(TokenPreProgrammedDistributionV0 {
            distributions: _,
        })) = pre_programmed
        {
            self.add(
                "tokens.pre_programmed_distribution",
                Part::ContractKilobytes,
            );
        }
    }

    fn add_batch(&mut self, batch: &BatchTransition) {
        match batch {
            BatchTransition::V0(BatchTransitionV0 {
                owner_id: _,
                transitions,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                self.count("transitions", Constant::BatchMember, transitions.len());
                for document in transitions {
                    self.add_document(document);
                }
            }
            BatchTransition::V1(BatchTransitionV1 {
                owner_id: _,
                transitions,
                user_fee_increase: _,
                signature_public_key_id: _,
                signature,
            }) => {
                self.add_own_signature(signature);
                self.count("transitions", Constant::BatchMember, transitions.len());
                for member in transitions {
                    match member {
                        BatchedTransition::Document(document) => self.add_document(document),
                        BatchedTransition::Token(token) => self.add_token(token),
                        BatchedTransition::Share(share) => self.add_share(share),
                    }
                }
            }
        }
    }

    /// Nothing in it grows. How many others have shares makes no difference: each claims what it is
    /// owed itself.
    fn add_share(&mut self, share: &ShareTransition) {
        let base = match share {
            ShareTransition::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
                base,
                recipient_id: _,
                shares: _,
            })) => base,
            ShareTransition::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
                base,
                offer: _,
            })) => base,
            ShareTransition::Purchase(SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
                base,
                seller_id: _,
                shares: _,
                total_agreed_price: _,
            })) => base,
        };
        let ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: _,
            data_contract_id: _,
        }) = base;
        self.add("data_contract_id", Part::Reads("its contract"));
    }

    fn add_document(&mut self, document: &DocumentTransition) {
        let base = match document {
            DocumentTransition::Create(DocumentCreateTransition::V0(
                DocumentCreateTransitionV0 {
                    base,
                    entropy: _,
                    data: _,
                    prefunded_voting_balance: _,
                },
            )) => {
                self.add("data", INDEX_LEVELS);
                self.add(
                    "strings in data, with those that the block generates",
                    PATTERNS,
                );
                self.add("prefunded_voting_balance", INDEX_LEVELS);
                base
            }
            DocumentTransition::Replace(DocumentReplaceTransition::V0(
                DocumentReplaceTransitionV0 {
                    base,
                    revision: _,
                    data: _,
                },
            )) => {
                self.add("data", INDEX_LEVELS);
                self.add(
                    "strings in data, with those that the block generates",
                    PATTERNS,
                );
                base
            }
            DocumentTransition::IndexOnlyDelete(DocumentIndexOnlyDeleteTransition::V0(
                DocumentIndexOnlyDeleteTransitionV0 { base, data: _ },
            )) => {
                self.add("data", INDEX_LEVELS);
                self.add(
                    "strings in data, with those that the block generates",
                    PATTERNS,
                );
                base
            }
            DocumentTransition::Delete(DocumentDeleteTransition::V0(
                DocumentDeleteTransitionV0 { base },
            ))
            | DocumentTransition::Erase(DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
                base,
            })) => base,
            DocumentTransition::Transfer(DocumentTransferTransition::V0(
                DocumentTransferTransitionV0 {
                    base,
                    revision: _,
                    recipient_owner_id: _,
                },
            )) => base,
            DocumentTransition::UpdatePrice(DocumentUpdatePriceTransition::V0(
                DocumentUpdatePriceTransitionV0 {
                    base,
                    revision: _,
                    price: _,
                },
            ))
            | DocumentTransition::Purchase(DocumentPurchaseTransition::V0(
                DocumentPurchaseTransitionV0 {
                    base,
                    revision: _,
                    price: _,
                },
            )) => base,
        };
        self.add_document_base(base);
    }

    fn add_document_base(&mut self, base: &DocumentBaseTransition) {
        self.add("document_type_name", INDEX_LEVELS);
        let payment = match base {
            DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: _,
                identity_contract_nonce: _,
                document_type_name: _,
                data_contract_id: _,
            }) => return,
            DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: _,
                identity_contract_nonce: _,
                document_type_name: _,
                data_contract_id: _,
                token_payment_info,
            }) => token_payment_info,
            DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
                id: _,
                identity_contract_nonce: _,
                document_type_name: _,
                data_contract_id: _,
                token_payment_info,
                action_fee_agreement,
            }) => {
                match action_fee_agreement {
                    None => {}
                    Some(DocumentActionFeeAgreement::V0(DocumentActionFeeAgreementV0 {
                        owner: _,
                        moderators: _,
                        fee_multiplier: _,
                    })) => {}
                }
                token_payment_info
            }
        };
        match payment {
            None => {}
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: _,
                token_contract_position: _,
                minimum_token_cost: _,
                maximum_token_cost: _,
                gas_fees_paid_by: _,
            })) => self.add("token_payment_info", INDEX_LEVELS),
            Some(TokenPaymentInfo::V1(TokenPaymentInfoV1 {
                payment_token_contract_id: _,
                token_contract_position: _,
                minimum_token_cost: _,
                maximum_token_cost: _,
                gas_fees_paid_by: _,
                shielded_payment,
            })) => {
                let TokenShieldedPayment {
                    amount: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                } = shielded_payment.as_ref();
                self.add("token_payment_info", INDEX_LEVELS);
                self.add_bundle(actions);
            }
        }
    }

    fn add_token(&mut self, token: &TokenTransition) {
        let base = match token {
            TokenTransition::Burn(TokenBurnTransition::V0(TokenBurnTransitionV0 {
                base,
                burn_amount: _,
                public_note: _,
            })) => {
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::Mint(TokenMintTransition::V0(TokenMintTransitionV0 {
                base,
                issued_to_identity_id: _,
                amount: _,
                public_note: _,
            })) => {
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::Transfer(TokenTransferTransition::V0(TokenTransferTransitionV0 {
                base,
                amount: _,
                recipient_id: _,
                public_note: _,
                shared_encrypted_note: _,
                private_encrypted_note: _,
            })) => {
                self.add("public_note", Part::Kilobytes);
                self.add("shared_encrypted_note", Part::Kilobytes);
                self.add("private_encrypted_note", Part::Kilobytes);
                base
            }
            TokenTransition::Freeze(TokenFreezeTransition::V0(TokenFreezeTransitionV0 {
                base,
                identity_to_freeze_id: _,
                public_note: _,
            })) => {
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::Unfreeze(TokenUnfreezeTransition::V0(TokenUnfreezeTransitionV0 {
                base,
                frozen_identity_id: _,
                public_note: _,
            }))
            | TokenTransition::DestroyFrozenFunds(TokenDestroyFrozenFundsTransition::V0(
                TokenDestroyFrozenFundsTransitionV0 {
                    base,
                    frozen_identity_id: _,
                    public_note: _,
                },
            )) => {
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::Claim(TokenClaimTransition::V0(TokenClaimTransitionV0 {
                base,
                distribution_type,
                public_note: _,
            })) => {
                self.add_claim(distribution_type);
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::EmergencyAction(TokenEmergencyActionTransition::V0(
                TokenEmergencyActionTransitionV0 {
                    base,
                    emergency_action: _,
                    public_note: _,
                },
            )) => {
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::ConfigUpdate(TokenConfigUpdateTransition::V0(
                TokenConfigUpdateTransitionV0 {
                    base,
                    update_token_configuration_item,
                    public_note: _,
                },
            )) => {
                self.add_change_of_configuration(update_token_configuration_item);
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::DirectPurchase(TokenDirectPurchaseTransition::V0(
                TokenDirectPurchaseTransitionV0 {
                    base,
                    token_count: _,
                    total_agreed_price: _,
                },
            )) => base,
            TokenTransition::SetPriceForDirectPurchase(
                TokenSetPriceForDirectPurchaseTransition::V0(
                    TokenSetPriceForDirectPurchaseTransitionV0 {
                        base,
                        price,
                        public_note: _,
                    },
                ),
            ) => {
                match price {
                    None | Some(TokenPricingSchedule::SinglePrice(_)) => {}
                    Some(TokenPricingSchedule::SetPrices(_)) => self.add("price", Part::Kilobytes),
                }
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::Shield(TokenShieldTransition::V0(TokenShieldTransitionV0 {
                base,
                amount: _,
                actions,
                anchor: _,
                proof: _,
                binding_signature: _,
            }))
            | TokenTransition::Unshield(TokenUnshieldTransition::V0(TokenUnshieldTransitionV0 {
                base,
                amount: _,
                recipient_id: _,
                actions,
                anchor: _,
                proof: _,
                binding_signature: _,
            }))
            | TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(
                TokenShieldedTransferTransitionV0 {
                    base,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                },
            ))
            | TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(
                TokenDirectPurchaseToPoolTransitionV0 {
                    base,
                    token_count: _,
                    total_agreed_price: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                },
            )) => {
                self.add_bundle(actions);
                base
            }
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
                TokenMintToPoolTransitionV0 {
                    base,
                    amount: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    public_note: _,
                },
            ))
            | TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(
                TokenBurnFromPoolTransitionV0 {
                    base,
                    amount: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    public_note: _,
                },
            )) => {
                self.add_bundle(actions);
                self.add("public_note", Part::Kilobytes);
                base
            }
            TokenTransition::ClaimToPool(claim) => match claim {
                TokenClaimToPoolTransition::V0(TokenClaimToPoolTransitionV0 {
                    base,
                    distribution_type,
                    claim_up_to: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    public_note: _,
                })
                | TokenClaimToPoolTransition::V1(TokenClaimToPoolTransitionV1 {
                    base,
                    distribution_type,
                    claim_up_to: _,
                    amount: _,
                    actions,
                    anchor: _,
                    proof: _,
                    binding_signature: _,
                    public_note: _,
                }) => {
                    self.add_claim(distribution_type);
                    self.add_bundle(actions);
                    self.add("public_note", Part::Kilobytes);
                    base
                }
            },
        };
        let TokenBaseTransition::V0(TokenBaseTransitionV0 {
            identity_contract_nonce: _,
            token_contract_position: _,
            data_contract_id: _,
            token_id: _,
            using_group_info,
        }) = base;
        if let Some(GroupStateTransitionInfo {
            group_contract_position: _,
            action_id: _,
            action_is_proposer: _,
        }) = using_group_info
        {
            self.add("using_group_info", Part::Reads("the members of the group"));
        }
    }

    fn add_claim(&mut self, distribution_type: &TokenDistributionType) {
        match distribution_type {
            TokenDistributionType::PreProgrammed | TokenDistributionType::OncePerIdentity => {}
            TokenDistributionType::Perpetual => {
                let epochs = Part::Reads("the epochs, if evonodes share by their blocks");
                self.add("distribution_type", epochs);
            }
        }
    }

    fn add_change_of_configuration(&mut self, item: &TokenConfigurationChangeItem) {
        let stored = Part::Reads("the whole contract, which is stored again");
        match item {
            TokenConfigurationChangeItem::Conventions(_) => self.add("conventions", stored),
            TokenConfigurationChangeItem::PerpetualDistribution(_) => {
                self.add("perpetual_distribution", stored)
            }
            TokenConfigurationChangeItem::TokenConfigurationNoChange
            | TokenConfigurationChangeItem::ConventionsControlGroup(_)
            | TokenConfigurationChangeItem::ConventionsAdminGroup(_)
            | TokenConfigurationChangeItem::MaxSupply(_)
            | TokenConfigurationChangeItem::MaxSupplyControlGroup(_)
            | TokenConfigurationChangeItem::MaxSupplyAdminGroup(_)
            | TokenConfigurationChangeItem::PerpetualDistributionControlGroup(_)
            | TokenConfigurationChangeItem::PerpetualDistributionAdminGroup(_)
            | TokenConfigurationChangeItem::NewTokensDestinationIdentity(_)
            | TokenConfigurationChangeItem::NewTokensDestinationIdentityControlGroup(_)
            | TokenConfigurationChangeItem::NewTokensDestinationIdentityAdminGroup(_)
            | TokenConfigurationChangeItem::MintingAllowChoosingDestination(_)
            | TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(_)
            | TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(_)
            | TokenConfigurationChangeItem::ManualMinting(_)
            | TokenConfigurationChangeItem::ManualMintingAdminGroup(_)
            | TokenConfigurationChangeItem::ManualBurning(_)
            | TokenConfigurationChangeItem::ManualBurningAdminGroup(_)
            | TokenConfigurationChangeItem::Freeze(_)
            | TokenConfigurationChangeItem::FreezeAdminGroup(_)
            | TokenConfigurationChangeItem::Unfreeze(_)
            | TokenConfigurationChangeItem::UnfreezeAdminGroup(_)
            | TokenConfigurationChangeItem::DestroyFrozenFunds(_)
            | TokenConfigurationChangeItem::DestroyFrozenFundsAdminGroup(_)
            | TokenConfigurationChangeItem::EmergencyAction(_)
            | TokenConfigurationChangeItem::EmergencyActionAdminGroup(_)
            | TokenConfigurationChangeItem::MarketplaceTradeMode(_)
            | TokenConfigurationChangeItem::MarketplaceTradeModeControlGroup(_)
            | TokenConfigurationChangeItem::MarketplaceTradeModeAdminGroup(_)
            | TokenConfigurationChangeItem::MainControlGroup(_)
            | TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing(_)
            | TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingControlGroup(_)
            | TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingAdminGroup(_) => {}
        }
    }
}

fn id(number: usize) -> Identifier {
    Identifier::from([number as u8; 32])
}

fn address(number: usize) -> PlatformAddress {
    PlatformAddress::P2pqkh([number as u8; 32])
}

fn addresses<T>(from: usize, count: usize, value: T) -> BTreeMap<PlatformAddress, T>
where
    T: Copy,
{
    let numbers = from..from + count;
    numbers.map(|number| (address(number), value)).collect()
}

fn inputs(count: usize) -> BTreeMap<PlatformAddress, (u32, u64)> {
    addresses(100, count, (1, 1))
}

fn bytes(count: usize) -> BinaryData {
    vec![1; count].into()
}

fn text(count: usize) -> String {
    "a".repeat(count)
}

fn values(count: usize) -> BTreeMap<String, Value> {
    let list = vec![Value::U64(1); count];
    BTreeMap::from([("list".to_string(), Value::Array(list))])
}

/// One witness of each kind. Those of several signatures have `count`, and one key more.
fn witnesses(count: usize) -> Vec<AddressWitness> {
    let mut keys = vec![
        P2pqshKeyWitness::Signature {
            key_type: Default::default(),
            public_key: bytes(count),
            signature: bytes(count),
        };
        count
    ];
    keys.push(P2pqshKeyWitness::Hash {
        key_type: Default::default(),
        key_hash: Default::default(),
    });
    vec![
        AddressWitness::P2pkh {
            signature: bytes(65),
        },
        AddressWitness::P2sh {
            signatures: vec![bytes(65); count],
            redeem_script: bytes(count),
        },
        AddressWitness::P2pqkh {
            key_type: Default::default(),
            public_key: bytes(count),
            signature: bytes(count),
            store_public_key: true,
        },
        AddressWitness::P2pqkhStoredKey {
            key_type: Default::default(),
            signature: bytes(count),
        },
        AddressWitness::P2pqsh {
            threshold: count as u8,
            keys,
        },
    ]
}

/// So many keys of each version, with all kinds of bounds.
fn new_keys(count: usize) -> Vec<IdentityPublicKeyInCreation> {
    let bounds = [
        ContractBounds::SingleContract { id: id(1) },
        ContractBounds::SingleContractDocumentType {
            id: id(1),
            document_type_name: text(count),
        },
        ContractBounds::ContractGroup { id: id(1) },
    ];
    let keys = (0..count).flat_map(|number| {
        let contract_bounds = bounds.get(number).cloned();
        let old = IdentityPublicKeyInCreationV0 {
            contract_bounds: contract_bounds.clone(),
            ..Default::default()
        };
        let new = IdentityPublicKeyInCreationV1 {
            contract_bounds,
            ..Default::default()
        };
        [
            IdentityPublicKeyInCreation::V0(old),
            IdentityPublicKeyInCreation::V1(new),
        ]
    });
    keys.collect()
}

fn asset_lock(count: usize) -> AssetLockProof {
    AssetLockProof::Instant(InstantAssetLockProof {
        instant_lock: InstantLock {
            inputs: vec![OutPoint::default(); count],
            ..Default::default()
        },
        transaction: Transaction {
            version: 3,
            lock_time: 0,
            input: vec![TxIn::default(); count],
            output: vec![TxOut::default(); count],
            special_transaction_payload: None,
        },
        output_index: 0,
    })
}

fn chain_asset_lock() -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 1,
        out_point: OutPoint::default(),
    })
}

fn shielded_actions(count: usize) -> Vec<SerializedAction> {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    vec![action; count]
}

/// A contract with so many of all that it can list.
fn contract(count: usize) -> DataContractInSerializationFormat {
    let version = PlatformVersion::latest();
    let contract = get_dashpay_contract_fixture(None, 1, version.protocol_version);
    let contract = contract.data_contract_owned();
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract, version,
    );
    let mut contract = carried.expect("a contract");
    let DataContractInSerializationFormat::V3(fields) = &mut contract else {
        panic!("transitions carry another format");
    };
    let people = || (0..count).map(id);
    fields.config = DataContractConfig::V3(DataContractConfigV3 {
        moderation: Some(ContractModerationConfig {
            moderators: ContractModerators::AppointedModerators(people().collect()),
            banlist: true,
            suspensions: true,
            warnings: true,
        }),
        fee_shares: Some(ContractFeeShares::V0(ContractFeeSharesV0 {
            total: count as u32,
            locked_until: None,
            allocations: people()
                .map(|identity| ContractFeeShareAllocation {
                    identity,
                    shares: 1,
                    release: None,
                })
                .collect(),
        })),
        ..Default::default()
    });
    let group = Group::V0(GroupV0 {
        members: people().map(|member| (member, 1)).collect(),
        required_power: 1,
    });
    let mut base = TokenConfigurationV0::default_most_restrictive();
    if let TokenDistributionRules::V0(rules) = &mut base.distribution_rules {
        let distributions = BTreeMap::from([(1, people().map(|one| (one, 1)).collect())]);
        let distribution = TokenPreProgrammedDistributionV0 { distributions };
        rules.pre_programmed_distribution = Some(TokenPreProgrammedDistribution::V0(distribution));
    }
    let old = TokenConfiguration::V0(base.clone());
    if let TokenDistributionRules::V0(rules) = &base.distribution_rules {
        let rules = TokenDistributionRulesV1::from(rules.clone());
        base.distribution_rules = TokenDistributionRules::V1(rules);
    }
    let new = TokenConfiguration::V1(TokenConfigurationV1 {
        minimum_pool_notes_for_outgoing_change_rules: base.conventions_change_rules.clone(),
        base,
        has_shielded_pool: true,
        minimum_pool_notes_for_outgoing: None,
        transferable: true,
    });
    let places = || 0..count as u16;
    fields.groups = places().map(|place| (place, group.clone())).collect();
    let tokens = places().zip([old, new].into_iter().cycle());
    fields.tokens = tokens.collect();
    fields.keywords = vec![text(count); count];
    fields.description = Some(text(count));
    contract
}

/// A payment in tokens from their pool.
fn shielded_payment(count: usize) -> TokenPaymentInfo {
    TokenPaymentInfo::V1(TokenPaymentInfoV1 {
        shielded_payment: Box::new(TokenShieldedPayment {
            actions: shielded_actions(count),
            ..Default::default()
        }),
        ..Default::default()
    })
}

fn document_bases(count: usize) -> Vec<DocumentBaseTransition> {
    vec![
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            document_type_name: text(count),
            ..Default::default()
        }),
        DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            token_payment_info: Some(TokenPaymentInfo::V0(TokenPaymentInfoV0::default())),
            ..Default::default()
        }),
        DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
            token_payment_info: Some(shielded_payment(count)),
            action_fee_agreement: Some(DocumentActionFeeAgreement::V0(
                DocumentActionFeeAgreementV0 {
                    owner: 1,
                    moderators: 1,
                    fee_multiplier: None,
                },
            )),
            ..Default::default()
        }),
    ]
}

/// All kinds, in a row. A new one does not build until it has a place.
fn next_document(kind: DocumentTransitionActionType) -> Option<DocumentTransitionActionType> {
    use DocumentTransitionActionType as Kind;
    Some(match kind {
        Kind::Create => Kind::Replace,
        Kind::Replace => Kind::Delete,
        Kind::Delete => Kind::Transfer,
        Kind::Transfer => Kind::Purchase,
        Kind::Purchase => Kind::UpdatePrice,
        Kind::UpdatePrice => Kind::IgnoreWhileBumpingRevision,
        Kind::IgnoreWhileBumpingRevision => Kind::IndexOnlyDelete,
        Kind::IndexOnlyDelete => Kind::Erase,
        Kind::Erase => return None,
    })
}

fn document(
    kind: DocumentTransitionActionType,
    base: DocumentBaseTransition,
    count: usize,
) -> Option<DocumentTransition> {
    use DocumentTransitionActionType as Kind;
    let data = values(count);
    Some(match kind {
        Kind::Create => DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base,
            data,
            prefunded_voting_balance: Some((text(count), 1)),
            ..Default::default()
        })
        .into(),
        Kind::Replace => DocumentReplaceTransition::V0(DocumentReplaceTransitionV0 {
            base,
            data,
            ..Default::default()
        })
        .into(),
        Kind::Delete => DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 { base }).into(),
        Kind::Transfer => DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
            base,
            ..Default::default()
        })
        .into(),
        Kind::Purchase => DocumentPurchaseTransition::V0(DocumentPurchaseTransitionV0 {
            base,
            ..Default::default()
        })
        .into(),
        Kind::UpdatePrice => DocumentUpdatePriceTransition::V0(DocumentUpdatePriceTransitionV0 {
            base,
            ..Default::default()
        })
        .into(),
        Kind::IndexOnlyDelete => {
            let delete = DocumentIndexOnlyDeleteTransitionV0 { base, data };
            DocumentIndexOnlyDeleteTransition::V0(delete).into()
        }
        Kind::Erase => DocumentEraseTransition::V0(DocumentEraseTransitionV0 { base }).into(),
        // Not a transition.
        Kind::IgnoreWhileBumpingRevision => return None,
    })
}

fn documents(count: usize) -> Vec<DocumentTransition> {
    let kinds = successors(Some(DocumentTransitionActionType::Create), |kind| {
        next_document(*kind)
    });
    let documents = kinds.flat_map(|kind| {
        let bases = document_bases(count).into_iter();
        bases.filter_map(move |base| document(kind, base, count))
    });
    documents.collect()
}

/// All kinds, in a row. A new one does not build until it has a place.
fn next_token(kind: TokenTransitionActionType) -> Option<TokenTransitionActionType> {
    use TokenTransitionActionType as Kind;
    Some(match kind {
        Kind::Burn => Kind::Mint,
        Kind::Mint => Kind::Transfer,
        Kind::Transfer => Kind::Freeze,
        Kind::Freeze => Kind::Unfreeze,
        Kind::Unfreeze => Kind::DestroyFrozenFunds,
        Kind::DestroyFrozenFunds => Kind::Claim,
        Kind::Claim => Kind::EmergencyAction,
        Kind::EmergencyAction => Kind::ConfigUpdate,
        Kind::ConfigUpdate => Kind::DirectPurchase,
        Kind::DirectPurchase => Kind::SetPriceForDirectPurchase,
        Kind::SetPriceForDirectPurchase => Kind::Shield,
        Kind::Shield => Kind::MintToPool,
        Kind::MintToPool => Kind::BurnFromPool,
        Kind::BurnFromPool => Kind::ClaimToPool,
        Kind::ClaimToPool => Kind::DirectPurchaseToPool,
        Kind::DirectPurchaseToPool => Kind::Unshield,
        Kind::Unshield => Kind::ShieldedTransfer,
        Kind::ShieldedTransfer => return None,
    })
}

/// A transition of this kind, of each version.
fn token(kind: TokenTransitionActionType, count: usize) -> Vec<TokenTransition> {
    use TokenTransitionActionType as Kind;
    let base = TokenBaseTransition::V0(TokenBaseTransitionV0 {
        using_group_info: Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: id(1),
            action_is_proposer: true,
        }),
        ..Default::default()
    });
    let public_note = Some(text(count));
    let actions = shielded_actions(count);
    let token = match kind {
        Kind::Burn => TokenBurnTransition::V0(TokenBurnTransitionV0 {
            base,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::Mint => TokenMintTransition::V0(TokenMintTransitionV0 {
            base,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::Transfer => TokenTransferTransition::V0(TokenTransferTransitionV0 {
            base,
            public_note,
            shared_encrypted_note: Some((1, 1, vec![1; count])),
            private_encrypted_note: Some((1, 1, vec![1; count])),
            ..Default::default()
        })
        .into(),
        Kind::Freeze => TokenFreezeTransition::V0(TokenFreezeTransitionV0 {
            base,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::Unfreeze => TokenUnfreezeTransition::V0(TokenUnfreezeTransitionV0 {
            base,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::DestroyFrozenFunds => {
            TokenDestroyFrozenFundsTransition::V0(TokenDestroyFrozenFundsTransitionV0 {
                base,
                public_note,
                ..Default::default()
            })
            .into()
        }
        Kind::Claim => TokenClaimTransition::V0(TokenClaimTransitionV0 {
            base,
            distribution_type: TokenDistributionType::Perpetual,
            public_note,
        })
        .into(),
        Kind::EmergencyAction => {
            TokenEmergencyActionTransition::V0(TokenEmergencyActionTransitionV0 {
                base,
                public_note,
                ..Default::default()
            })
            .into()
        }
        Kind::ConfigUpdate => TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
            base,
            update_token_configuration_item: TokenConfigurationChangeItem::PerpetualDistribution(
                None,
            ),
            public_note,
        })
        .into(),
        Kind::DirectPurchase => {
            TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
                base,
                ..Default::default()
            })
            .into()
        }
        Kind::SetPriceForDirectPurchase => {
            let prices = (0..count as u64).map(|amount| (amount, 1)).collect();
            TokenSetPriceForDirectPurchaseTransition::V0(
                TokenSetPriceForDirectPurchaseTransitionV0 {
                    base,
                    price: Some(TokenPricingSchedule::SetPrices(prices)),
                    public_note,
                },
            )
            .into()
        }
        Kind::Shield => TokenShieldTransition::V0(TokenShieldTransitionV0 {
            base,
            actions,
            ..Default::default()
        })
        .into(),
        Kind::Unshield => TokenUnshieldTransition::V0(TokenUnshieldTransitionV0 {
            base,
            actions,
            ..Default::default()
        })
        .into(),
        Kind::ShieldedTransfer => {
            TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
                base,
                actions,
                ..Default::default()
            })
            .into()
        }
        Kind::MintToPool => TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
            base,
            actions,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::BurnFromPool => TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
            base,
            actions,
            public_note,
            ..Default::default()
        })
        .into(),
        Kind::DirectPurchaseToPool => {
            TokenDirectPurchaseToPoolTransition::V0(TokenDirectPurchaseToPoolTransitionV0 {
                base,
                actions,
                ..Default::default()
            })
            .into()
        }
        Kind::ClaimToPool => {
            let old = TokenClaimToPoolTransition::V0(TokenClaimToPoolTransitionV0 {
                base: base.clone(),
                actions: actions.clone(),
                public_note: public_note.clone(),
                ..Default::default()
            });
            let new = TokenClaimToPoolTransition::V1(TokenClaimToPoolTransitionV1 {
                base,
                distribution_type: TokenDistributionType::Perpetual,
                actions,
                public_note,
                ..Default::default()
            });
            return vec![old.into(), new.into()];
        }
    };
    vec![token]
}

fn tokens(count: usize) -> Vec<TokenTransition> {
    let kinds = successors(Some(TokenTransitionActionType::Burn), |kind| {
        next_token(*kind)
    });
    kinds.flat_map(|kind| token(kind, count)).collect()
}

fn shares() -> Vec<BatchedTransition> {
    let transfer = ShareTransferTransition::V0(ShareTransferTransitionV0::default());
    let offer = ShareSetPriceTransition::V0(ShareSetPriceTransitionV0::default());
    let purchase = SharePurchaseTransition::V0(SharePurchaseTransitionV0::default());
    let all: [ShareTransition; 3] = [transfer.into(), offer.into(), purchase.into()];
    all.map(BatchedTransition::Share).into()
}

/// Each member alone, and all together.
fn batches(count: usize) -> Vec<StateTransition> {
    let documents = documents(count);
    let members = documents.iter().cloned().map(BatchedTransition::Document);
    let tokens = tokens(count).into_iter().map(BatchedTransition::Token);
    let members: Vec<_> = members.chain(tokens).chain(shares()).collect();
    let old = |transitions| {
        BatchTransition::V0(BatchTransitionV0 {
            transitions,
            ..Default::default()
        })
    };
    let new = |transitions| {
        BatchTransition::V1(BatchTransitionV1 {
            transitions,
            ..Default::default()
        })
    };
    let mut batches: Vec<_> = documents.iter().map(|one| old(vec![one.clone()])).collect();
    batches.extend(members.iter().map(|one| new(vec![one.clone()])));
    batches.extend([old(documents), new(members), new(Vec::new())]);
    batches.into_iter().map(StateTransition::Batch).collect()
}

fn moderations(count: usize) -> Vec<StateTransition> {
    let reason = || ContractModerationReason {
        text: text(count),
        documents: vec![ContractModerationDocument::default(); count],
        ..Default::default()
    };
    let (identity_id, document_id) = (id(1), id(2));
    let document_type_name = text(count);
    let actions = [
        ContractUserModerationAction::Ban {
            identity_id,
            reason: reason(),
        },
        ContractUserModerationAction::Unban { identity_id },
        ContractUserModerationAction::Suspend {
            identity_id,
            until: 1,
            reason: reason(),
        },
        ContractUserModerationAction::Unsuspend { identity_id },
        ContractUserModerationAction::Warn {
            identity_id,
            reason: reason(),
        },
        ContractUserModerationAction::ClearWarnings { identity_id },
        ContractUserModerationAction::DeleteDocument {
            document_type_name: document_type_name.clone(),
            document_id,
            reason: reason(),
        },
        ContractUserModerationAction::RestoreDocument {
            document_type_name: document_type_name.clone(),
            document: bytes(count),
        },
        ContractUserModerationAction::ChangeDocumentFields {
            document_type_name: document_type_name.clone(),
            document_id,
            fields: values(count),
            reason: reason(),
        },
        ContractUserModerationAction::DeleteSettledDocument {
            document_type_name,
            document_id,
            reason: reason(),
        },
        ContractUserModerationAction::ApproveTeamAction { action_id: id(1) },
    ];
    let moderations = actions.map(|action| {
        let moderation = ContractUserModerationTransitionV0 {
            action,
            ..Default::default()
        };
        ContractUserModerationTransition::V0(moderation).into()
    });
    moderations.into()
}

fn votes(count: usize) -> Vec<StateTransition> {
    let poll = VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
        contract_id: id(1),
        document_type_name: text(count),
        index_name: text(count),
        index_values: vec![Value::U64(1); count],
    });
    let votes = [
        Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
            vote_poll: poll,
            resource_vote_choice: Default::default(),
        })),
        Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
            vote_poll_id: id(1),
            vote_choice: Default::default(),
        })),
        Vote::EmergencySwitchVote(EmergencySwitchVote::V0(EmergencySwitchVoteV0 {
            switch: EmergencySwitch::StopTransfersToCore,
            flipped: true,
        })),
    ];
    let votes = votes.map(|vote| {
        let vote = MasternodeVoteTransitionV0 {
            vote,
            ..Default::default()
        };
        MasternodeVoteTransition::V0(vote).into()
    });
    votes.into()
}

fn contracts(count: usize) -> Vec<StateTransition> {
    let old = DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
        data_contract: contract(count),
        identity_nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: bytes(65),
    });
    let members = [
        ContractGroupMember::Contract,
        ContractGroupMember::DocumentType(text(count)),
        ContractGroupMember::Token(1),
    ];
    let memberships = members.into_iter().cycle().take(count);
    let memberships = memberships.map(|member| ContractGroupMembership {
        contract_group_id: id(1),
        member,
    });
    let new = DataContractCreateTransition::V1(DataContractCreateTransitionV1 {
        data_contract: contract(count),
        identity_nonce: 1,
        contract_group: Some(ContractGroupRegistration {
            admins: (0..count).map(id).collect(),
            name: Some(text(count)),
            description: Some(text(count)),
        }),
        contract_group_memberships: memberships.collect(),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: bytes(65),
    });
    let update = DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
        identity_contract_nonce: 1,
        data_contract: contract(count),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: bytes(65),
    });
    vec![old.into(), new.into(), update.into()]
}

fn identities(count: usize) -> Vec<StateTransition> {
    let mut all: Vec<StateTransition> = Vec::new();
    for asset_lock_proof in [asset_lock(count), chain_asset_lock()] {
        let create = IdentityCreateTransitionV0 {
            public_keys: new_keys(count),
            asset_lock_proof: asset_lock_proof.clone(),
            ..Default::default()
        };
        all.push(IdentityCreateTransition::V0(create).into());
        let top_up = IdentityTopUpTransitionV0 {
            asset_lock_proof,
            ..Default::default()
        };
        all.push(IdentityTopUpTransition::V0(top_up).into());
    }
    let withdrawal = IdentityCreditWithdrawalTransitionV0 {
        output_script: CoreScript::from_bytes(vec![1; count]),
        ..Default::default()
    };
    all.push(IdentityCreditWithdrawalTransition::V0(withdrawal).into());
    for output_script in [Some(CoreScript::from_bytes(vec![1; count])), None] {
        let withdrawal = IdentityCreditWithdrawalTransitionV1 {
            output_script,
            ..Default::default()
        };
        all.push(IdentityCreditWithdrawalTransition::V1(withdrawal).into());
    }
    let update = IdentityUpdateTransitionV0 {
        add_public_keys: new_keys(count),
        disable_public_keys: (0..count as u32).collect(),
        ..Default::default()
    };
    all.push(IdentityUpdateTransition::V0(update).into());
    let transfer = IdentityCreditTransferTransitionV0::default();
    all.push(IdentityCreditTransferTransition::V0(transfer).into());
    let transfer = IdentityCreditTransferToAddressesTransitionV0 {
        recipient_addresses: addresses(0, count, 1),
        ..Default::default()
    };
    all.push(IdentityCreditTransferToAddressesTransition::V0(transfer).into());
    let limits = IdentityKeyLimitsUpdateTransitionV0::default();
    all.push(IdentityKeyLimitsUpdateTransition::V0(limits).into());
    for pot in [ContractFeePot::Owner, ContractFeePot::Moderators] {
        let claim = ContractFeeClaimTransitionV0 {
            pot,
            ..Default::default()
        };
        all.push(ContractFeeClaimTransition::V0(claim).into());
    }
    all
}

fn payments_from_addresses(count: usize) -> Vec<StateTransition> {
    let create = IdentityCreateFromAddressesTransitionV0 {
        public_keys: new_keys(count),
        inputs: inputs(count),
        output: Some((address(1), 1)),
        input_witnesses: witnesses(count),
        ..Default::default()
    };
    let top_up = IdentityTopUpFromAddressesTransitionV0 {
        inputs: inputs(count),
        output: Some((address(1), 1)),
        input_witnesses: witnesses(count),
        ..Default::default()
    };
    let transfer = AddressFundsTransferTransitionV0 {
        inputs: inputs(count),
        outputs: addresses(0, 2 * count, 1),
        input_witnesses: witnesses(count),
        ..Default::default()
    };
    let funding = AddressFundingFromAssetLockTransitionV0 {
        asset_lock_proof: asset_lock(count),
        inputs: inputs(count),
        outputs: addresses(0, 2 * count, Some(1)),
        input_witnesses: witnesses(count),
        ..Default::default()
    };
    let withdrawal = AddressCreditWithdrawalTransitionV0 {
        inputs: inputs(count),
        output: Some((address(1), 1)),
        output_script: CoreScript::from_bytes(vec![1; count]),
        input_witnesses: witnesses(count),
        ..Default::default()
    };
    vec![
        IdentityCreateFromAddressesTransition::V0(create).into(),
        IdentityTopUpFromAddressesTransition::V0(top_up).into(),
        AddressFundsTransferTransition::V0(transfer).into(),
        AddressFundingFromAssetLockTransition::V0(funding).into(),
        AddressCreditWithdrawalTransition::V0(withdrawal).into(),
    ]
}

fn payments_to_and_from_the_pool(count: usize) -> Vec<StateTransition> {
    let (anchor, binding_signature) = ([1; 32], [1; 64]);
    let proof = vec![1; count];
    let actions = shielded_actions(count);
    let shield = ShieldTransitionV0 {
        inputs: inputs(count),
        actions: actions.clone(),
        amount: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
        fee_strategy: Vec::new(),
        user_fee_increase: 0,
        input_witnesses: witnesses(count),
    };
    let transfer = ShieldedTransferTransitionV0 {
        actions: actions.clone(),
        value_balance: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
    };
    let unshield = UnshieldTransitionV0 {
        output_address: address(1),
        actions: actions.clone(),
        unshielding_amount: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
    };
    let from_asset_lock = ShieldFromAssetLockTransitionV1 {
        asset_lock_proof: asset_lock(count),
        actions: actions.clone(),
        value_balance: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
        surplus_output: Some(address(1)),
        signature: bytes(65),
    };
    let withdrawal = ShieldedWithdrawalTransitionV0 {
        actions: actions.clone(),
        unshielding_amount: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
        core_fee_per_byte: 1,
        pooling: Default::default(),
        output_script: CoreScript::from_bytes(vec![1; count]),
    };
    let create = IdentityCreateFromShieldedPoolTransitionV0 {
        public_keys: new_keys(count),
        denomination: 1,
        actions: actions.clone(),
        anchor,
        proof: proof.clone(),
        binding_signature,
        send_to_address_on_creation_failure: address(1),
        identity_id: id(1),
    };
    let from_identity = ShieldFromIdentityTransitionV0 {
        identity_id: id(1),
        amount: 1,
        actions: actions.clone(),
        anchor,
        proof: proof.clone(),
        binding_signature,
        nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: bytes(65),
    };
    let top_up = IdentityTopUpFromShieldedPoolTransitionV0 {
        identity_id: id(1),
        actions,
        top_up_amount: 1,
        anchor,
        proof,
        binding_signature,
    };
    vec![
        ShieldTransition::V0(shield).into(),
        ShieldedTransferTransition::V0(transfer).into(),
        UnshieldTransition::V0(unshield).into(),
        ShieldFromAssetLockTransition::V1(from_asset_lock).into(),
        ShieldedWithdrawalTransition::V0(withdrawal).into(),
        IdentityCreateFromShieldedPoolTransition::V0(create).into(),
        ShieldFromIdentityTransition::V0(from_identity).into(),
        IdentityTopUpFromShieldedPoolTransition::V0(top_up).into(),
    ]
}

/// What the pool pays for. The two bundles of tokens and of the fee have different sizes.
fn paid_by_the_pool(count: usize) -> Vec<StateTransition> {
    let (anchor, binding_signature) = ([1; 32], [1; 64]);
    let proof = vec![1; count];
    let actions = shielded_actions(count);
    let fee_actions = shielded_actions(count + 2);
    let transfer = TokenShieldedTransferWithShieldedFeeTransitionV0 {
        data_contract_id: id(1),
        token_contract_position: 0,
        token_id: id(2),
        token_actions: actions.clone(),
        token_anchor: anchor,
        token_proof: proof.clone(),
        token_binding_signature: binding_signature,
        fee_actions: fee_actions.clone(),
        fee_anchor: anchor,
        fee_proof: proof.clone(),
        fee_binding_signature: binding_signature,
        credit_amount: 1,
    };
    let unshield = TokenUnshieldWithShieldedFeeTransitionV0 {
        data_contract_id: id(1),
        token_contract_position: 0,
        token_id: id(2),
        recipient_id: id(3),
        amount: 1,
        token_actions: actions.clone(),
        token_anchor: anchor,
        token_proof: proof.clone(),
        token_binding_signature: binding_signature,
        fee_actions: fee_actions.clone(),
        fee_anchor: anchor,
        fee_proof: proof.clone(),
        fee_binding_signature: binding_signature,
        credit_amount: 1,
    };
    let purchase = TokenPurchaseFromShieldedPoolTransitionV0 {
        data_contract_id: id(1),
        token_contract_position: 0,
        token_id: id(2),
        token_count: 1,
        total_agreed_price: 1,
        token_actions: actions.clone(),
        token_anchor: anchor,
        token_proof: proof.clone(),
        token_binding_signature: binding_signature,
        fee_actions,
        fee_anchor: anchor,
        fee_proof: proof.clone(),
        fee_binding_signature: binding_signature,
        credit_amount: 1,
    };
    let entries = vec![bytes(count); count];
    let old = PrivateDocumentCreateFromShieldedPoolTransitionV0 {
        data_contract_id: id(1),
        document_type_name: text(count),
        entries: entries.clone(),
        actions: actions.clone(),
        value_balance: 1,
        anchor,
        proof: proof.clone(),
        binding_signature,
    };
    let target = PrivateDocumentEntriesTarget {
        data_contract_id: id(1),
        document_type_name: text(count),
        bucket: 1,
        entries,
    };
    let new = PrivateDocumentCreateFromShieldedPoolTransitionV1 {
        targets: vec![target; count],
        actions,
        value_balance: 1,
        anchor,
        proof,
        binding_signature,
    };
    vec![
        TokenShieldedTransferWithShieldedFeeTransition::V0(transfer).into(),
        TokenUnshieldWithShieldedFeeTransition::V0(unshield).into(),
        TokenPurchaseFromShieldedPoolTransition::V0(purchase).into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V0(old).into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V1(new).into(),
    ]
}

/// One or more transitions of each kind and each version that is still accepted, whose lists have
/// about `count` entries. They need not be valid.
fn transitions(count: usize) -> Vec<StateTransition> {
    let mut all = contracts(count);
    all.extend(batches(count));
    all.extend(identities(count));
    all.extend(votes(count));
    all.extend(payments_from_addresses(count));
    all.extend(payments_to_and_from_the_pool(count));
    all.extend(paid_by_the_pool(count));
    all.extend(moderations(count));
    for transition in &mut all {
        if transition.signature().is_some() {
            transition.set_signature(bytes(count));
        }
    }
    all
}

#[test]
fn should_count_the_sum_of_the_parts_of_every_transition() {
    let ordering = PlatformVersion::latest().consensus.ordering;
    let costs = ordering.expect("orders").costs;
    // The last two are lengths of signatures that take long to check.
    for (count, signature) in [(0, 0), (1, 1), (2, 2), (7, 7), (96, 96), (1, 7_856)] {
        for mut transition in transitions(count) {
            if transition.signature().is_some() {
                transition.set_signature(bytes(signature));
            }
            let parts = Parts::of(&transition);
            for size in [100, 1024, 60_000] {
                let list = parts.0.iter();
                let list: Vec<_> = list
                    .map(|(field, part)| format!("  {field}: {part}"))
                    .collect();
                assert_eq!(
                    static_cost(&transition, size, &costs),
                    parts.cost(size, &costs),
                    "{} of {size} bytes, with lists of {count}:\n{}",
                    transition.name(),
                    list.join("\n")
                );
            }
        }
    }
}

#[test]
fn should_look_at_every_type_of_transition() {
    let types = transitions(1);
    let types: BTreeSet<u8> = types
        .iter()
        .map(|one| one.state_transition_type().into())
        .collect();
    let all = 0..=u8::MAX;
    let all: BTreeSet<u8> = all
        .filter(|one| StateTransitionType::try_from(*one).is_ok())
        .collect();
    assert_eq!(types, all);
}

/// The type of these fields has no name here, so a new one still builds. It fails this test instead.
#[test]
fn should_know_every_field_of_a_contract() {
    let DataContractInSerializationFormat::V3(contract) = contract(1) else {
        panic!("transitions carry another format");
    };
    let shown = format!("{contract:#?}");
    let fields = shown.lines().filter_map(|line| {
        let field = line.strip_prefix("    ")?.split_once(':')?.0;
        let is_name = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
        field.bytes().all(is_name).then_some(field)
    });
    assert_eq!(fields.collect::<Vec<_>>(), CONTRACT_FIELDS);
}
