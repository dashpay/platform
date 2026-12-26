use super::{
    decode_state_transition_content_prefix_untrusted_in_version,
    decode_state_transition_content_untrusted_in_version,
};
use crate::address_funds::PlatformAddress;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::fee::Credits;
use crate::identity::contract_bounds::ContractBounds;
use crate::identity::{KeyType, Purpose, SecurityLevel};
use crate::prelude::AddressNonce;
use crate::serialization::{PlatformSerializable, Signable, SignableContent};
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;
use crate::state_transition::batch_transition::TokenClaimToPoolTransition;
use crate::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use crate::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0, DataContractCreateTransitionV1,
};
use crate::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
use crate::state_transition::public_key_in_creation::{
    IdentityPublicKeyInCreation, IdentityPublicKeyInCreationSignable,
};
use crate::state_transition::serialization::tests::sized_contract;
use crate::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::{StateTransition, StateTransitionSignable};
use crate::tests::fixtures::get_data_contract_fixture;
use crate::util::hash::hash_single;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier, Value};
use std::collections::BTreeSet;

use crate::state_transition::address_credit_withdrawal_transition::json_convertible_tests as address_credit_withdrawal_transition_fixtures;
use crate::state_transition::address_funding_from_asset_lock_transition::json_convertible_tests as address_funding_from_asset_lock_transition_fixtures;
use crate::state_transition::address_funds_transfer_transition::json_convertible_tests as address_funds_transfer_transition_fixtures;
use crate::state_transition::batch_transition::json_convertible_tests as batch_transition_fixtures;
use crate::state_transition::contract_fee_claim_transition::json_convertible_tests as contract_fee_claim_transition_fixtures;
use crate::state_transition::contract_user_moderation_transition::json_convertible_tests as contract_user_moderation_transition_fixtures;
use crate::state_transition::smart_contract_transition::json_convertible_tests as smart_contract_transition_fixtures;
use crate::state_transition::data_contract_create_transition::json_convertible_tests as data_contract_create_transition_fixtures;
use crate::state_transition::data_contract_update_transition::json_convertible_tests as data_contract_update_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_create_transition::json_convertible_tests as document_create_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_delete_transition::json_convertible_tests as document_delete_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_erase_transition::json_convertible_tests as document_erase_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::json_convertible_tests as document_index_only_delete_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_purchase_transition::json_convertible_tests as document_purchase_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_replace_transition::json_convertible_tests as document_replace_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_transfer_transition::json_convertible_tests as document_transfer_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_update_price_transition::json_convertible_tests as document_update_price_transition_fixtures;
use crate::state_transition::identity_create_from_addresses_transition::json_convertible_tests as identity_create_from_addresses_transition_fixtures;
use crate::state_transition::identity_create_from_shielded_pool_transition::json_convertible_tests as identity_create_from_shielded_pool_transition_fixtures;
use crate::state_transition::identity_create_transition::json_convertible_tests as identity_create_transition_fixtures;
use crate::state_transition::identity_credit_transfer_to_addresses_transition::json_convertible_tests as identity_credit_transfer_to_addresses_transition_fixtures;
use crate::state_transition::identity_credit_transfer_transition::json_convertible_tests as identity_credit_transfer_transition_fixtures;
use crate::state_transition::identity_credit_withdrawal_transition::json_convertible_tests as identity_credit_withdrawal_transition_fixtures;
use crate::state_transition::identity_key_limits_update_transition::json_convertible_tests as identity_key_limits_update_transition_fixtures;
use crate::state_transition::identity_top_up_from_shielded_pool_transition::json_convertible_tests as identity_top_up_from_shielded_pool_transition_fixtures;
use crate::state_transition::identity_topup_from_addresses_transition::json_convertible_tests as identity_topup_from_addresses_transition_fixtures;
use crate::state_transition::identity_topup_transition::json_convertible_tests as identity_topup_transition_fixtures;
use crate::state_transition::identity_update_transition::json_convertible_tests as identity_update_transition_fixtures;
use crate::state_transition::masternode_vote_transition::json_convertible_tests as masternode_vote_transition_fixtures;
use crate::state_transition::private_document_create_from_shielded_pool_transition::json_convertible_tests as private_document_create_from_shielded_pool_transition_fixtures;
use crate::state_transition::shield_from_asset_lock_transition::json_convertible_tests as shield_from_asset_lock_transition_fixtures;
use crate::state_transition::shield_from_identity_transition::json_convertible_tests as shield_from_identity_transition_fixtures;
use crate::state_transition::shield_transition::json_convertible_tests as shield_transition_fixtures;
use crate::state_transition::shielded_transfer_transition::json_convertible_tests as shielded_transfer_transition_fixtures;
use crate::state_transition::shielded_withdrawal_transition::json_convertible_tests as shielded_withdrawal_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::json_convertible_tests as token_burn_from_pool_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_burn_transition::json_convertible_tests as token_burn_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_claim_to_pool_transition::json_convertible_tests as token_claim_to_pool_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_claim_transition::json_convertible_tests as token_claim_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_config_update_transition::json_convertible_tests as token_config_update_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_destroy_frozen_funds_transition::json_convertible_tests as token_destroy_frozen_funds_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_direct_purchase_to_pool_transition::json_convertible_tests as token_direct_purchase_to_pool_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_direct_purchase_transition::json_convertible_tests as token_direct_purchase_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_emergency_action_transition::json_convertible_tests as token_emergency_action_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_freeze_transition::json_convertible_tests as token_freeze_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::json_convertible_tests as token_mint_to_pool_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_mint_transition::json_convertible_tests as token_mint_transition_fixtures;
use crate::state_transition::token_purchase_from_shielded_pool_transition::json_convertible_tests as token_purchase_from_shielded_pool_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_set_price_for_direct_purchase_transition::json_convertible_tests as token_set_price_for_direct_purchase_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_shield_transition::json_convertible_tests as token_shield_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::json_convertible_tests as token_shielded_transfer_transition_fixtures;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::json_convertible_tests as token_shielded_transfer_with_shielded_fee_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_transfer_transition::json_convertible_tests as token_transfer_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_unfreeze_transition::json_convertible_tests as token_unfreeze_transition_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_unshield_transition::json_convertible_tests as token_unshield_transition_fixtures;
use crate::state_transition::token_unshield_with_shielded_fee_transition::json_convertible_tests as token_unshield_with_shielded_fee_transition_fixtures;
use crate::state_transition::unshield_transition::json_convertible_tests as unshield_transition_fixtures;

