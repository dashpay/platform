//! Generation 4 of document type update validation checks what stored documents can add
//! ([`stored_documents`]) and what the type's permission rules cover after generation 3.
//!
//! A type's permissions are frozen: an update can neither add, remove nor change a rule, nor
//! give `permissions` to a type that has none or take them from one that has. Generation 3
//! runs first, so a change to the keyword reaches the schema differ for a type held as its
//! schema, which reports every change at its own path, and the comparison of the definitions
//! for a type held as its definition, which reports it at the keyword: both freeze
//! `permissions` as declared, a respelling the parse reads the same included. The parsed
//! rules, with the roles they name, are compared after it, for a type held as its schema or as
//! its definition alike, so that no change the earlier rules do not see (a role whose
//! declaration parses differently) passes either.
//!
//! Since the rules are frozen, what the update requires of a document has to be covered by the
//! rules as they are ([`required_coverage`]): an update adding a required property no rule
//! covers would leave a type nobody can write.

mod required_coverage;
mod stored_documents;

use crate::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DocumentTypeRef<'_> {
    #[inline(always)]
    pub(super) fn validate_update_v4(
        &self,
        new_document_type: DocumentTypeRef,
        new_contract_version: u32,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result =
            self.validate_update_v3(new_document_type, new_contract_version, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }
        if self.permissions() != new_document_type.permissions() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DocumentTypeUpdateError::new(
                    self.data_contract_id(),
                    self.name(),
                    "document type can not change its permissions: its rules and the roles \
                     they name are fixed when it is created",
                )
                .into(),
            ));
        }
        Ok(self.validate_added_requirements_covered(new_document_type))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::DocumentType;
    use crate::data_contract::DataContract;
    use crate::tests::fixtures::document_permissions::club;

    /// The club's `event` type, parsed at the latest protocol version.
    fn event() -> DocumentType {
        event_of(club())
    }

    /// The `event` type of the club `contract`, parsed at the latest protocol version.
    fn event_of(contract: serde_json::Value) -> DocumentType {
        let value = platform_value::to_value(contract).expect("the club converts");
        let contract = DataContract::from_value(value, true, PlatformVersion::latest())
            .expect("the club registers");
        contract
            .document_type_cloned_for_name("event")
            .expect("the event type")
    }

    /// The parsed rules decide on their own: two types whose schemas are the same but whose
    /// parsed permissions differ are refused by this generation, which generation 3 admits.
    #[test]
    fn should_refuse_a_change_of_the_parsed_permissions_the_schema_does_not_show() {
        let stored = event();
        let mut changed = stored.clone();
        let DocumentType::V2(v2) = &mut changed else {
            panic!("the latest protocol version parses a type V2");
        };
        let permissions = v2
            .permissions
            .as_mut()
            .expect("the event type has permissions");
        permissions.rules.remove("adminsCancel");
        assert_eq!(stored.schema(), changed.schema());

        let result = stored
            .as_ref()
            .validate_update_v3(changed.as_ref(), 2, PlatformVersion::latest())
            .expect("generation 3 judges the update");
        assert!(
            result.is_valid(),
            "generation 3 sees no change: {:?}",
            result.errors
        );

        let result = stored
            .as_ref()
            .validate_update_v4(changed.as_ref(), 2, PlatformVersion::latest())
            .expect("generation 4 judges the update");
        assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
        assert_eq!(result.errors[0].code(), 40212, "{:?}", result.errors);
        assert!(
            result.errors[0]
                .to_string()
                .contains("document type can not change its permissions"),
            "{:?}",
            result.errors
        );

        let result = stored
            .as_ref()
            .validate_update_v4(stored.as_ref(), 2, PlatformVersion::latest())
            .expect("generation 4 judges the update");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A type gains or loses `permissions` in no update, whatever form it is held in: as its
    /// schema the keyword's change is refused at its path, as its definition by the comparison of
    /// definitions, each with one error naming the keyword.
    #[test]
    fn should_refuse_adding_or_removing_permissions_on_a_type_held_as_its_definition() {
        let mut without_permissions = club();
        without_permissions["documentSchemas"]["event"]
            .as_object_mut()
            .expect("the event schema is an object")
            .remove("permissions");
        let with = event();
        let without = event_of(without_permissions);
        assert!(without.as_ref().permissions().is_none());
        let held = |document_type: &DocumentType| {
            document_type
                .holding_its_definition(PlatformVersion::latest())
                .expect("the event type reads as its definition")
        };
        for (stored, changed, change) in [(&without, &with, "added"), (&with, &without, "removed")]
        {
            for (stored, changed, form) in [
                (stored.clone(), changed.clone(), "schema"),
                (held(stored), held(changed), "definition"),
            ] {
                let result = stored
                    .as_ref()
                    .validate_update_v4(changed.as_ref(), 2, PlatformVersion::latest())
                    .expect("generation 4 judges the update");
                assert_eq!(
                    result.errors.len(),
                    1,
                    "{change} as {form}: {:?}",
                    result.errors
                );
                assert!(
                    result.errors[0].to_string().contains("permissions"),
                    "{change} as {form}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// The declared rules are frozen whatever form a type is held in: a subject respelled as
    /// a list of one (`"@admin"` as `["@admin"]`) parses as the same rule, and an update
    /// making that edit is refused for a type held as its definition as it is for one held
    /// as its schema.
    #[test]
    fn should_refuse_a_respelled_permission_subject_whether_held_as_schema_or_definition() {
        let mut respelled = club();
        respelled["documentSchemas"]["event"]["permissions"]["adminsCancel"]["roles"] =
            serde_json::json!(["@admin"]);
        let stored = event();
        let changed = event_of(respelled);
        assert_eq!(
            stored.as_ref().permissions(),
            changed.as_ref().permissions(),
            "the two spellings parse as the same rule"
        );

        let result = stored
            .as_ref()
            .validate_update_v4(changed.as_ref(), 2, PlatformVersion::latest())
            .expect("generation 4 judges the update");
        assert!(!result.is_valid(), "held as schemas: refused");

        let held = |document_type: &DocumentType| {
            document_type
                .holding_its_definition(PlatformVersion::latest())
                .expect("the event type reads as its definition")
        };
        let (stored, changed) = (held(&stored), held(&changed));
        assert!(stored.as_ref().definition().is_some());
        let result = stored
            .as_ref()
            .validate_update_v4(changed.as_ref(), 2, PlatformVersion::latest())
            .expect("generation 4 judges the update");
        assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
        assert!(
            result.errors[0].to_string().contains("permissions"),
            "held as definitions: refused at the keyword, {:?}",
            result.errors
        );
    }
}
