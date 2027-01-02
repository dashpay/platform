use super::*;
use crate::error::Error;
use dapi_grpc::platform::v0::get_documents_request::{
    DocumentFieldValue as ProtoDocumentFieldValue, WhereClause as ProtoWhereClause,
    WhereOperator as ProtoWhereOperator,
};
use dapi_grpc::platform::v0::subscribe_to_events_request::{
    document_filter, state_transition_filter, DocumentFilter as ProtoDocumentFilter,
    IdentityFilter as ProtoIdentityFilter, Role as ProtoRole,
    StateTransitionFilter as ProtoStateTransitionFilter, Version,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::platform_value::platform_value;
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::Value;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::document_create_transition::v0::DocumentCreateTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::v0::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransition;
use dpp::state_transition::batch_transition::batched_transition::document_erase_transition::v0::DocumentEraseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_erase_transition::DocumentEraseTransition;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::v0::DocumentPurchaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::DocumentPurchaseTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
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
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::smart_contract::action::{ContractMethodCall, SmartContractAction};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::moderation_charter::{
    property_names, ADDED_MODERATOR_DOCUMENT_TYPE_NAME, MODERATION_CHARTERS_CONTRACT_ID,
    REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
};
use dpp::state_transition::batch_transition::batched_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_transition::v0::TokenDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_transition::TokenDirectPurchaseTransition;
use dpp::state_transition::batch_transition::batched_transition::TokenTransition;
use dpp::state_transition::identity_id_from_input_addresses;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::StateTransitionType;
use dpp::version::TryFromPlatformVersioned;
use dpp::withdrawal::Pooling;
use dpp::platform_value::IdentifierBytes32;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::v0::DocumentIndexOnlyDeleteTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::DocumentIndexOnlyDeleteTransition;
use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::v0::DocumentReplaceTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::DocumentReplaceTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionType;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::v0::DocumentUpdatePriceTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::DocumentUpdatePriceTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationAction;
use dpp::state_transition::batch_transition::batched_transition::token_burn_transition::v0::TokenBurnTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_burn_transition::TokenBurnTransition;
use dpp::state_transition::batch_transition::batched_transition::token_mint_transition::v0::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_mint_transition::TokenMintTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_transfer_transition::TokenTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::token_freeze_transition::v0::TokenFreezeTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_freeze_transition::TokenFreezeTransition;
use dpp::state_transition::batch_transition::batched_transition::token_unfreeze_transition::v0::TokenUnfreezeTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_unfreeze_transition::TokenUnfreezeTransition;
use dpp::state_transition::batch_transition::batched_transition::token_destroy_frozen_funds_transition::v0::TokenDestroyFrozenFundsTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_destroy_frozen_funds_transition::TokenDestroyFrozenFundsTransition;
use dpp::state_transition::batch_transition::batched_transition::token_claim_transition::v0::TokenClaimTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_claim_transition::TokenClaimTransition;
use dpp::state_transition::batch_transition::batched_transition::token_emergency_action_transition::v0::TokenEmergencyActionTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_emergency_action_transition::TokenEmergencyActionTransition;
use dpp::state_transition::batch_transition::batched_transition::token_config_update_transition::v0::TokenConfigUpdateTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_config_update_transition::TokenConfigUpdateTransition;
use dpp::state_transition::batch_transition::batched_transition::token_set_price_for_direct_purchase_transition::v0::TokenSetPriceForDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_set_price_for_direct_purchase_transition::TokenSetPriceForDirectPurchaseTransition;
use dpp::state_transition::batch_transition::batched_transition::token_shield_transition::v0::TokenShieldTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_shield_transition::TokenShieldTransition;
use dpp::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::v0::TokenMintToPoolTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::TokenMintToPoolTransition;
use dpp::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::v0::TokenBurnFromPoolTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::TokenBurnFromPoolTransition;
use dpp::state_transition::batch_transition::batched_transition::token_claim_to_pool_transition::v0::TokenClaimToPoolTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_claim_to_pool_transition::TokenClaimToPoolTransition;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_to_pool_transition::v0::TokenDirectPurchaseToPoolTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_to_pool_transition::TokenDirectPurchaseToPoolTransition;
use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::v0::TokenUnshieldTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::TokenUnshieldTransition;
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::v0::TokenShieldedTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::TokenShieldedTransferTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::{FeatureVersionBounds, PlatformVersion};
use drive::query::{ValueClause, WhereClause, WhereOperator};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

fn contract() -> Arc<DataContract> {
    Arc::new(
        get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned(),
    )
}

fn resolve(
    filters: Vec<StateTransitionFilter>,
    contract: &Arc<DataContract>,
) -> Result<ResolvedFilters, SubscriptionFilterError> {
    let contract = contract.clone();
    ResolvedFilters::resolve(
        filters,
        move |requested| (*requested == contract.id()).then(|| contract.clone()),
        PlatformVersion::latest(),
    )
}

/// `filter` after a round trip through its wire message.
fn over_the_wire(filter: &StateTransitionFilter) -> StateTransitionFilter {
    StateTransitionFilter::from_proto(0, filter.to_proto().unwrap()).unwrap()
}

fn address_transfer(from: PlatformAddress, to: PlatformAddress) -> StateTransition {
    StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
        AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(from, (1, 5000))]),
            outputs: BTreeMap::from([(to, 4000)]),
            ..Default::default()
        },
    ))
}

fn batch(owner: Identifier, transitions: Vec<BatchedTransition>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: owner,
        transitions,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }))
}

fn document_base(contract: &DataContract, doc: u8) -> DocumentBaseTransition {
    DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
        id: id(doc),
        document_type_name: "niceDocument".to_string(),
        data_contract_id: contract.id(),
        identity_contract_nonce: 0,
        token_payment_info: None,
    })
}

fn create_document(contract: &DataContract, doc: u8, name: &str) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Create(DocumentCreateTransition::V0(
        DocumentCreateTransitionV0 {
            base: document_base(contract, doc),
            entropy: [0u8; 32],
            data: BTreeMap::from([("name".to_string(), Value::Text(name.to_string()))]),
            prefunded_voting_balance: None,
        },
    )))
}

fn delete_document(contract: &DataContract, doc: u8) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Delete(DocumentDeleteTransition::V0(
        DocumentDeleteTransitionV0 {
            base: document_base(contract, doc),
        },
    )))
}

fn erase_document(contract: &DataContract, doc: u8) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Erase(DocumentEraseTransition::V0(
        DocumentEraseTransitionV0 {
            base: document_base(contract, doc),
        },
    )))
}

fn transfer_document(contract: &DataContract, doc: u8, recipient: Identifier) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Transfer(
        DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
            base: document_base(contract, doc),
            revision: 2,
            recipient_owner_id: recipient,
        }),
    ))
}

fn purchase_document(contract: &DataContract, doc: u8) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Purchase(
        DocumentPurchaseTransition::V0(DocumentPurchaseTransitionV0 {
            base: document_base(contract, doc),
            revision: 2,
            price: 100,
        }),
    ))
}

fn name_equals(name: &str) -> WhereClause {
    WhereClause {
        field: "name".to_string(),
        operator: WhereOperator::Equal,
        value: Value::Text(name.to_string()),
    }
}

/// A filter on `niceDocument` with the one action alternative `action`.
fn nice_documents(contract: &DataContract, action: DocumentActionMatch) -> StateTransitionFilter {
    StateTransitionFilter::Documents(
        DocumentFilter::new(contract.id())
            .with_document_type("niceDocument")
            .with_action(action),
    )
}

fn matches(filters: &ResolvedFilters, state_transition: &StateTransition) -> Option<FilterMatch> {
    filters.matches(state_transition, PlatformVersion::latest())
}

#[test]
fn should_match_address_filters_by_role() {
    let contract = contract();
    let from = PlatformAddress::P2pkh([1u8; 20]);
    let to = PlatformAddress::P2sh([2u8; 20]);
    let transfer = address_transfer(from, to);

    for (address, role, expected) in [
        (to, Role::Recipient, true),
        (to, Role::Sender, false),
        (from, Role::Sender, true),
        (from, Role::Recipient, false),
        (to, Role::Any, true),
        (PlatformAddress::P2pkh([9u8; 20]), Role::Any, false),
    ] {
        let filters = resolve(
            vec![StateTransitionFilter::Addresses {
                addresses: vec![address],
                role,
            }],
            &contract,
        )
        .unwrap();
        assert_eq!(
            matches(&filters, &transfer).is_some(),
            expected,
            "{address:?} as {role:?}"
        );
    }
}

