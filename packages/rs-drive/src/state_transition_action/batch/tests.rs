//! Comprehensive unit tests for batch action types.
//!
//! Tests cover every accessor method on both the V0 structs and
//! the enum wrappers for document actions, token actions,
//! `BatchedTransitionAction`, and `BatchTransitionAction`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::state_transition_action::batch::GasPayer;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionInfo;
use dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::PlatformVersion;

use crate::drive::contract::DataContractFetchInfo;

// --- Document action imports ---
use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::{
    DocumentBaseTransitionAction, DocumentBaseTransitionActionAccessorsV0,
    DocumentBaseTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::{
    DocumentCreateTransitionAction, DocumentCreateTransitionActionAccessorsV0,
    DocumentCreateTransitionActionV0, DocumentFromCreateTransitionAction,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::DocumentDeleteTransitionAction;
use crate::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::{
    DocumentDeleteTransitionActionAccessorsV0, DocumentDeleteTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::{
    DocumentFromReplaceTransitionAction, DocumentReplaceTransitionAction,
    DocumentReplaceTransitionActionAccessorsV0, DocumentReplaceTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::{
    DocumentTransferTransitionAction, DocumentTransferTransitionActionAccessorsV0,
    DocumentTransferTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::{
    DocumentPurchaseTransitionAction, DocumentPurchaseTransitionActionAccessorsV0,
    DocumentPurchaseTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{
    DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0,
    DocumentUpdatePriceTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;

// --- Token action imports ---
use crate::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::{
    TokenBaseTransitionAction, TokenBaseTransitionActionAccessorsV0,
    TokenBaseTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_burn_transition_action::{
    TokenBurnTransitionAction, TokenBurnTransitionActionAccessorsV0,
    TokenBurnTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_mint_transition_action::{
    TokenMintTransitionAction, TokenMintTransitionActionAccessorsV0,
    TokenMintTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_transfer_transition_action::{
    TokenTransferTransitionAction, TokenTransferTransitionActionAccessorsV0,
    TokenTransferTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_freeze_transition_action::{
    TokenFreezeTransitionAction, TokenFreezeTransitionActionAccessorsV0,
    TokenFreezeTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_unfreeze_transition_action::{
    TokenUnfreezeTransitionAction, TokenUnfreezeTransitionActionAccessorsV0,
    TokenUnfreezeTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_claim_transition_action::{
    TokenClaimTransitionAction, TokenClaimTransitionActionAccessorsV0,
    TokenClaimTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_emergency_action_transition_action::{
    TokenEmergencyActionTransitionAction, TokenEmergencyActionTransitionActionAccessorsV0,
    TokenEmergencyActionTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_destroy_frozen_funds_transition_action::{
    TokenDestroyFrozenFundsTransitionAction, TokenDestroyFrozenFundsTransitionActionAccessorsV0,
    TokenDestroyFrozenFundsTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::{
    TokenConfigUpdateTransitionAction, TokenConfigUpdateTransitionActionAccessorsV0,
    TokenConfigUpdateTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_direct_purchase_transition_action::{
    TokenDirectPurchaseTransitionAction, TokenDirectPurchaseTransitionActionAccessorsV0,
    TokenDirectPurchaseTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::token_set_price_for_direct_purchase_transition_action::{
    TokenSetPriceForDirectPurchaseTransitionAction,
    TokenSetPriceForDirectPurchaseTransitionActionAccessorsV0,
    TokenSetPriceForDirectPurchaseTransitionActionV0,
};
use crate::state_transition_action::batch::batched_transition::token_transition::TokenTransitionAction;

// --- Batch-level imports ---
use crate::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use crate::state_transition_action::batch::v0::BatchTransitionActionV0;
use crate::state_transition_action::batch::BatchTransitionAction;
use crate::state_transition_action::system::bump_identity_data_contract_nonce_action::{
    BumpIdentityDataContractNonceAction, BumpIdentityDataContractNonceActionV0,
};

// ============================================================
// Helper functions
// ============================================================

fn test_dpns_contract_info() -> Arc<DataContractFetchInfo> {
    Arc::new(DataContractFetchInfo::dpns_contract_fixture(
        PlatformVersion::latest().protocol_version,
    ))
}

fn test_document_base_v0() -> DocumentBaseTransitionActionV0 {
    DocumentBaseTransitionActionV0 {
        id: Identifier::from([0xAA; 32]),
        identity_contract_nonce: 1,
        document_type_name: "domain".to_string(),
        data_contract: test_dpns_contract_info(),
        token_cost: None,
        gas_fees_paid_by: GasFeesPaidBy::default(),
        contract_gas_fees_paid_by: GasFeesPaidBy::default(),
        declared_action_fee: None,
        shielded_token_payment: None,
        external_token_payment: None,
    }
}

fn test_document_base() -> DocumentBaseTransitionAction {
    DocumentBaseTransitionAction::V0(test_document_base_v0())
}

fn test_token_base_v0() -> TokenBaseTransitionActionV0 {
    TokenBaseTransitionActionV0 {
        token_id: Identifier::from([0xBB; 32]),
        identity_contract_nonce: 1,
        token_contract_position: 0,
        data_contract: test_dpns_contract_info(),
        store_in_group: None,
        perform_action: true,
    }
}

fn test_token_base() -> TokenBaseTransitionAction {
    TokenBaseTransitionAction::V0(test_token_base_v0())
}

fn test_document() -> Document {
    Document::V0(DocumentV0::default())
}

// ============================================================
// 1. DocumentBaseTransitionAction tests
// ============================================================

#[test]
fn test_document_base_v0_id() {
    let base = test_document_base_v0();
    assert_eq!(base.id, Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_base_action_id() {
    let base = test_document_base();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_base_action_document_type_name() {
    let base = test_document_base();
    assert_eq!(base.document_type_name(), "domain");
}

#[test]
fn test_document_base_action_document_type_name_owned() {
    let base = test_document_base();
    assert_eq!(base.document_type_name_owned(), "domain".to_string());
}

#[test]
fn test_document_base_action_data_contract_id() {
    let base = test_document_base();
    let contract_id = base.data_contract_id();
    // Verify the contract_id matches the one from the same base's fetch info
    assert_eq!(contract_id, base.data_contract_fetch_info().contract.id());
}

#[test]
fn test_document_base_action_data_contract_fetch_info() {
    let base = test_document_base();
    let info = base.data_contract_fetch_info();
    // Verify we get a non-default identifier (DPNS contract has a real id)
    assert_ne!(info.contract.id(), Identifier::default());
}

#[test]
fn test_document_base_action_data_contract_fetch_info_ref() {
    let base = test_document_base();
    let info_ref = base.data_contract_fetch_info_ref();
    // The ref and the cloned Arc should point to the same contract
    assert_eq!(
        info_ref.contract.id(),
        base.data_contract_fetch_info().contract.id()
    );
}

#[test]
fn test_document_base_action_identity_contract_nonce() {
    let base = test_document_base();
    assert_eq!(base.identity_contract_nonce(), 1);
}

#[test]
fn test_document_base_action_token_cost_none() {
    let base = test_document_base();
    assert!(base.token_cost().is_none());
}

#[test]
fn test_document_base_action_document_type() {
    let base = test_document_base();
    let doc_type = base.document_type();
    assert!(doc_type.is_ok());
}

#[test]
fn test_document_base_action_document_type_field_is_required() {
    let base = test_document_base();
    // "label" is a required field on the DPNS domain document type
    let result = base.document_type_field_is_required("label");
    assert!(result.is_ok());
}

// ============================================================
// 2. DocumentCreateTransitionAction tests
// ============================================================

fn make_create_v0() -> DocumentCreateTransitionActionV0 {
    DocumentCreateTransitionActionV0 {
        base: test_document_base(),
        block_info: BlockInfo::default(),
        data: BTreeMap::from([("key".to_string(), Value::Text("value".to_string()))]),
        prefunded_voting_balance: None,
        current_store_contest_info: None,
        should_store_contest_info: None,
        property_constraint_reads: Default::default(),
        moderated: false,
        consumed_documents: Vec::new(),
        derived_index_values: None,
        decision_proposal: None,
        change_set: None,
    }
}

fn make_create() -> DocumentCreateTransitionAction {
    DocumentCreateTransitionAction::V0(make_create_v0())
}

#[test]
fn test_create_v0_base() {
    let action = make_create_v0();
    assert_eq!(action.base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_create_action_base() {
    let action = make_create();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_create_action_base_owned() {
    let action = make_create();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_create_action_block_info() {
    let action = make_create();
    let bi = action.block_info();
    assert_eq!(bi, BlockInfo::default());
}

#[test]
fn test_create_action_data() {
    let action = make_create();
    assert_eq!(
        action.data().get("key"),
        Some(&Value::Text("value".to_string()))
    );
}

#[test]
fn test_create_action_data_mut() {
    let mut action = make_create();
    action
        .data_mut()
        .insert("new_key".to_string(), Value::Bool(true));
    assert_eq!(action.data().get("new_key"), Some(&Value::Bool(true)));
}

#[test]
fn test_create_action_data_owned() {
    let action = make_create();
    let data = action.data_owned();
    assert_eq!(data.get("key"), Some(&Value::Text("value".to_string())));
}

#[test]
fn test_create_action_prefunded_voting_balance_none() {
    let action = make_create();
    assert!(action.prefunded_voting_balance().is_none());
}

#[test]
fn test_create_action_take_prefunded_voting_balance_none() {
    let mut action = make_create();
    assert!(action.take_prefunded_voting_balance().is_none());
}

#[test]
fn test_create_action_should_store_contest_info_none() {
    let action = make_create();
    assert!(action.should_store_contest_info().is_none());
}

#[test]
fn test_create_action_take_should_store_contest_info_none() {
    let mut action = make_create();
    assert!(action.take_should_store_contest_info().is_none());
}

#[test]
fn test_create_action_current_store_contest_info_none() {
    let action = make_create();
    assert!(action.current_store_contest_info().is_none());
}

#[test]
fn test_create_action_take_current_store_contest_info_none() {
    let mut action = make_create();
    assert!(action.take_current_store_contest_info().is_none());
}

// ============================================================
// 3. DocumentDeleteTransitionAction tests
// ============================================================

fn make_delete_v0() -> DocumentDeleteTransitionActionV0 {
    DocumentDeleteTransitionActionV0 {
        base: test_document_base(),
        bar: None,
    }
}

fn make_delete() -> DocumentDeleteTransitionAction {
    DocumentDeleteTransitionAction::V0(make_delete_v0())
}

#[test]
fn test_delete_v0_base() {
    let action = make_delete_v0();
    assert_eq!(action.base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_delete_action_base() {
    let action = make_delete();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_delete_action_base_owned() {
    let action = make_delete();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

// ============================================================
// 4. DocumentReplaceTransitionAction tests
// ============================================================

fn make_replace_v0() -> DocumentReplaceTransitionActionV0 {
    DocumentReplaceTransitionActionV0 {
        base: test_document_base(),
        revision: 2,
        created_at: Some(1000),
        updated_at: Some(2000),
        transferred_at: Some(3000),
        created_at_block_height: Some(10),
        updated_at_block_height: Some(20),
        transferred_at_block_height: Some(30),
        created_at_core_block_height: Some(100),
        updated_at_core_block_height: Some(200),
        transferred_at_core_block_height: Some(300),
        data: BTreeMap::from([("field".to_string(), Value::U64(42))]),
        changed_data_fields: BTreeSet::from(["field".to_string()]),
        removed_identifier_fields: BTreeMap::new(),
        stored_changed_values: BTreeMap::new(),
        creator_id: Some(Identifier::from([0xCC; 32])),
        moderated_at: None,
        moderated_by: None,
        editor_id: None,
        property_constraint_reads: Default::default(),
        stored_owner_id: None,
        storage_holder_id: None,
        bar: None,
        judged: None,
    }
}

fn make_replace() -> DocumentReplaceTransitionAction {
    DocumentReplaceTransitionAction::V0(make_replace_v0())
}

#[test]
fn test_replace_action_base() {
    let action = make_replace();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_replace_action_base_owned() {
    let action = make_replace();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_replace_action_revision() {
    let action = make_replace();
    assert_eq!(action.revision(), 2);
}

#[test]
fn test_replace_action_created_at() {
    let action = make_replace();
    assert_eq!(action.created_at(), Some(1000));
}

#[test]
fn test_replace_action_updated_at() {
    let action = make_replace();
    assert_eq!(action.updated_at(), Some(2000));
}

#[test]
fn test_replace_action_transferred_at() {
    let action = make_replace();
    assert_eq!(action.transferred_at(), Some(3000));
}

#[test]
fn test_replace_action_created_at_block_height() {
    let action = make_replace();
    assert_eq!(action.created_at_block_height(), Some(10));
}

#[test]
fn test_replace_action_updated_at_block_height() {
    let action = make_replace();
    assert_eq!(action.updated_at_block_height(), Some(20));
}

#[test]
fn test_replace_action_transferred_at_block_height() {
    let action = make_replace();
    assert_eq!(action.transferred_at_block_height(), Some(30));
}

#[test]
fn test_replace_action_created_at_core_block_height() {
    let action = make_replace();
    assert_eq!(action.created_at_core_block_height(), Some(100));
}

#[test]
fn test_replace_action_updated_at_core_block_height() {
    let action = make_replace();
    assert_eq!(action.updated_at_core_block_height(), Some(200));
}

#[test]
fn test_replace_action_transferred_at_core_block_height() {
    let action = make_replace();
    assert_eq!(action.transferred_at_core_block_height(), Some(300));
}

#[test]
fn test_replace_action_data() {
    let action = make_replace();
    assert_eq!(action.data().get("field"), Some(&Value::U64(42)));
}

#[test]
fn test_replace_action_changed_data_fields() {
    let action = make_replace();
    assert!(action.changed_data_fields().contains("field"));
}

#[test]
fn test_replace_action_data_owned() {
    let action = make_replace();
    let data = action.data_owned();
    assert_eq!(data.get("field"), Some(&Value::U64(42)));
}

#[test]
fn test_replace_action_creator_id() {
    let action = make_replace();
    assert_eq!(action.creator_id(), Some(Identifier::from([0xCC; 32])));
}

// ============================================================
// 5. DocumentTransferTransitionAction tests
// ============================================================

fn make_transfer_v0() -> DocumentTransferTransitionActionV0 {
    DocumentTransferTransitionActionV0 {
        base: test_document_base(),
        document: test_document(),
        property_constraint_reads: Default::default(),
        stored_document: None,
    }
}

fn make_transfer() -> DocumentTransferTransitionAction {
    DocumentTransferTransitionAction::V0(make_transfer_v0())
}

#[test]
fn test_transfer_action_base() {
    let action = make_transfer();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_transfer_action_base_owned() {
    let action = make_transfer();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_transfer_action_document() {
    let action = make_transfer();
    let _doc = action.document(); // just verify it doesn't panic
}

#[test]
fn test_transfer_action_document_owned() {
    let action = make_transfer();
    let _doc = action.document_owned();
}

// ============================================================
// 6. DocumentPurchaseTransitionAction tests
// ============================================================

fn make_purchase_v0() -> DocumentPurchaseTransitionActionV0 {
    DocumentPurchaseTransitionActionV0 {
        base: test_document_base(),
        document: test_document(),
        original_owner_id: Identifier::from([0xDD; 32]),
        price: 5000,
        property_constraint_reads: Default::default(),
        stored_document: None,
    }
}

fn make_purchase() -> DocumentPurchaseTransitionAction {
    DocumentPurchaseTransitionAction::V0(make_purchase_v0())
}

#[test]
fn test_purchase_action_base() {
    let action = make_purchase();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_purchase_action_base_owned() {
    let action = make_purchase();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_purchase_action_document() {
    let action = make_purchase();
    let _doc = action.document();
}

#[test]
fn test_purchase_action_document_owned() {
    let action = make_purchase();
    let _doc = action.document_owned();
}

#[test]
fn test_purchase_action_original_owner_id() {
    let action = make_purchase();
    assert_eq!(action.original_owner_id(), Identifier::from([0xDD; 32]));
}

#[test]
fn test_purchase_action_price() {
    let action = make_purchase();
    assert_eq!(action.price(), 5000);
}

// ============================================================
// 7. DocumentUpdatePriceTransitionAction tests
// ============================================================

fn make_update_price_v0() -> DocumentUpdatePriceTransitionActionV0 {
    DocumentUpdatePriceTransitionActionV0 {
        base: test_document_base(),
        document: test_document(),
        property_constraint_reads: Default::default(),
        storage_holder_id: None,
        stored_document: None,
    }
}

fn make_update_price() -> DocumentUpdatePriceTransitionAction {
    DocumentUpdatePriceTransitionAction::V0(make_update_price_v0())
}

#[test]
fn test_update_price_action_base() {
    let action = make_update_price();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_update_price_action_base_owned() {
    let action = make_update_price();
    let base = action.base_owned();
    assert_eq!(base.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_update_price_action_document() {
    let action = make_update_price();
    let _doc = action.document();
}

#[test]
fn test_update_price_action_document_owned() {
    let action = make_update_price();
    let _doc = action.document_owned();
}

// ============================================================
// 8. DocumentTransitionAction enum tests
// ============================================================

#[test]
fn test_document_transition_action_create_base() {
    let action: DocumentTransitionAction = make_create().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_create_base_owned() {
    let action: DocumentTransitionAction = make_create().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_delete_base() {
    let action: DocumentTransitionAction = make_delete().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_delete_base_owned() {
    let action: DocumentTransitionAction = make_delete().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_replace_base() {
    let action: DocumentTransitionAction = make_replace().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_replace_base_owned() {
    let action: DocumentTransitionAction = make_replace().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_transfer_base() {
    let action: DocumentTransitionAction = make_transfer().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_transfer_base_owned() {
    let action: DocumentTransitionAction = make_transfer().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_purchase_base() {
    let action: DocumentTransitionAction = make_purchase().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_purchase_base_owned() {
    let action: DocumentTransitionAction = make_purchase().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_update_price_base() {
    let action: DocumentTransitionAction = make_update_price().into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_transition_action_update_price_base_owned() {
    let action: DocumentTransitionAction = make_update_price().into();
    assert_eq!(action.base_owned().id(), Identifier::from([0xAA; 32]));
}

// ============================================================
// 9. TokenBaseTransitionAction tests
// ============================================================

#[test]
fn test_token_base_v0_token_position() {
    let base = test_token_base_v0();
    assert_eq!(base.token_position(), 0);
}

#[test]
fn test_token_base_v0_token_id() {
    let base = test_token_base_v0();
    assert_eq!(base.token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_base_v0_data_contract_id() {
    let base = test_token_base_v0();
    let contract_id = base.data_contract_id();
    // Verify the contract_id matches the one from the same base's fetch info
    assert_eq!(contract_id, base.data_contract_fetch_info().contract.id());
}

#[test]
fn test_token_base_v0_data_contract_fetch_info_ref() {
    let base = test_token_base_v0();
    let info = base.data_contract_fetch_info_ref();
    assert_ne!(info.contract.id(), Identifier::default());
}

#[test]
fn test_token_base_v0_data_contract_fetch_info() {
    let base = test_token_base_v0();
    let info = base.data_contract_fetch_info();
    assert_ne!(info.contract.id(), Identifier::default());
}

#[test]
fn test_token_base_v0_identity_contract_nonce() {
    let base = test_token_base_v0();
    assert_eq!(base.identity_contract_nonce(), 1);
}

#[test]
fn test_token_base_v0_store_in_group_none() {
    let base = test_token_base_v0();
    assert!(base.store_in_group().is_none());
}

#[test]
fn test_token_base_v0_original_group_action_none() {
    let base = test_token_base_v0();
    assert!(base.original_group_action().is_none());
}

#[test]
fn test_token_base_v0_perform_action() {
    let base = test_token_base_v0();
    assert!(base.perform_action());
}

// token_configuration() will fail for DPNS since it has no tokens at position 0
#[test]
fn test_token_base_v0_token_configuration_fails_for_dpns() {
    let base = test_token_base_v0();
    assert!(base.token_configuration().is_err());
}

// Now test the enum wrapper
#[test]
fn test_token_base_action_token_position() {
    let base = test_token_base();
    assert_eq!(base.token_position(), 0);
}

#[test]
fn test_token_base_action_token_id() {
    let base = test_token_base();
    assert_eq!(base.token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_base_action_data_contract_id() {
    let base = test_token_base();
    let contract_id = base.data_contract_id();
    assert_eq!(contract_id, base.data_contract_fetch_info().contract.id());
}

#[test]
fn test_token_base_action_data_contract_fetch_info() {
    let base = test_token_base();
    let info = base.data_contract_fetch_info();
    assert_ne!(info.contract.id(), Identifier::default());
}

#[test]
fn test_token_base_action_data_contract_fetch_info_ref() {
    let base = test_token_base();
    let info = base.data_contract_fetch_info_ref();
    assert_eq!(
        info.contract.id(),
        base.data_contract_fetch_info().contract.id()
    );
}

#[test]
fn test_token_base_action_identity_contract_nonce() {
    let base = test_token_base();
    assert_eq!(base.identity_contract_nonce(), 1);
}

#[test]
fn test_token_base_action_store_in_group_none() {
    let base = test_token_base();
    assert!(base.store_in_group().is_none());
}

#[test]
fn test_token_base_action_original_group_action_none() {
    let base = test_token_base();
    assert!(base.original_group_action().is_none());
}

#[test]
fn test_token_base_action_perform_action() {
    let base = test_token_base();
    assert!(base.perform_action());
}

#[test]
fn test_token_base_action_token_configuration_fails_for_dpns() {
    let base = test_token_base();
    assert!(base.token_configuration().is_err());
}

// ============================================================
// 10. TokenBurnTransitionAction tests
// ============================================================

fn make_burn_v0() -> TokenBurnTransitionActionV0 {
    TokenBurnTransitionActionV0 {
        base: test_token_base(),
        burn_from_identifier: Identifier::from([0xCC; 32]),
        burn_amount: 500,
        public_note: Some("burn note".to_string()),
    }
}

fn make_burn() -> TokenBurnTransitionAction {
    TokenBurnTransitionAction::V0(make_burn_v0())
}

#[test]
fn test_burn_v0_base() {
    let action = make_burn_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_burn_v0_burn_from_identifier() {
    let action = make_burn_v0();
    assert_eq!(action.burn_from_identifier(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_burn_v0_burn_amount() {
    let action = make_burn_v0();
    assert_eq!(action.burn_amount(), 500);
}

#[test]
fn test_burn_v0_public_note() {
    let action = make_burn_v0();
    assert_eq!(action.public_note(), Some(&"burn note".to_string()));
}

#[test]
fn test_burn_v0_public_note_owned() {
    let action = make_burn_v0();
    assert_eq!(action.public_note_owned(), Some("burn note".to_string()));
}

#[test]
fn test_burn_v0_set_burn_from_identifier() {
    let mut action = make_burn_v0();
    let new_id = Identifier::from([0xEE; 32]);
    action.set_burn_from_identifier(new_id);
    assert_eq!(action.burn_from_identifier(), new_id);
}

#[test]
fn test_burn_v0_set_burn_amount() {
    let mut action = make_burn_v0();
    action.set_burn_amount(999);
    assert_eq!(action.burn_amount(), 999);
}

#[test]
fn test_burn_v0_set_public_note() {
    let mut action = make_burn_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper tests
#[test]
fn test_burn_action_base() {
    let action = make_burn();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_burn_action_base_owned() {
    let action = make_burn();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_burn_action_burn_from_identifier() {
    let action = make_burn();
    assert_eq!(action.burn_from_identifier(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_burn_action_set_burn_from_identifier() {
    let mut action = make_burn();
    let new_id = Identifier::from([0xEE; 32]);
    action.set_burn_from_identifier(new_id);
    assert_eq!(action.burn_from_identifier(), new_id);
}

#[test]
fn test_burn_action_burn_amount() {
    let action = make_burn();
    assert_eq!(action.burn_amount(), 500);
}

#[test]
fn test_burn_action_set_burn_amount() {
    let mut action = make_burn();
    action.set_burn_amount(999);
    assert_eq!(action.burn_amount(), 999);
}

#[test]
fn test_burn_action_public_note() {
    let action = make_burn();
    assert_eq!(action.public_note(), Some(&"burn note".to_string()));
}

#[test]
fn test_burn_action_public_note_owned() {
    let action = make_burn();
    assert_eq!(action.public_note_owned(), Some("burn note".to_string()));
}

#[test]
fn test_burn_action_set_public_note() {
    let mut action = make_burn();
    action.set_public_note(Some("new note".to_string()));
    assert_eq!(action.public_note(), Some(&"new note".to_string()));
}

// ============================================================
// 11. TokenMintTransitionAction tests
// ============================================================

fn make_mint_v0() -> TokenMintTransitionActionV0 {
    TokenMintTransitionActionV0 {
        base: test_token_base(),
        mint_amount: 1000,
        identity_balance_holder_id: Identifier::from([0xDD; 32]),
        public_note: Some("mint note".to_string()),
    }
}

fn make_mint() -> TokenMintTransitionAction {
    TokenMintTransitionAction::V0(make_mint_v0())
}

#[test]
fn test_mint_v0_base() {
    let action = make_mint_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_mint_v0_mint_amount() {
    let action = make_mint_v0();
    assert_eq!(action.mint_amount(), 1000);
}

#[test]
fn test_mint_v0_identity_balance_holder_id() {
    let action = make_mint_v0();
    assert_eq!(
        action.identity_balance_holder_id(),
        Identifier::from([0xDD; 32])
    );
}

#[test]
fn test_mint_v0_public_note() {
    let action = make_mint_v0();
    assert_eq!(action.public_note(), Some(&"mint note".to_string()));
}

#[test]
fn test_mint_v0_set_mint_amount() {
    let mut action = make_mint_v0();
    action.set_mint_amount(2000);
    assert_eq!(action.mint_amount(), 2000);
}

#[test]
fn test_mint_v0_set_identity_balance_holder_id() {
    let mut action = make_mint_v0();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_identity_balance_holder_id(new_id);
    assert_eq!(action.identity_balance_holder_id(), new_id);
}

#[test]
fn test_mint_v0_set_public_note() {
    let mut action = make_mint_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

#[test]
fn test_mint_v0_public_note_owned() {
    let action = make_mint_v0();
    assert_eq!(action.public_note_owned(), Some("mint note".to_string()));
}

// Enum wrapper
#[test]
fn test_mint_action_base() {
    let action = make_mint();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_mint_action_base_owned() {
    let action = make_mint();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_mint_action_mint_amount() {
    let action = make_mint();
    assert_eq!(action.mint_amount(), 1000);
}

#[test]
fn test_mint_action_set_mint_amount() {
    let mut action = make_mint();
    action.set_mint_amount(2000);
    assert_eq!(action.mint_amount(), 2000);
}

#[test]
fn test_mint_action_identity_balance_holder_id() {
    let action = make_mint();
    assert_eq!(
        action.identity_balance_holder_id(),
        Identifier::from([0xDD; 32])
    );
}

#[test]
fn test_mint_action_set_identity_balance_holder_id() {
    let mut action = make_mint();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_identity_balance_holder_id(new_id);
    assert_eq!(action.identity_balance_holder_id(), new_id);
}

#[test]
fn test_mint_action_public_note() {
    let action = make_mint();
    assert_eq!(action.public_note(), Some(&"mint note".to_string()));
}

#[test]
fn test_mint_action_public_note_owned() {
    let action = make_mint();
    assert_eq!(action.public_note_owned(), Some("mint note".to_string()));
}

#[test]
fn test_mint_action_set_public_note() {
    let mut action = make_mint();
    action.set_public_note(Some("changed".to_string()));
    assert_eq!(action.public_note(), Some(&"changed".to_string()));
}

// ============================================================
// 12. TokenTransferTransitionAction tests
// ============================================================

fn make_token_transfer_v0() -> TokenTransferTransitionActionV0 {
    TokenTransferTransitionActionV0 {
        base: test_token_base(),
        amount: 750,
        recipient_id: Identifier::from([0xEE; 32]),
        public_note: Some("transfer note".to_string()),
        shared_encrypted_note: None,
        private_encrypted_note: None,
    }
}

fn make_token_transfer() -> TokenTransferTransitionAction {
    TokenTransferTransitionAction::V0(make_token_transfer_v0())
}

#[test]
fn test_token_transfer_v0_base() {
    let action = make_token_transfer_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transfer_v0_amount() {
    let action = make_token_transfer_v0();
    assert_eq!(action.amount(), 750);
}

#[test]
fn test_token_transfer_v0_recipient_id() {
    let action = make_token_transfer_v0();
    assert_eq!(action.recipient_id(), Identifier::from([0xEE; 32]));
}

#[test]
fn test_token_transfer_v0_public_note() {
    let action = make_token_transfer_v0();
    assert_eq!(action.public_note(), Some(&"transfer note".to_string()));
}

#[test]
fn test_token_transfer_v0_public_note_owned() {
    let action = make_token_transfer_v0();
    assert_eq!(
        action.public_note_owned(),
        Some("transfer note".to_string())
    );
}

#[test]
fn test_token_transfer_v0_set_public_note() {
    let mut action = make_token_transfer_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

#[test]
fn test_token_transfer_v0_shared_encrypted_note_none() {
    let action = make_token_transfer_v0();
    assert!(action.shared_encrypted_note().is_none());
}

#[test]
fn test_token_transfer_v0_shared_encrypted_note_owned_none() {
    let action = make_token_transfer_v0();
    assert!(action.shared_encrypted_note_owned().is_none());
}

#[test]
fn test_token_transfer_v0_set_shared_encrypted_note() {
    let mut action = make_token_transfer_v0();
    let note = (0u32, 1u32, vec![1, 2, 3]);
    action.set_shared_encrypted_note(Some(note.clone()));
    assert_eq!(action.shared_encrypted_note(), Some(&note));
}

#[test]
fn test_token_transfer_v0_private_encrypted_note_none() {
    let action = make_token_transfer_v0();
    assert!(action.private_encrypted_note().is_none());
}

#[test]
fn test_token_transfer_v0_private_encrypted_note_owned_none() {
    let action = make_token_transfer_v0();
    assert!(action.private_encrypted_note_owned().is_none());
}

#[test]
fn test_token_transfer_v0_set_private_encrypted_note() {
    let mut action = make_token_transfer_v0();
    let note = (0u32, 1u32, vec![4, 5, 6]);
    action.set_private_encrypted_note(Some(note.clone()));
    assert_eq!(action.private_encrypted_note(), Some(&note));
}

#[test]
fn test_token_transfer_v0_notes() {
    let action = make_token_transfer_v0();
    let (public, shared, private) = action.notes();
    assert_eq!(public, Some("transfer note".to_string()));
    assert!(shared.is_none());
    assert!(private.is_none());
}

#[test]
fn test_token_transfer_v0_notes_owned() {
    let action = make_token_transfer_v0();
    let (public, shared, private) = action.notes_owned();
    assert_eq!(public, Some("transfer note".to_string()));
    assert!(shared.is_none());
    assert!(private.is_none());
}

// Enum wrapper
#[test]
fn test_token_transfer_action_base() {
    let action = make_token_transfer();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transfer_action_base_owned() {
    let action = make_token_transfer();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transfer_action_amount() {
    let action = make_token_transfer();
    assert_eq!(action.amount(), 750);
}

#[test]
fn test_token_transfer_action_recipient_id() {
    let action = make_token_transfer();
    assert_eq!(action.recipient_id(), Identifier::from([0xEE; 32]));
}

#[test]
fn test_token_transfer_action_public_note() {
    let action = make_token_transfer();
    assert_eq!(action.public_note(), Some(&"transfer note".to_string()));
}

#[test]
fn test_token_transfer_action_public_note_owned() {
    let action = make_token_transfer();
    assert_eq!(
        action.public_note_owned(),
        Some("transfer note".to_string())
    );
}

#[test]
fn test_token_transfer_action_set_public_note() {
    let mut action = make_token_transfer();
    action.set_public_note(Some("x".to_string()));
    assert_eq!(action.public_note(), Some(&"x".to_string()));
}

#[test]
fn test_token_transfer_action_shared_encrypted_note() {
    let action = make_token_transfer();
    assert!(action.shared_encrypted_note().is_none());
}

#[test]
fn test_token_transfer_action_shared_encrypted_note_owned() {
    let action = make_token_transfer();
    assert!(action.shared_encrypted_note_owned().is_none());
}

#[test]
fn test_token_transfer_action_set_shared_encrypted_note() {
    let mut action = make_token_transfer();
    let note = (0u32, 1u32, vec![7, 8]);
    action.set_shared_encrypted_note(Some(note));
    assert!(action.shared_encrypted_note().is_some());
}

#[test]
fn test_token_transfer_action_private_encrypted_note() {
    let action = make_token_transfer();
    assert!(action.private_encrypted_note().is_none());
}

#[test]
fn test_token_transfer_action_private_encrypted_note_owned() {
    let action = make_token_transfer();
    assert!(action.private_encrypted_note_owned().is_none());
}

#[test]
fn test_token_transfer_action_set_private_encrypted_note() {
    let mut action = make_token_transfer();
    let note = (0u32, 1u32, vec![9, 10]);
    action.set_private_encrypted_note(Some(note));
    assert!(action.private_encrypted_note().is_some());
}

#[test]
fn test_token_transfer_action_notes() {
    let action = make_token_transfer();
    let (public, shared, private) = action.notes();
    assert!(public.is_some());
    assert!(shared.is_none());
    assert!(private.is_none());
}

#[test]
fn test_token_transfer_action_notes_owned() {
    let action = make_token_transfer();
    let (public, shared, private) = action.notes_owned();
    assert!(public.is_some());
    assert!(shared.is_none());
    assert!(private.is_none());
}

// ============================================================
// 13. TokenFreezeTransitionAction tests
// ============================================================

fn make_freeze_v0() -> TokenFreezeTransitionActionV0 {
    TokenFreezeTransitionActionV0 {
        base: test_token_base(),
        identity_to_freeze_id: Identifier::from([0xCC; 32]),
        public_note: Some("freeze note".to_string()),
    }
}

fn make_freeze() -> TokenFreezeTransitionAction {
    TokenFreezeTransitionAction::V0(make_freeze_v0())
}

#[test]
fn test_freeze_v0_base() {
    let action = make_freeze_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_freeze_v0_identity_to_freeze_id() {
    let action = make_freeze_v0();
    assert_eq!(action.identity_to_freeze_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_freeze_v0_set_identity_to_freeze_id() {
    let mut action = make_freeze_v0();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_identity_to_freeze_id(new_id);
    assert_eq!(action.identity_to_freeze_id(), new_id);
}

#[test]
fn test_freeze_v0_public_note() {
    let action = make_freeze_v0();
    assert_eq!(action.public_note(), Some(&"freeze note".to_string()));
}

#[test]
fn test_freeze_v0_public_note_owned() {
    let action = make_freeze_v0();
    assert_eq!(action.public_note_owned(), Some("freeze note".to_string()));
}

#[test]
fn test_freeze_v0_set_public_note() {
    let mut action = make_freeze_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_freeze_action_base() {
    let action = make_freeze();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_freeze_action_base_owned() {
    let action = make_freeze();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_freeze_action_identity_to_freeze_id() {
    let action = make_freeze();
    assert_eq!(action.identity_to_freeze_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_freeze_action_set_identity_to_freeze_id() {
    let mut action = make_freeze();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_identity_to_freeze_id(new_id);
    assert_eq!(action.identity_to_freeze_id(), new_id);
}

#[test]
fn test_freeze_action_public_note() {
    let action = make_freeze();
    assert_eq!(action.public_note(), Some(&"freeze note".to_string()));
}

#[test]
fn test_freeze_action_public_note_owned() {
    let action = make_freeze();
    assert_eq!(action.public_note_owned(), Some("freeze note".to_string()));
}

#[test]
fn test_freeze_action_set_public_note() {
    let mut action = make_freeze();
    action.set_public_note(Some("changed".to_string()));
    assert_eq!(action.public_note(), Some(&"changed".to_string()));
}

// ============================================================
// 14. TokenUnfreezeTransitionAction tests
// ============================================================

fn make_unfreeze_v0() -> TokenUnfreezeTransitionActionV0 {
    TokenUnfreezeTransitionActionV0 {
        base: test_token_base(),
        frozen_identity_id: Identifier::from([0xCC; 32]),
        public_note: Some("unfreeze note".to_string()),
    }
}

fn make_unfreeze() -> TokenUnfreezeTransitionAction {
    TokenUnfreezeTransitionAction::V0(make_unfreeze_v0())
}

#[test]
fn test_unfreeze_v0_base() {
    let action = make_unfreeze_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_unfreeze_v0_frozen_identity_id() {
    let action = make_unfreeze_v0();
    assert_eq!(action.frozen_identity_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_unfreeze_v0_set_frozen_identity_id() {
    let mut action = make_unfreeze_v0();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_frozen_identity_id(new_id);
    assert_eq!(action.frozen_identity_id(), new_id);
}

#[test]
fn test_unfreeze_v0_public_note() {
    let action = make_unfreeze_v0();
    assert_eq!(action.public_note(), Some(&"unfreeze note".to_string()));
}

#[test]
fn test_unfreeze_v0_public_note_owned() {
    let action = make_unfreeze_v0();
    assert_eq!(
        action.public_note_owned(),
        Some("unfreeze note".to_string())
    );
}

#[test]
fn test_unfreeze_v0_set_public_note() {
    let mut action = make_unfreeze_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_unfreeze_action_base() {
    let action = make_unfreeze();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_unfreeze_action_base_owned() {
    let action = make_unfreeze();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_unfreeze_action_frozen_identity_id() {
    let action = make_unfreeze();
    assert_eq!(action.frozen_identity_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_unfreeze_action_set_frozen_identity_id() {
    let mut action = make_unfreeze();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_frozen_identity_id(new_id);
    assert_eq!(action.frozen_identity_id(), new_id);
}

#[test]
fn test_unfreeze_action_public_note() {
    let action = make_unfreeze();
    assert_eq!(action.public_note(), Some(&"unfreeze note".to_string()));
}

#[test]
fn test_unfreeze_action_public_note_owned() {
    let action = make_unfreeze();
    assert_eq!(
        action.public_note_owned(),
        Some("unfreeze note".to_string())
    );
}

#[test]
fn test_unfreeze_action_set_public_note() {
    let mut action = make_unfreeze();
    action.set_public_note(Some("x".to_string()));
    assert_eq!(action.public_note(), Some(&"x".to_string()));
}

// ============================================================
// 15. TokenClaimTransitionAction tests
// ============================================================

fn make_claim_v0() -> TokenClaimTransitionActionV0 {
    TokenClaimTransitionActionV0 {
        base: test_token_base(),
        amount: 300,
        distribution_info: TokenDistributionInfo::PreProgrammed(1000, Identifier::from([0xDD; 32])),
        public_note: Some("claim note".to_string()),
    }
}

fn make_claim() -> TokenClaimTransitionAction {
    TokenClaimTransitionAction::V0(make_claim_v0())
}

#[test]
fn test_claim_v0_base() {
    let action = make_claim_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_claim_v0_amount() {
    let action = make_claim_v0();
    assert_eq!(action.amount(), 300);
}

#[test]
fn test_claim_v0_set_amount() {
    let mut action = make_claim_v0();
    action.set_amount(600);
    assert_eq!(action.amount(), 600);
}

#[test]
fn test_claim_v0_distribution_info() {
    let action = make_claim_v0();
    match action.distribution_info() {
        TokenDistributionInfo::PreProgrammed(ts, id) => {
            assert_eq!(*ts, 1000);
            assert_eq!(*id, Identifier::from([0xDD; 32]));
        }
        _ => panic!("Expected PreProgrammed variant"),
    }
}

#[test]
fn test_claim_v0_set_distribution_info() {
    let mut action = make_claim_v0();
    let new_info = TokenDistributionInfo::PreProgrammed(2000, Identifier::from([0xEE; 32]));
    action.set_distribution_info(new_info);
    match action.distribution_info() {
        TokenDistributionInfo::PreProgrammed(ts, id) => {
            assert_eq!(*ts, 2000);
            assert_eq!(*id, Identifier::from([0xEE; 32]));
        }
        _ => panic!("Expected PreProgrammed variant"),
    }
}

#[test]
fn test_claim_v0_public_note() {
    let action = make_claim_v0();
    assert_eq!(action.public_note(), Some(&"claim note".to_string()));
}

#[test]
fn test_claim_v0_public_note_owned() {
    let action = make_claim_v0();
    assert_eq!(action.public_note_owned(), Some("claim note".to_string()));
}

#[test]
fn test_claim_v0_set_public_note() {
    let mut action = make_claim_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_claim_action_base() {
    let action = make_claim();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_claim_action_base_owned() {
    let action = make_claim();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_claim_action_amount() {
    let action = make_claim();
    assert_eq!(action.amount(), 300);
}

#[test]
fn test_claim_action_set_amount() {
    let mut action = make_claim();
    action.set_amount(600);
    assert_eq!(action.amount(), 600);
}

#[test]
fn test_claim_action_distribution_info() {
    let action = make_claim();
    match action.distribution_info() {
        TokenDistributionInfo::PreProgrammed(ts, _) => assert_eq!(*ts, 1000),
        _ => panic!("Expected PreProgrammed"),
    }
}

#[test]
fn test_claim_action_set_distribution_info() {
    let mut action = make_claim();
    let new_info = TokenDistributionInfo::PreProgrammed(5000, Identifier::from([0xFF; 32]));
    action.set_distribution_info(new_info);
    match action.distribution_info() {
        TokenDistributionInfo::PreProgrammed(ts, id) => {
            assert_eq!(*ts, 5000);
            assert_eq!(*id, Identifier::from([0xFF; 32]));
        }
        _ => panic!("Expected PreProgrammed"),
    }
}

#[test]
fn test_claim_action_public_note() {
    let action = make_claim();
    assert_eq!(action.public_note(), Some(&"claim note".to_string()));
}

#[test]
fn test_claim_action_public_note_owned() {
    let action = make_claim();
    assert_eq!(action.public_note_owned(), Some("claim note".to_string()));
}

#[test]
fn test_claim_action_set_public_note() {
    let mut action = make_claim();
    action.set_public_note(Some("new".to_string()));
    assert_eq!(action.public_note(), Some(&"new".to_string()));
}

// ============================================================
// 16. TokenEmergencyActionTransitionAction tests
// ============================================================

fn make_emergency_v0() -> TokenEmergencyActionTransitionActionV0 {
    TokenEmergencyActionTransitionActionV0 {
        base: test_token_base(),
        emergency_action: TokenEmergencyAction::Pause,
        public_note: Some("emergency note".to_string()),
    }
}

fn make_emergency() -> TokenEmergencyActionTransitionAction {
    TokenEmergencyActionTransitionAction::V0(make_emergency_v0())
}

#[test]
fn test_emergency_v0_base() {
    let action = make_emergency_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_emergency_v0_emergency_action() {
    let action = make_emergency_v0();
    assert_eq!(action.emergency_action(), TokenEmergencyAction::Pause);
}

#[test]
fn test_emergency_v0_set_emergency_action() {
    let mut action = make_emergency_v0();
    action.set_emergency_action(TokenEmergencyAction::Resume);
    assert_eq!(action.emergency_action(), TokenEmergencyAction::Resume);
}

#[test]
fn test_emergency_v0_public_note() {
    let action = make_emergency_v0();
    assert_eq!(action.public_note(), Some(&"emergency note".to_string()));
}

#[test]
fn test_emergency_v0_public_note_owned() {
    let action = make_emergency_v0();
    assert_eq!(
        action.public_note_owned(),
        Some("emergency note".to_string())
    );
}

#[test]
fn test_emergency_v0_set_public_note() {
    let mut action = make_emergency_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_emergency_action_base() {
    let action = make_emergency();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_emergency_action_base_owned() {
    let action = make_emergency();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_emergency_action_emergency_action() {
    let action = make_emergency();
    assert_eq!(action.emergency_action(), TokenEmergencyAction::Pause);
}

#[test]
fn test_emergency_action_set_emergency_action() {
    let mut action = make_emergency();
    action.set_emergency_action(TokenEmergencyAction::Resume);
    assert_eq!(action.emergency_action(), TokenEmergencyAction::Resume);
}

#[test]
fn test_emergency_action_public_note() {
    let action = make_emergency();
    assert_eq!(action.public_note(), Some(&"emergency note".to_string()));
}

#[test]
fn test_emergency_action_public_note_owned() {
    let action = make_emergency();
    assert_eq!(
        action.public_note_owned(),
        Some("emergency note".to_string())
    );
}

#[test]
fn test_emergency_action_set_public_note() {
    let mut action = make_emergency();
    action.set_public_note(Some("new".to_string()));
    assert_eq!(action.public_note(), Some(&"new".to_string()));
}

// ============================================================
// 17. TokenDestroyFrozenFundsTransitionAction tests
// ============================================================

fn make_destroy_v0() -> TokenDestroyFrozenFundsTransitionActionV0 {
    TokenDestroyFrozenFundsTransitionActionV0 {
        base: test_token_base(),
        frozen_identity_id: Identifier::from([0xCC; 32]),
        amount: 400,
        public_note: Some("destroy note".to_string()),
    }
}

fn make_destroy() -> TokenDestroyFrozenFundsTransitionAction {
    TokenDestroyFrozenFundsTransitionAction::V0(make_destroy_v0())
}

#[test]
fn test_destroy_v0_base() {
    let action = make_destroy_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_destroy_v0_frozen_identity_id() {
    let action = make_destroy_v0();
    assert_eq!(action.frozen_identity_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_destroy_v0_set_frozen_identity_id() {
    let mut action = make_destroy_v0();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_frozen_identity_id(new_id);
    assert_eq!(action.frozen_identity_id(), new_id);
}

#[test]
fn test_destroy_v0_amount() {
    let action = make_destroy_v0();
    assert_eq!(action.amount(), 400);
}

#[test]
fn test_destroy_v0_set_amount() {
    let mut action = make_destroy_v0();
    action.set_amount(800);
    assert_eq!(action.amount(), 800);
}

#[test]
fn test_destroy_v0_public_note() {
    let action = make_destroy_v0();
    assert_eq!(action.public_note(), Some(&"destroy note".to_string()));
}

#[test]
fn test_destroy_v0_public_note_owned() {
    let action = make_destroy_v0();
    assert_eq!(action.public_note_owned(), Some("destroy note".to_string()));
}

#[test]
fn test_destroy_v0_set_public_note() {
    let mut action = make_destroy_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_destroy_action_base() {
    let action = make_destroy();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_destroy_action_base_owned() {
    let action = make_destroy();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_destroy_action_frozen_identity_id() {
    let action = make_destroy();
    assert_eq!(action.frozen_identity_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_destroy_action_set_frozen_identity_id() {
    let mut action = make_destroy();
    let new_id = Identifier::from([0xFF; 32]);
    action.set_frozen_identity_id(new_id);
    assert_eq!(action.frozen_identity_id(), new_id);
}

#[test]
fn test_destroy_action_amount() {
    let action = make_destroy();
    assert_eq!(action.amount(), 400);
}

#[test]
fn test_destroy_action_set_amount() {
    let mut action = make_destroy();
    action.set_amount(800);
    assert_eq!(action.amount(), 800);
}

#[test]
fn test_destroy_action_public_note() {
    let action = make_destroy();
    assert_eq!(action.public_note(), Some(&"destroy note".to_string()));
}

#[test]
fn test_destroy_action_public_note_owned() {
    let action = make_destroy();
    assert_eq!(action.public_note_owned(), Some("destroy note".to_string()));
}

#[test]
fn test_destroy_action_set_public_note() {
    let mut action = make_destroy();
    action.set_public_note(Some("new".to_string()));
    assert_eq!(action.public_note(), Some(&"new".to_string()));
}

// ============================================================
// 18. TokenConfigUpdateTransitionAction tests
// ============================================================

fn make_config_update_v0() -> TokenConfigUpdateTransitionActionV0 {
    TokenConfigUpdateTransitionActionV0 {
        base: test_token_base(),
        update_token_configuration_item: TokenConfigurationChangeItem::default(),
        public_note: Some("config note".to_string()),
    }
}

fn make_config_update() -> TokenConfigUpdateTransitionAction {
    TokenConfigUpdateTransitionAction::V0(make_config_update_v0())
}

#[test]
fn test_config_update_v0_base() {
    let action = make_config_update_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_config_update_v0_update_token_configuration_item() {
    let action = make_config_update_v0();
    // Default is TokenConfigurationNoChange
    assert_eq!(
        *action.update_token_configuration_item(),
        TokenConfigurationChangeItem::default()
    );
}

#[test]
fn test_config_update_v0_set_update_token_configuration_item() {
    let mut action = make_config_update_v0();
    action.set_update_token_configuration_item(TokenConfigurationChangeItem::default());
    assert_eq!(
        *action.update_token_configuration_item(),
        TokenConfigurationChangeItem::default()
    );
}

#[test]
fn test_config_update_v0_public_note() {
    let action = make_config_update_v0();
    assert_eq!(action.public_note(), Some(&"config note".to_string()));
}

#[test]
fn test_config_update_v0_public_note_owned() {
    let action = make_config_update_v0();
    assert_eq!(action.public_note_owned(), Some("config note".to_string()));
}

#[test]
fn test_config_update_v0_set_public_note() {
    let mut action = make_config_update_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_config_update_action_base() {
    let action = make_config_update();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_config_update_action_base_owned() {
    let action = make_config_update();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_config_update_action_update_token_configuration_item() {
    let action = make_config_update();
    assert_eq!(
        *action.update_token_configuration_item(),
        TokenConfigurationChangeItem::default()
    );
}

#[test]
fn test_config_update_action_set_update_token_configuration_item() {
    let mut action = make_config_update();
    action.set_update_token_configuration_item(TokenConfigurationChangeItem::default());
    assert_eq!(
        *action.update_token_configuration_item(),
        TokenConfigurationChangeItem::default()
    );
}

#[test]
fn test_config_update_action_public_note() {
    let action = make_config_update();
    assert_eq!(action.public_note(), Some(&"config note".to_string()));
}

#[test]
fn test_config_update_action_public_note_owned() {
    let action = make_config_update();
    assert_eq!(action.public_note_owned(), Some("config note".to_string()));
}

#[test]
fn test_config_update_action_set_public_note() {
    let mut action = make_config_update();
    action.set_public_note(Some("changed".to_string()));
    assert_eq!(action.public_note(), Some(&"changed".to_string()));
}

// ============================================================
// 19. TokenDirectPurchaseTransitionAction tests
// ============================================================

fn make_direct_purchase_v0() -> TokenDirectPurchaseTransitionActionV0 {
    TokenDirectPurchaseTransitionActionV0 {
        base: test_token_base(),
        token_count: 50,
        total_agreed_price: 10_000,
    }
}

fn make_direct_purchase() -> TokenDirectPurchaseTransitionAction {
    TokenDirectPurchaseTransitionAction::V0(make_direct_purchase_v0())
}

#[test]
fn test_direct_purchase_v0_base() {
    let action = make_direct_purchase_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_direct_purchase_v0_token_count() {
    let action = make_direct_purchase_v0();
    assert_eq!(action.token_count(), 50);
}

#[test]
fn test_direct_purchase_v0_set_token_count() {
    let mut action = make_direct_purchase_v0();
    action.set_token_count(100);
    assert_eq!(action.token_count(), 100);
}

#[test]
fn test_direct_purchase_v0_total_agreed_price() {
    let action = make_direct_purchase_v0();
    assert_eq!(action.total_agreed_price(), 10_000);
}

#[test]
fn test_direct_purchase_v0_set_total_agreed_price() {
    let mut action = make_direct_purchase_v0();
    action.set_total_agreed_price(20_000);
    assert_eq!(action.total_agreed_price(), 20_000);
}

// Enum wrapper
#[test]
fn test_direct_purchase_action_base() {
    let action = make_direct_purchase();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_direct_purchase_action_base_owned() {
    let action = make_direct_purchase();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_direct_purchase_action_token_count() {
    let action = make_direct_purchase();
    assert_eq!(action.token_count(), 50);
}

#[test]
fn test_direct_purchase_action_set_token_count() {
    let mut action = make_direct_purchase();
    action.set_token_count(100);
    assert_eq!(action.token_count(), 100);
}

#[test]
fn test_direct_purchase_action_total_agreed_price() {
    let action = make_direct_purchase();
    assert_eq!(action.total_agreed_price(), 10_000);
}

#[test]
fn test_direct_purchase_action_set_total_agreed_price() {
    let mut action = make_direct_purchase();
    action.set_total_agreed_price(20_000);
    assert_eq!(action.total_agreed_price(), 20_000);
}

// ============================================================
// 20. TokenSetPriceForDirectPurchaseTransitionAction tests
// ============================================================

fn make_set_price_v0() -> TokenSetPriceForDirectPurchaseTransitionActionV0 {
    TokenSetPriceForDirectPurchaseTransitionActionV0 {
        base: test_token_base(),
        price: Some(TokenPricingSchedule::SinglePrice(500)),
        public_note: Some("set price note".to_string()),
    }
}

fn make_set_price() -> TokenSetPriceForDirectPurchaseTransitionAction {
    TokenSetPriceForDirectPurchaseTransitionAction::V0(make_set_price_v0())
}

#[test]
fn test_set_price_v0_base() {
    let action = make_set_price_v0();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_set_price_v0_price() {
    let action = make_set_price_v0();
    assert_eq!(
        action.price(),
        Some(&TokenPricingSchedule::SinglePrice(500))
    );
}

#[test]
fn test_set_price_v0_set_price() {
    let mut action = make_set_price_v0();
    action.set_price(None);
    assert!(action.price().is_none());
}

#[test]
fn test_set_price_v0_public_note() {
    let action = make_set_price_v0();
    assert_eq!(action.public_note(), Some(&"set price note".to_string()));
}

#[test]
fn test_set_price_v0_public_note_owned() {
    let action = make_set_price_v0();
    assert_eq!(
        action.public_note_owned(),
        Some("set price note".to_string())
    );
}

#[test]
fn test_set_price_v0_set_public_note() {
    let mut action = make_set_price_v0();
    action.set_public_note(None);
    assert!(action.public_note().is_none());
}

// Enum wrapper
#[test]
fn test_set_price_action_base() {
    let action = make_set_price();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_set_price_action_base_owned() {
    let action = make_set_price();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_set_price_action_price() {
    let action = make_set_price();
    assert_eq!(
        action.price(),
        Some(&TokenPricingSchedule::SinglePrice(500))
    );
}

#[test]
fn test_set_price_action_set_price() {
    let mut action = make_set_price();
    action.set_price(Some(TokenPricingSchedule::SinglePrice(999)));
    assert_eq!(
        action.price(),
        Some(&TokenPricingSchedule::SinglePrice(999))
    );
}

#[test]
fn test_set_price_action_public_note() {
    let action = make_set_price();
    assert_eq!(action.public_note(), Some(&"set price note".to_string()));
}

#[test]
fn test_set_price_action_public_note_owned() {
    let action = make_set_price();
    assert_eq!(
        action.public_note_owned(),
        Some("set price note".to_string())
    );
}

#[test]
fn test_set_price_action_set_public_note() {
    let mut action = make_set_price();
    action.set_public_note(Some("changed".to_string()));
    assert_eq!(action.public_note(), Some(&"changed".to_string()));
}

// ============================================================
// 21. TokenTransitionAction enum tests
// ============================================================

#[test]
fn test_token_transition_action_burn_base() {
    let action: TokenTransitionAction = make_burn().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_burn_base_owned() {
    let action: TokenTransitionAction = make_burn().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_mint_base() {
    let action: TokenTransitionAction = make_mint().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_mint_base_owned() {
    let action: TokenTransitionAction = make_mint().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_transfer_base() {
    let action: TokenTransitionAction = make_token_transfer().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_transfer_base_owned() {
    let action: TokenTransitionAction = make_token_transfer().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_freeze_base() {
    let action: TokenTransitionAction = make_freeze().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_freeze_base_owned() {
    let action: TokenTransitionAction = make_freeze().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_unfreeze_base() {
    let action: TokenTransitionAction = make_unfreeze().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_unfreeze_base_owned() {
    let action: TokenTransitionAction = make_unfreeze().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_claim_base() {
    let action: TokenTransitionAction = make_claim().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_claim_base_owned() {
    let action: TokenTransitionAction = make_claim().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_emergency_base() {
    let action: TokenTransitionAction = make_emergency().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_emergency_base_owned() {
    let action: TokenTransitionAction = make_emergency().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_destroy_base() {
    let action: TokenTransitionAction = make_destroy().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_destroy_base_owned() {
    let action: TokenTransitionAction = make_destroy().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_config_update_base() {
    let action: TokenTransitionAction = make_config_update().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_config_update_base_owned() {
    let action: TokenTransitionAction = make_config_update().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_direct_purchase_base() {
    let action: TokenTransitionAction = make_direct_purchase().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_direct_purchase_base_owned() {
    let action: TokenTransitionAction = make_direct_purchase().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_set_price_base() {
    let action: TokenTransitionAction = make_set_price().into();
    assert_eq!(action.base().token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_token_transition_action_set_price_base_owned() {
    let action: TokenTransitionAction = make_set_price().into();
    assert_eq!(action.base_owned().token_id(), Identifier::from([0xBB; 32]));
}

// historical_document_type_name tests for all 11 variants
#[test]
fn test_token_transition_action_historical_document_type_name_burn() {
    let action: TokenTransitionAction = make_burn().into();
    assert_eq!(action.historical_document_type_name(), "burn");
}

#[test]
fn test_token_transition_action_historical_document_type_name_mint() {
    let action: TokenTransitionAction = make_mint().into();
    assert_eq!(action.historical_document_type_name(), "mint");
}

#[test]
fn test_token_transition_action_historical_document_type_name_transfer() {
    let action: TokenTransitionAction = make_token_transfer().into();
    assert_eq!(action.historical_document_type_name(), "transfer");
}

#[test]
fn test_token_transition_action_historical_document_type_name_freeze() {
    let action: TokenTransitionAction = make_freeze().into();
    assert_eq!(action.historical_document_type_name(), "freeze");
}

#[test]
fn test_token_transition_action_historical_document_type_name_unfreeze() {
    let action: TokenTransitionAction = make_unfreeze().into();
    assert_eq!(action.historical_document_type_name(), "unfreeze");
}

#[test]
fn test_token_transition_action_historical_document_type_name_claim() {
    let action: TokenTransitionAction = make_claim().into();
    assert_eq!(action.historical_document_type_name(), "claim");
}

#[test]
fn test_token_transition_action_historical_document_type_name_emergency() {
    let action: TokenTransitionAction = make_emergency().into();
    assert_eq!(action.historical_document_type_name(), "emergencyAction");
}

#[test]
fn test_token_transition_action_historical_document_type_name_destroy() {
    let action: TokenTransitionAction = make_destroy().into();
    assert_eq!(action.historical_document_type_name(), "destroyFrozenFunds");
}

#[test]
fn test_token_transition_action_historical_document_type_name_config_update() {
    let action: TokenTransitionAction = make_config_update().into();
    assert_eq!(action.historical_document_type_name(), "configUpdate");
}

#[test]
fn test_token_transition_action_historical_document_type_name_direct_purchase() {
    let action: TokenTransitionAction = make_direct_purchase().into();
    assert_eq!(action.historical_document_type_name(), "directPurchase");
}

#[test]
fn test_token_transition_action_historical_document_type_name_set_price() {
    let action: TokenTransitionAction = make_set_price().into();
    assert_eq!(action.historical_document_type_name(), "directPricing");
}

// ============================================================
// 22. BatchedTransitionAction tests
// ============================================================

fn make_bump_action() -> BumpIdentityDataContractNonceAction {
    BumpIdentityDataContractNonceAction::V0(BumpIdentityDataContractNonceActionV0 {
        identity_id: Identifier::from([0x11; 32]),
        data_contract_id: Identifier::from([0x22; 32]),
        identity_contract_nonce: 5,
        user_fee_increase: 0,
    })
}

#[test]
fn test_batched_transition_action_data_contract_id_document() {
    let doc_action: DocumentTransitionAction = make_create().into();
    let batched = BatchedTransitionAction::DocumentAction(doc_action);
    let contract_id = batched.data_contract_id();
    // Verify that contract_id is a non-default identifier (DPNS contract)
    assert_ne!(contract_id, Identifier::default());
}

#[test]
fn test_batched_transition_action_data_contract_id_token() {
    let token_action: TokenTransitionAction = make_burn().into();
    let batched = BatchedTransitionAction::TokenAction(token_action);
    let contract_id = batched.data_contract_id();
    assert_ne!(contract_id, Identifier::default());
}

#[test]
fn test_batched_transition_action_data_contract_id_bump() {
    let batched = BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action());
    assert_eq!(batched.data_contract_id(), Identifier::from([0x22; 32]));
}

#[test]
fn test_batched_transition_action_as_document_action_ok() {
    let doc_action: DocumentTransitionAction = make_create().into();
    let batched = BatchedTransitionAction::DocumentAction(doc_action);
    assert!(batched.as_document_action().is_ok());
}

#[test]
fn test_batched_transition_action_as_document_action_err_for_token() {
    let token_action: TokenTransitionAction = make_burn().into();
    let batched = BatchedTransitionAction::TokenAction(token_action);
    assert!(batched.as_document_action().is_err());
}

#[test]
fn test_batched_transition_action_as_document_action_err_for_bump() {
    let batched = BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action());
    assert!(batched.as_document_action().is_err());
}

#[test]
fn test_batched_transition_action_as_token_action_ok() {
    let token_action: TokenTransitionAction = make_burn().into();
    let batched = BatchedTransitionAction::TokenAction(token_action);
    assert!(batched.as_token_action().is_ok());
}

#[test]
fn test_batched_transition_action_as_token_action_err_for_document() {
    let doc_action: DocumentTransitionAction = make_create().into();
    let batched = BatchedTransitionAction::DocumentAction(doc_action);
    assert!(batched.as_token_action().is_err());
}

#[test]
fn test_batched_transition_action_as_token_action_err_for_bump() {
    let batched = BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action());
    assert!(batched.as_token_action().is_err());
}

#[test]
fn test_batched_transition_action_as_bump_identity_nonce_action_ok() {
    let batched = BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action());
    assert!(batched.as_bump_identity_nonce_action().is_ok());
}

#[test]
fn test_batched_transition_action_as_bump_identity_nonce_action_err_for_document() {
    let doc_action: DocumentTransitionAction = make_create().into();
    let batched = BatchedTransitionAction::DocumentAction(doc_action);
    assert!(batched.as_bump_identity_nonce_action().is_err());
}

#[test]
fn test_batched_transition_action_as_bump_identity_nonce_action_err_for_token() {
    let token_action: TokenTransitionAction = make_burn().into();
    let batched = BatchedTransitionAction::TokenAction(token_action);
    assert!(batched.as_bump_identity_nonce_action().is_err());
}

// ============================================================
// 23. BatchTransitionAction tests
// ============================================================

fn make_batch_v0() -> BatchTransitionActionV0 {
    BatchTransitionActionV0 {
        owner_id: Identifier::from([0x11; 32]),
        transitions: vec![],
        user_fee_increase: 10,
        ..Default::default()
    }
}

fn make_batch() -> BatchTransitionAction {
    BatchTransitionAction::V0(make_batch_v0())
}

#[test]
fn test_batch_action_owner_id() {
    let batch = make_batch();
    assert_eq!(batch.owner_id(), Identifier::from([0x11; 32]));
}

#[test]
fn test_batch_action_transitions_empty() {
    let batch = make_batch();
    assert!(batch.transitions().is_empty());
}

#[test]
fn test_batch_action_transitions_mut() {
    let mut batch = make_batch();
    let doc_action: DocumentTransitionAction = make_delete().into();
    batch
        .transitions_mut()
        .push(BatchedTransitionAction::DocumentAction(doc_action));
    assert_eq!(batch.transitions().len(), 1);
}

#[test]
fn test_batch_action_transitions_take() {
    let mut batch = make_batch();
    let doc_action: DocumentTransitionAction = make_delete().into();
    batch
        .transitions_mut()
        .push(BatchedTransitionAction::DocumentAction(doc_action));
    let taken = batch.transitions_take();
    assert_eq!(taken.len(), 1);
    assert!(batch.transitions().is_empty());
}

#[test]
fn test_batch_action_transitions_owned() {
    let mut batch = make_batch();
    let doc_action: DocumentTransitionAction = make_delete().into();
    batch
        .transitions_mut()
        .push(BatchedTransitionAction::DocumentAction(doc_action));
    let owned = batch.transitions_owned();
    assert_eq!(owned.len(), 1);
}

#[test]
fn test_batch_action_set_transitions() {
    let mut batch = make_batch();
    let doc_action: DocumentTransitionAction = make_delete().into();
    batch.set_transitions(vec![BatchedTransitionAction::DocumentAction(doc_action)]);
    assert_eq!(batch.transitions().len(), 1);
}

#[test]
fn test_batch_action_user_fee_increase() {
    let batch = make_batch();
    assert_eq!(batch.user_fee_increase(), 10);
}

// ============================================================
// 24. BatchTransitionActionV0 computed methods
// ============================================================

#[test]
fn test_all_purchases_amount_no_purchases() {
    let batch = make_batch();
    let result = batch.all_purchases_amount().unwrap();
    assert!(result.is_none());
}

#[test]
fn test_all_purchases_amount_one_document_purchase() {
    let mut batch = make_batch();
    let purchase_action: DocumentTransitionAction = make_purchase().into();
    batch.set_transitions(vec![BatchedTransitionAction::DocumentAction(
        purchase_action,
    )]);
    let result = batch.all_purchases_amount().unwrap();
    assert_eq!(result, Some(5000));
}

#[test]
fn test_all_purchases_amount_multiple_document_purchases() {
    let mut batch = make_batch();
    let p1: DocumentTransitionAction = make_purchase().into();
    let p2: DocumentTransitionAction =
        DocumentPurchaseTransitionAction::V0(DocumentPurchaseTransitionActionV0 {
            base: test_document_base(),
            document: test_document(),
            original_owner_id: Identifier::from([0xDD; 32]),
            price: 3000,
            property_constraint_reads: Default::default(),
            stored_document: None,
        })
        .into();
    batch.set_transitions(vec![
        BatchedTransitionAction::DocumentAction(p1),
        BatchedTransitionAction::DocumentAction(p2),
    ]);
    let result = batch.all_purchases_amount().unwrap();
    assert_eq!(result, Some(8000)); // 5000 + 3000
}

#[test]
fn test_all_purchases_amount_one_token_direct_purchase() {
    let mut batch = make_batch();
    let token_purchase: TokenTransitionAction = make_direct_purchase().into();
    batch.set_transitions(vec![BatchedTransitionAction::TokenAction(token_purchase)]);
    let result = batch.all_purchases_amount().unwrap();
    assert_eq!(result, Some(10_000));
}

#[test]
fn test_all_purchases_amount_mixed_purchases() {
    let mut batch = make_batch();
    let doc_purchase: DocumentTransitionAction = make_purchase().into();
    let token_purchase: TokenTransitionAction = make_direct_purchase().into();
    batch.set_transitions(vec![
        BatchedTransitionAction::DocumentAction(doc_purchase),
        BatchedTransitionAction::TokenAction(token_purchase),
    ]);
    let result = batch.all_purchases_amount().unwrap();
    assert_eq!(result, Some(15_000)); // 5000 + 10_000
}

#[test]
fn test_all_conflicting_index_collateral_voting_funds_no_creates() {
    let batch = make_batch();
    let result = batch
        .all_conflicting_index_collateral_voting_funds()
        .unwrap();
    assert!(result.is_none());
}

#[test]
fn test_all_conflicting_index_collateral_voting_funds_create_without_prefunded() {
    let mut batch = make_batch();
    let create: DocumentTransitionAction = make_create().into();
    batch.set_transitions(vec![BatchedTransitionAction::DocumentAction(create)]);
    // A CreateAction with prefunded_voting_balance = None still yields Some(0)
    // because iter() on &None yields an empty iterator, and try_fold returns Some(0).
    let result = batch
        .all_conflicting_index_collateral_voting_funds()
        .unwrap();
    assert_eq!(result, Some(0));
}

#[test]
fn test_all_used_balances_none() {
    let batch = make_batch();
    let result = batch.all_used_balances().unwrap();
    assert!(result.is_none());
}

#[test]
fn test_all_used_balances_purchases_only() {
    let mut batch = make_batch();
    let purchase: DocumentTransitionAction = make_purchase().into();
    batch.set_transitions(vec![BatchedTransitionAction::DocumentAction(purchase)]);
    let result = batch.all_used_balances().unwrap();
    assert_eq!(result, Some(5000));
}

#[test]
fn test_all_used_balances_non_purchase_transitions_ignored() {
    let mut batch = make_batch();
    let delete: DocumentTransitionAction = make_delete().into();
    let create: DocumentTransitionAction = make_create().into();
    batch.set_transitions(vec![
        BatchedTransitionAction::DocumentAction(delete),
        BatchedTransitionAction::DocumentAction(create),
    ]);
    let result = batch.all_used_balances().unwrap();
    // delete contributes nothing, create with no prefunded balance yields Some(0)
    // for voting funds, so all_used_balances returns Some(0)
    assert_eq!(result, Some(0));
}

// ============================================================
// 25. From conversion tests
// ============================================================

#[test]
fn test_document_base_from_v0() {
    let v0 = test_document_base_v0();
    let action: DocumentBaseTransitionAction = v0.into();
    assert_eq!(action.id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_token_base_from_v0() {
    let v0 = test_token_base_v0();
    let action: TokenBaseTransitionAction = v0.into();
    assert_eq!(action.token_id(), Identifier::from([0xBB; 32]));
}

#[test]
fn test_document_create_from_v0() {
    let v0 = make_create_v0();
    let action: DocumentCreateTransitionAction = v0.into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_delete_from_v0() {
    let v0 = make_delete_v0();
    let action: DocumentDeleteTransitionAction = v0.into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_replace_from_v0() {
    let v0 = make_replace_v0();
    let action: DocumentReplaceTransitionAction = v0.into();
    assert_eq!(action.revision(), 2);
}

#[test]
fn test_document_transfer_from_v0() {
    let v0 = make_transfer_v0();
    let action: DocumentTransferTransitionAction = v0.into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_document_purchase_from_v0() {
    let v0 = make_purchase_v0();
    let action: DocumentPurchaseTransitionAction = v0.into();
    assert_eq!(action.price(), 5000);
}

#[test]
fn test_document_update_price_from_v0() {
    let v0 = make_update_price_v0();
    let action: DocumentUpdatePriceTransitionAction = v0.into();
    assert_eq!(action.base().id(), Identifier::from([0xAA; 32]));
}

#[test]
fn test_token_burn_from_v0() {
    let v0 = make_burn_v0();
    let action: TokenBurnTransitionAction = v0.into();
    assert_eq!(action.burn_amount(), 500);
}

#[test]
fn test_token_mint_from_v0() {
    let v0 = make_mint_v0();
    let action: TokenMintTransitionAction = v0.into();
    assert_eq!(action.mint_amount(), 1000);
}

#[test]
fn test_token_transfer_from_v0() {
    let v0 = make_token_transfer_v0();
    let action: TokenTransferTransitionAction = v0.into();
    assert_eq!(action.amount(), 750);
}

#[test]
fn test_token_freeze_from_v0() {
    let v0 = make_freeze_v0();
    let action: TokenFreezeTransitionAction = v0.into();
    assert_eq!(action.identity_to_freeze_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_token_unfreeze_from_v0() {
    let v0 = make_unfreeze_v0();
    let action: TokenUnfreezeTransitionAction = v0.into();
    assert_eq!(action.frozen_identity_id(), Identifier::from([0xCC; 32]));
}

#[test]
fn test_token_claim_from_v0() {
    let v0 = make_claim_v0();
    let action: TokenClaimTransitionAction = v0.into();
    assert_eq!(action.amount(), 300);
}

#[test]
fn test_token_emergency_from_v0() {
    let v0 = make_emergency_v0();
    let action: TokenEmergencyActionTransitionAction = v0.into();
    assert_eq!(action.emergency_action(), TokenEmergencyAction::Pause);
}

#[test]
fn test_token_destroy_from_v0() {
    let v0 = make_destroy_v0();
    let action: TokenDestroyFrozenFundsTransitionAction = v0.into();
    assert_eq!(action.amount(), 400);
}

#[test]
fn test_token_config_update_from_v0() {
    let v0 = make_config_update_v0();
    let action: TokenConfigUpdateTransitionAction = v0.into();
    assert_eq!(
        *action.update_token_configuration_item(),
        TokenConfigurationChangeItem::default()
    );
}

#[test]
fn test_token_direct_purchase_from_v0() {
    let v0 = make_direct_purchase_v0();
    let action: TokenDirectPurchaseTransitionAction = v0.into();
    assert_eq!(action.token_count(), 50);
}

#[test]
fn test_token_set_price_from_v0() {
    let v0 = make_set_price_v0();
    let action: TokenSetPriceForDirectPurchaseTransitionAction = v0.into();
    assert_eq!(
        action.price(),
        Some(&TokenPricingSchedule::SinglePrice(500))
    );
}

#[test]
fn test_batch_transition_action_from_v0() {
    let v0 = make_batch_v0();
    let action: BatchTransitionAction = v0.into();
    assert_eq!(action.owner_id(), Identifier::from([0x11; 32]));
}

// ============================================================
// 26. BatchedTransitionAction From conversion tests
// ============================================================

#[test]
fn test_batched_transition_from_document_transition_action() {
    let doc_action: DocumentTransitionAction = make_create().into();
    let batched: BatchedTransitionAction = doc_action.into();
    assert!(batched.as_document_action().is_ok());
}

#[test]
fn test_batched_transition_from_token_transition_action() {
    let token_action: TokenTransitionAction = make_burn().into();
    let batched: BatchedTransitionAction = token_action.into();
    assert!(batched.as_token_action().is_ok());
}

#[test]
fn test_batched_transition_from_bump_action() {
    let bump = make_bump_action();
    let batched: BatchedTransitionAction = bump.into();
    assert!(batched.as_bump_identity_nonce_action().is_ok());
}

// ============================================================
// 10. Contract-version stamp on create/replace conversions
// ============================================================
//
// The document built from a create or replace action carries a
// contract-version stamp from generation 1 of the conversion (protocol
// v14, document serialization format 3) and no stamp under generation 0.
// These tests go through the version-dispatched entry points so they fail
// on a wrong Drive version-table selection, a missing stamp in one
// conversion path, or a stamp that isn't the fetched contract's version.

/// Contract version deliberately different from the fixture default (1) so a
/// hardcoded stamp can't pass by accident.
const STAMP_TEST_CONTRACT_VERSION: u32 = 7;

fn stamp_test_contract_info(protocol_version: u32) -> Arc<DataContractFetchInfo> {
    let mut info = DataContractFetchInfo::dpns_contract_fixture(protocol_version);
    info.contract.set_version(STAMP_TEST_CONTRACT_VERSION);
    Arc::new(info)
}

fn stamp_test_create_action(protocol_version: u32) -> DocumentCreateTransitionAction {
    let base = DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
        id: Identifier::from([0xAA; 32]),
        identity_contract_nonce: 1,
        document_type_name: "domain".to_string(),
        data_contract: stamp_test_contract_info(protocol_version),
        token_cost: None,
        gas_fees_paid_by: GasFeesPaidBy::default(),
        contract_gas_fees_paid_by: GasFeesPaidBy::default(),
        declared_action_fee: None,
        shielded_token_payment: None,
        external_token_payment: None,
    });
    DocumentCreateTransitionAction::V0(DocumentCreateTransitionActionV0 {
        base,
        block_info: BlockInfo::default(),
        data: BTreeMap::from([("key".to_string(), Value::Text("value".to_string()))]),
        prefunded_voting_balance: None,
        current_store_contest_info: None,
        should_store_contest_info: None,
        property_constraint_reads: Default::default(),
        moderated: false,
        consumed_documents: Vec::new(),
        derived_index_values: None,
        decision_proposal: None,
        change_set: None,
    })
}

fn stamp_test_replace_action(protocol_version: u32) -> DocumentReplaceTransitionAction {
    let base = DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
        id: Identifier::from([0xAA; 32]),
        identity_contract_nonce: 1,
        document_type_name: "domain".to_string(),
        data_contract: stamp_test_contract_info(protocol_version),
        token_cost: None,
        gas_fees_paid_by: GasFeesPaidBy::default(),
        contract_gas_fees_paid_by: GasFeesPaidBy::default(),
        declared_action_fee: None,
        shielded_token_payment: None,
        external_token_payment: None,
    });
    DocumentReplaceTransitionAction::V0(DocumentReplaceTransitionActionV0 {
        base,
        revision: 2,
        created_at: Some(1000),
        updated_at: Some(2000),
        transferred_at: Some(3000),
        created_at_block_height: Some(10),
        updated_at_block_height: Some(20),
        transferred_at_block_height: Some(30),
        created_at_core_block_height: Some(100),
        updated_at_core_block_height: Some(200),
        transferred_at_core_block_height: Some(300),
        data: BTreeMap::from([("field".to_string(), Value::U64(42))]),
        changed_data_fields: BTreeSet::from(["field".to_string()]),
        removed_identifier_fields: BTreeMap::new(),
        stored_changed_values: BTreeMap::new(),
        creator_id: Some(Identifier::from([0xCC; 32])),
        moderated_at: None,
        moderated_by: None,
        editor_id: None,
        property_constraint_reads: Default::default(),
        stored_owner_id: None,
        storage_holder_id: None,
        bar: None,
        judged: None,
    })
}

#[test]
fn should_not_stamp_contract_version_on_create_conversion_before_format_3() {
    let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
    let owner_id = Identifier::from([0xDD; 32]);

    let action = stamp_test_create_action(platform_version.protocol_version);
    let borrowed = Document::try_from_create_transition_action(&action, owner_id, platform_version)
        .expect("borrowed create conversion");
    assert_eq!(borrowed.contract_version(), None);

    let owned =
        Document::try_from_owned_create_transition_action(action, owner_id, platform_version)
            .expect("owned create conversion");
    assert_eq!(owned.contract_version(), None);
}

#[test]
fn should_stamp_fetched_contract_version_on_create_conversion() {
    let platform_version = PlatformVersion::latest();
    let owner_id = Identifier::from([0xDD; 32]);

    let action = stamp_test_create_action(platform_version.protocol_version);
    let borrowed = Document::try_from_create_transition_action(&action, owner_id, platform_version)
        .expect("borrowed create conversion");
    assert_eq!(
        borrowed.contract_version(),
        Some(STAMP_TEST_CONTRACT_VERSION)
    );

    let owned =
        Document::try_from_owned_create_transition_action(action, owner_id, platform_version)
            .expect("owned create conversion");
    assert_eq!(owned.contract_version(), Some(STAMP_TEST_CONTRACT_VERSION));
}

#[test]
fn should_not_stamp_contract_version_on_replace_conversion_before_format_3() {
    let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
    let owner_id = Identifier::from([0xDD; 32]);

    let action = stamp_test_replace_action(platform_version.protocol_version);
    let borrowed =
        Document::try_from_replace_transition_action(&action, owner_id, platform_version)
            .expect("borrowed replace conversion");
    assert_eq!(borrowed.contract_version(), None);

    let owned =
        Document::try_from_owned_replace_transition_action(action, owner_id, platform_version)
            .expect("owned replace conversion");
    assert_eq!(owned.contract_version(), None);
}

#[test]
fn should_stamp_fetched_contract_version_on_replace_conversion() {
    let platform_version = PlatformVersion::latest();
    let owner_id = Identifier::from([0xDD; 32]);

    let action = stamp_test_replace_action(platform_version.protocol_version);
    let borrowed =
        Document::try_from_replace_transition_action(&action, owner_id, platform_version)
            .expect("borrowed replace conversion");
    assert_eq!(
        borrowed.contract_version(),
        Some(STAMP_TEST_CONTRACT_VERSION)
    );

    let owned =
        Document::try_from_owned_replace_transition_action(action, owner_id, platform_version)
            .expect("owned replace conversion");
    assert_eq!(owned.contract_version(), Some(STAMP_TEST_CONTRACT_VERSION));
}

/// The editor a replace action carries is recorded on the document by the replace conversion
/// of protocol version 16 (generation 2) alone: generation 1, which protocol version 15
/// selects, records none, whichever arm builds the document.
#[test]
fn should_record_the_editor_a_replace_carries_from_protocol_version_16() {
    let owner_id = Identifier::from([0xDD; 32]);
    let editor_id = Identifier::from([0xEE; 32]);
    let platform_version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    for (platform_version, recorded) in [
        (PlatformVersion::latest(), Some(editor_id)),
        (platform_version_15, None),
    ] {
        let mut replace = stamp_test_replace_action(platform_version.protocol_version);
        replace.set_editor_id(Some(editor_id));
        let borrowed =
            Document::try_from_replace_transition_action(&replace, owner_id, platform_version)
                .expect("borrowed replace conversion");
        let owned =
            Document::try_from_owned_replace_transition_action(replace, owner_id, platform_version)
                .expect("owned replace conversion");
        assert_eq!(
            borrowed.editor_id(),
            recorded,
            "{}",
            platform_version.protocol_version
        );
        assert_eq!(
            owned.editor_id(),
            recorded,
            "{}",
            platform_version.protocol_version
        );
    }
}

/// A create drops a transient value (the DPNS `domain`'s `preorderSalt`)
/// before its document is stored. From protocol version 14 a replace drops it
/// too; protocol version 13 stored whatever the replace carried.
#[test]
fn should_drop_transient_values_on_replace_conversion_from_protocol_version_14() {
    let owner_id = Identifier::from([0xDD; 32]);
    let data = BTreeMap::from([
        ("label".to_string(), Value::Text("alice".to_string())),
        ("preorderSalt".to_string(), Value::Bytes32([7; 32])),
    ]);
    let platform_version_13 = PlatformVersion::get(13).expect("expected protocol version 13");

    for (platform_version, replace_keeps_salt) in [
        (PlatformVersion::latest(), false),
        (platform_version_13, true),
    ] {
        let mut replace = stamp_test_replace_action(platform_version.protocol_version);
        let DocumentReplaceTransitionAction::V0(replace_v0) = &mut replace;
        replace_v0.data = data.clone();
        let mut create = stamp_test_create_action(platform_version.protocol_version);
        let DocumentCreateTransitionAction::V0(create_v0) = &mut create;
        create_v0.data = data.clone();

        let replaced = [
            Document::try_from_replace_transition_action(&replace, owner_id, platform_version)
                .expect("borrowed replace conversion"),
            Document::try_from_owned_replace_transition_action(replace, owner_id, platform_version)
                .expect("owned replace conversion"),
        ];
        let created = [
            Document::try_from_create_transition_action(&create, owner_id, platform_version)
                .expect("borrowed create conversion"),
            Document::try_from_owned_create_transition_action(create, owner_id, platform_version)
                .expect("owned create conversion"),
        ];
        for (document, keeps_salt) in replaced
            .iter()
            .map(|document| (document, replace_keeps_salt))
            .chain(created.iter().map(|document| (document, false)))
        {
            assert_eq!(
                document.properties().contains_key("preorderSalt"),
                keeps_salt,
                "protocol version {}",
                platform_version.protocol_version
            );
            assert_eq!(
                document.properties().get("label"),
                Some(&Value::Text("alice".to_string()))
            );
        }
    }
}

// ============================================================
// 24. Gas payer resolution (protocol version 14)
// ============================================================

/// A creation on `contract` asking `requested` for its gas, on a document type offering
/// `offered`. The fixture's owner differs per call, so tests share one contract.
fn create_asking(
    contract: &Arc<DataContractFetchInfo>,
    requested: GasFeesPaidBy,
    offered: GasFeesPaidBy,
) -> BatchedTransitionAction {
    let mut base = test_document_base_v0();
    base.data_contract = contract.clone();
    base.gas_fees_paid_by = requested;
    base.contract_gas_fees_paid_by = offered;
    BatchedTransitionAction::DocumentAction(DocumentTransitionAction::CreateAction(
        DocumentCreateTransitionAction::V0(DocumentCreateTransitionActionV0 {
            base: DocumentBaseTransitionAction::V0(base),
            ..make_create_v0()
        }),
    ))
}

fn batch_of(transitions: Vec<BatchedTransitionAction>) -> BatchTransitionAction {
    BatchTransitionAction::V0(BatchTransitionActionV0 {
        transitions,
        ..make_batch_v0()
    })
}

#[test]
fn should_resolve_an_empty_batch_and_an_unsponsored_one_to_the_document_owner() {
    let contract = test_dpns_contract_info();
    assert_eq!(
        batch_of(vec![]).resolve_gas_payer(),
        Ok(GasPayer::DocumentOwner)
    );
    // An offer the transition does not take up
    assert_eq!(
        batch_of(vec![create_asking(
            &contract,
            GasFeesPaidBy::DocumentOwner,
            GasFeesPaidBy::ContractOwner
        )])
        .resolve_gas_payer(),
        Ok(GasPayer::DocumentOwner)
    );
    // A preference the document type does not offer
    assert_eq!(
        batch_of(vec![create_asking(
            &contract,
            GasFeesPaidBy::PreferContractOwner,
            GasFeesPaidBy::DocumentOwner
        )])
        .resolve_gas_payer(),
        Ok(GasPayer::DocumentOwner)
    );
}

#[test]
fn should_name_the_contract_owner_with_the_strictness_the_batch_asked_for() {
    let contract = test_dpns_contract_info();
    let contract_owner = contract.contract.owner_id();
    assert_eq!(
        batch_of(vec![create_asking(
            &contract,
            GasFeesPaidBy::PreferContractOwner,
            GasFeesPaidBy::ContractOwner
        )])
        .resolve_gas_payer(),
        Ok(GasPayer::ContractOwner {
            identity_id: contract_owner,
            strict: false
        })
    );
    assert_eq!(
        batch_of(vec![create_asking(
            &contract,
            GasFeesPaidBy::ContractOwner,
            GasFeesPaidBy::ContractOwner
        )])
        .resolve_gas_payer(),
        Ok(GasPayer::ContractOwner {
            identity_id: contract_owner,
            strict: true
        })
    );
    // One insisting transition makes the whole batch insist
    assert_eq!(
        batch_of(vec![
            create_asking(
                &contract,
                GasFeesPaidBy::PreferContractOwner,
                GasFeesPaidBy::ContractOwner
            ),
            create_asking(
                &contract,
                GasFeesPaidBy::ContractOwner,
                GasFeesPaidBy::ContractOwner
            ),
        ])
        .resolve_gas_payer(),
        Ok(GasPayer::ContractOwner {
            identity_id: contract_owner,
            strict: true
        })
    );
}

#[test]
fn should_refuse_an_insistence_the_document_type_does_not_offer() {
    let contract = test_dpns_contract_info();
    for offered in [
        GasFeesPaidBy::DocumentOwner,
        GasFeesPaidBy::PreferContractOwner,
    ] {
        let error = batch_of(vec![create_asking(
            &contract,
            GasFeesPaidBy::ContractOwner,
            offered,
        )])
        .resolve_gas_payer()
        .expect_err("expected the insistence to be refused");
        assert_eq!(error.code(), 40129);
    }
}

#[test]
fn should_refuse_a_batch_that_names_two_payers() {
    let contract = test_dpns_contract_info();
    let error = batch_of(vec![
        create_asking(
            &contract,
            GasFeesPaidBy::PreferContractOwner,
            GasFeesPaidBy::ContractOwner,
        ),
        create_asking(
            &contract,
            GasFeesPaidBy::DocumentOwner,
            GasFeesPaidBy::ContractOwner,
        ),
    ])
    .resolve_gas_payer()
    .expect_err("expected the mixed batch to be refused");
    assert_eq!(error.code(), 40130);
}

#[test]
fn should_not_let_a_failed_transition_name_a_payer() {
    // The transformer replaced one member by a nonce bump: the batch still resolves to the
    // sponsor the other member named (the execution event then drops that sponsor), rather
    // than hiding the member's own error behind an inconsistency.
    let contract = test_dpns_contract_info();
    let contract_owner = contract.contract.owner_id();
    assert_eq!(
        batch_of(vec![
            create_asking(
                &contract,
                GasFeesPaidBy::ContractOwner,
                GasFeesPaidBy::ContractOwner
            ),
            BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action()),
        ])
        .resolve_gas_payer(),
        Ok(GasPayer::ContractOwner {
            identity_id: contract_owner,
            strict: true
        })
    );
    assert_eq!(
        batch_of(vec![
            BatchedTransitionAction::BumpIdentityDataContractNonce(make_bump_action())
        ])
        .resolve_gas_payer(),
        Ok(GasPayer::DocumentOwner)
    );
}

mod action_fees {
    use crate::state_transition_action::batch::{
        action_fee_operations, action_fees_total, ResolvedDocumentActionFee,
    };
    use crate::util::batch::drive_op_batch::{ContractFeePotOperationType, IdentityOperationType};
    use crate::util::batch::DriveOperation;
    use dpp::balances::credits::MAX_CREDITS;
    use dpp::data_contract::document_type::action_fees::{ContractFeePot, DocumentActionFee};
    use dpp::platform_value::Identifier;

    fn id(seed: u8) -> Identifier {
        Identifier::from([seed; 32])
    }

    fn fee(
        contract: u8,
        contract_owner: u8,
        owner: u64,
        moderators: u64,
    ) -> ResolvedDocumentActionFee {
        ResolvedDocumentActionFee {
            contract_id: id(contract),
            contract_owner_id: id(contract_owner),
            contract_declares_fee_shares: false,
            fee: DocumentActionFee { owner, moderators },
        }
    }

    /// The same fee on a contract that declares fee shares
    fn shared_fee(
        contract: u8,
        contract_owner: u8,
        owner: u64,
        moderators: u64,
    ) -> ResolvedDocumentActionFee {
        ResolvedDocumentActionFee {
            contract_declares_fee_shares: true,
            ..fee(contract, contract_owner, owner, moderators)
        }
    }

    /// What was removed from the payer, and what was added to each pot of each contract
    type Summary = (
        Option<(Identifier, u64)>,
        Vec<(Identifier, ContractFeePot, u64)>,
    );

    /// The operations as `(removed from the payer, [(contract, pot, amount)])`
    fn summarize(operations: Vec<DriveOperation<'static>>) -> Summary {
        let mut removed = None;
        let mut added = vec![];
        for operation in operations {
            match operation {
                DriveOperation::IdentityOperation(
                    IdentityOperationType::RemoveFromIdentityBalance {
                        identity_id,
                        balance_to_remove,
                    },
                ) => {
                    assert!(removed.is_none(), "expected a single removal");
                    removed = Some((Identifier::from(identity_id), balance_to_remove));
                }
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::AddToPot {
                        contract_id,
                        pot,
                        amount,
                    },
                ) => added.push((contract_id, pot, amount)),
                other => panic!("unexpected operation {other:?}"),
            }
        }
        (removed, added)
    }

    #[test]
    fn should_charge_both_parts_to_a_payer_who_is_not_the_contract_owner() {
        let fees = [fee(1, 9, 10, 100)];
        assert_eq!(action_fees_total(&id(5), &fees).expect("total"), 110);
        let (removed, added) = summarize(action_fee_operations(id(5), &fees).expect("operations"));
        assert_eq!(removed, Some((id(5), 110)));
        assert_eq!(
            added,
            vec![
                (id(1), ContractFeePot::Owner, 10),
                (id(1), ContractFeePot::Moderators, 100)
            ]
        );
    }

    #[test]
    fn should_drop_the_owner_part_when_the_contract_owner_pays() {
        let fees = [fee(1, 9, 10, 100)];
        assert_eq!(action_fees_total(&id(9), &fees).expect("total"), 100);
        let (removed, added) = summarize(action_fee_operations(id(9), &fees).expect("operations"));
        assert_eq!(removed, Some((id(9), 100)));
        assert_eq!(added, vec![(id(1), ContractFeePot::Moderators, 100)]);
    }

    /// On a contract that declares fee shares the owner pot belongs to the holders of the
    /// shares, so the contract owner pays the owner part like anyone else: what the owner
    /// owes, and the operations that charge it, are those of any other payer.
    #[test]
    fn should_charge_the_contract_owner_the_owner_part_on_a_contract_with_fee_shares() {
        let fees = [shared_fee(1, 9, 10, 100)];
        assert_eq!(action_fees_total(&id(9), &fees).expect("total"), 110);
        assert_eq!(
            fees[0].owed_by(&id(9)),
            DocumentActionFee {
                owner: 10,
                moderators: 100
            }
        );
        let (removed, added) = summarize(action_fee_operations(id(9), &fees).expect("operations"));
        assert_eq!(removed, Some((id(9), 110)));
        assert_eq!(
            added,
            vec![
                (id(1), ContractFeePot::Owner, 10),
                (id(1), ContractFeePot::Moderators, 100)
            ]
        );
        // Anyone else pays what they always paid.
        assert_eq!(action_fees_total(&id(5), &fees).expect("total"), 110);
        assert_eq!(fees[0].owed_by(&id(5)), fees[0].owed_by(&id(9)));

        // A fee with an owner part alone moves it, where a contract without fee shares
        // charges its owner nothing.
        let fees = [shared_fee(1, 9, 10, 0)];
        assert_eq!(action_fees_total(&id(9), &fees).expect("total"), 10);
        let (removed, added) = summarize(action_fee_operations(id(9), &fees).expect("operations"));
        assert_eq!(removed, Some((id(9), 10)));
        assert_eq!(added, vec![(id(1), ContractFeePot::Owner, 10)]);
    }

    /// One payer who owns both contracts: the waiver holds for the contract without fee
    /// shares and not for the one with them.
    #[test]
    fn should_waive_the_owner_part_per_contract() {
        let fees = [fee(1, 9, 10, 100), shared_fee(2, 9, 20, 200)];
        assert_eq!(action_fees_total(&id(9), &fees).expect("total"), 320);
        let (removed, added) = summarize(action_fee_operations(id(9), &fees).expect("operations"));
        assert_eq!(removed, Some((id(9), 320)));
        assert_eq!(
            added,
            vec![
                (id(1), ContractFeePot::Moderators, 100),
                (id(2), ContractFeePot::Owner, 20),
                (id(2), ContractFeePot::Moderators, 200)
            ]
        );
    }

    #[test]
    fn should_charge_nothing_when_nothing_is_owed() {
        assert!(action_fee_operations(id(5), &[])
            .expect("operations")
            .is_empty());
        // The contract owner pays a fee that only has an owner part: nothing moves.
        let fees = [fee(1, 9, 10, 0)];
        assert_eq!(action_fees_total(&id(9), &fees).expect("total"), 0);
        assert!(action_fee_operations(id(9), &fees)
            .expect("operations")
            .is_empty());
    }

    #[test]
    fn should_add_to_each_pot_once_however_many_transitions_pay_into_it() {
        // A pot's new total is computed from the committed one, so two additions to the same
        // pot in one batch would lose the first.
        let fees = [fee(1, 9, 10, 100), fee(1, 9, 1, 2), fee(2, 9, 0, 7)];
        let (removed, added) = summarize(action_fee_operations(id(5), &fees).expect("operations"));
        assert_eq!(removed, Some((id(5), 120)));
        assert_eq!(
            added,
            vec![
                (id(1), ContractFeePot::Owner, 11),
                (id(1), ContractFeePot::Moderators, 102),
                (id(2), ContractFeePot::Moderators, 7)
            ]
        );
        let paid_into_pots: u64 = added.iter().map(|(_, _, amount)| amount).sum();
        assert_eq!(
            paid_into_pots, 120,
            "what leaves the payer is what reaches the pots"
        );
    }

    #[test]
    fn should_hold_fees_that_add_up_past_the_maximum_credits_at_the_maximum() {
        // Nobody can pay it, so fee validation refuses the batch for an insufficient balance:
        // a consensus error, where an overflow would have been an internal one.
        let fees = [fee(1, 9, u64::MAX / 2, 0), fee(1, 9, u64::MAX / 2, 5)];
        assert_eq!(
            action_fees_total(&id(5), &fees).expect("total"),
            MAX_CREDITS
        );
        let (removed, _) = summarize(action_fee_operations(id(5), &fees).expect("operations"));
        assert_eq!(removed, Some((id(5), MAX_CREDITS)));
    }
}

mod erase_action {
    use super::*;
    use crate::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::v0::DocumentEraseTransitionActionV0;
    use crate::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::DocumentEraseTransitionAction;
    use crate::state_transition_action::batch::v0::BatchTransitionActionV0;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::identity::SecurityLevel;

    fn erase() -> BatchedTransitionAction {
        BatchedTransitionAction::DocumentAction(DocumentTransitionAction::EraseAction(
            DocumentEraseTransitionAction::V0(DocumentEraseTransitionActionV0 {
                base: test_document_base(),
            }),
        ))
    }

    fn delete() -> BatchedTransitionAction {
        BatchedTransitionAction::DocumentAction(DocumentTransitionAction::DeleteAction(
            DocumentDeleteTransitionAction::V0(DocumentDeleteTransitionActionV0 {
                base: test_document_base(),
                bar: None,
            }),
        ))
    }

    fn batch(transitions: Vec<BatchedTransitionAction>) -> BatchTransitionAction {
        BatchTransitionAction::V0(BatchTransitionActionV0 {
            owner_id: Identifier::from([0x11; 32]),
            transitions,
            user_fee_increase: 10,
            ..Default::default()
        })
    }

    /// An erase is signed like any other action on its document type: the
    /// key it demands is the one the type demands, exactly as for a delete.
    #[test]
    fn should_require_the_erased_types_security_level() {
        let domain_level = test_dpns_contract_info()
            .contract
            .document_type_for_name("domain")
            .expect("the DPNS contract has a domain type")
            .security_level_requirement();
        assert_ne!(
            domain_level,
            SecurityLevel::MASTER,
            "the test needs a type whose requirement spans more than one level"
        );

        let expected: Vec<SecurityLevel> = (SecurityLevel::CRITICAL as u8..=domain_level as u8)
            .map(|level| SecurityLevel::try_from(level).unwrap())
            .collect();
        assert_eq!(
            batch(vec![erase()])
                .combined_security_level_requirement()
                .unwrap(),
            expected
        );
        assert_eq!(
            batch(vec![erase()])
                .combined_security_level_requirement()
                .unwrap(),
            batch(vec![delete()])
                .combined_security_level_requirement()
                .unwrap(),
            "an erase and a delete of the same type demand the same key"
        );
    }

    /// The credits a batch commits up front decide whether the signer can
    /// afford it; an erase commits none, so its presence changes no sum.
    #[test]
    fn should_commit_no_credits_up_front() {
        let erase_only = batch(vec![erase()]);
        assert_eq!(erase_only.all_purchases_amount().unwrap(), None);
        assert_eq!(
            erase_only
                .all_conflicting_index_collateral_voting_funds()
                .unwrap(),
            None
        );
        assert_eq!(erase_only.all_used_balances().unwrap(), None);

        let purchases = || {
            vec![
                BatchedTransitionAction::DocumentAction(make_purchase().into()),
                BatchedTransitionAction::TokenAction(make_direct_purchase().into()),
            ]
        };
        let without_erase = batch(purchases());
        let mut with_erase_transitions = vec![erase()];
        with_erase_transitions.extend(purchases());
        let with_erase = batch(with_erase_transitions);
        assert_eq!(
            with_erase.all_purchases_amount().unwrap(),
            without_erase.all_purchases_amount().unwrap()
        );
        assert_eq!(with_erase.all_purchases_amount().unwrap(), Some(15_000));
        assert_eq!(
            with_erase.all_used_balances().unwrap(),
            without_erase.all_used_balances().unwrap()
        );
    }
}

#[test]
fn should_credit_a_sponsored_history_delete_record_to_the_sponsor() {
    use crate::state_transition_action::batch::record_gas_sponsor_as_storage_owner;
    use crate::util::batch::{DocumentOperationType, DriveOperation};
    use crate::util::object_size_info::{DataContractInfo, DocumentTypeInfo};
    let sponsor = Identifier::from([8; 32]);
    let mut operations = vec![DriveOperation::DocumentOperation(
        DocumentOperationType::DeleteDocument {
            document_id: [1; 32].into(),
            deleter_id: Some([7; 32].into()),
            contract_info: DataContractInfo::DataContractId([2; 32].into()),
            document_type_info: DocumentTypeInfo::DocumentTypeName("person".into()),
        },
    )];
    record_gas_sponsor_as_storage_owner(&mut operations, sponsor);
    let DriveOperation::DocumentOperation(DocumentOperationType::DeleteDocument {
        deleter_id, ..
    }) = &operations[0]
    else {
        panic!("expected the delete operation");
    };
    assert_eq!(
        *deleter_id,
        Some(sponsor),
        "the identity paying for the lifecycle record owns its refund"
    );
}

#[test]
fn should_preserve_shielded_token_payment_when_deleting_with_lifecycle_conversion() {
    use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
    use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentShieldedTokenPayment;
    use crate::util::batch::drive_op_batch::TokenOperationType;
    use crate::util::batch::{DocumentOperationType, DriveOperation};
    use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenEffect;
    use dpp::tokens::token_payment_info::v1::TokenShieldedPayment;

    let owner = Identifier::from([7; 32]);
    for effect in [
        DocumentActionTokenEffect::TransferTokenToContractOwner,
        DocumentActionTokenEffect::BurnToken,
    ] {
        let mut base = test_document_base_v0();
        base.token_cost = Some(([8; 32].into(), effect, 9));
        base.shielded_token_payment = Some(Box::new(DocumentShieldedTokenPayment {
            payment: TokenShieldedPayment {
                amount: 9,
                ..Default::default()
            },
            token_contract_id: [10; 32].into(),
            token_contract_position: 0,
        }));
        let action = DocumentDeleteTransitionAction::V0(DocumentDeleteTransitionActionV0 {
            base: base.into(),
            bar: None,
        });
        for generation in [0, 1] {
            let mut version = PlatformVersion::latest().clone();
            version
                .drive
                .methods
                .state_transitions
                .convert_to_high_level_operations
                .document_delete_transition = generation;
            let batch = BatchTransitionAction::V0(BatchTransitionActionV0 {
                owner_id: owner,
                transitions: vec![BatchedTransitionAction::DocumentAction(
                    DocumentTransitionAction::DeleteAction(action.clone()),
                )],
                ..Default::default()
            });
            let operations = batch
                .into_high_level_drive_operations(&BlockInfo::default().epoch, &version)
                .unwrap();
            assert!(
                matches!(&operations[1], DriveOperation::DocumentOperation(DocumentOperationType::DeleteDocument { deleter_id, .. }) if *deleter_id == (generation == 1).then_some(owner))
            );
            match (&operations[2], effect) {
                (
                    DriveOperation::TokenOperation(TokenOperationType::TokenUnshield {
                        amount,
                        ..
                    }),
                    DocumentActionTokenEffect::TransferTokenToContractOwner,
                )
                | (
                    DriveOperation::TokenOperation(TokenOperationType::TokenBurnFromPool {
                        amount,
                        ..
                    }),
                    DocumentActionTokenEffect::BurnToken,
                ) => assert_eq!(*amount, 9),
                (operation, _) => {
                    panic!("the shielded token payment must survive conversion: {operation:?}")
                }
            }
        }
    }
}

// ============================================================
// A replace or a price update written in the document owner's name
// ============================================================

/// What a document conversion wrote for one write: the identity whose nonce it bumps, the
/// owner of the document it writes, the owner keying its `$ownerId` index paths, and the
/// identity its storage flags name.
#[derive(Debug, PartialEq, Eq)]
struct WrittenInTheOwnersName {
    nonce_of: [u8; 32],
    document_owner: Identifier,
    index_owner: [u8; 32],
    storage_flags_owner: Option<[u8; 32]>,
}

fn written_in_the_owners_name(
    operations: &[crate::util::batch::DriveOperation],
) -> WrittenInTheOwnersName {
    use crate::util::batch::{DocumentOperationType, DriveOperation, IdentityOperationType};
    use crate::util::object_size_info::DocumentInfo;
    let nonce_of = operations
        .iter()
        .find_map(|operation| match operation {
            DriveOperation::IdentityOperation(
                IdentityOperationType::UpdateIdentityContractNonce { identity_id, .. },
            ) => Some(*identity_id),
            _ => None,
        })
        .expect("the write bumps a nonce");
    let (document, flags, index_owner) = operations
        .iter()
        .find_map(|operation| match operation {
            DriveOperation::DocumentOperation(DocumentOperationType::UpdateDocument {
                owned_document_info,
                ..
            }) => match &owned_document_info.document_info {
                DocumentInfo::DocumentOwnedInfo((document, flags)) => Some((
                    document.clone(),
                    flags.clone(),
                    owned_document_info
                        .owner_id
                        .expect("an owner keys the index paths"),
                )),
                _ => None,
            },
            _ => None,
        })
        .expect("the write updates the document");
    WrittenInTheOwnersName {
        nonce_of,
        document_owner: document.owner_id(),
        index_owner,
        storage_flags_owner: flags.and_then(|flags| flags.owner_id().copied()),
    }
}

/// The operations a conversion writes for `action` signed by `signer`, at `version`.
fn converted(
    action: DocumentTransitionAction,
    signer: Identifier,
    version: &PlatformVersion,
) -> Vec<crate::util::batch::DriveOperation<'static>> {
    use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
    BatchTransitionAction::V0(BatchTransitionActionV0 {
        owner_id: signer,
        transitions: vec![BatchedTransitionAction::DocumentAction(action)],
        ..Default::default()
    })
    .into_high_level_drive_operations(&BlockInfo::default().epoch, version)
    .expect("the action converts")
}

/// `version` with the replace conversion, the price update conversion or both at the given
/// generations.
fn with_conversions(replace: u16, update_price: u16) -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    let conversions = &mut version
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations;
    conversions.document_replace_transition = replace;
    conversions.document_update_price_transition = update_price;
    version
}

const SIGNER: Identifier = Identifier::new([0x51; 32]);
const STORED_OWNER: Identifier = Identifier::new([0x52; 32]);
const STORAGE_HOLDER: Identifier = Identifier::new([0x53; 32]);

/// A replace or a price update by the owner, the only writer before document permissions, is
/// written by the conversions of protocol version 16 exactly as their predecessors write it,
/// with and without a token cost, and with the pricing history record the domain type keeps.
/// That hands the owner the storage another identity, a gas sponsor, held until then.
#[test]
fn should_write_an_owners_replace_and_price_update_as_the_previous_generations_do() {
    use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenEffect;

    for token_cost in [
        None,
        Some((
            Identifier::from([8; 32]),
            DocumentActionTokenEffect::TransferTokenToContractOwner,
            9,
        )),
        Some((
            Identifier::from([8; 32]),
            DocumentActionTokenEffect::BurnToken,
            9,
        )),
    ] {
        let mut base = test_document_base_v0();
        base.token_cost = token_cost;
        let mut replaced = make_replace_v0();
        replaced.base = DocumentBaseTransitionAction::V0(base.clone());
        let shipped = DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(
            replaced.clone(),
        ));
        // Protocol version 16 names the stored owner on every replace it judges: here the
        // signer. On a type with permissions it also names who held the storage
        replaced.stored_owner_id = Some(SIGNER);
        replaced.storage_holder_id = Some(STORAGE_HOLDER);
        let judged =
            DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(replaced));
        assert_eq!(
            format!("{:?}", converted(judged, SIGNER, &with_conversions(1, 2))),
            format!("{:?}", converted(shipped, SIGNER, &with_conversions(0, 2))),
            "replace with token cost {token_cost:?}"
        );
        let mut priced = make_update_price_v0();
        priced.base = DocumentBaseTransitionAction::V0(base);
        priced.document = Document::V0(DocumentV0 {
            owner_id: SIGNER,
            properties: BTreeMap::from([("$price".to_string(), Value::U64(100))]),
            ..DocumentV0::default()
        });
        priced.storage_holder_id = Some(STORAGE_HOLDER);
        let update_price = DocumentTransitionAction::UpdatePriceAction(
            DocumentUpdatePriceTransitionAction::V0(priced),
        );
        let written = converted(update_price.clone(), SIGNER, &with_conversions(1, 2));
        assert!(
            written.iter().any(|operation| matches!(
                operation,
                crate::util::batch::DriveOperation::DocumentOperation(
                    crate::util::batch::DocumentOperationType::DocumentHistory { .. }
                )
            )),
            "the domain type keeps its pricing history"
        );
        assert_eq!(
            format!("{written:?}"),
            format!(
                "{:?}",
                converted(update_price, SIGNER, &with_conversions(1, 1))
            ),
            "price update with token cost {token_cost:?}"
        );
    }
    let mut owners_replace = make_replace_v0();
    owners_replace.stored_owner_id = Some(SIGNER);
    owners_replace.storage_holder_id = Some(STORAGE_HOLDER);
    assert_eq!(
        written_in_the_owners_name(&converted(
            DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(
                owners_replace
            )),
            SIGNER,
            &with_conversions(1, 2)
        )),
        WrittenInTheOwnersName {
            nonce_of: SIGNER.to_buffer(),
            document_owner: SIGNER,
            index_owner: SIGNER.to_buffer(),
            storage_flags_owner: Some(SIGNER.to_buffer()),
        }
    );
}

/// A replace or a price update by someone other than the document's owner is written in the
/// owner's name: the owner keeps the document and keys its `$ownerId` index paths, its storage
/// stays with whoever holds it, and the signer's nonce is bumped.
#[test]
fn should_write_a_grantees_replace_and_price_update_in_the_owners_name() {
    let mut replace = make_replace_v0();
    replace.stored_owner_id = Some(STORED_OWNER);
    replace.storage_holder_id = Some(STORAGE_HOLDER);
    let expected = WrittenInTheOwnersName {
        nonce_of: SIGNER.to_buffer(),
        document_owner: STORED_OWNER,
        index_owner: STORED_OWNER.to_buffer(),
        storage_flags_owner: Some(STORAGE_HOLDER.to_buffer()),
    };
    assert_eq!(
        written_in_the_owners_name(&converted(
            DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(
                replace.clone()
            )),
            SIGNER,
            &with_conversions(1, 2)
        )),
        expected
    );
    // The generation before writes it in the signer's name
    assert_eq!(
        written_in_the_owners_name(&converted(
            DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(
                replace.clone()
            )),
            SIGNER,
            &with_conversions(0, 1)
        )),
        WrittenInTheOwnersName {
            nonce_of: SIGNER.to_buffer(),
            document_owner: SIGNER,
            index_owner: SIGNER.to_buffer(),
            storage_flags_owner: Some(SIGNER.to_buffer()),
        }
    );
    // Without a storage holder read, the owner holds the storage
    replace.storage_holder_id = None;
    assert_eq!(
        written_in_the_owners_name(&converted(
            DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(replace)),
            SIGNER,
            &with_conversions(1, 2)
        )),
        WrittenInTheOwnersName {
            storage_flags_owner: Some(STORED_OWNER.to_buffer()),
            ..expected
        }
    );

    let mut priced = make_update_price_v0();
    priced.document = Document::V0(DocumentV0 {
        owner_id: STORED_OWNER,
        properties: BTreeMap::from([("$price".to_string(), Value::U64(100))]),
        ..DocumentV0::default()
    });
    priced.storage_holder_id = Some(STORAGE_HOLDER);
    // The generation before keys the paths and the flags by the signer
    let before = written_in_the_owners_name(&converted(
        DocumentTransitionAction::UpdatePriceAction(DocumentUpdatePriceTransitionAction::V0(
            priced.clone(),
        )),
        SIGNER,
        &with_conversions(1, 1),
    ));
    assert_eq!(
        (before.index_owner, before.storage_flags_owner),
        (SIGNER.to_buffer(), Some(SIGNER.to_buffer()))
    );
    assert_eq!(
        written_in_the_owners_name(&converted(
            DocumentTransitionAction::UpdatePriceAction(DocumentUpdatePriceTransitionAction::V0(
                priced
            )),
            SIGNER,
            &with_conversions(1, 2)
        )),
        WrittenInTheOwnersName {
            nonce_of: SIGNER.to_buffer(),
            document_owner: STORED_OWNER,
            index_owner: STORED_OWNER.to_buffer(),
            storage_flags_owner: Some(STORAGE_HOLDER.to_buffer()),
        }
    );
}

/// A grantee pays for its own write: the token cost of its replace or price update is taken
/// from the signer, not from the document's owner, and the pricing history record of its price
/// update is the signer's, under the signer's nonce.
#[test]
fn should_charge_a_grantees_token_cost_and_record_its_pricing_history_as_the_signers() {
    use crate::util::batch::{DocumentOperationType, DriveOperation};
    use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenEffect;

    let mut base = test_document_base_v0();
    base.token_cost = Some((
        Identifier::from([8; 32]),
        DocumentActionTokenEffect::TransferTokenToContractOwner,
        9,
    ));
    let base = DocumentBaseTransitionAction::V0(base);
    let costs_of = |payer: Identifier| format!("{:?}", base.token_cost_operations(payer));
    assert_ne!(
        costs_of(SIGNER),
        costs_of(STORED_OWNER),
        "the cost names who pays it"
    );
    let token_costs = |written: &[DriveOperation]| {
        let paid = base.token_cost_operations(SIGNER).len();
        format!("{:?}", &written[written.len() - paid..])
    };

    let mut replace = make_replace_v0();
    replace.base = base.clone();
    replace.stored_owner_id = Some(STORED_OWNER);
    replace.storage_holder_id = Some(STORAGE_HOLDER);
    let written = converted(
        DocumentTransitionAction::ReplaceAction(DocumentReplaceTransitionAction::V0(replace)),
        SIGNER,
        &with_conversions(1, 2),
    );
    assert_eq!(
        token_costs(&written),
        costs_of(SIGNER),
        "the grantee pays its replace's token cost"
    );

    let mut priced = make_update_price_v0();
    priced.base = base.clone();
    priced.document = Document::V0(DocumentV0 {
        owner_id: STORED_OWNER,
        properties: BTreeMap::from([("$price".to_string(), Value::U64(100))]),
        ..DocumentV0::default()
    });
    priced.storage_holder_id = Some(STORAGE_HOLDER);
    let written = converted(
        DocumentTransitionAction::UpdatePriceAction(DocumentUpdatePriceTransitionAction::V0(
            priced,
        )),
        SIGNER,
        &with_conversions(1, 2),
    );
    assert_eq!(
        token_costs(&written),
        costs_of(SIGNER),
        "the grantee pays its price update's token cost"
    );
    let history_owners: Vec<Identifier> = written
        .iter()
        .filter_map(|operation| match operation {
            DriveOperation::DocumentOperation(DocumentOperationType::DocumentHistory {
                owner_id,
                ..
            }) => Some(*owner_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        history_owners,
        vec![SIGNER],
        "the pricing history record is the grantee's"
    );
}

/// Protocol version 16 names the stored document's owner on every replace it judges, so a
/// replace reaching the conversion without one was built by no validation: it is an internal
/// error, never a write in the signer's name.
#[test]
fn should_refuse_to_convert_a_replace_naming_no_stored_owner() {
    use crate::error::drive::DriveError;
    use crate::error::Error;
    use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;

    let converted = BatchTransitionAction::V0(BatchTransitionActionV0 {
        owner_id: SIGNER,
        transitions: vec![BatchedTransitionAction::DocumentAction(
            DocumentTransitionAction::ReplaceAction(make_replace()),
        )],
        ..Default::default()
    })
    .into_high_level_drive_operations(&BlockInfo::default().epoch, &with_conversions(1, 2));
    assert!(
        matches!(
            converted,
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ),
        "expected an internal error, got {converted:?}"
    );
}