type Content = StateTransitionSignable<'static>;

fn decode(bytes: &[u8]) -> Result<Content, ProtocolError> {
    decode_state_transition_content_untrusted_in_version(bytes, PlatformVersion::latest())
}

/// The name of each kind of transition. A match without a catch-all, so a kind added to
/// `StateTransition` does not compile here until it is named, and then fails
/// [`should_round_trip_the_signable_bytes_of_every_kind_and_generation`] until it has a fixture.
fn kind_name(transition: &StateTransition) -> &'static str {
    match transition {
        StateTransition::DataContractCreate(_) => "DataContractCreate",
        StateTransition::DataContractUpdate(_) => "DataContractUpdate",
        StateTransition::Batch(_) => "Batch",
        StateTransition::IdentityCreate(_) => "IdentityCreate",
        StateTransition::IdentityTopUp(_) => "IdentityTopUp",
        StateTransition::IdentityCreditWithdrawal(_) => "IdentityCreditWithdrawal",
        StateTransition::IdentityUpdate(_) => "IdentityUpdate",
        StateTransition::IdentityCreditTransfer(_) => "IdentityCreditTransfer",
        StateTransition::MasternodeVote(_) => "MasternodeVote",
        StateTransition::IdentityCreditTransferToAddresses(_) => {
            "IdentityCreditTransferToAddresses"
        }
        StateTransition::IdentityCreateFromAddresses(_) => "IdentityCreateFromAddresses",
        StateTransition::IdentityTopUpFromAddresses(_) => "IdentityTopUpFromAddresses",
        StateTransition::AddressFundsTransfer(_) => "AddressFundsTransfer",
        StateTransition::AddressFundingFromAssetLock(_) => "AddressFundingFromAssetLock",
        StateTransition::AddressCreditWithdrawal(_) => "AddressCreditWithdrawal",
        StateTransition::Shield(_) => "Shield",
        StateTransition::ShieldedTransfer(_) => "ShieldedTransfer",
        StateTransition::Unshield(_) => "Unshield",
        StateTransition::ShieldFromAssetLock(_) => "ShieldFromAssetLock",
        StateTransition::ShieldedWithdrawal(_) => "ShieldedWithdrawal",
        StateTransition::IdentityCreateFromShieldedPool(_) => "IdentityCreateFromShieldedPool",
        StateTransition::ShieldFromIdentity(_) => "ShieldFromIdentity",
        StateTransition::IdentityTopUpFromShieldedPool(_) => "IdentityTopUpFromShieldedPool",
        StateTransition::IdentityKeyLimitsUpdate(_) => "IdentityKeyLimitsUpdate",
        StateTransition::ContractUserModeration(_) => "ContractUserModeration",
        StateTransition::ContractFeeClaim(_) => "ContractFeeClaim",
        StateTransition::SmartContract(_) => "SmartContract",
        StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
            "TokenShieldedTransferWithShieldedFee"
        }
        StateTransition::TokenUnshieldWithShieldedFee(_) => "TokenUnshieldWithShieldedFee",
        StateTransition::TokenPurchaseFromShieldedPool(_) => "TokenPurchaseFromShieldedPool",
        StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
            "PrivateDocumentCreateFromShieldedPool"
        }
    }
}

/// Keys of both generations of `IdentityPublicKeyInCreation`, one with contract bounds, so the
/// content of a transition adding keys holds each generation and each optional field.
fn keys_in_creation() -> Vec<IdentityPublicKeyInCreation> {
    vec![
        IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![0x02; 33]),
            signature: BinaryData::new(vec![0x11; 65]),
        }),
        IdentityPublicKeyInCreation::V1(IdentityPublicKeyInCreationV1 {
            id: 1,
            key_type: KeyType::BLS12_381,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from([0x42; 32]),
                document_type_name: "contactRequest".to_string(),
            }),
            read_only: true,
            data: BinaryData::new(vec![0x8a; 48]),
            total_budget: Some(1_000),
            expires_at: Some(1_900_000_000_000),
            signature: BinaryData::new(vec![0x22; 96]),
        }),
    ]
}

