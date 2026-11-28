use crate::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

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

        // A config below V3 declares no roles, as a V3 with none does
        let roles = |config: &DataContractConfig| {
            config
                .roles()
                .filter(|roles| !roles.is_empty())
                .cloned()
                .unwrap_or_default()
        };
        if roles(self) != roles(new_config) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::v2::DataContractConfigV2;
    use crate::data_contract::config::v3::{ContractRoleDeclaration, DataContractConfigV3};
    use platform_value::platform_value;
    use std::collections::BTreeMap;

    fn with_roles(names: &[&str]) -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            roles: names
                .iter()
                .map(|name| {
                    (
                        name.to_string(),
                        ContractRoleDeclaration(platform_value!({
                            "type": "deletableDocument",
                            "documentType": "member",
                            "findBy": { "identityId": "." },
                        })),
                    )
                })
                .collect::<BTreeMap<_, _>>(),
            ..DataContractConfigV3::default()
        })
    }

    #[test]
    fn should_accept_an_update_keeping_the_roles() {
        let platform_version = PlatformVersion::latest();
        let contract_id = Identifier::new([1u8; 32]);
        let config = with_roles(&["member"]);
        let result = config.validate_update_v3(&config, contract_id, platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_refuse_adding_removing_or_changing_a_role() {
        let platform_version = PlatformVersion::latest();
        let contract_id = Identifier::new([1u8; 32]);
        let mut changed = with_roles(&["member"]);
        if let DataContractConfig::V3(v3) = &mut changed {
            v3.roles.insert(
                "member".to_string(),
                ContractRoleDeclaration(platform_value!({
                    "type": "deletableDocument",
                    "documentType": "member",
                    "findBy": { "memberId": "." },
                })),
            );
        }
        for (old, new) in [
            (with_roles(&["member"]), with_roles(&["member", "editor"])),
            (with_roles(&["member", "editor"]), with_roles(&["member"])),
            (with_roles(&[]), with_roles(&["member"])),
            (with_roles(&["member"]), changed),
        ] {
            let result = old.validate_update_v3(&new, contract_id, platform_version);
            assert!(!result.is_valid(), "{old:?} -> {new:?}");
        }
    }

    /// A V2 config sent against a stored V3 one is refused, roles or not: it could not carry
    /// them, and taking it would drop them silently.
    #[test]
    fn should_refuse_lowering_a_v3_config_to_v2() {
        let platform_version = PlatformVersion::latest();
        let contract_id = Identifier::new([1u8; 32]);
        let lowered = DataContractConfig::V2(DataContractConfigV2::default());
        for stored in [with_roles(&["member"]), with_roles(&[])] {
            let result = stored.validate_update_v3(&lowered, contract_id, platform_version);
            assert!(!result.is_valid(), "{stored:?}");
        }
    }

    /// A stored V2 config may be sent as a V3 one declaring no roles: nothing it holds is
    /// lost, and no role is added.
    #[test]
    fn should_accept_raising_a_v2_config_to_v3_without_roles() {
        let platform_version = PlatformVersion::latest();
        let contract_id = Identifier::new([1u8; 32]);
        let stored = DataContractConfig::V2(DataContractConfigV2::default());
        let result = stored.validate_update_v3(&with_roles(&[]), contract_id, platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);
        let result =
            stored.validate_update_v3(&with_roles(&["member"]), contract_id, platform_version);
        assert!(!result.is_valid());
    }
}