fn address(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn funded_by(senders: &[PlatformAddress]) -> BTreeMap<PlatformAddress, (u32, u64)> {
    senders.iter().map(|sender| (*sender, (1, 5000))).collect()
}

fn change_to(recipients: &[PlatformAddress]) -> Option<(PlatformAddress, u64)> {
    recipients.first().map(|recipient| (*recipient, 1000))
}

/// Each variant that names addresses, with the senders and recipients it must be classified as.
fn address_role_cases() -> Vec<(
    String,
    StateTransition,
    Vec<PlatformAddress>,
    Vec<PlatformAddress>,
)> {
    let (s1, s2, r1, r2) = (address(1), address(2), address(3), address(4));
    let mut cases = Vec::new();
    for (change, recipients) in [("with change", vec![r1]), ("without change", vec![])] {
        let senders = vec![s1, s2];
        cases.push((
            format!("identity create from addresses {change}"),
            StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0 {
                        inputs: funded_by(&senders),
                        output: change_to(&recipients),
                        ..Default::default()
                    },
                ),
            ),
            senders.clone(),
            recipients.clone(),
        ));
        cases.push((
            format!("identity top up from addresses {change}"),
            StateTransition::IdentityTopUpFromAddresses(IdentityTopUpFromAddressesTransition::V0(
                IdentityTopUpFromAddressesTransitionV0 {
                    inputs: funded_by(&senders),
                    output: change_to(&recipients),
                    ..Default::default()
                },
            )),
            senders.clone(),
            recipients.clone(),
        ));
        cases.push((
            format!("address credit withdrawal {change}"),
            StateTransition::AddressCreditWithdrawal(AddressCreditWithdrawalTransition::V0(
                AddressCreditWithdrawalTransitionV0 {
                    inputs: funded_by(&senders),
                    output: change_to(&recipients),
                    ..Default::default()
                },
            )),
            senders.clone(),
            recipients.clone(),
        ));
        let surplus_output = recipients.first().copied();
        cases.push((
            format!("shield from asset lock v0 {change}"),
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
                ShieldFromAssetLockTransitionV0 {
                    asset_lock_proof: Default::default(),
                    actions: vec![],
                    value_balance: 1000,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    surplus_output,
                    signature: Default::default(),
                },
            )),
            vec![],
            recipients.clone(),
        ));
        cases.push((
            format!("shield from asset lock v1 {change}"),
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
                ShieldFromAssetLockTransitionV1 {
                    asset_lock_proof: Default::default(),
                    actions: vec![],
                    value_balance: 1000,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    surplus_output,
                    signature: Default::default(),
                },
            )),
            vec![],
            recipients,
        ));
    }
    let name = |name: &str| name.to_string();
    cases.extend([
        (
            name("address funding from asset lock"),
            StateTransition::AddressFundingFromAssetLock(
                AddressFundingFromAssetLockTransition::V0(
                    AddressFundingFromAssetLockTransitionV0 {
                        inputs: funded_by(&[s1, s2]),
                        outputs: BTreeMap::from([(r1, None), (r2, Some(500))]),
                        ..Default::default()
                    },
                ),
            ),
            vec![s1, s2],
            vec![r1, r2],
        ),
        (
            name("address funding from asset lock without inputs"),
            StateTransition::AddressFundingFromAssetLock(
                AddressFundingFromAssetLockTransition::V0(
                    AddressFundingFromAssetLockTransitionV0 {
                        outputs: BTreeMap::from([(r1, None)]),
                        ..Default::default()
                    },
                ),
            ),
            vec![],
            vec![r1],
        ),
        (
            name("unshield"),
            StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
                output_address: r1,
                actions: vec![],
                unshielding_amount: 1000,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
            })),
            vec![],
            vec![r1],
        ),
        (
            name("shield spends address inputs and credits the pool"),
            StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
                inputs: funded_by(&[s1, s2]),
                actions: vec![],
                amount: 1000,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
                fee_strategy: vec![],
                user_fee_increase: 0,
                input_witnesses: vec![],
            })),
            vec![s1, s2],
            vec![],
        ),
        (
            name("identity credit transfer to addresses"),
            StateTransition::IdentityCreditTransferToAddresses(
                IdentityCreditTransferToAddressesTransition::V0(
                    IdentityCreditTransferToAddressesTransitionV0 {
                        recipient_addresses: BTreeMap::from([(r1, 100), (r2, 200)]),
                        ..Default::default()
                    },
                ),
            ),
            vec![],
            vec![r1, r2],
        ),
    ]);
    cases
}

#[test]
fn should_classify_address_roles_for_every_variant_naming_addresses() {
    let contract = contract();
    let stranger = address(99);
    for (name, state_transition, senders, recipients) in address_role_cases() {
        let matched = |address: PlatformAddress, role: Role| {
            let filters = resolve(
                vec![StateTransitionFilter::Addresses {
                    addresses: vec![address],
                    role,
                }],
                &contract,
            )
            .unwrap();
            matches(&filters, &state_transition).is_some()
        };
        for (addresses, own, other) in [
            (&senders, Role::Sender, Role::Recipient),
            (&recipients, Role::Recipient, Role::Sender),
        ] {
            for address in addresses {
                assert!(matched(*address, own), "{name}: {address:?} as {own:?}");
                assert!(
                    !matched(*address, other),
                    "{name}: {address:?} as {other:?}"
                );
                assert!(matched(*address, Role::Any), "{name}: {address:?} as Any");
            }
        }
        for role in [Role::Sender, Role::Recipient, Role::Any] {
            assert!(!matched(stranger, role), "{name}: stranger as {role:?}");
        }
    }
}

/// An identity creation from the shielded pool names an address that is credited only when
/// the identity cannot be created. The transition then fails and is not delivered, so a
/// delivered one never credits the address, and no address filter matches it.
#[test]
fn should_not_match_the_address_an_identity_creation_falls_back_to() {
    let contract = contract();
    let fallback = address(3);
    let creation = StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(IdentityCreateFromShieldedPoolTransitionV0 {
            public_keys: vec![],
            denomination: 1000,
            actions: vec![],
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
            send_to_address_on_creation_failure: fallback,
            identity_id: id(7),
        }),
    );
    for role in [Role::Sender, Role::Recipient, Role::Any] {
        let filters = resolve(
            vec![StateTransitionFilter::Addresses {
                addresses: vec![fallback],
                role,
            }],
            &contract,
        )
        .unwrap();
        assert!(matches(&filters, &creation).is_none(), "{role:?}");
    }
}

#[test]
fn should_report_every_matching_filter_and_batch_position() {
    let contract = contract();
    let state_transition = batch(
        id(1),
        vec![
            create_document(&contract, 10, "alice"),
            create_document(&contract, 11, "bob"),
            transfer_document(&contract, 12, id(5)),
        ],
    );
    let filters = resolve(
        vec![
            nice_documents(
                &contract,
                DocumentActionMatch::new(DocumentAction::Create)
                    .with_new_document_where(name_equals("bob")),
            ),
            StateTransitionFilter::Addresses {
                addresses: vec![PlatformAddress::P2pkh([1u8; 20])],
                role: Role::Any,
            },
            nice_documents(
                &contract,
                DocumentActionMatch::new(DocumentAction::Transfer).with_owner_ids([id(5)]),
            ),
        ],
        &contract,
    )
    .unwrap();

    assert_eq!(
        matches(&filters, &state_transition),
        Some(FilterMatch {
            matched_filters: vec![0, 2],
            matched_batch_positions: vec![1, 2],
        })
    );
}

#[test]
fn should_match_document_filters_on_action_and_batch_owner() {
    let contract = contract();
    let deleting = batch(id(1), vec![delete_document(&contract, 10)]);
    let resolved = |filter: DocumentFilter| {
        resolve(vec![StateTransitionFilter::Documents(filter)], &contract).unwrap()
    };

    let deletes = resolved(
        DocumentFilter::new(contract.id())
            .with_action(DocumentActionMatch::new(DocumentAction::Delete)),
    );
    assert!(matches(&deletes, &deleting).is_some());
    let creates = resolved(
        DocumentFilter::new(contract.id())
            .with_action(DocumentActionMatch::new(DocumentAction::Create)),
    );
    assert!(matches(&creates, &deleting).is_none());
    let someone_else = resolved(DocumentFilter::new(contract.id()).with_batch_owner(id(2)));
    assert!(matches(&someone_else, &deleting).is_none());
    // Not a batch: no document filter matches.
    let transfer = address_transfer(
        PlatformAddress::P2pkh([1u8; 20]),
        PlatformAddress::P2pkh([2u8; 20]),
    );
    assert!(matches(&resolved(DocumentFilter::new(contract.id())), &transfer).is_none());
}

/// An erase acts on a document that is already deleted, and no action names it: a filter
/// without actions delivers it, a filter listing actions does not.
#[test]
fn should_deliver_an_erase_only_to_a_filter_without_actions() {
    let contract = contract();
    let erasing = batch(id(1), vec![erase_document(&contract, 10)]);
    let resolved = |filter: DocumentFilter| {
        resolve(vec![StateTransitionFilter::Documents(filter)], &contract).unwrap()
    };

    let anything = resolved(DocumentFilter::new(contract.id()));
    assert_eq!(
        matches(&anything, &erasing).map(|matched| matched.matched_batch_positions),
        Some(vec![0])
    );
    let of_the_type =
        resolved(DocumentFilter::new(contract.id()).with_document_type("niceDocument"));
    assert!(matches(&of_the_type, &erasing).is_some());

    let deletes = resolved(
        DocumentFilter::new(contract.id())
            .with_action(DocumentActionMatch::new(DocumentAction::Delete)),
    );
    assert!(matches(&deletes, &erasing).is_none());
    let deletes_of_the_type = resolve(
        vec![nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Delete),
        )],
        &contract,
    )
    .unwrap();
    assert!(matches(&deletes_of_the_type, &erasing).is_none());
}

#[test]
fn should_match_a_specific_document_by_id_before_the_transition() {
    let contract = contract();
    let filters = resolve(
        vec![nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Delete).with_original_document_where(
                WhereClause {
                    field: "$id".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Text(id(10).to_string(Encoding::Base58)),
                },
            ),
        )],
        &contract,
    )
    .unwrap();
    let deleting = |doc| batch(id(1), vec![delete_document(&contract, doc)]);
    assert!(matches(&filters, &deleting(10)).is_some());
    assert!(matches(&filters, &deleting(11)).is_none());
}

#[test]
fn should_match_a_document_buyer_by_owner_ids() {
    let contract = contract();
    let buyer = id(6);
    let filters = resolve(
        vec![nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Purchase).with_owner_ids([buyer]),
        )],
        &contract,
    )
    .unwrap();
    let purchase = |owner| {
        batch(
            owner,
            vec![
                create_document(&contract, 11, "x"),
                purchase_document(&contract, 10),
            ],
        )
    };
    assert_eq!(
        matches(&filters, &purchase(buyer)),
        Some(FilterMatch {
            matched_filters: vec![0],
            matched_batch_positions: vec![1],
        })
    );
    assert!(matches(&filters, &purchase(id(7))).is_none());
}