/// A batch of generation 1 holding every document and token transition there is.
fn batch_v1_with_every_batched_transition() -> BatchTransition {
    let documents = [
        DocumentTransition::Create(document_create_transition_fixtures::fixture()),
        DocumentTransition::Replace(document_replace_transition_fixtures::fixture()),
        DocumentTransition::Delete(document_delete_transition_fixtures::fixture()),
        DocumentTransition::Transfer(document_transfer_transition_fixtures::fixture()),
        DocumentTransition::UpdatePrice(document_update_price_transition_fixtures::fixture()),
        DocumentTransition::Purchase(document_purchase_transition_fixtures::fixture()),
        DocumentTransition::IndexOnlyDelete(
            document_index_only_delete_transition_fixtures::fixture(),
        ),
        DocumentTransition::Erase(document_erase_transition_fixtures::fixture()),
    ];
    let tokens = [
        TokenTransition::Burn(token_burn_transition_fixtures::fixture()),
        TokenTransition::Mint(token_mint_transition_fixtures::fixture()),
        TokenTransition::Transfer(token_transfer_transition_fixtures::fixture()),
        TokenTransition::Freeze(token_freeze_transition_fixtures::fixture()),
        TokenTransition::Unfreeze(token_unfreeze_transition_fixtures::fixture()),
        TokenTransition::DestroyFrozenFunds(
            token_destroy_frozen_funds_transition_fixtures::fixture(),
        ),
        TokenTransition::Claim(token_claim_transition_fixtures::fixture()),
        TokenTransition::EmergencyAction(token_emergency_action_transition_fixtures::fixture()),
        TokenTransition::ConfigUpdate(token_config_update_transition_fixtures::fixture()),
        TokenTransition::DirectPurchase(token_direct_purchase_transition_fixtures::fixture()),
        TokenTransition::SetPriceForDirectPurchase(
            token_set_price_for_direct_purchase_transition_fixtures::fixture(),
        ),
        TokenTransition::Shield(token_shield_transition_fixtures::fixture()),
        TokenTransition::Unshield(token_unshield_transition_fixtures::fixture()),
        TokenTransition::ShieldedTransfer(token_shielded_transfer_transition_fixtures::fixture()),
        TokenTransition::MintToPool(token_mint_to_pool_transition_fixtures::fixture()),
        TokenTransition::BurnFromPool(token_burn_from_pool_transition_fixtures::fixture()),
        TokenTransition::ClaimToPool(token_claim_to_pool_transition_fixtures::fixture()),
        TokenTransition::DirectPurchaseToPool(
            token_direct_purchase_to_pool_transition_fixtures::fixture(),
        ),
    ];
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([0x31; 32]),
        transitions: documents
            .into_iter()
            .map(BatchedTransition::Document)
            .chain(tokens.into_iter().map(BatchedTransition::Token))
            .collect(),
        user_fee_increase: 4,
        signature_public_key_id: 2,
        signature: BinaryData::new(vec![0x5c; 65]),
    })
}

