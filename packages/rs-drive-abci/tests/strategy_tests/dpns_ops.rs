//! The operations that register a DPNS name, shared by the strategy tests that contest one.

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::random_document::{
    DocumentFieldFillSize, DocumentFieldFillType,
};
use dpp::data_contract::DataContract;
use dpp::platform_value::{Identifier, Value};
use dpp::util::strings::convert_to_homograph_safe_chars;
use dpp::version::PlatformVersion;
use drive_abci::test::helpers::dpns::dpns_preorder_properties;
use std::collections::BTreeMap;
use strategy_tests::operations::{DocumentAction, DocumentOp};

/// The `preorder` op of `owner_id` for `label` under `dash` salted with `salt`, hashed as
/// the DPNS contract of `platform_version` declares, and the `domain` op revealing it. From protocol version 15 a domain must reveal its owner's
/// preorder made in an earlier block, so the preorder op runs in a block before the domain op.
pub(crate) fn dpns_preorder_and_domain_ops(
    dpns_contract: &DataContract,
    owner_id: Identifier,
    label: &str,
    salt: [u8; 32],
    platform_version: &PlatformVersion,
) -> (DocumentOp, DocumentOp) {
    let normalized_label = convert_to_homograph_safe_chars(label);
    let domain_values: BTreeMap<String, Value> = BTreeMap::from([
        ("label".into(), label.into()),
        ("normalizedLabel".into(), normalized_label.clone().into()),
        ("parentDomainName".into(), "dash".into()),
        ("normalizedParentDomainName".into(), "dash".into()),
        ("preorderSalt".into(), salt.into()),
        (
            "records".into(),
            BTreeMap::from([("identity", Value::from(owner_id))]).into(),
        ),
    ]);
    let preorder_values: BTreeMap<String, Value> =
        dpns_preorder_properties(owner_id, &salt, &normalized_label, "dash", platform_version)
            .into_iter()
            .collect();

    let preorder_op = DocumentOp {
        contract: dpns_contract.clone(),
        action: DocumentAction::DocumentActionInsertSpecific(
            preorder_values,
            Some(owner_id),
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
        ),
        document_type: dpns_contract
            .document_type_for_name("preorder")
            .expect("expected the preorder document type")
            .to_owned_document_type(),
    };

    let domain_op = DocumentOp {
        contract: dpns_contract.clone(),
        action: DocumentAction::DocumentActionInsertSpecific(
            domain_values,
            Some(owner_id),
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
        ),
        document_type: dpns_contract
            .document_type_for_name("domain")
            .expect("expected the domain document type")
            .to_owned_document_type(),
    };

    (preorder_op, domain_op)
}