#[test]
fn should_reject_invalid_document_filters() {
    let contract = contract();
    for filter in [
        // Only `$id` is known of the document before a plain delete.
        nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Delete)
                .with_original_document_where(name_equals("bob")),
        ),
        // Clauses need a document type.
        StateTransitionFilter::Documents(
            DocumentFilter::new(contract.id()).with_action(
                DocumentActionMatch::new(DocumentAction::Create)
                    .with_new_document_where(name_equals("bob")),
            ),
        ),
        // Owner ids apply only to transfers and purchases.
        nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Create).with_owner_ids([id(1)]),
        ),
        StateTransitionFilter::Documents(
            DocumentFilter::new(contract.id()).with_document_type("noSuchType"),
        ),
    ] {
        assert!(
            matches!(
                resolve(vec![filter.clone()], &contract),
                Err(SubscriptionFilterError::InvalidFilter { index: 0, .. })
            ),
            "{filter:?}"
        );
    }
    assert_eq!(
        resolve(
            vec![StateTransitionFilter::Documents(DocumentFilter::new(id(
                99
            )))],
            &contract
        )
        .unwrap_err(),
        SubscriptionFilterError::DataContractNotFound(id(99))
    );
}

#[test]
fn should_enforce_filter_limits() {
    let contract = contract();
    let addresses = |count: usize| StateTransitionFilter::Addresses {
        addresses: (0..count)
            .map(|i| {
                let mut hash = [0u8; 20];
                hash[..8].copy_from_slice(&(i as u64).to_be_bytes());
                PlatformAddress::P2pkh(hash)
            })
            .collect(),
        role: Role::Any,
    };
    let owners = |count: usize| {
        nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Transfer)
                .with_owner_ids((0..count).map(|i| id(i as u8))),
        )
    };
    assert!(resolve(vec![], &contract).is_err());
    assert!(resolve(vec![addresses(1); MAX_FILTERS], &contract).is_ok());
    assert!(resolve(vec![addresses(1); MAX_FILTERS + 1], &contract).is_err());
    assert!(resolve(vec![addresses(0)], &contract).is_err());
    assert!(resolve(vec![addresses(MAX_ADDRESSES_PER_FILTER)], &contract).is_ok());
    assert!(resolve(vec![addresses(MAX_ADDRESSES_PER_FILTER + 1)], &contract).is_err());
    assert!(resolve(vec![owners(MAX_OWNER_IDS_PER_ACTION)], &contract).is_ok());
    assert!(resolve(vec![owners(MAX_OWNER_IDS_PER_ACTION + 1)], &contract).is_err());
}

#[test]
fn should_round_trip_filters_through_their_wire_form() {
    let contract = contract();
    let filters = vec![
        StateTransitionFilter::Documents(
            DocumentFilter::new(contract.id())
                .with_document_type("niceDocument")
                .with_batch_owner(id(3))
                .with_action(
                    DocumentActionMatch::new(DocumentAction::Create)
                        .with_new_document_where(name_equals("bob")),
                )
                .with_action(
                    DocumentActionMatch::new(DocumentAction::Transfer).with_owner_ids([id(4)]),
                )
                .with_action(
                    DocumentActionMatch::new(DocumentAction::UpdatePrice).with_price(ValueClause {
                        operator: WhereOperator::GreaterThan,
                        value: Value::U64(10),
                    }),
                ),
        ),
        StateTransitionFilter::Addresses {
            addresses: vec![
                PlatformAddress::P2pkh([1u8; 20]),
                PlatformAddress::P2sh([2u8; 20]),
            ],
            role: Role::Recipient,
        },
    ];
    let request = subscribe_request(&filters, Some(42)).unwrap();
    let Some(Version::V0(v0)) = request.version else {
        panic!("expected a v0 request");
    };
    assert_eq!(v0.from_block_height, Some(42));
    let decoded = v0
        .filters
        .into_iter()
        .enumerate()
        .map(|(index, filter)| StateTransitionFilter::from_proto(index, filter))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(decoded, filters);
}

#[test]
fn should_reject_malformed_wire_action_matches() {
    let time_range = ProtoWhereClause {
        field: "$createdAt".to_string(),
        operator: ProtoWhereOperator::InTimeRange as i32,
        value: Some(ProtoDocumentFieldValue::default()),
        ..Default::default()
    };
    for action in [
        document_filter::ActionMatch {
            action: None,
            ..Default::default()
        },
        document_filter::ActionMatch {
            action: Some(document_filter::Action::Create as i32),
            new_document_where: vec![time_range],
            ..Default::default()
        },
    ] {
        let filter = ProtoStateTransitionFilter {
            filter: Some(state_transition_filter::Filter::Documents(
                ProtoDocumentFilter {
                    data_contract_id: id(1).to_vec(),
                    document_type_name: Some("niceDocument".to_string()),
                    actions: vec![action],
                    batch_owner_id: None,
                },
            )),
        };
        assert!(matches!(
            StateTransitionFilter::from_proto(3, filter),
            Err(SubscriptionFilterError::InvalidFilter { index: 3, .. })
        ));
    }
}

#[test]
fn should_resolve_wide_integer_operands_the_same_after_the_wire() {
    let contract = contract();
    for price in [Value::U128(50), Value::I128(1_i128 << 63)] {
        let filter = nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::UpdatePrice).with_price(ValueClause {
                operator: WhereOperator::Equal,
                value: price,
            }),
        );
        resolve(vec![filter.clone()], &contract).expect("resolves natively");
        resolve(vec![over_the_wire(&filter)], &contract).expect("resolves after the wire");
    }
}

#[test]
fn should_bound_price_in_candidates() {
    let contract = contract();
    let price_in = |values: Vec<Value>| {
        nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::UpdatePrice).with_price(ValueClause {
                operator: WhereOperator::In,
                value: Value::Array(values),
            }),
        )
    };
    let too_many = price_in((0..20_000u64).map(|n| Value::U64(n % 3)).collect());
    let duplicates = price_in(vec![Value::U64(1), Value::U64(1)]);
    // The same price in two encodings: distinct values, but one price once normalized.
    let mixed_duplicates = price_in(vec![Value::I64(1), Value::U64(1)]);
    for filter in [too_many, duplicates, mixed_duplicates] {
        assert!(resolve(vec![filter.clone()], &contract).is_err());
        assert!(resolve(vec![over_the_wire(&filter)], &contract).is_err());
    }
    assert!(resolve(
        vec![price_in(vec![Value::U64(1), Value::U64(2)])],
        &contract
    )
    .is_ok());
}

/// A contract with one document type, `rating`: a u8 `stars`, a float `value`, a byte
/// array `blob`, an identifier `author` and a u16 typed array `ranks`.
fn rating_contract() -> Arc<DataContract> {
    let documents = platform_value!({
        "rating": {
            "type": "object",
            "properties": {
                "stars": { "type": "integer", "minimum": 0, "maximum": 255, "position": 0 },
                "value": { "type": "number", "position": 1 },
                "blob": { "type": "array", "byteArray": true, "maxItems": 16u32, "position": 2 },
                "author": {
                    "type": "array", "byteArray": true, "minItems": 32u32, "maxItems": 32u32,
                    "contentMediaType": "application/x.dash.dpp.identifier", "position": 3
                },
                "ranks": {
                    "type": "array", "maxItems": 8u32,
                    "items": { "type": "integer", "minimum": 0, "maximum": 65535 },
                    "position": 4
                }
            },
            "additionalProperties": false
        }
    });
    Arc::new(
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .expect("factory")
            .create_with_value_config(id(1), 1, documents, None, None)
            .expect("the contract parses")
            .data_contract_owned(),
    )
}

/// A filter on creates of `rating` with `clauses`.
fn rating_creates(contract: &DataContract, clauses: Vec<WhereClause>) -> StateTransitionFilter {
    let action = clauses.into_iter().fold(
        DocumentActionMatch::new(DocumentAction::Create),
        DocumentActionMatch::with_new_document_where,
    );
    StateTransitionFilter::Documents(
        DocumentFilter::new(contract.id())
            .with_document_type("rating")
            .with_action(action),
    )
}

/// A batch creating a `rating` whose `field` is `value`.
fn rating_created(contract: &DataContract, field: &str, value: Value) -> StateTransition {
    batch(
        id(1),
        vec![BatchedTransition::Document(DocumentTransition::Create(
            DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                    id: id(10),
                    document_type_name: "rating".to_string(),
                    data_contract_id: contract.id(),
                    identity_contract_nonce: 0,
                    token_payment_info: None,
                }),
                entropy: [0u8; 32],
                data: BTreeMap::from([(field.to_string(), value)]),
                prefunded_voting_balance: None,
            }),
        ))],
    )
}

fn clause(field: &str, operator: WhereOperator, value: Value) -> WhereClause {
    WhereClause {
        field: field.to_string(),
        operator,
        value,
    }
}

#[test]
fn should_refuse_text_on_an_integer_field_from_the_wire_without_panicking() {
    let contract = rating_contract();
    // Its `Display` would split the text inside the final character.
    let text = Value::Text("a".repeat(19) + "é");
    let filter = rating_creates(&contract, vec![clause("stars", WhereOperator::Equal, text)]);
    assert!(matches!(
        resolve(vec![over_the_wire(&filter)], &contract),
        Err(SubscriptionFilterError::InvalidFilter { index: 0, .. })
    ));
}

#[test]
fn should_group_range_bounds_of_different_integer_widths() {
    let contract = rating_contract();
    let filter = rating_creates(
        &contract,
        vec![
            clause("stars", WhereOperator::GreaterThanOrEquals, Value::I64(1)),
            clause("stars", WhereOperator::LessThanOrEquals, Value::U64(5)),
        ],
    );
    for filter in [filter.clone(), over_the_wire(&filter)] {
        let filters = resolve(vec![filter], &contract).expect("the bounds group");
        let rated = |stars| rating_created(&contract, "stars", Value::U8(stars));
        assert!(matches(&filters, &rated(3)).is_some());
        assert!(matches(&filters, &rated(7)).is_none());
    }
}