/// One transition of every kind and of every generation of every kind, labelled.
pub(in crate::state_transition) fn every_kind_and_generation(
) -> Vec<(&'static str, StateTransition)> {
    let mut identity_create = identity_create_transition_fixtures::fixture();
    let IdentityCreateTransition::V0(v0) = &mut identity_create;
    v0.public_keys = keys_in_creation();

    let mut identity_update = identity_update_transition_fixtures::fixture();
    let IdentityUpdateTransition::V0(v0) = &mut identity_update;
    v0.add_public_keys = keys_in_creation();

    let ShieldFromAssetLockTransition::V0(shield_v0) =
        shield_from_asset_lock_transition_fixtures::fixture()
    else {
        panic!("expected the generation 0 fixture");
    };
    let shield_from_asset_lock_v1 =
        ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: shield_v0.asset_lock_proof,
            actions: shield_v0.actions,
            value_balance: shield_v0.value_balance,
            anchor: shield_v0.anchor,
            proof: shield_v0.proof,
            binding_signature: shield_v0.binding_signature,
            surplus_output: shield_v0.surplus_output,
            signature: shield_v0.signature,
        });

    vec![
        (
            "DataContractCreate V0",
            data_contract_create_transition_fixtures::fixture().into(),
        ),
        (
            "DataContractCreate V1",
            data_contract_create_transition_fixtures::fixture_v1().into(),
        ),
        (
            "DataContractUpdate V0",
            data_contract_update_transition_fixtures::fixture().into(),
        ),
        ("Batch V0", batch_transition_fixtures::fixture().into()),
        ("Batch V1", batch_v1_with_every_batched_transition().into()),
        ("IdentityCreate V0", identity_create.into()),
        (
            "IdentityTopUp V0",
            identity_topup_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityCreditWithdrawal V0",
            identity_credit_withdrawal_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityCreditWithdrawal V1",
            identity_credit_withdrawal_transition_fixtures::fixture_v1_no_script().into(),
        ),
        ("IdentityUpdate V0", identity_update.into()),
        (
            "IdentityCreditTransfer V0",
            identity_credit_transfer_transition_fixtures::fixture().into(),
        ),
        (
            "MasternodeVote V0",
            masternode_vote_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityCreditTransferToAddresses V0",
            identity_credit_transfer_to_addresses_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityCreateFromAddresses V0",
            identity_create_from_addresses_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityTopUpFromAddresses V0",
            identity_topup_from_addresses_transition_fixtures::fixture().into(),
        ),
        (
            "AddressFundsTransfer V0",
            address_funds_transfer_transition_fixtures::fixture().into(),
        ),
        (
            "AddressFundingFromAssetLock V0",
            address_funding_from_asset_lock_transition_fixtures::fixture().into(),
        ),
        (
            "AddressCreditWithdrawal V0",
            address_credit_withdrawal_transition_fixtures::fixture().into(),
        ),
        ("Shield V0", shield_transition_fixtures::fixture().into()),
        (
            "ShieldedTransfer V0",
            shielded_transfer_transition_fixtures::fixture().into(),
        ),
        (
            "Unshield V0",
            unshield_transition_fixtures::fixture().into(),
        ),
        (
            "ShieldFromAssetLock V0",
            shield_from_asset_lock_transition_fixtures::fixture().into(),
        ),
        ("ShieldFromAssetLock V1", shield_from_asset_lock_v1.into()),
        (
            "ShieldedWithdrawal V0",
            shielded_withdrawal_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityCreateFromShieldedPool V0",
            identity_create_from_shielded_pool_transition_fixtures::fixture().into(),
        ),
        (
            "ShieldFromIdentity V0",
            shield_from_identity_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityTopUpFromShieldedPool V0",
            identity_top_up_from_shielded_pool_transition_fixtures::fixture().into(),
        ),
        (
            "IdentityKeyLimitsUpdate V0",
            identity_key_limits_update_transition_fixtures::fixture().into(),
        ),
        (
            "ContractUserModeration V0",
            contract_user_moderation_transition_fixtures::fixture().into(),
        ),
        (
            "ContractFeeClaim V0",
            contract_fee_claim_transition_fixtures::fixture().into(),
        ),
        (
            "SmartContract V0",
            smart_contract_transition_fixtures::fixture().into(),
        ),
        (
            "TokenShieldedTransferWithShieldedFee V0",
            token_shielded_transfer_with_shielded_fee_transition_fixtures::fixture().into(),
        ),
        (
            "TokenUnshieldWithShieldedFee V0",
            token_unshield_with_shielded_fee_transition_fixtures::fixture().into(),
        ),
        (
            "TokenPurchaseFromShieldedPool V0",
            token_purchase_from_shielded_pool_transition_fixtures::fixture().into(),
        ),
        (
            "PrivateDocumentCreateFromShieldedPool V0",
            private_document_create_from_shielded_pool_transition_fixtures::fixture().into(),
        ),
        (
            "PrivateDocumentCreateFromShieldedPool V1",
            private_document_create_from_shielded_pool_transition_fixtures::fixture_in_bucket()
                .into(),
        ),
    ]
}

/// The content of `transition` decodes and encodes back to the bytes it was signed as.
fn assert_content_round_trips(label: &str, transition: &StateTransition) -> Vec<u8> {
    let signable_bytes = transition
        .signable_bytes()
        .unwrap_or_else(|e| panic!("{label}: signable bytes: {e}"));
    let content = decode(&signable_bytes).unwrap_or_else(|e| panic!("{label}: decode: {e}"));
    assert_eq!(
        content
            .signable_content_bytes()
            .unwrap_or_else(|e| panic!("{label}: encode: {e}")),
        signable_bytes,
        "{label}: the decoded content encodes to other bytes than it was decoded from"
    );
    signable_bytes
}

fn claim_to_pool_batch(claim: TokenClaimToPoolTransition) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([0x31; 32]),
        transitions: vec![BatchedTransition::Token(TokenTransition::ClaimToPool(
            claim,
        ))],
        user_fee_increase: 4,
        signature_public_key_id: 2,
        signature: BinaryData::new(vec![0x5c; 65]),
    }))
}

#[test]
fn should_keep_claim_to_pool_v0_wire_and_gate_the_nested_v1() {
    let v0 = claim_to_pool_batch(token_claim_to_pool_transition_fixtures::fixture());
    let legacy = v0.serialize_to_bytes().unwrap();
    assert_eq!(
        hex::encode(hash_single(&legacy)),
        "dd301c41890244a3d65e51d5d258605c93ed7b66da6a628764a6dc395c5181f7"
    );
    // The only differences are the nested discriminant and the amount after claim_up_to.
    let mut bytes = legacy.clone();
    bytes[37] = 1;
    bytes.insert(111, 42);
    let latest = PlatformVersion::latest();
    let previous = PlatformVersion::get(15).unwrap();
    assert_eq!(
        StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&legacy, previous)
            .unwrap(),
        v0
    );
    assert!(
        StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&bytes, previous)
            .is_err()
    );
    let v1 = StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&bytes, latest)
        .expect("active nested claim version");
    assert_eq!(v1.serialize_to_bytes().unwrap(), bytes);
    assert_eq!(*v1.active_version_range().start(), 16);
    let content = assert_content_round_trips("claim to pool v1", &v1);
    let mut other_amount = bytes;
    other_amount[111] = 43;
    let other =
        StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&other_amount, latest)
            .unwrap();
    assert_ne!(content, other.signable_bytes().unwrap());
}

