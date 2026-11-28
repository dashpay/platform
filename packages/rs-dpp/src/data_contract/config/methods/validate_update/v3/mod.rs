use crate::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::parsed_role_declaration;
use crate::data_contract::document_type::DocumentPropertyReferenceTarget;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl DataContractConfig {
    /// Generation 3: generation 2, whose moderation rules keep a contract from leaving
    /// moderation while it keeps a list or elects its moderators, plus the shared roles. The
    /// roles are fixed when the contract is created: an update can neither add, remove nor
    /// change one, since the permission rules naming them were judged against them. An update
    /// also never sends a config of a lower version than the stored one, which could not carry
    /// what the stored one holds; a V2 config sent against a stored V3 would otherwise drop its
    /// roles. Who holds a role stays dynamic, through the documents it finds.
    #[inline(always)]
    pub(super) fn validate_update_v3(
        &self,
        new_config: &DataContractConfig,
        contract_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        if new_config.version() < self.version() {
            return SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    contract_id,
                    format!(
                        "contract can not lower its config from version {} to version {}",
                        self.version(),
                        new_config.version()
                    ),
                )
                .into(),
            );
        }

        let v2_result = self.validate_update_v2(new_config, contract_id, platform_version);
        if !v2_result.is_valid() {
            return v2_result;
        }

        // A config below V3 declares no roles, as a V3 with none does. Each role is compared as
        // the role grammar reads it, so the same declaration written in another key order is
        // the same role; one the grammar refuses is compared as written
        if parsed_roles(self, platform_version) != parsed_roles(new_config, platform_version) {
            return SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    contract_id,
                    "contract can not add, remove or change a shared role after it is created",
                )
                .into(),
            );
        }
        SimpleConsensusValidationResult::new()
    }
}

/// The roles `config` declares, by name, each as the role grammar reads it, or as written when
/// the grammar refuses it.
fn parsed_roles<'a>(
    config: &'a DataContractConfig,
    platform_version: &PlatformVersion,
) -> BTreeMap<&'a String, Result<DocumentPropertyReferenceTarget, &'a Value>> {
    config
        .roles()
        .into_iter()
        .flatten()
        .map(|(name, declaration)| {
            let parsed =
                parsed_role_declaration(&declaration.0, platform_version).ok_or(&declaration.0);
            (name, parsed)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::config::v2::DataContractConfigV2;
    use crate::data_contract::config::v3::{ContractRoleDeclaration, DataContractConfigV3};
    use platform_value::platform_value;
    use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;

    fn member_by_identity() -> Value {
        platform_value!({
            "type": "deletableDocument",
            "documentType": "member",
            "findBy": { "identityId": "." },
        })
    }

    fn with_declared(roles: Vec<(&str, Value)>) -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            roles: roles
                .into_iter()
                .map(|(name, declaration)| (name.to_string(), ContractRoleDeclaration(declaration)))
                .collect(),
            ..DataContractConfigV3::default()
        })
    }

    fn with_roles(names: &[&str]) -> DataContractConfig {
        with_declared(
            names
                .iter()
                .map(|name| (*name, member_by_identity()))
                .collect(),
        )
    }

    /// The one error a refused update gives: 40002, with `clause` in its message.
    fn assert_refused(result: SimpleConsensusValidationResult, clause: &str) {
        assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
        let error = &result.errors[0];
        assert_eq!(error.code(), 40002, "{error:?}");
        assert!(error.to_string().contains(clause), "{error}");
    }

    const ROLE_CHANGE: &str = "can not add, remove or change a shared role";

    #[test]
    fn should_accept_an_update_keeping_the_roles() {
        let contract_id = Identifier::new([1u8; 32]);
        let config = with_roles(&["member"]);
        let result = config.validate_update_v3(&config, contract_id, &TEST_PLATFORM_V5);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// The same roles, each declaration written with its keys in another order, are the
    /// same roles.
    #[test]
    fn should_accept_the_same_roles_written_in_another_key_order() {
        let contract_id = Identifier::new([1u8; 32]);
        let stored = with_roles(&["member"]);
        let reordered = with_declared(vec![(
            "member",
            platform_value!({
                "findBy": { "identityId": "." },
                "documentType": "member",
                "type": "deletableDocument",
            }),
        )]);
        assert_ne!(stored, reordered, "the declarations differ as written");
        let result = stored.validate_update_v3(&reordered, contract_id, &TEST_PLATFORM_V5);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_refuse_adding_removing_or_changing_a_role() {
        let contract_id = Identifier::new([1u8; 32]);
        let changed = with_declared(vec![(
            "member",
            platform_value!({
                "type": "deletableDocument",
                "documentType": "member",
                "findBy": { "memberId": "." },
            }),
        )]);
        for (old, new) in [
            (with_roles(&["member"]), with_roles(&["member", "editor"])),
            (with_roles(&["member", "editor"]), with_roles(&["member"])),
            (with_roles(&[]), with_roles(&["member"])),
            (with_roles(&["member"]), changed),
        ] {
            assert_refused(
                old.validate_update_v3(&new, contract_id, &TEST_PLATFORM_V5),
                ROLE_CHANGE,
            );
        }
    }

    /// A V2 config sent against a stored V3 one is refused, roles or not: it could not carry
    /// them, and taking it would drop them silently.
    #[test]
    fn should_refuse_lowering_a_v3_config_to_v2() {
        let contract_id = Identifier::new([1u8; 32]);
        let lowered = DataContractConfig::V2(DataContractConfigV2::default());
        for stored in [with_roles(&["member"]), with_roles(&[])] {
            assert_refused(
                stored.validate_update_v3(&lowered, contract_id, &TEST_PLATFORM_V5),
                "can not lower its config from version 3 to version 2",
            );
        }
    }

    /// A stored V2 config may be sent as a V3 one declaring no roles: nothing it holds is
    /// lost, and no role is added.
    #[test]
    fn should_accept_raising_a_v2_config_to_v3_without_roles() {
        let contract_id = Identifier::new([1u8; 32]);
        let stored = DataContractConfig::V2(DataContractConfigV2::default());
        let result = stored.validate_update_v3(&with_roles(&[]), contract_id, &TEST_PLATFORM_V5);
        assert!(result.is_valid(), "{:?}", result.errors);
        assert_refused(
            stored.validate_update_v3(&with_roles(&["member"]), contract_id, &TEST_PLATFORM_V5),
            ROLE_CHANGE,
        );
    }
}