#[test]
fn should_refuse_to_send_an_integer_wider_than_64_bits() {
    let contract = rating_contract();
    let filter = rating_creates(
        &contract,
        vec![clause("value", WhereOperator::Equal, Value::U128(1 << 64))],
    );
    resolve(vec![filter.clone()], &contract).expect("resolves natively, as a float");
    let error = filter.to_proto().expect_err("no wire form");
    assert!(
        matches!(&error, Error::InvalidRequest(message) if message.contains("64 bits")),
        "{error:?}"
    );
}

/// Every rule that reads no data contract: the client refuses the request before it sends
/// anything, with the words a node refuses it with.
#[test]
fn should_refuse_to_request_what_a_node_refuses_without_reading_the_contract() {
    let contract = contract();
    let action = DocumentActionMatch::new;
    let on_type = |action| nice_documents(&contract, action);
    let clauses = |count: usize| vec![name_equals("bob"); count];
    let price = ValueClause {
        operator: WhereOperator::Equal,
        value: Value::U64(1),
    };
    let without_type = |action| {
        StateTransitionFilter::Documents(DocumentFilter::new(contract.id()).with_action(action))
    };
    let addresses = |count: usize| StateTransitionFilter::Addresses {
        addresses: vec![address(1); count],
        role: Role::Any,
    };
    let identities = |count: usize| identity_filter(&vec![id(1); count], Role::Any);
    let too_many_actions = (0..=MAX_ACTIONS_PER_DOCUMENT_FILTER)
        .fold(DocumentFilter::new(contract.id()), |filter, _| {
            filter.with_action(action(DocumentAction::Create))
        });

    for (malformed, reason) in [
        (
            without_type(
                action(DocumentAction::Create).with_new_document_where(name_equals("bob")),
            ),
            "action clauses need a document type",
        ),
        (
            without_type(action(DocumentAction::Transfer).with_owner_ids([id(1)])),
            "action clauses need a document type",
        ),
        (
            without_type(action(DocumentAction::UpdatePrice).with_price(price.clone())),
            "action clauses need a document type",
        ),
        (
            without_type(DocumentActionMatch::default()),
            "must name its action",
        ),
        (
            on_type(DocumentActionMatch::default()),
            "must name its action",
        ),
        (
            StateTransitionFilter::Documents(too_many_actions),
            "at most 12 actions",
        ),
        (
            on_type(DocumentActionMatch {
                new_document_where: clauses(MAX_CLAUSES_PER_ACTION + 1),
                ..action(DocumentAction::Create)
            }),
            "at most 16 new document clauses",
        ),
        (
            on_type(DocumentActionMatch {
                original_document_where: clauses(MAX_CLAUSES_PER_ACTION + 1),
                ..action(DocumentAction::Delete)
            }),
            "at most 16 original document clauses",
        ),
        (
            on_type(action(DocumentAction::Transfer).with_owner_ids(vec![
                id(1);
                MAX_OWNER_IDS_PER_ACTION
                    + 1
            ])),
            "at most 64 owner ids",
        ),
        (
            on_type(action(DocumentAction::Delete).with_new_document_where(name_equals("bob"))),
            "apply only to create and replace",
        ),
        (
            on_type(
                action(DocumentAction::Create).with_original_document_where(name_equals("bob")),
            ),
            "a create has no original document",
        ),
        (
            on_type(action(DocumentAction::Create).with_owner_ids([id(1)])),
            "apply only to transfer and purchase",
        ),
        (
            on_type(action(DocumentAction::Purchase).with_price(price)),
            "applies only to update price",
        ),
        (addresses(0), "takes 1 to 256 addresses, got 0"),
        (
            addresses(MAX_ADDRESSES_PER_FILTER + 1),
            "takes 1 to 256 addresses, got 257",
        ),
        (identities(0), "takes 1 to 64 identities, got 0"),
        (
            identities(MAX_IDENTITIES_PER_FILTER + 1),
            "takes 1 to 64 identities, got 65",
        ),
    ] {
        // Second, so that the refusal has to name the right filter.
        let filters = vec![
            StateTransitionFilter::Documents(DocumentFilter::new(contract.id())),
            malformed,
        ];
        let refused_by_the_node = resolve(filters.clone(), &contract).unwrap_err().to_string();
        assert!(
            refused_by_the_node.starts_with("invalid subscription filter 1: ")
                && refused_by_the_node.contains(reason),
            "{reason}: {refused_by_the_node}"
        );
        match subscribe_request(&filters, None) {
            Err(Error::InvalidRequest(message)) => assert_eq!(message, refused_by_the_node),
            other => panic!("{reason}: expected InvalidRequest, got {other:?}"),
        }
    }

    for count in [0, MAX_FILTERS + 1] {
        let filters = vec![addresses(1); count];
        let refused_by_the_node = resolve(filters.clone(), &contract).unwrap_err().to_string();
        assert!(
            matches!(
                subscribe_request(&filters, None),
                Err(Error::InvalidRequest(message)) if message == refused_by_the_node
            ),
            "{count} filters"
        );
    }
}

/// What only the contract tells is the node's to refuse: the client sends it.
#[test]
fn should_request_what_only_the_contract_can_refuse() {
    let contract = contract();
    for filter in [
        StateTransitionFilter::Documents(DocumentFilter::new(id(99))),
        StateTransitionFilter::Documents(
            DocumentFilter::new(contract.id()).with_document_type("noSuchType"),
        ),
        nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Delete)
                .with_original_document_where(name_equals("bob")),
        ),
    ] {
        assert!(resolve(vec![filter.clone()], &contract).is_err());
        assert!(subscribe_request(&[filter], None).is_ok());
    }
}

/// A clause value is a scalar or a flat list of scalars. Anything nested deeper has no wire
/// form: it is refused where it starts, however deep it goes, without being walked.
#[test]
fn should_refuse_to_send_a_nested_list_or_a_map_without_walking_it() {
    let contract = rating_contract();
    // Deep enough that walking it, or dropping it, recursively would exhaust the stack.
    let mut deep = Value::U8(1);
    for _ in 0..100_000 {
        deep = Value::Array(vec![deep]);
    }
    let operands = [
        Value::Array(vec![Value::Array(vec![Value::U8(1)])]),
        Value::Map(vec![(Value::Text("a".to_string()), Value::U8(1))]),
        Value::Array(vec![Value::Map(vec![])]),
        deep,
    ];
    for operand in operands {
        let filter = rating_creates(
            &contract,
            vec![clause("blob", WhereOperator::Equal, operand)],
        );
        let error = filter.to_proto().expect_err("no wire form");
        assert!(
            error.to_string().contains("flat list of scalars"),
            "{error}"
        );
        // The operand is leaked, not dropped: dropping the deep one would recurse.
        std::mem::forget(filter);
    }
}

/// A shield from an asset lock names the address its surplus goes to. Whether a surplus is
/// left is only known from execution, so the address matches as a recipient because it is
/// named, credited or not.
#[test]
fn should_match_the_surplus_address_a_shield_names_whatever_it_is_credited() {
    let contract = contract();
    let surplus = address(3);
    let shield = StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
        ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: Default::default(),
            actions: vec![],
            // The whole lock: nothing is left over for the surplus address.
            value_balance: 1000,
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
            surplus_output: Some(surplus),
            signature: Default::default(),
        },
    ));
    for (role, named) in [
        (Role::Recipient, true),
        (Role::Any, true),
        (Role::Sender, false),
    ] {
        let filters = resolve(
            vec![StateTransitionFilter::Addresses {
                addresses: vec![surplus],
                role,
            }],
            &contract,
        )
        .unwrap();
        assert_eq!(matches(&filters, &shield).is_some(), named, "{role:?}");
    }
}

#[test]
fn should_resolve_a_byte_list_operand_the_same_after_the_wire() {
    let contract = rating_contract();
    let filter = rating_creates(
        &contract,
        vec![clause(
            "blob",
            WhereOperator::Equal,
            Value::Array(vec![Value::U8(1), Value::U8(2)]),
        )],
    );
    for filter in [filter.clone(), over_the_wire(&filter)] {
        let filters = resolve(vec![filter], &contract).expect("a byte list");
        let carrying = |bytes| rating_created(&contract, "blob", Value::Bytes(bytes));
        assert!(matches(&filters, &carrying(vec![1, 2])).is_some());
        assert!(matches(&filters, &carrying(vec![1, 3])).is_none());
    }
}

/// `byte` 32 times, as a list of `u8`s.
fn identifier_byte_list(byte: u8) -> Value {
    Value::Array(vec![Value::U8(byte); 32])
}

#[test]
fn should_resolve_an_id_byte_list_operand_the_same_after_the_wire() {
    let contract = contract();
    let filter = nice_documents(
        &contract,
        DocumentActionMatch::new(DocumentAction::Delete).with_original_document_where(clause(
            "$id",
            WhereOperator::Equal,
            identifier_byte_list(10),
        )),
    );
    for filter in [filter.clone(), over_the_wire(&filter)] {
        let filters = resolve(vec![filter], &contract).expect("an identifier byte list");
        let deleting = |doc| batch(id(1), vec![delete_document(&contract, doc)]);
        assert!(matches(&filters, &deleting(10)).is_some());
        assert!(matches(&filters, &deleting(11)).is_none());
    }
}

#[test]
fn should_resolve_an_identifier_byte_list_operand_the_same_after_the_wire() {
    let contract = rating_contract();
    let filter = rating_creates(
        &contract,
        vec![clause(
            "author",
            WhereOperator::Equal,
            identifier_byte_list(5),
        )],
    );
    for filter in [filter.clone(), over_the_wire(&filter)] {
        let filters = resolve(vec![filter], &contract).expect("an identifier byte list");
        let by = |author| rating_created(&contract, "author", id(author).into());
        assert!(matches(&filters, &by(5)).is_some());
        assert!(matches(&filters, &by(6)).is_none());
    }
    // Still exactly 32 bytes.
    let short = rating_creates(
        &contract,
        vec![clause(
            "author",
            WhereOperator::Equal,
            Value::Array(vec![Value::U8(5); 31]),
        )],
    );
    for filter in [short.clone(), over_the_wire(&short)] {
        assert!(resolve(vec![filter], &contract).is_err());
    }
}