/// The content of every kind of transition, in every generation, shielded kinds included,
/// is decoded from the bytes its signatures are made over and encodes back to them: the
/// decoder reads exactly what `signable_bytes` writes, for every kind a split form can carry.
#[test]
fn should_round_trip_the_signable_bytes_of_every_kind_and_generation() {
    let transitions = every_kind_and_generation();
    let mut kinds = BTreeSet::new();
    for (label, transition) in &transitions {
        let signable_bytes = assert_content_round_trips(label, transition);
        // The content starts with the kind, in one byte, as the legacy form does. The kind is
        // the variant index of `StateTransition`, which is not `StateTransitionType`'s number
        // for every kind.
        let serialized = transition
            .serialize_to_bytes()
            .unwrap_or_else(|e| panic!("{label}: serializes: {e}"));
        assert_eq!(signable_bytes[0], serialized[0], "{label}");
        assert!(signable_bytes[0] < 31, "{label}");
        kinds.insert(kind_name(transition));
    }
    assert_eq!(kinds.len(), 31, "every kind has a fixture: {kinds:?}");
    assert_eq!(transitions.len(), 36);
    // The content starts with the kind and its generation, so 36 fixtures cover 36 generations
    // only if each starts with a pair of its own, whatever its label says.
    let generations: BTreeSet<(u8, u8)> = transitions
        .iter()
        .map(|(label, transition)| {
            let bytes = transition
                .signable_bytes()
                .unwrap_or_else(|e| panic!("{label}: signable bytes: {e}"));
            (bytes[0], bytes[1])
        })
        .collect();
    assert_eq!(
        generations.len(),
        36,
        "every fixture is a generation of its own: {generations:?}"
    );
}

/// The batch of generation 1 holding every document and token transition is a fixture of
/// [`should_round_trip_the_signable_bytes_of_every_kind_and_generation`]; this keeps it holding all
/// of them.
#[test]
fn should_hold_every_batched_transition_in_the_batch_fixture() {
    let BatchTransition::V1(batch) = batch_v1_with_every_batched_transition() else {
        panic!("expected generation 1");
    };
    assert_eq!(batch.transitions.len(), 8 + 18);
}

/// Content leaves out what the signatures do not cover: transitions that differ only in
/// their signatures, the signing key id and the signatures of the keys they add have the
/// same content.
#[test]
fn should_leave_the_fields_outside_the_signature_out_of_the_content() {
    let mut first = identity_update_transition_fixtures::fixture();
    let IdentityUpdateTransition::V0(v0) = &mut first;
    v0.add_public_keys = keys_in_creation();
    let mut second = first.clone();
    let IdentityUpdateTransition::V0(v0) = &mut second;
    v0.signature = BinaryData::new(vec![0xee; 65]);
    v0.signature_public_key_id += 1;
    for key in &mut v0.add_public_keys {
        match key {
            IdentityPublicKeyInCreation::V0(key) => key.signature = BinaryData::new(vec![1]),
            IdentityPublicKeyInCreation::V1(key) => key.signature = BinaryData::new(vec![2]),
        }
    }
    let first = StateTransition::from(first);
    let second = StateTransition::from(second);
    assert_ne!(first, second);
    assert_eq!(
        assert_content_round_trips("first", &first),
        assert_content_round_trips("second", &second)
    );
}

/// A key in creation is content of its own as well, decoded as the derive writes it.
#[test]
fn should_round_trip_the_signable_bytes_of_a_key_in_creation() {
    for key in keys_in_creation() {
        let signable_bytes = key.signable_bytes().expect("signable bytes");
        let content =
            IdentityPublicKeyInCreationSignable::decode_signable_content_untrusted(&signable_bytes)
                .expect("decodes");
        assert_eq!(
            content.signable_content_bytes().expect("encodes"),
            signable_bytes
        );
    }
}

fn credit_transfer() -> StateTransition {
    identity_credit_transfer_transition_fixtures::fixture().into()
}

fn assert_refused_as_not_canonical(bytes: &[u8]) {
    let error = decode(bytes).expect_err("a longer form of the bytes is refused");
    assert!(
        error.to_string().contains("not the one encoding"),
        "unexpected error: {error}"
    );
}

/// The content of an identity top up from addresses whose `inputs` map holds `entries`. The
/// map is the first field of the content, after the kind and the generation.
fn top_up_from_addresses_content(
    entries: &[(PlatformAddress, (AddressNonce, Credits))],
) -> Vec<u8> {
    let mut transition = identity_topup_from_addresses_transition_fixtures::fixture();
    let IdentityTopUpFromAddressesTransition::V0(v0) = &mut transition;
    v0.inputs = entries.iter().cloned().collect();
    StateTransition::from(transition)
        .signable_bytes()
        .expect("signable bytes")
}

/// A map is encoded with its keys in ascending order, each once. Bytes holding the same
/// entries in another order, or one entry twice, decode to the same map and are not its one
/// encoding.
#[test]
fn should_refuse_map_entries_out_of_order_or_repeated() {
    let first = (PlatformAddress::P2pkh([0x44; 20]), (9, 750_000));
    let second = (PlatformAddress::P2pkh([0x45; 20]), (3, 2_000));
    let only_first = top_up_from_addresses_content(&[first]);
    let only_second = top_up_from_addresses_content(&[second]);
    let both = top_up_from_addresses_content(&[first, second]);
    decode(&both).expect("the content itself decodes");

    // The map length is the byte after the kind and the generation; each entry's encoding is
    // what one more entry adds.
    assert_eq!((only_first[2], only_second[2], both[2]), (1, 1, 2));
    let first_entry = &only_first[3..3 + both.len() - only_second.len()];
    let second_entry = &only_second[3..3 + both.len() - only_first.len()];
    let rest = &only_first[3 + first_entry.len()..];
    let content =
        |length: u8, entries: &[&[u8]]| [&both[..2], &[length], &entries.concat(), rest].concat();
    assert_eq!(content(2, &[first_entry, second_entry]), both);

    assert_refused_as_not_canonical(&content(2, &[second_entry, first_entry]));
    assert_refused_as_not_canonical(&content(3, &[first_entry, second_entry, second_entry]));
}

