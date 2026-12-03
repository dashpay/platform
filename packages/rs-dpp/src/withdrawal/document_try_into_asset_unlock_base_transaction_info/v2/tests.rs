use crate::balances::credits::CREDITS_PER_DUFF;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contracts::SystemDataContract;
use crate::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use crate::document::{Document, DocumentV0, DocumentV0Getters};
use crate::system_data_contracts::load_system_data_contract;
use crate::system_data_contracts::withdrawals_contract::v3::document_types::withdrawal::{
    properties, NAME, REGISTERED_PAYOUT_KIND,
};
use crate::version::PlatformVersion;
use crate::withdrawal::payout_policy::{encode_outputs, PayoutPolicy, PayoutPolicyEntry};
use dashcore::{PubkeyHash, ScriptBuf, ScriptHash};
use platform_value::Value;

fn withdrawal_document(contract_version: Option<u32>) -> Document {
    DocumentV0 {
        contract_version,
        revision: Some(1),
        created_at: Some(100),
        updated_at: Some(200),
        properties: [
            (properties::AMOUNT.to_string(), 4_000_000i64.into()),
            (properties::CORE_FEE_PER_BYTE.to_string(), 1i64.into()),
            (properties::POOLING.to_string(), 0i64.into()),
            (properties::STATUS.to_string(), 0i64.into()),
            (
                properties::OUTPUT_SCRIPT.to_string(),
                ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([1; 20]))
                    .into_bytes()
                    .into(),
            ),
        ]
        .into(),
        ..DocumentV0::default()
    }
    .into()
}

#[test]
fn should_pool_legacy_withdrawals_from_all_three_contract_schemas() {
    let latest = PlatformVersion::latest();
    let v3 = load_system_data_contract(SystemDataContract::Withdrawals, latest).unwrap();
    let v3_type = v3.document_type_for_name(NAME).unwrap();
    for (protocol, stamp) in [
        (13, None),
        (15, Some(2)),
        (latest.protocol_version, Some(3)),
    ] {
        let old_version = PlatformVersion::get(protocol).unwrap();
        let old = load_system_data_contract(SystemDataContract::Withdrawals, old_version).unwrap();
        let old_type = old.document_type_for_name(NAME).unwrap();
        let queued = withdrawal_document(stamp);
        let bytes = queued.serialize(old_type, &old, old_version).unwrap();
        let restored = Document::from_bytes(&bytes, v3_type, latest).unwrap();
        assert_eq!(restored, queued);
        let before = queued
            .try_into_asset_unlock_base_transaction_info(12, PlatformVersion::get(15).unwrap())
            .unwrap();
        let after = restored
            .try_into_asset_unlock_base_transaction_info(12, latest)
            .unwrap();
        assert_eq!(before, after);
    }
}

#[test]
fn should_round_trip_a_registered_withdrawal_and_convert_its_exact_frozen_outputs() {
    let latest = PlatformVersion::latest();
    let contract = load_system_data_contract(SystemDataContract::Withdrawals, latest).unwrap();
    let document_type = contract.document_type_for_name(NAME).unwrap();
    let policy = PayoutPolicy::new(vec![
        PayoutPolicyEntry {
            script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([1; 20])),
            share_bps: 100,
        },
        PayoutPolicyEntry {
            script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([2; 20])),
            share_bps: 9_900,
        },
    ])
    .unwrap();
    let gross = policy.minimum_gross_credits(1, latest).unwrap();
    let payout = policy.calculate_withdrawal(gross, 1, latest).unwrap();
    let net = gross / CREDITS_PER_DUFF - u64::from(payout.core_fee_duffs);
    let mut queued = withdrawal_document(Some(3));
    let policy_commitment = policy.commitment(&queued.owner_id());
    queued.properties_mut().extend([
        (
            properties::KIND.to_string(),
            i64::from(REGISTERED_PAYOUT_KIND).into(),
        ),
        (
            properties::AMOUNT.to_string(),
            i64::try_from(gross).unwrap().into(),
        ),
        (
            properties::POLICY_COMMITMENT.to_string(),
            Value::Bytes32(policy_commitment),
        ),
        (
            properties::CORE_FEE.to_string(),
            i64::from(payout.core_fee_duffs).into(),
        ),
        (
            properties::OUTPUTS.to_string(),
            encode_outputs(&payout.outputs, net).unwrap().into(),
        ),
    ]);

    let bytes = queued.serialize(document_type, &contract, latest).unwrap();
    let restored = Document::from_bytes(&bytes, document_type, latest).unwrap();
    assert_eq!(restored, queued);
    let asset_unlock = restored
        .try_into_asset_unlock_base_transaction_info(42, latest)
        .unwrap();
    assert_eq!(asset_unlock.base_payload.version, 1);
    assert_eq!(asset_unlock.base_payload.index, 42);
    assert_eq!(asset_unlock.base_payload.fee, 222);
    assert_eq!(asset_unlock.output, payout.outputs);

    let mut corrupted = restored;
    corrupted
        .properties_mut()
        .insert(properties::CORE_FEE.to_string(), 223u32.into());
    assert!(corrupted
        .try_into_asset_unlock_base_transaction_info(42, latest)
        .is_err());
    corrupted
        .properties_mut()
        .insert(properties::KIND.to_string(), 2u8.into());
    assert!(corrupted
        .try_into_asset_unlock_base_transaction_info(42, latest)
        .is_err());
}