#[test]
fn should_match_a_u16_array_against_a_list_given_as_bytes_after_the_wire() {
    let contract = rating_contract();
    let filter = rating_creates(
        &contract,
        vec![clause(
            "ranks",
            WhereOperator::ContainsAny,
            Value::Bytes(vec![1, 2]),
        )],
    );
    for filter in [filter.clone(), over_the_wire(&filter)] {
        let filters = resolve(vec![filter], &contract).expect("u16 candidates given as bytes");
        let ranked = |ranks: &[u16]| {
            let ranks = ranks.iter().copied().map(Value::U16).collect();
            rating_created(&contract, "ranks", Value::Array(ranks))
        };
        assert!(matches(&filters, &ranked(&[1, 500])).is_some());
        assert!(matches(&filters, &ranked(&[3])).is_none());
    }
}

#[test]
fn should_match_a_committed_split_batch_in_a_subscription_block() {
    let contract = contract();
    let mut transition = batch(id(1), vec![create_document(&contract, 10, "alice")]);
    transition.set_signature(vec![7; 65].into());
    let mut version = PlatformVersion::latest().clone();
    version.consensus.segregated_witness_active = true;
    let serialization = &mut version.dpp.state_transition_serialization_versions;
    serialization.split_form = Some(FeatureVersionBounds {
        min_version: 0,
        max_version: 0,
        default_current_version: 0,
    });
    let raw = RawStateTransition::split(&transition, None, &version).unwrap();
    let filters = resolve(
        vec![nice_documents(
            &contract,
            DocumentActionMatch::new(DocumentAction::Create)
                .with_new_document_where(name_equals("alice")),
        )],
        &contract,
    )
    .unwrap();
    let bytes = raw.transaction;
    assert!(decode_committed_state_transition(&bytes, PlatformVersion::get(15).unwrap()).is_err());
    let mut padded = bytes.clone();
    padded.push(0);
    for generation in [0, 1, 2] {
        version
            .drive_abci
            .methods
            .state_transition_processing
            .decode_raw_state_transitions = generation;
        let decoded = decode_committed_state_transition(&bytes, &version).unwrap();
        assert_eq!(
            filters.matches(&decoded, &version),
            Some(FilterMatch {
                matched_filters: vec![0],
                matched_batch_positions: vec![0],
            })
        );
        assert!(decode_committed_state_transition(&padded, &version).is_err());
    }
    version
        .drive_abci
        .methods
        .state_transition_processing
        .decode_raw_state_transitions = 3;
    assert!(matches!(
        decode_committed_state_transition(&bytes, &version),
        Err(ProtocolError::UnknownVersionMismatch { received: 3, .. })
    ));
}

/// A committed transition decodes as its block's protocol version decoded it: bytes left over
/// after it are ignored by generation 0 of the raw transition decoder and refused by
/// generations 1 and 2. A generation this build does not know has rules it does not know either, so it
/// is refused, as execution refuses it, and not read with today's.
#[test]
fn should_decode_a_committed_transition_by_the_generation_its_block_decoded_with() {
    let contract = contract();
    let mut padded = batch(id(1), vec![create_document(&contract, 10, "alice")])
        .serialize_to_bytes()
        .expect("serializable");
    let exact = padded.clone();
    padded.push(0);
    let with_generation = |generation| {
        let mut version = PlatformVersion::latest().clone();
        version
            .drive_abci
            .methods
            .state_transition_processing
            .decode_raw_state_transitions = generation;
        version
    };

    for generation in [0, 1, 2] {
        let version = with_generation(generation);
        assert!(
            decode_committed_state_transition(&exact, &version).is_ok(),
            "generation {generation}"
        );
    }
    assert!(decode_committed_state_transition(&padded, &with_generation(0)).is_ok());
    for generation in [1, 2] {
        assert!(decode_committed_state_transition(&padded, &with_generation(generation)).is_err());
    }
    for bytes in [&exact, &padded] {
        assert!(matches!(
            decode_committed_state_transition(bytes, &with_generation(3)),
            Err(ProtocolError::UnknownVersionMismatch { received: 3, .. })
        ));
    }
}

fn identity_filter(identity_ids: &[Identifier], role: Role) -> StateTransitionFilter {
    StateTransitionFilter::Identities {
        identity_ids: identity_ids.to_vec(),
        role,
    }
}

fn identity_recipients(identity_ids: &[Identifier]) -> StateTransitionFilter {
    identity_filter(identity_ids, Role::Recipient)
}

/// The identities among `candidates` that a filter with `role` matches in `state_transition`,
/// each watched on its own.
fn matching_identities(
    state_transition: &StateTransition,
    candidates: &[Identifier],
    role: Role,
    contract: &Arc<DataContract>,
) -> BTreeSet<Identifier> {
    candidates
        .iter()
        .copied()
        .filter(|candidate| {
            let filters = resolve(vec![identity_filter(&[*candidate], role)], contract).unwrap();
            matches(&filters, state_transition).is_some()
        })
        .collect()
}

fn credit_transfer(sender: Identifier, recipient: Identifier) -> StateTransition {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: sender,
            recipient_id: recipient,
            amount: 1000,
            ..Default::default()
        },
    ))
}

/// Each variant that credits an identity it names as recipient, crediting `identity`.
fn identity_credits(identity: Identifier) -> Vec<(&'static str, StateTransition)> {
    vec![
        ("identity credit transfer", credit_transfer(id(1), identity)),
        (
            "identity top up",
            StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                IdentityTopUpTransitionV0 {
                    identity_id: identity,
                    ..Default::default()
                },
            )),
        ),
        (
            "identity top up from addresses",
            StateTransition::IdentityTopUpFromAddresses(IdentityTopUpFromAddressesTransition::V0(
                IdentityTopUpFromAddressesTransitionV0 {
                    inputs: funded_by(&[address(1)]),
                    output: change_to(&[address(2)]),
                    identity_id: identity,
                    ..Default::default()
                },
            )),
        ),
        (
            "identity top up from shielded pool",
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(
                    IdentityTopUpFromShieldedPoolTransitionV0 {
                        identity_id: identity,
                        actions: vec![],
                        top_up_amount: 1000,
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                    },
                ),
            ),
        ),
    ]
}

#[test]
fn should_match_the_identity_each_crediting_variant_names_as_recipient() {
    let contract = contract();
    let (watched, stranger) = (id(7), id(99));
    let filters = resolve(vec![identity_recipients(&[stranger, watched])], &contract).unwrap();
    let strangers_only = resolve(vec![identity_recipients(&[stranger])], &contract).unwrap();
    for (name, state_transition) in identity_credits(watched) {
        assert_eq!(
            matches(&filters, &state_transition),
            Some(FilterMatch {
                matched_filters: vec![0],
                matched_batch_positions: vec![],
            }),
            "{name}"
        );
        assert!(
            matches(&strangers_only, &state_transition).is_none(),
            "{name}: stranger"
        );
    }
}

#[test]
fn should_match_each_side_of_a_credit_transfer_by_role() {
    let contract = contract();
    let (sender, recipient) = (id(1), id(2));
    let transfer = credit_transfer(sender, recipient);
    for (role, expected) in [
        (Role::Sender, BTreeSet::from([sender])),
        (Role::Recipient, BTreeSet::from([recipient])),
        (Role::Any, BTreeSet::from([sender, recipient])),
    ] {
        assert_eq!(
            matching_identities(&transfer, &[sender, recipient, id(3)], role, &contract),
            expected,
            "{role:?}"
        );
    }
}

/// An asset lock, addresses or the shielded pool pay for a top-up, and anyone can send one:
/// the identity it credits did nothing.
#[test]
fn should_never_match_a_top_up_as_sender() {
    let contract = contract();
    let identity = id(7);
    let top_ups: Vec<_> = identity_credits(identity)
        .into_iter()
        .filter(|(_, state_transition)| {
            state_transition.state_transition_type() != StateTransitionType::IdentityCreditTransfer
        })
        .collect();
    assert_eq!(top_ups.len(), 3);
    for (name, top_up) in top_ups {
        for (role, expected) in [
            (Role::Sender, BTreeSet::new()),
            (Role::Recipient, BTreeSet::from([identity])),
            (Role::Any, BTreeSet::from([identity])),
        ] {
            assert_eq!(
                matching_identities(&top_up, &[identity], role, &contract),
                expected,
                "{name}: {role:?}"
            );
        }
    }
}

/// A moderation-charters document (`addedModerator` or `removedModerator`) naming `member`.
fn moderator_document(document_type: &str, member: Identifier) -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Create(DocumentCreateTransition::V0(
        DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: id(60),
                document_type_name: document_type.to_string(),
                data_contract_id: MODERATION_CHARTERS_CONTRACT_ID,
                identity_contract_nonce: 0,
                token_payment_info: None,
            }),
            entropy: [0u8; 32],
            data: BTreeMap::from([(property_names::MEMBER_ID.to_string(), Value::from(member))]),
            prefunded_voting_balance: None,
        },
    )))
}

/// The delete of a `removedModerator` document, which undoes the removal.
fn removed_moderator_undo() -> BatchedTransition {
    BatchedTransition::Document(DocumentTransition::Delete(DocumentDeleteTransition::V0(
        DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: id(60),
                document_type_name: REMOVED_MODERATOR_DOCUMENT_TYPE_NAME.to_string(),
                data_contract_id: MODERATION_CHARTERS_CONTRACT_ID,
                identity_contract_nonce: 0,
                token_payment_info: None,
            }),
        },
    )))
}

fn token_direct_purchase(data_contract_id: Identifier) -> BatchedTransition {
    BatchedTransition::Token(TokenTransition::DirectPurchase(
        TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                data_contract_id,
                ..Default::default()
            }),
            token_count: 5,
            total_agreed_price: 500,
        }),
    ))
}