#[test]
fn should_refuse_a_byte_after_the_content() {
    let mut bytes = credit_transfer().signable_bytes().expect("signable bytes");
    decode(&bytes).expect("the content itself decodes");
    bytes.push(0);
    let error = decode(&bytes).expect_err("a byte left over is refused");
    assert!(error.to_string().contains("left over"), "{error}");
}

#[test]
fn should_refuse_every_truncation_of_the_content() {
    for (label, transition) in every_kind_and_generation() {
        let bytes = transition.signable_bytes().expect("signable bytes");
        for length in 0..bytes.len() {
            assert!(
                decode(&bytes[..length]).is_err(),
                "{label}: {length} of {} bytes decoded",
                bytes.len()
            );
        }
    }
}

/// Whatever a byte of the content is changed to, the bytes are refused or are the one
/// encoding of what they decode to; nothing panics.
#[test]
fn should_refuse_a_changed_byte_unless_the_result_is_its_own_encoding() {
    for (label, transition) in every_kind_and_generation() {
        let bytes = transition.signable_bytes().expect("signable bytes");
        for position in 0..bytes.len() {
            for replacement in [0x00, 0x01, 0x02, 0x7f, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff] {
                let mut changed = bytes.clone();
                changed[position] = replacement;
                if let Ok(content) = decode(&changed) {
                    assert_eq!(
                        content.signable_content_bytes().expect("encodes"),
                        changed,
                        "{label}: byte {position} set to {replacement:#04x}"
                    );
                }
            }
        }
    }
}

#[test]
fn should_refuse_a_kind_in_a_longer_varint_form() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    let kind = bytes[0];
    assert!(kind < 251);
    // 0xfb announces a two-byte big-endian number; it decodes to the same kind.
    let mut longer = vec![0xfb, 0x00, kind];
    longer.extend_from_slice(&bytes[1..]);
    assert_refused_as_not_canonical(&longer);
    let mut longest = vec![0xfc, 0x00, 0x00, 0x00, kind];
    longest.extend_from_slice(&bytes[1..]);
    assert_refused_as_not_canonical(&longest);
}

#[test]
fn should_refuse_a_generation_in_a_longer_varint_form() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    assert_eq!(bytes[1], 0, "generation 0");
    let mut longer = vec![bytes[0], 0xfb, 0x00, 0x00];
    longer.extend_from_slice(&bytes[2..]);
    assert_refused_as_not_canonical(&longer);
}

/// The last field of a credit transfer's content is its `user_fee_increase`, a varint.
#[test]
fn should_refuse_an_integer_in_a_longer_varint_form() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    let (last, rest) = bytes.split_last().expect("content is not empty");
    assert!(*last < 251, "a one-byte user fee increase");
    let mut longer = rest.to_vec();
    longer.extend_from_slice(&[0xfb, 0x00, *last]);
    assert_refused_as_not_canonical(&longer);
}

/// The length prefix of a collection in a longer form is refused as well: the added
/// public keys of an identity update.
#[test]
fn should_refuse_a_length_in_a_longer_varint_form() {
    let mut transition = identity_update_transition_fixtures::fixture();
    let IdentityUpdateTransition::V0(v0) = &mut transition;
    v0.add_public_keys = keys_in_creation();
    let with_keys = StateTransition::from(transition.clone())
        .signable_bytes()
        .expect("signable bytes");
    let IdentityUpdateTransition::V0(v0) = &mut transition;
    v0.add_public_keys.clear();
    let without_keys = StateTransition::from(transition)
        .signable_bytes()
        .expect("signable bytes");
    // The length prefix is the first byte where the two differ: 2 against 0.
    let at = with_keys
        .iter()
        .zip(&without_keys)
        .position(|(a, b)| a != b)
        .expect("the contents differ");
    assert_eq!((with_keys[at], without_keys[at]), (2, 0));
    let mut longer = with_keys[..at].to_vec();
    longer.extend_from_slice(&[0xfb, 0x00, 0x02]);
    longer.extend_from_slice(&with_keys[at + 1..]);
    assert_refused_as_not_canonical(&longer);
}

/// A boolean is one byte, 0 or 1; any other byte is refused when it is read.
#[test]
fn should_refuse_a_boolean_other_than_zero_or_one() {
    let read_only = |read_only: bool| {
        let mut key = keys_in_creation().remove(0);
        let IdentityPublicKeyInCreation::V0(v0) = &mut key else {
            panic!("expected generation 0");
        };
        v0.read_only = read_only;
        key.signable_bytes().expect("signable bytes")
    };
    let (yes, no) = (read_only(true), read_only(false));
    let at = yes
        .iter()
        .zip(&no)
        .position(|(a, b)| a != b)
        .expect("the contents differ");
    assert_eq!((yes[at], no[at]), (1, 0));
    for byte in [2u8, 0x7f, 0xff] {
        let mut changed = yes.clone();
        changed[at] = byte;
        assert!(
            IdentityPublicKeyInCreationSignable::decode_signable_content_untrusted(&changed)
                .is_err(),
            "boolean byte {byte:#04x} decoded"
        );
    }
}

