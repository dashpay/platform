use crate::data_contract::document_type::methods::DocumentTypeBasicMethods;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::document::errors::DocumentError;
use crate::document::property_names::PRICE;
use crate::document::{Document, DocumentV0Getters};
use crate::prelude::IdentityNonce;
use crate::state_transition::batch_transition::batched_transition::document_replace_transition::DocumentReplaceTransitionV0;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::ProtocolError;
use platform_version::version::{FeatureVersion, PlatformVersion};

impl DocumentReplaceTransitionV0 {
    pub(crate) fn from_document(
        document: Document,
        document_type: DocumentTypeRef,
        token_payment_info: Option<TokenPaymentInfo>,
        identity_contract_nonce: IdentityNonce,
        platform_version: &PlatformVersion,
        base_feature_version: Option<FeatureVersion>,
    ) -> Result<Self, ProtocolError> {
        // The transition carries every `generatedFrom` property as the platform generates
        // it from the document's params, replacing a value the document holds: a document
        // fetched and edited still holds the one generated from its old params, which the
        // platform refuses. Inert before protocol version 14: the
        // `fill_generated_properties` slot is `None` there and leaves the document as it is.
        let mut document = document;
        document_type
            .regenerate_generated_properties(document.properties_mut(), platform_version)?;
        // A fetched listed document holds its price among its properties: the stored listing,
        // not data a replace writes. On a type with permissions the replace keeps or drops the
        // listing by its rules, so the price is left out of what it writes
        if document_type.permissions().is_some() {
            document.properties_mut().remove(PRICE);
        }
        Ok(DocumentReplaceTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &document,
                document_type,
                token_payment_info,
                identity_contract_nonce,
                platform_version,
                base_feature_version,
            )?,
            revision: document.revision().ok_or_else(|| {
                ProtocolError::Document(Box::new(DocumentError::DocumentNoRevisionError {
                    document: Box::new(document.clone()),
                }))
            })?,
            data: document.properties_consumed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::DataContract;
    use crate::document::DocumentV0;
    use crate::tests::fixtures::document_permissions::contract_json;
    use platform_value::{Identifier, Value};
    use serde_json::json;
    use std::collections::BTreeMap;

    /// A listed document fetched and edited holds its price among its properties: the stored
    /// listing, not data a replace writes. On a type with permissions, whose rules decide whether
    /// a replace keeps or drops the listing, the replace leaves it out; on a type without, the
    /// replace carries the document's properties as they are.
    #[test]
    fn should_leave_a_stored_listing_price_out_of_a_replace_on_a_type_with_permissions() {
        let platform_version = PlatformVersion::latest();
        let item = |permissions: serde_json::Value| {
            let mut item = json!({
                "type": "object",
                "documentsMutable": true,
                "tradeMode": 1,
                "properties": { "name": { "type": "string", "maxLength": 50, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false
            });
            if !permissions.is_null() {
                item["permissions"] = permissions;
            }
            item
        };
        let contract = DataContract::from_value(
            contract_json(
                json!({}),
                serde_json::Value::Null,
                json!({
                    "guarded": item(json!({
                        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
                    })),
                    "plain": item(serde_json::Value::Null)
                }),
            )
            .into(),
            true,
            platform_version,
        )
        .expect("the contract registers");
        let listed = Document::V0(DocumentV0 {
            id: Identifier::new([1; 32]),
            owner_id: Identifier::new([2; 32]),
            properties: BTreeMap::from([
                ("name".to_string(), Value::Text("Lamp".to_string())),
                (PRICE.to_string(), Value::U64(500)),
            ]),
            revision: Some(2),
            ..Default::default()
        });
        let data_of = |type_name: &str| {
            DocumentReplaceTransitionV0::from_document(
                listed.clone(),
                contract
                    .document_type_for_name(type_name)
                    .expect("the type"),
                None,
                1,
                platform_version,
                None,
            )
            .expect("the replace builds")
            .data
        };
        let guarded = data_of("guarded");
        assert!(!guarded.contains_key(PRICE), "{guarded:?}");
        assert_eq!(guarded.get("name"), Some(&Value::Text("Lamp".to_string())));
        assert_eq!(data_of("plain").get(PRICE), Some(&Value::U64(500)));
    }
}