/// The identity that signs the batches of [`cases_of`].
const BATCH_SIGNER: Identifier = Identifier(IdentifierBytes32([1; 32]));

/// One batched kind: a document or a token action.
#[derive(Debug, Clone, Copy)]
enum BatchedKind {
    Document(DocumentTransitionActionType),
    Token(TokenTransitionActionType),
}

impl BatchedKind {
    /// The kind after this one; every kind is reached from the first. The match is exhaustive,
    /// so a new kind does not compile until it is placed in the chain, and then
    /// [`batched_case`] needs a case for it.
    fn next(self) -> Option<Self> {
        use DocumentTransitionActionType as D;
        use TokenTransitionActionType as T;
        Some(match self {
            BatchedKind::Document(kind) => BatchedKind::Document(match kind {
                D::Create => D::Replace,
                D::Replace => D::Delete,
                D::Delete => D::Transfer,
                D::Transfer => D::Purchase,
                D::Purchase => D::UpdatePrice,
                D::UpdatePrice => D::IgnoreWhileBumpingRevision,
                D::IgnoreWhileBumpingRevision => D::IndexOnlyDelete,
                D::IndexOnlyDelete => D::Erase,
                D::Erase => return Some(BatchedKind::Token(T::Burn)),
            }),
            BatchedKind::Token(kind) => BatchedKind::Token(match kind {
                T::Burn => T::Mint,
                T::Mint => T::Transfer,
                T::Transfer => T::Freeze,
                T::Freeze => T::Unfreeze,
                T::Unfreeze => T::DestroyFrozenFunds,
                T::DestroyFrozenFunds => T::Claim,
                T::Claim => T::EmergencyAction,
                T::EmergencyAction => T::ConfigUpdate,
                T::ConfigUpdate => T::DirectPurchase,
                T::DirectPurchase => T::SetPriceForDirectPurchase,
                T::SetPriceForDirectPurchase => T::Shield,
                T::Shield => T::MintToPool,
                T::MintToPool => T::BurnFromPool,
                T::BurnFromPool => T::ClaimToPool,
                T::ClaimToPool => T::DirectPurchaseToPool,
                T::DirectPurchaseToPool => T::Unshield,
                T::Unshield => T::ShieldedTransfer,
                T::ShieldedTransfer => return None,
            }),
        })
    }
}

fn token_base(contract: &DataContract) -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        data_contract_id: contract.id(),
        ..Default::default()
    })
}