#[test]
fn should_refuse_a_kind_that_does_not_exist() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    for kind in [30u8, 31, 250] {
        let mut changed = bytes.clone();
        changed[0] = kind;
        let error = decode(&changed).expect_err("an unknown kind is refused");
        assert!(error.to_string().contains("UnexpectedVariant"), "{error}");
    }
    // 0xff is no varint at all: a split-form envelope marker is never read as content.
    let mut changed = bytes.clone();
    changed[0] = 0xff;
    assert!(decode(&changed).is_err());
}

#[test]
fn should_refuse_a_generation_that_does_not_exist() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    let mut changed = bytes.clone();
    changed[1] = 1;
    let error = decode(&changed).expect_err("a credit transfer has only generation 0");
    assert!(error.to_string().contains("UnexpectedVariant"), "{error}");
}

/// A collection whose length prefix announces far more elements than the bytes hold is
/// refused without reserving room for them.
#[test]
fn should_refuse_a_length_announcing_more_elements_than_there_are_bytes() {
    let batch = StateTransition::from(BatchTransition::V0(BatchTransitionV0 {
        owner_id: Identifier::from([0x31; 32]),
        transitions: vec![],
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::default(),
    }));
    let bytes = batch.signable_bytes().expect("signable bytes");
    // kind, generation, owner id, then the length of the transitions: 0.
    assert_eq!(bytes.len(), 2 + 32 + 1 + 1);
    assert_eq!(bytes[34], 0);
    for length in [
        vec![0xfd, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        vec![0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        vec![0xfc, 0xff, 0xff, 0xff, 0xff],
    ] {
        let mut changed = bytes[..34].to_vec();
        changed.extend_from_slice(&length);
        changed.push(0);
        assert!(decode(&changed).is_err());
    }
}

/// Content longer than a state transition may be is refused before it is decoded, with the
/// error a transition of that size gets.
#[test]
fn should_refuse_content_longer_than_a_state_transition_may_be() {
    let platform_version = PlatformVersion::latest();
    let max =
        usize::try_from(platform_version.system_limits.max_state_transition_size).expect("fits");
    let mut bytes = credit_transfer().signable_bytes().expect("signable bytes");
    bytes.resize(max + 1, 0);
    let error = decode(&bytes).expect_err("too long");
    let ProtocolError::ConsensusError(error) = error else {
        panic!("expected a consensus error, got {error}");
    };
    let ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(error)) = *error
    else {
        panic!("expected the size error, got {error}");
    };
    assert_eq!(error.actual_size_bytes(), (max + 1) as u64);
    assert_eq!(error.max_size_bytes(), max as u64);
}

/// The content of a batch whose created document holds a value `depth` containers deep.
fn batch_content_nesting_values(depth: usize) -> Vec<u8> {
    let mut nested = Value::Null;
    for _ in 0..depth {
        nested = Value::Array(vec![nested]);
    }
    let DocumentCreateTransition::V0(mut create) = document_create_transition_fixtures::fixture();
    create.data.insert("nested".to_string(), nested);
    StateTransition::from(BatchTransition::V0(BatchTransitionV0 {
        owner_id: Identifier::from([0x31; 32]),
        transitions: vec![DocumentTransition::Create(DocumentCreateTransition::V0(
            create,
        ))],
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::default(),
    }))
    .signable_bytes()
    .expect("signable bytes")
}

/// Values nested deeper than the protocol allows are refused, as the transition decoder
/// refuses them. At a protocol version that sets no bound, content is still bounded, by the
/// default nesting bound of a value: content decoding replays no block, and re-encoding and
/// dropping a value recurse once per level.
#[test]
fn should_refuse_values_nested_deeper_than_the_protocol_allows() {
    let latest = PlatformVersion::latest();
    let max_depth = usize::from(
        latest
            .system_limits
            .max_document_value_depth
            .expect("the latest version bounds value nesting"),
    );
    let without_a_bound = PlatformVersion::first();
    assert!(without_a_bound
        .system_limits
        .max_document_value_depth
        .is_none());
    assert_eq!(max_depth, platform_value::DEFAULT_MAX_VALUE_DECODE_DEPTH);

    let too_deep = batch_content_nesting_values(max_depth + 8);
    let shallow = batch_content_nesting_values(max_depth / 2);
    for platform_version in [latest, without_a_bound] {
        let protocol_version = platform_version.protocol_version;
        assert!(
            decode_state_transition_content_untrusted_in_version::<Content>(
                &too_deep,
                platform_version
            )
            .is_err(),
            "protocol version {protocol_version}"
        );
        decode_state_transition_content_untrusted_in_version::<Content>(&shallow, platform_version)
            .unwrap_or_else(|e| panic!("protocol version {protocol_version}: {e}"));
    }
}

/// A contract create of both generations and a contract update, each carrying `carried`.
pub(in crate::state_transition) fn contract_transitions_carrying(
    carried: DataContractInSerializationFormat,
) -> [(&'static str, StateTransition); 3] {
    [
        (
            "create V0",
            DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                data_contract: carried.clone(),
                identity_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 2,
                signature: BinaryData::new(vec![0xab; 65]),
            })
            .into(),
        ),
        (
            "create V1",
            DataContractCreateTransition::V1(DataContractCreateTransitionV1 {
                data_contract: carried.clone(),
                identity_nonce: 1,
                contract_group: None,
                contract_group_memberships: vec![],
                user_fee_increase: 0,
                signature_public_key_id: 2,
                signature: BinaryData::new(vec![0xab; 65]),
            })
            .into(),
        ),
        (
            "update V0",
            DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
                identity_contract_nonce: 4,
                data_contract: carried,
                user_fee_increase: 0,
                signature_public_key_id: 6,
                signature: BinaryData::new(vec![0xcd; 65]),
            })
            .into(),
        ),
    ]
}

