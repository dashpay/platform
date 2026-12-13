//! Document permissions generation of the JSON-schema compatibility check.
//!
//! v3 is v2 with a document type's `permissions` frozen as the keywords without a shared rule
//! are (generation 1's `FROZEN_KEYWORDS_WITHOUT_A_SHARED_RULE`): adding, removing or changing
//! one is an incompatible change, each reported at its own path. Without the rule a change
//! under it is still refused, but only the first is reported. Document type `validate_update` 4
//! compares the parsed rules first and refuses a real change; what reaches this rule is an edit
//! the parse reads the same.
//!
//! Only the native schema check admitting `permissions` (`check_document_type_schema` 3) lets a
//! schema hold the keyword, so only a version selecting it selects this generation.
//!
//! Pairing invariant: as generation 2, it leaves the inline objects' `required` lists out of
//! the diff, so only a version whose document type `validate_update` is generation 2 or later
//! may select it.

use super::v1::{validate_schema_compatibility_with_options, LEGACY_OPTIONS, OPTIONS};
use super::v2::without_object_required_lists;
use crate::data_contract::document_type::permissions::PERMISSIONS;
use crate::data_contract::document_type::schema::IncompatibleJsonSchemaOperation;
use crate::data_contract::JsonValue;
use crate::validation::SimpleValidationResult;
use crate::ProtocolError;
use json_schema_compatibility_validator::{Options, KEYWORD_COMPATIBILITY_RULES};
use once_cell::sync::Lazy;
use platform_version::version::PlatformVersion;

/// Generation 1's rules, `permissions` frozen.
static PERMISSIONS_LEGACY_OPTIONS: Lazy<Options> =
    Lazy::new(|| with_permissions_frozen(&LEGACY_OPTIONS));

/// Generation 1's rules for a schema declaring the erasure flag, `permissions` frozen.
static PERMISSIONS_OPTIONS: Lazy<Options> = Lazy::new(|| with_permissions_frozen(&OPTIONS));

/// `options` with `permissions` frozen, as `refersTo` is.
fn with_permissions_frozen(options: &Options) -> Options {
    let mut options = options.clone();
    if let Some(rule) = KEYWORD_COMPATIBILITY_RULES.get("refersTo") {
        options.override_rules.insert(PERMISSIONS, rule.clone());
    }
    options
}

pub(super) fn validate_schema_compatibility_v3(
    original_schema: &JsonValue,
    new_schema: &JsonValue,
    platform_version: &PlatformVersion,
) -> Result<SimpleValidationResult<IncompatibleJsonSchemaOperation>, ProtocolError> {
    let original_schema = without_object_required_lists(original_schema);
    let new_schema = without_object_required_lists(new_schema);
    validate_schema_compatibility_with_options(
        &original_schema,
        &new_schema,
        &PERMISSIONS_LEGACY_OPTIONS,
        &PERMISSIONS_OPTIONS,
        platform_version,
    )
}

#[cfg(all(test, feature = "validation"))]
mod tests {
    use super::super::v1::TOP_LEVEL_VALIDATED_KEYS;
    use super::super::validate_schema_compatibility;
    use super::{PERMISSIONS, PERMISSIONS_LEGACY_OPTIONS, PERMISSIONS_OPTIONS};
    use crate::data_contract::document_type::class_methods::DOCUMENT_SCHEMA_ROOT_KEYS_WITH_PERMISSIONS;
    use crate::data_contract::document_type::property_names::PRIVATE;
    use json_schema_compatibility_validator::KEYWORD_COMPATIBILITY_RULES;
    use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;
    use platform_version::version::{PlatformVersion, PLATFORM_VERSIONS};
    use serde_json::json;

    /// The versions selecting this generation, the mock exercising document permissions
    /// included: no protocol version selects it yet.
    fn selecting() -> Vec<&'static PlatformVersion> {
        PLATFORM_VERSIONS
            .iter()
            .chain([&TEST_PLATFORM_V5])
            .filter(|platform_version| {
                platform_version
                    .dpp
                    .contract_versions
                    .document_type_versions
                    .schema
                    .validate_schema_compatibility
                    == 3
            })
            .collect()
    }

    /// Every key the native schema check admitting `permissions` lets a document schema hold
    /// has a rule here, as generation 1 has one for every key of the check it pairs with:
    /// `$schema`, `private` and the keys validated before the diff need none, for the reasons
    /// generation 1 gives.
    #[test]
    fn should_have_a_rule_for_every_key_the_permission_native_check_admits() {
        let selecting = selecting();
        assert!(!selecting.is_empty(), "no version selects generation 3");
        for platform_version in selecting {
            assert_eq!(
                platform_version
                    .dpp
                    .contract_versions
                    .document_type_versions
                    .schema
                    .check_document_type_schema,
                3,
                "protocol version {}: generation 3 pairs with the native check admitting \
                 permissions",
                platform_version.protocol_version
            );
            assert!(
                platform_version
                    .dpp
                    .validation
                    .document_type
                    .validate_update
                    >= 2,
                "protocol version {}: generation 3 leaves the objects' required lists to \
                 validate_update 2 and later",
                platform_version.protocol_version
            );
        }
        // The rules for a schema without the erasure flag freeze `permissions` too
        assert!(PERMISSIONS_LEGACY_OPTIONS
            .override_rules
            .contains_key(PERMISSIONS));
        for keyword in DOCUMENT_SCHEMA_ROOT_KEYS_WITH_PERMISSIONS {
            if keyword == "$schema"
                || keyword == PRIVATE
                || TOP_LEVEL_VALIDATED_KEYS.contains(&keyword)
            {
                continue;
            }
            assert!(
                PERMISSIONS_OPTIONS.override_rules.contains_key(keyword)
                    || KEYWORD_COMPATIBILITY_RULES.contains_key(keyword),
                "top-level keyword {keyword} has no rule"
            );
        }
    }

    /// A schema holding `permissions` whose two rules both change: generation 3 reports each
    /// change at its own path, where generation 2, which has no rule for the keyword, reports
    /// the first alone.
    #[test]
    fn should_report_every_change_under_permissions_at_its_own_path() {
        let schema = |first: &str, second: &str| {
            json!({
                "type": "object",
                "properties": { "name": { "type": "string", "maxLength": 32, "position": 0 } },
                "additionalProperties": false,
                "permissions": {
                    "first": { "roles": first, "actions": ["delete"] },
                    "second": { "roles": second, "actions": ["delete"] }
                }
            })
        };
        let original = schema("$owner", "$owner");
        let changed = schema("$contractOwner", "$contractOwner");
        let v3 = validate_schema_compatibility(&original, &changed, &TEST_PLATFORM_V5)
            .expect("the diff runs");
        let paths: Vec<&str> = v3.errors.iter().map(|error| error.path.as_str()).collect();
        assert!(
            paths
                .iter()
                .any(|path| path.starts_with("/permissions/first"))
                && paths
                    .iter()
                    .any(|path| path.starts_with("/permissions/second")),
            "{paths:?}"
        );
        let v2 = validate_schema_compatibility(&original, &changed, PlatformVersion::latest())
            .expect("the diff runs");
        assert_eq!(v2.errors.len(), 1, "{:?}", v2.errors);
        // An unchanged `permissions` is no change
        assert!(
            validate_schema_compatibility(&original, &original, &TEST_PLATFORM_V5)
                .expect("the diff runs")
                .is_valid()
        );
    }
}