/// The case of one batched kind, signed by [`BATCH_SIGNER`], with the identities it watches:
/// the signer, every identity the transition names, and the contract owner, which a sale or a
/// token action can pay. `None` for a kind no transition carries on the wire.
fn batched_case(
    kind: BatchedKind,
    contract: &DataContract,
) -> Option<(&'static str, Vec<Identifier>, BatchedTransition)> {
    use DocumentTransitionActionType as D;
    use TokenTransitionActionType as T;
    let (named, seller) = (id(8), id(50));
    let owner = contract.owner_id();
    let document = |transition| Some(BatchedTransition::Document(transition));
    let token = |transition| Some(BatchedTransition::Token(transition));
    let (name, watched, transition) = match kind {
        BatchedKind::Document(D::Create) => (
            "document create with a prefunded voting balance",
            vec![],
            document(DocumentTransition::Create(DocumentCreateTransition::V0(
                DocumentCreateTransitionV0 {
                    base: document_base(contract, 1),
                    entropy: [0; 32],
                    data: BTreeMap::new(),
                    prefunded_voting_balance: Some(("index".to_string(), 1000)),
                },
            ))),
        ),
        BatchedKind::Document(D::Replace) => (
            "document replace",
            vec![],
            document(DocumentTransition::Replace(DocumentReplaceTransition::V0(
                DocumentReplaceTransitionV0 {
                    base: document_base(contract, 1),
                    revision: 2,
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Document(D::Delete) => ("document delete", vec![], {
            let BatchedTransition::Document(transition) = delete_document(contract, 1) else {
                unreachable!("a document transition")
            };
            document(transition)
        }),
        BatchedKind::Document(D::Transfer) => ("document transfer", vec![named], {
            let BatchedTransition::Document(transition) = transfer_document(contract, 1, named)
            else {
                unreachable!("a document transition")
            };
            document(transition)
        }),
        BatchedKind::Document(D::Purchase) => ("document purchase", vec![seller], {
            let BatchedTransition::Document(transition) = purchase_document(contract, 1) else {
                unreachable!("a document transition")
            };
            document(transition)
        }),
        BatchedKind::Document(D::UpdatePrice) => (
            "document update price",
            vec![],
            document(DocumentTransition::UpdatePrice(
                DocumentUpdatePriceTransition::V0(DocumentUpdatePriceTransitionV0 {
                    base: document_base(contract, 1),
                    revision: 2,
                    price: 100,
                }),
            )),
        ),
        // An action of Drive's, not a transition on the wire.
        BatchedKind::Document(D::IgnoreWhileBumpingRevision) => return None,
        BatchedKind::Document(D::IndexOnlyDelete) => (
            "index only document delete",
            vec![],
            document(DocumentTransition::IndexOnlyDelete(
                DocumentIndexOnlyDeleteTransition::V0(DocumentIndexOnlyDeleteTransitionV0 {
                    base: document_base(contract, 1),
                    data: BTreeMap::new(),
                }),
            )),
        ),
        BatchedKind::Document(D::Erase) => ("document erase", vec![], {
            let BatchedTransition::Document(transition) = erase_document(contract, 1) else {
                unreachable!("a document transition")
            };
            document(transition)
        }),
        BatchedKind::Token(T::Burn) => (
            "token burn",
            vec![],
            token(TokenTransition::Burn(TokenBurnTransition::V0(
                TokenBurnTransitionV0 {
                    base: token_base(contract),
                    burn_amount: 1,
                    public_note: None,
                },
            ))),
        ),
        BatchedKind::Token(T::Mint) => (
            "token mint",
            vec![named],
            token(TokenTransition::Mint(TokenMintTransition::V0(
                TokenMintTransitionV0 {
                    base: token_base(contract),
                    issued_to_identity_id: Some(named),
                    amount: 1,
                    public_note: None,
                },
            ))),
        ),
        BatchedKind::Token(T::Transfer) => (
            "token transfer",
            vec![named],
            token(TokenTransition::Transfer(TokenTransferTransition::V0(
                TokenTransferTransitionV0 {
                    base: token_base(contract),
                    amount: 1,
                    recipient_id: named,
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Token(T::Freeze) => (
            "token freeze",
            vec![named],
            token(TokenTransition::Freeze(TokenFreezeTransition::V0(
                TokenFreezeTransitionV0 {
                    base: token_base(contract),
                    identity_to_freeze_id: named,
                    public_note: None,
                },
            ))),
        ),
        BatchedKind::Token(T::Unfreeze) => (
            "token unfreeze",
            vec![named],
            token(TokenTransition::Unfreeze(TokenUnfreezeTransition::V0(
                TokenUnfreezeTransitionV0 {
                    base: token_base(contract),
                    frozen_identity_id: named,
                    public_note: None,
                },
            ))),
        ),
        BatchedKind::Token(T::DestroyFrozenFunds) => (
            "token destroy frozen funds",
            vec![named],
            token(TokenTransition::DestroyFrozenFunds(
                TokenDestroyFrozenFundsTransition::V0(TokenDestroyFrozenFundsTransitionV0 {
                    base: token_base(contract),
                    frozen_identity_id: named,
                    public_note: None,
                }),
            )),
        ),
        BatchedKind::Token(T::Claim) => (
            "token claim",
            vec![],
            token(TokenTransition::Claim(TokenClaimTransition::V0(
                TokenClaimTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Token(T::EmergencyAction) => (
            "token emergency action",
            vec![],
            token(TokenTransition::EmergencyAction(
                TokenEmergencyActionTransition::V0(TokenEmergencyActionTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
        BatchedKind::Token(T::ConfigUpdate) => (
            "token config update",
            vec![],
            token(TokenTransition::ConfigUpdate(
                TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
        BatchedKind::Token(T::DirectPurchase) => (
            "token direct purchase",
            vec![],
            Some(token_direct_purchase(contract.id())),
        ),
        BatchedKind::Token(T::SetPriceForDirectPurchase) => (
            "token set price for direct purchase",
            vec![],
            token(TokenTransition::SetPriceForDirectPurchase(
                TokenSetPriceForDirectPurchaseTransition::V0(
                    TokenSetPriceForDirectPurchaseTransitionV0 {
                        base: token_base(contract),
                        ..Default::default()
                    },
                ),
            )),
        ),
        BatchedKind::Token(T::Shield) => (
            "token shield",
            vec![],
            token(TokenTransition::Shield(TokenShieldTransition::V0(
                TokenShieldTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Token(T::MintToPool) => (
            "token mint to pool",
            vec![],
            token(TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
                TokenMintToPoolTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Token(T::BurnFromPool) => (
            "token burn from pool",
            vec![],
            token(TokenTransition::BurnFromPool(
                TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
        BatchedKind::Token(T::ClaimToPool) => (
            "token claim to pool",
            vec![],
            token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::V0(TokenClaimToPoolTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
        BatchedKind::Token(T::DirectPurchaseToPool) => (
            "token direct purchase to pool",
            vec![],
            token(TokenTransition::DirectPurchaseToPool(
                TokenDirectPurchaseToPoolTransition::V0(TokenDirectPurchaseToPoolTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
        BatchedKind::Token(T::Unshield) => (
            "token unshield",
            vec![named],
            token(TokenTransition::Unshield(TokenUnshieldTransition::V0(
                TokenUnshieldTransitionV0 {
                    base: token_base(contract),
                    recipient_id: named,
                    ..Default::default()
                },
            ))),
        ),
        BatchedKind::Token(T::ShieldedTransfer) => (
            "token shielded transfer",
            vec![],
            token(TokenTransition::ShieldedTransfer(
                TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
                    base: token_base(contract),
                    ..Default::default()
                }),
            )),
        ),
    };
    let mut watched = watched;
    watched.extend([BATCH_SIGNER, owner]);
    transition.map(|transition| (name, watched, transition))
}

/// A case for every batched kind, walking the chain [`BatchedKind::next`] builds.
fn batched_cases(
    contract: &DataContract,
) -> Vec<(&'static str, Vec<Identifier>, BatchedTransition)> {
    let mut cases = Vec::new();
    let mut kind = Some(BatchedKind::Document(DocumentTransitionActionType::Create));
    while let Some(current) = kind {
        cases.extend(batched_case(current, contract));
        kind = current.next();
    }
    cases
}

/// The transitions of type `kind` the closed-list test runs, each with the identities it
/// watches besides the ones it expects to match: the one a crediting transition credits, and
/// for every other transition each identity it names or credits. A sale's proceeds go to a seller or contract owner the
/// transition does not name; the case watches them too. The match is exhaustive, so a new
/// type does not compile until it has a case.
fn cases_of(
    kind: StateTransitionType,
    contract: &Arc<DataContract>,
) -> Vec<(Cow<'static, str>, Vec<Identifier>, StateTransition)> {
    let (identity, member) = (id(7), id(8));
    let owner = contract.owner_id();
    let serialized_contract = || {
        DataContractInSerializationFormat::try_from_platform_versioned(
            contract.as_ref(),
            PlatformVersion::latest(),
        )
        .unwrap()
    };
    let crediting = |wanted: &str| {
        identity_credits(identity)
            .into_iter()
            .filter(|(name, _)| *name == wanted)
            .map(|(name, state_transition)| (name.into(), vec![identity], state_transition))
            .collect()
    };
    match kind {
        StateTransitionType::IdentityCreditTransfer => crediting("identity credit transfer"),
        StateTransitionType::IdentityTopUp => crediting("identity top up"),
        StateTransitionType::IdentityTopUpFromAddresses => {
            crediting("identity top up from addresses")
        }
        StateTransitionType::IdentityTopUpFromShieldedPool => {
            crediting("identity top up from shielded pool")
        }
        StateTransitionType::IdentityCreate => vec![(
            "identity create".into(),
            vec![identity],
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0 {
                    identity_id: identity,
                    ..Default::default()
                },
            )),
        )],
        StateTransitionType::IdentityCreateFromAddresses => {
            let inputs = funded_by(&[address(1)]);
            vec![(
                "identity create from addresses".into(),
                vec![identity_id_from_input_addresses(&inputs).unwrap()],
                StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(
                        IdentityCreateFromAddressesTransitionV0 {
                            inputs,
                            ..Default::default()
                        },
                    ),
                ),
            )]
        }
        StateTransitionType::IdentityCreateFromShieldedPool => vec![(
            "identity create from shielded pool".into(),
            vec![identity],
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(
                    IdentityCreateFromShieldedPoolTransitionV0 {
                        public_keys: vec![],
                        denomination: 1000,
                        actions: vec![],
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                        send_to_address_on_creation_failure: address(3),
                        identity_id: identity,
                    },
                ),
            ),
        )],
        StateTransitionType::ContractFeeClaim => vec![
            (
                "owner pot claim".into(),
                vec![identity],
                StateTransition::ContractFeeClaim(ContractFeeClaimTransition::V0(
                    ContractFeeClaimTransitionV0 {
                        owner_id: identity,
                        pot: ContractFeePot::Owner,
                        ..Default::default()
                    },
                )),
            ),
            (
                "moderators pot claim".into(),
                vec![identity, member],
                StateTransition::ContractFeeClaim(ContractFeeClaimTransition::V0(
                    ContractFeeClaimTransitionV0 {
                        owner_id: identity,
                        pot: ContractFeePot::Moderators,
                        ..Default::default()
                    },
                )),
            ),
        ],
        StateTransitionType::Batch => vec![
            (
                "added moderator".into(),
                vec![BATCH_SIGNER, member],
                batch(
                    BATCH_SIGNER,
                    vec![moderator_document(
                        ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                        member,
                    )],
                ),
            ),
            (
                "removed moderator".into(),
                vec![BATCH_SIGNER, member],
                batch(
                    BATCH_SIGNER,
                    vec![moderator_document(
                        REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
                        member,
                    )],
                ),
            ),
            (
                "removed moderator undone".into(),
                vec![BATCH_SIGNER, member],
                batch(BATCH_SIGNER, vec![removed_moderator_undo()]),
            ),
        ]
        .into_iter()
        .chain(
            batched_cases(contract)
                .into_iter()
                .map(|(name, watched, batched)| {
                    (name.into(), watched, batch(BATCH_SIGNER, vec![batched]))
                }),
        )
        .collect(),
        StateTransitionType::TokenPurchaseFromShieldedPool => vec![(
            "token purchase from shielded pool".into(),
            vec![owner, contract.id(), id(51)],
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(
                    TokenPurchaseFromShieldedPoolTransitionV0 {
                        data_contract_id: contract.id(),
                        token_contract_position: 0,
                        token_id: id(51),
                        token_count: 1,
                        total_agreed_price: 1000,
                        token_actions: vec![],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 1000,
                    },
                ),
            ),
        )],
        StateTransitionType::TokenUnshieldWithShieldedFee => vec![(
            "token unshield with shielded fee".into(),
            vec![identity, contract.id(), id(51)],
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(
                    TokenUnshieldWithShieldedFeeTransitionV0 {
                        data_contract_id: contract.id(),
                        token_contract_position: 0,
                        token_id: id(51),
                        recipient_id: identity,
                        amount: 1,
                        token_actions: vec![],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 1000,
                    },
                ),
            ),
        )],
        StateTransitionType::TokenShieldedTransferWithShieldedFee => vec![(
            "token shielded transfer with shielded fee".into(),
            vec![contract.id(), id(51), owner],
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(
                    TokenShieldedTransferWithShieldedFeeTransitionV0 {
                        data_contract_id: contract.id(),
                        token_contract_position: 0,
                        token_id: id(51),
                        token_actions: vec![],
                        token_anchor: [0; 32],
                        token_proof: vec![],
                        token_binding_signature: [0; 64],
                        fee_actions: vec![],
                        fee_anchor: [0; 32],
                        fee_proof: vec![],
                        fee_binding_signature: [0; 64],
                        credit_amount: 1000,
                    },
                ),
            ),
        )],
        StateTransitionType::PrivateDocumentCreateFromShieldedPool => vec![(
            "private document create from shielded pool".into(),
            vec![contract.id(), owner],
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V0(
                    PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                        data_contract_id: contract.id(),
                        document_type_name: "niceDocument".to_string(),
                        entries: vec![],
                        actions: vec![],
                        value_balance: 1000,
                        anchor: [0; 32],
                        proof: vec![],
                        binding_signature: [0; 64],
                    },
                ),
            ),
        )],
        StateTransitionType::DataContractCreate => vec![(
            "data contract create".into(),
            vec![owner, contract.id()],
            StateTransition::DataContractCreate(DataContractCreateTransition::V0(
                DataContractCreateTransitionV0 {
                    data_contract: serialized_contract(),
                    identity_nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
            )),
        )],
        StateTransitionType::DataContractUpdate => vec![(
            "data contract update".into(),
            vec![owner, contract.id()],
            StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
                DataContractUpdateTransitionV0 {
                    identity_contract_nonce: 1,
                    data_contract: serialized_contract(),
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
            )),
        )],
        StateTransitionType::ContractUserModeration => vec![(
            "contract user moderation".into(),
            vec![identity, member, contract.id()],
            StateTransition::ContractUserModeration(ContractUserModerationTransition::V0(
                ContractUserModerationTransitionV0 {
                    owner_id: identity,
                    data_contract_id: contract.id(),
                    action: ContractUserModerationAction::Unban {
                        identity_id: member,
                    },
                    ..Default::default()
                },
            )),
        )],
        StateTransitionType::SmartContract => vec![(
            "smart contract call that gives credits".into(),
            vec![identity, contract.id(), owner],
            StateTransition::SmartContract(SmartContractTransition::V0(
                SmartContractTransitionV0 {
                    owner_id: identity,
                    data_contract_id: contract.id(),
                    identity_contract_nonce: 1,
                    action: SmartContractAction::Call(ContractMethodCall {
                        method: "donate".to_string(),
                        version: None,
                        arguments: Default::default(),
                        deposits: vec![ContractAmount {
                            asset: ContractAsset::Credits,
                            amount: 1000,
                        }],
                        rights: vec![],
                        max_units: 1000,
                        max_fee: 1000,
                    }),
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
            )),
        )],
        StateTransitionType::IdentityUpdate => vec![(
            "identity update".into(),
            vec![identity],
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    identity_id: identity,
                    ..Default::default()
                },
            )),
        )],
        StateTransitionType::IdentityKeyLimitsUpdate => vec![(
            "identity key limits update".into(),
            vec![identity],
            StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
                IdentityKeyLimitsUpdateTransitionV0 {
                    identity_id: identity,
                    ..Default::default()
                },
            )),
        )],
        StateTransitionType::MasternodeVote => vec![(
            "masternode vote".into(),
            vec![identity, id(52)],
            StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                MasternodeVoteTransitionV0 {
                    pro_tx_hash: id(52),
                    voter_identity_id: identity,
                    ..Default::default()
                },
            )),
        )],
        StateTransitionType::IdentityCreditWithdrawal => vec![
            (
                "identity credit withdrawal v0".into(),
                vec![identity],
                StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V0(
                    IdentityCreditWithdrawalTransitionV0 {
                        identity_id: identity,
                        ..Default::default()
                    },
                )),
            ),
            (
                "identity credit withdrawal v1".into(),
                vec![identity],
                StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V1(
                    IdentityCreditWithdrawalTransitionV1 {
                        identity_id: identity,
                        ..Default::default()
                    },
                )),
            ),
        ],
        StateTransitionType::IdentityCreditTransferToAddresses => vec![(
            "identity credit transfer to addresses".into(),
            vec![identity],
            StateTransition::IdentityCreditTransferToAddresses(
                IdentityCreditTransferToAddressesTransition::V0(
                    IdentityCreditTransferToAddressesTransitionV0 {
                        identity_id: identity,
                        recipient_addresses: BTreeMap::from([(address(3), 100)]),
                        ..Default::default()
                    },
                ),
            ),
        )],
        StateTransitionType::ShieldFromIdentity => vec![(
            "shield from identity".into(),
            vec![identity],
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
                ShieldFromIdentityTransitionV0 {
                    identity_id: identity,
                    amount: 1000,
                    actions: vec![],
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
            )),
        )],
        // These name no identity: the case watches one all the same.
        StateTransitionType::AddressFundsTransfer => vec![(
            "address funds transfer".into(),
            vec![identity],
            address_transfer(address(1), address(2)),
        )],
        StateTransitionType::AddressFundingFromAssetLock
        | StateTransitionType::AddressCreditWithdrawal
        | StateTransitionType::Shield
        | StateTransitionType::ShieldFromAssetLock
        | StateTransitionType::Unshield => address_role_cases()
            .into_iter()
            .filter(|(_, state_transition, _, _)| state_transition.state_transition_type() == kind)
            .map(|(name, state_transition, _, _)| (name.into(), vec![identity], state_transition))
            .collect(),
        StateTransitionType::ShieldedTransfer => vec![(
            "shielded transfer".into(),
            vec![identity],
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
                ShieldedTransferTransitionV0 {
                    actions: vec![],
                    value_balance: 1000,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                },
            )),
        )],
        StateTransitionType::ShieldedWithdrawal => vec![(
            "shielded withdrawal".into(),
            vec![identity],
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
                ShieldedWithdrawalTransitionV0 {
                    actions: vec![],
                    unshielding_amount: 1000,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: CoreScript::new_p2pkh([1; 20]),
                },
            )),
        )],
    }
}

/// The identities an identity filter matches in one of the cases of [`cases_of`].
#[derive(Debug, Default, PartialEq, Eq)]
struct ExpectedSides {
    sender: Option<Identifier>,
    recipient: Option<Identifier>,
}

/// Which identities each role matches in the cases of type `kind`, written out per type rather
/// than read from the transition. The match is exhaustive, so a new type does not compile until
/// it is classified here.
fn expected_sides(kind: StateTransitionType, contract: &DataContract) -> ExpectedSides {
    let identity = id(7);
    let signed_by = |sender| ExpectedSides {
        sender: Some(sender),
        recipient: None,
    };
    match kind {
        StateTransitionType::IdentityCreditTransfer => ExpectedSides {
            sender: Some(id(1)),
            recipient: Some(identity),
        },
        // Credited, and signed by no identity.
        StateTransitionType::IdentityTopUp
        | StateTransitionType::IdentityTopUpFromAddresses
        | StateTransitionType::IdentityTopUpFromShieldedPool => ExpectedSides {
            sender: None,
            recipient: Some(identity),
        },
        StateTransitionType::DataContractCreate | StateTransitionType::DataContractUpdate => {
            signed_by(contract.owner_id())
        }
        StateTransitionType::Batch => signed_by(BATCH_SIGNER),
        StateTransitionType::ContractUserModeration
        | StateTransitionType::ContractFeeClaim
        | StateTransitionType::SmartContract
        | StateTransitionType::IdentityCreditWithdrawal
        | StateTransitionType::IdentityUpdate
        | StateTransitionType::IdentityKeyLimitsUpdate
        | StateTransitionType::IdentityCreditTransferToAddresses
        | StateTransitionType::ShieldFromIdentity
        | StateTransitionType::MasternodeVote => signed_by(identity),
        // Nobody: an asset lock, addresses or the shielded pool authorize these, and they credit
        // no identity but one they create.
        StateTransitionType::IdentityCreate
        | StateTransitionType::IdentityCreateFromAddresses
        | StateTransitionType::IdentityCreateFromShieldedPool
        | StateTransitionType::AddressFundsTransfer
        | StateTransitionType::AddressFundingFromAssetLock
        | StateTransitionType::AddressCreditWithdrawal
        | StateTransitionType::Shield
        | StateTransitionType::ShieldFromAssetLock
        | StateTransitionType::Unshield
        | StateTransitionType::ShieldedTransfer
        | StateTransitionType::ShieldedWithdrawal
        | StateTransitionType::TokenShieldedTransferWithShieldedFee
        | StateTransitionType::TokenPurchaseFromShieldedPool
        | StateTransitionType::TokenUnshieldWithShieldedFee
        | StateTransitionType::PrivateDocumentCreateFromShieldedPool => ExpectedSides::default(),
    }
}

/// Each role matches exactly its closed list, and in each transition exactly the identity on
/// that side: not the others it names, and none whose balance it changes without naming the
/// credit. Every state transition type and every batched action has a case.
#[test]
fn should_match_exactly_the_closed_list_of_each_role() {
    let contract = contract();
    let kinds: Vec<StateTransitionType> = (0..=u8::MAX)
        .filter_map(|n| StateTransitionType::try_from(n).ok())
        .collect();
    assert_eq!(kinds.len(), 31, "every state transition type is covered");
    for kind in kinds {
        let ExpectedSides { sender, recipient } = expected_sides(kind, &contract);
        let cases = cases_of(kind, &contract);
        assert!(!cases.is_empty(), "{kind:?} has a case");
        for (name, mut candidates, state_transition) in cases {
            assert_eq!(state_transition.state_transition_type(), kind, "{name}");
            candidates.extend(sender);
            candidates.extend(recipient);
            for (role, expected) in [
                (Role::Sender, sender.into_iter().collect()),
                (Role::Recipient, recipient.into_iter().collect()),
                (Role::Any, sender.into_iter().chain(recipient).collect()),
            ] {
                assert_eq!(
                    matching_identities(&state_transition, &candidates, role, &contract),
                    expected,
                    "{name}: {role:?}"
                );
            }
        }
    }
}

/// The sender list agrees with the node: an identity signs exactly the transitions that carry
/// the id of an identity key, and it is the one whose key the signature is checked with.
#[test]
fn should_match_as_sender_the_identity_whose_key_signs() {
    let contract = contract();
    for kind in (0..=u8::MAX).filter_map(|n| StateTransitionType::try_from(n).ok()) {
        for (name, _, state_transition) in cases_of(kind, &contract) {
            let signer = state_transition
                .signature_public_key_id()
                .and_then(|_| state_transition.owner_id());
            assert_eq!(expected_sides(kind, &contract).sender, signer, "{name}");
        }
    }
}

#[test]
fn should_report_identity_and_address_filters_matching_one_transition() {
    let contract = contract();
    let identity = id(7);
    let top_up = &identity_credits(identity)[2].1;
    let filters = resolve(
        vec![
            identity_recipients(&[id(99)]),
            StateTransitionFilter::Addresses {
                addresses: vec![address(1)],
                role: Role::Sender,
            },
            identity_recipients(&[identity]),
        ],
        &contract,
    )
    .unwrap();
    assert_eq!(
        matches(&filters, top_up).map(|matched| matched.matched_filters),
        Some(vec![1, 2])
    );
}

#[test]
fn should_enforce_identity_filter_limits() {
    let contract = contract();
    let identities = |count: usize| {
        identity_recipients(
            &(0..count)
                .map(|i| {
                    let mut bytes = [0u8; 32];
                    bytes[..8].copy_from_slice(&(i as u64).to_be_bytes());
                    Identifier::from(bytes)
                })
                .collect::<Vec<_>>(),
        )
    };
    assert!(resolve(vec![identities(0)], &contract).is_err());
    assert!(resolve(vec![identities(MAX_IDENTITIES_PER_FILTER)], &contract).is_ok());
    assert!(resolve(vec![identities(MAX_IDENTITIES_PER_FILTER + 1)], &contract).is_err());
}

#[test]
fn should_round_trip_an_identity_filter_through_its_wire_form() {
    for (role, wire_role) in [
        (Role::Any, ProtoRole::Any),
        (Role::Sender, ProtoRole::Sender),
        (Role::Recipient, ProtoRole::Recipient),
    ] {
        let filter = identity_filter(&[id(1), id(2)], role);
        let wire = filter.to_proto().unwrap();
        let Some(state_transition_filter::Filter::Identities(identities)) = &wire.filter else {
            panic!("expected an identity filter, got {wire:?}");
        };
        assert_eq!(identities.role, wire_role as i32);
        assert_eq!(over_the_wire(&filter), filter);
    }
}

#[test]
fn should_read_an_unset_identity_role_as_either_side() {
    let wire = ProtoStateTransitionFilter {
        filter: Some(state_transition_filter::Filter::Identities(
            ProtoIdentityFilter {
                identity_ids: vec![id(1).to_vec()],
                ..Default::default()
            },
        )),
    };
    assert_eq!(
        StateTransitionFilter::from_proto(0, wire).unwrap(),
        identity_filter(&[id(1)], Role::Any)
    );
}

#[test]
fn should_reject_malformed_wire_identity_filters() {
    let wire = |identity_ids: Vec<Vec<u8>>, role: i32| ProtoStateTransitionFilter {
        filter: Some(state_transition_filter::Filter::Identities(
            ProtoIdentityFilter { identity_ids, role },
        )),
    };
    let any = ProtoRole::Any as i32;
    assert!(StateTransitionFilter::from_proto(0, wire(vec![id(1).to_vec()], any)).is_ok());
    for (malformed, reason) in [
        (wire(vec![id(1).to_vec()], 7), "unknown role 7"),
        (wire(vec![vec![1; 20]], any), "32-byte identifier"),
    ] {
        let error = StateTransitionFilter::from_proto(3, malformed).unwrap_err();
        assert!(
            matches!(
                &error,
                SubscriptionFilterError::InvalidFilter { index: 3, message }
                    if message.contains(reason)
            ),
            "{error}"
        );
    }
}