#[test]
fn should_apply_the_contract_limit_to_exact_and_prefixed_content() {
    let version = PlatformVersion::latest();
    let limit = version.system_limits.max_contract_state_transition_size as usize;
    for (label, st) in contract_transitions_carrying(sized_contract(100_000)) {
        let mut bytes = st.signable_bytes().unwrap();
        let len = bytes.len();
        assert!(len as u64 > version.system_limits.max_state_transition_size);
        assert_eq!(
            decode(&bytes).unwrap().signable_content_bytes().unwrap(),
            bytes,
            "{label}"
        );
        bytes.resize(limit, 0);
        let prefix = |bytes: &[u8]| {
            decode_state_transition_content_prefix_untrusted_in_version::<Content>(bytes, version)
        };
        assert_eq!(prefix(&bytes).unwrap().1, len);
        bytes.push(0);
        for error in [decode(&bytes).unwrap_err(), prefix(&bytes).unwrap_err()] {
            let ProtocolError::ConsensusError(error) = error else {
                panic!("expected a size error for {label}");
            };
            let ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(error)) =
                *error
            else {
                panic!("expected a size error for {label}");
            };
            assert_eq!(error.actual_size_bytes(), limit as u64 + 1);
            assert_eq!(error.max_size_bytes(), limit as u64);
        }
    }
}

/// The contract a create or update carries is read as the transition decoders read it:
/// format version 2, the stored format only state holds, is refused at its tag.
#[test]
fn should_refuse_a_contract_transition_carrying_the_stored_format() {
    let latest = PlatformVersion::latest();
    let contract = get_data_contract_fixture(None, 0, latest.protocol_version);
    // As protocol version 15 stores every contract
    let stored = DataContractInSerializationFormat::try_from_data_contract_for_storage(
        contract.data_contract(),
        PlatformVersion::get(15).expect("expected protocol version 15"),
    )
    .expect("the contract compiles for storage");
    assert!(matches!(stored, DataContractInSerializationFormat::V2(_)));
    for (label, transition) in contract_transitions_carrying(stored) {
        let bytes = transition.signable_bytes().expect("signable bytes");
        let error = decode(&bytes).expect_err("the stored format is refused");
        let refusal = error.to_string();
        assert!(
            refusal.contains("UnexpectedVariant") && refusal.contains("TransitionContractFormat"),
            "{label}: {refusal}"
        );
    }
}

/// Content at the start of a byte string, followed by bytes it does not describe, decodes
/// with the number of bytes it took; the bytes after it are not read.
#[test]
fn should_decode_content_at_the_start_of_longer_bytes() {
    let trailing = [0x02, 0xaa, 0xbb, 0xff];
    for (label, transition) in every_kind_and_generation() {
        let content = transition.signable_bytes().expect("signable bytes");
        let mut body = content.clone();
        body.extend_from_slice(&trailing);
        let (decoded, consumed) = decode_state_transition_content_prefix_untrusted_in_version::<
            Content,
        >(&body, PlatformVersion::latest())
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(consumed, content.len(), "{label}");
        assert_eq!(
            decoded.signable_content_bytes().expect("encodes"),
            content,
            "{label}"
        );
        assert_eq!(&body[consumed..], &trailing, "{label}");
    }
}

/// Content at the start of longer bytes is held to its one encoding as well: the bytes it
/// took must be what it encodes to.
#[test]
fn should_refuse_content_at_the_start_of_longer_bytes_in_a_longer_form() {
    let bytes = credit_transfer().signable_bytes().expect("signable bytes");
    let mut longer = vec![0xfb, 0x00, bytes[0]];
    longer.extend_from_slice(&bytes[1..]);
    longer.extend_from_slice(&[0x01, 0x00]);
    let error = decode_state_transition_content_prefix_untrusted_in_version::<Content>(
        &longer,
        PlatformVersion::latest(),
    )
    .expect_err("a longer form is refused");
    assert!(
        error.to_string().contains("not the one encoding"),
        "{error}"
    );
    // The exact decoder refuses the same bytes for the same reason, before the bytes left
    // over.
    assert_refused_as_not_canonical(&longer);
}

/// Bytes longer than a state transition may be are refused before content at their start
/// is decoded.
#[test]
fn should_refuse_prefix_bytes_longer_than_a_state_transition_may_be() {
    let platform_version = PlatformVersion::latest();
    let max =
        usize::try_from(platform_version.system_limits.max_state_transition_size).expect("fits");
    let mut bytes = credit_transfer().signable_bytes().expect("signable bytes");
    bytes.resize(max + 1, 0);
    assert!(matches!(
        decode_state_transition_content_prefix_untrusted_in_version::<Content>(
            &bytes,
            platform_version
        ),
        Err(ProtocolError::ConsensusError(_))
    ));
}
