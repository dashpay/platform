//! Who may do what on a document type, read-only ([`DocumentTypeAccess`]).
//!
//! dpp derives the view; the SDK resolves the protocol version it is derived at, the one the
//! SDK runs, so a caller names only the contract and the type.

pub use dpp::data_contract::document_type::access::{
    AccessRole, AccessRule, AccessRulesSource, DocumentTypeAccess, KeywordWithoutRules,
    ModeratorAbilities, WriterRead, WriterReadKeyword, WriterReferenceKeyword,
};

use crate::platform::DataContract;
use crate::{Error, Sdk};

impl Sdk {
    /// Who may do what on `contract`'s document type `document_type_name`: its rules (the
    /// declared ones, or for a type without `permissions` the ones its shortcut keywords
    /// mean), the roles they name, the shortcut keywords no rule says, the data keywords that
    /// read the writer, and its moderator abilities. A shortcut type's roles are derived with
    /// the role grammar of the protocol version the SDK runs; one without document permissions
    /// derives none. Reads nothing from the network, and decides no action: whether an identity
    /// holds a role, or a `when` reading a total holds, is read from state by Platform.
    pub fn document_type_access(
        &self,
        contract: &DataContract,
        document_type_name: &str,
    ) -> Result<DocumentTypeAccess, Error> {
        Ok(DocumentTypeAccess::of(
            contract,
            document_type_name,
            self.version(),
        )?)
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use crate::SdkBuilder;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::data_contract::document_type::access::{AccessRulesSource, WriterReferenceKeyword};
    use dpp::data_contract::DataContract;
    use dpp::tests::fixtures::document_permissions::contract_json;
    use dpp::version::PlatformVersion;
    use serde_json::json;

    /// A post only someone with a profile writes (`ownerRefersTo` in membership form).
    fn posts_with_profiles() -> DataContract {
        let schemas = json!({
            "profile": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byOwner", "properties": [{ "$ownerId": "asc" }], "unique": true }],
                "properties": { "name": { "type": "string", "maxLength": 32, "position": 0 } },
                "additionalProperties": false
            },
            "post": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "ownerRefersTo": {
                    "type": "deletableDocument",
                    "documentType": "profile",
                    "findBy": { "$ownerId": "." }
                },
                "properties": { "text": { "type": "string", "maxLength": 280, "position": 0 } },
                "required": ["text"],
                "additionalProperties": false
            }
        });
        DataContract::from_json(
            contract_json(json!({}), serde_json::Value::Null, schemas),
            true,
            PlatformVersion::latest(),
        )
        .expect("the contract registers")
    }

    /// The view is derived at the protocol version the SDK runs: from protocol version 16 the
    /// membership becomes a role; before it, no role stands for it.
    #[test]
    fn should_derive_the_view_at_the_sdks_protocol_version() {
        let contract = posts_with_profiles();

        let latest = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK");
        let access = latest
            .document_type_access(&contract, "post")
            .expect("the access view");
        assert_eq!(access.source, AccessRulesSource::Shortcuts);
        assert_eq!(
            access.roles["ownerRefersTo"].stands_for,
            Some(WriterReferenceKeyword::OwnerRefersTo)
        );

        let before_permissions = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).expect("protocol version 15"))
            .build()
            .expect("a mock SDK");
        let access = before_permissions
            .document_type_access(&contract, "post")
            .expect("the access view");
        assert!(access.roles.is_empty());
        assert_eq!(access.without_rule_equivalent.len(), 1);

        assert!(latest.document_type_access(&contract, "missing").is_err());
    }
}
