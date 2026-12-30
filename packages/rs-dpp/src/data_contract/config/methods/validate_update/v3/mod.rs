use crate::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::Identifier;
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
    ///
    /// Fee shares are declared once: when the contract is created, or by one update to a
    /// contract that declares none. An update can neither change nor remove a declaration the
    /// contract holds, since the shares it handed out are held and traded from then on. The
    /// declaration is compared as written, so its allocations in another order are a changed
    /// declaration. Whether a declaration an update adds keeps its own rules is judged where
    /// the contract is validated ([`ContractFeeShares::validate`]), not here.
    ///
    /// [`ContractFeeShares::validate`]: crate::data_contract::config::fee_shares::ContractFeeShares::validate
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

        // A config below V3 declares no roles, as a V3 with none does. A role is held as declared,
        // in the typed reference grammar: one field per keyword, so the order its keywords are
        // written in is no part of it, while the entries of its findBy and where keep the order
        // they are written in, as every map of names in the grammar does. A role resent with them
        // in another order is a changed role
        let no_roles = BTreeMap::new();
        if self.roles().unwrap_or(&no_roles) != new_config.roles().unwrap_or(&no_roles) {
            return SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    contract_id,
                    "contract can not add, remove or change a shared role after it is created",
                )
                .into(),
            );
        }

        if let Some(stored) = self.fee_shares() {
            if new_config.fee_shares() != Some(stored) {
                return SimpleConsensusValidationResult::new_with_error(
                    DataContractConfigUpdateError::new(
                        contract_id,
                        "contract can not change or remove its fee shares once they are declared",
                    )
                    .into(),
                );
            }
        }
        SimpleConsensusValidationResult::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, ContractFeeShares, FeeShareReleaseRule, GradualFeeShareRelease,
    };
    use crate::data_contract::config::role::ContractRole;
    use crate::data_contract::config::v2::DataContractConfigV2;
    use crate::data_contract::config::v3::DataContractConfigV3;
    use platform_value::{platform_value, Value};

    fn member_by_identity() -> Value {
        platform_value!({
            "$formatVersion": "0",
            "documentType": "member",
            "findBy": { "identityId": "$actorId" },
        })
    }

    fn with_declared(roles: Vec<(&str, Value)>) -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            roles: roles
                .into_iter()
                .map(|(name, declaration)| {
                    let role = platform_value::from_value::<ContractRole>(declaration)
                        .expect("the role reads");
                    (name.to_string(), role)
                })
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
        let result = config.validate_update_v3(&config, contract_id, PlatformVersion::latest());
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// The same roles, each declaration written with its keywords in another order and its
    /// integers in another type, are the same roles: the typed grammar holds one field per
    /// keyword and one integer per value.
    #[test]
    fn should_accept_the_same_roles_written_with_their_keywords_in_another_order() {
        let contract_id = Identifier::new([1u8; 32]);
        let written = |rank: Value| {
            platform_value!({
                "$formatVersion": "0",
                "documentType": "member",
                "findBy": { "identityId": "$actorId" },
                "where": { "rank": { "greaterThan": { "const": rank } } },
            })
        };
        let stored = with_declared(vec![("member", written(Value::U64(2)))]);
        let reordered = with_declared(vec![(
            "member",
            platform_value!({
                "where": { "rank": { "greaterThan": { "const": Value::I8(2) } } },
                "findBy": { "identityId": "$actorId" },
                "documentType": "member",
                "$formatVersion": "0",
            }),
        )]);
        assert_eq!(stored, reordered);
        let result = stored.validate_update_v3(&reordered, contract_id, PlatformVersion::latest());
        assert!(result.is_valid(), "{:?}", result.errors);
        let changed = with_declared(vec![("member", written(Value::U64(3)))]);
        assert_refused(
            stored.validate_update_v3(&changed, contract_id, PlatformVersion::latest()),
            ROLE_CHANGE,
        );
    }

    /// A role is frozen as written: its findBy or where entries resent in another order are a
    /// changed role, as the order of every map of names is part of a definition.
    #[test]
    fn should_refuse_a_role_resent_with_its_entries_in_another_order() {
        let contract_id = Identifier::new([1u8; 32]);
        let team_member = |find_by: Value, where_entries: Value| {
            with_declared(vec![(
                "teamMember",
                platform_value!({
                    "$formatVersion": "0",
                    "documentType": "membership",
                    "findBy": find_by,
                    "where": where_entries,
                }),
            )])
        };
        let stored = team_member(
            platform_value!({ "teamId": "teamId", "memberId": "$actorId" }),
            platform_value!({ "active": { "const": true }, "level": { "const": 2 } }),
        );
        for changed in [
            team_member(
                platform_value!({ "memberId": "$actorId", "teamId": "teamId" }),
                platform_value!({ "active": { "const": true }, "level": { "const": 2 } }),
            ),
            team_member(
                platform_value!({ "teamId": "teamId", "memberId": "$actorId" }),
                platform_value!({ "level": { "const": 2 }, "active": { "const": true } }),
            ),
        ] {
            assert_refused(
                stored.validate_update_v3(&changed, contract_id, PlatformVersion::latest()),
                ROLE_CHANGE,
            );
        }
    }

    #[test]
    fn should_refuse_adding_removing_or_changing_a_role() {
        let contract_id = Identifier::new([1u8; 32]);
        let changed = with_declared(vec![(
            "member",
            platform_value!({
                "$formatVersion": "0",
                "documentType": "member",
                "findBy": { "memberId": "$actorId" },
            }),
        )]);
        for (old, new) in [
            (with_roles(&["member"]), with_roles(&["member", "editor"])),
            (with_roles(&["member", "editor"]), with_roles(&["member"])),
            (with_roles(&[]), with_roles(&["member"])),
            (with_roles(&["member"]), changed),
        ] {
            assert_refused(
                old.validate_update_v3(&new, contract_id, PlatformVersion::latest()),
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
                stored.validate_update_v3(&lowered, contract_id, PlatformVersion::latest()),
                "can not lower its config from version 3 to version 2",
            );
        }
    }

    /// A config version is never lowered: generation 3 refuses every update sending a config
    /// of a lower version than the stored one, V3 to V2 as V2 to V1 and every lower pair, roles
    /// or not, through the dispatch of the version selecting it.
    #[test]
    fn should_refuse_every_lowering_of_the_config_version() {
        use crate::data_contract::config::v0::DataContractConfigV0;
        use crate::data_contract::config::v1::DataContractConfigV1;
        assert_eq!(
            PlatformVersion::latest()
                .dpp
                .validation
                .data_contract
                .validate_config_update,
            3
        );
        let contract_id = Identifier::new([1u8; 32]);
        let configs = [
            DataContractConfig::V0(DataContractConfigV0::default()),
            DataContractConfig::V1(DataContractConfigV1::default()),
            DataContractConfig::V2(DataContractConfigV2::default()),
            with_roles(&[]),
        ];
        let mut lowerings = 0;
        for stored in &configs {
            for sent in &configs {
                if sent.version() >= stored.version() {
                    continue;
                }
                lowerings += 1;
                let result = stored
                    .validate_update(sent, contract_id, PlatformVersion::latest())
                    .expect("the version selects a generation");
                assert_refused(
                    result,
                    &format!(
                        "can not lower its config from version {} to version {}",
                        stored.version(),
                        sent.version()
                    ),
                );
            }
        }
        assert_eq!(lowerings, 6);
    }

    /// Generation 2, which the shipped protocol versions select, is unchanged: it admits a stored
    /// V2 config without moderation resent as a V1, which generation 3 refuses.
    #[test]
    fn should_keep_admitting_a_v2_config_resent_as_v1_in_generation_2() {
        use crate::data_contract::config::v1::DataContractConfigV1;
        let contract_id = Identifier::new([1u8; 32]);
        let stored = DataContractConfig::V2(DataContractConfigV2::default());
        let sent = DataContractConfig::V1(DataContractConfigV1::default());
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            assert_eq!(
                platform_version
                    .dpp
                    .validation
                    .data_contract
                    .validate_config_update,
                2,
                "protocol version {protocol_version}"
            );
            let result = stored
                .validate_update(&sent, contract_id, platform_version)
                .expect("the version selects a generation");
            assert!(
                result.is_valid(),
                "protocol version {protocol_version}: {:?}",
                result.errors
            );
        }
        assert_refused(
            stored.validate_update_v3(&sent, contract_id, PlatformVersion::latest()),
            "can not lower its config from version 2 to version 1",
        );
    }

    /// A stored V2 config may be sent as a V3 one declaring no roles: nothing it holds is
    /// lost, and no role is added.
    #[test]
    fn should_accept_raising_a_v2_config_to_v3_without_roles() {
        let contract_id = Identifier::new([1u8; 32]);
        let stored = DataContractConfig::V2(DataContractConfigV2::default());
        let result =
            stored.validate_update_v3(&with_roles(&[]), contract_id, PlatformVersion::latest());
        assert!(result.is_valid(), "{:?}", result.errors);
        assert_refused(
            stored.validate_update_v3(
                &with_roles(&["member"]),
                contract_id,
                PlatformVersion::latest(),
            ),
            ROLE_CHANGE,
        );
    }

    const FEE_SHARES_CHANGE: &str = "can not change or remove its fee shares";

    fn allocation(identity: u8, shares: u32) -> ContractFeeShareAllocation {
        ContractFeeShareAllocation {
            identity: Identifier::new([identity; 32]),
            shares,
            release: None,
        }
    }

    fn with_fee_shares(
        total: u32,
        locked_until: Option<u64>,
        allocations: Vec<ContractFeeShareAllocation>,
    ) -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            fee_shares: Some(ContractFeeShares::V0(ContractFeeSharesV0 {
                total,
                locked_until,
                allocations,
            })),
            ..DataContractConfigV3::default()
        })
    }

    fn sixty_forty() -> DataContractConfig {
        with_fee_shares(100, None, vec![allocation(1, 60), allocation(2, 40)])
    }

    /// Fee shares may be added once: by an update to a contract that declares none, whether
    /// its stored config is a V3 or a V2.
    #[test]
    fn should_accept_adding_fee_shares_to_a_contract_declaring_none() {
        let contract_id = Identifier::new([1u8; 32]);
        for stored in [
            with_roles(&[]),
            DataContractConfig::V2(DataContractConfigV2::default()),
        ] {
            let result =
                stored.validate_update_v3(&sixty_forty(), contract_id, PlatformVersion::latest());
            assert!(result.is_valid(), "{:?}", result.errors);
        }
    }

    #[test]
    fn should_accept_an_update_keeping_the_fee_shares() {
        let contract_id = Identifier::new([1u8; 32]);
        let stored = sixty_forty();
        let result =
            stored.validate_update_v3(&sixty_forty(), contract_id, PlatformVersion::latest());
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// Once declared, fee shares are never changed: not their total, not who gets what, not a
    /// release rule or the contract-wide lock, and not the order the allocations are written
    /// in.
    #[test]
    fn should_refuse_changing_declared_fee_shares() {
        let contract_id = Identifier::new([1u8; 32]);
        let mut releasing = allocation(2, 40);
        releasing.release = Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
            start: 1,
            first_release: 2,
            end: 3,
        }));
        for changed in [
            with_fee_shares(200, None, vec![allocation(1, 120), allocation(2, 80)]),
            with_fee_shares(100, None, vec![allocation(1, 50), allocation(2, 50)]),
            with_fee_shares(100, None, vec![allocation(1, 60), allocation(3, 40)]),
            with_fee_shares(100, None, vec![allocation(1, 60), releasing]),
            with_fee_shares(100, Some(5), vec![allocation(1, 60), allocation(2, 40)]),
            with_fee_shares(100, None, vec![allocation(2, 40), allocation(1, 60)]),
            with_fee_shares(
                100,
                None,
                vec![allocation(1, 60), allocation(2, 30), allocation(3, 10)],
            ),
        ] {
            assert_refused(
                sixty_forty().validate_update_v3(&changed, contract_id, PlatformVersion::latest()),
                FEE_SHARES_CHANGE,
            );
        }
    }

    /// Once declared, fee shares are never removed: an update sending a config without them is
    /// refused.
    #[test]
    fn should_refuse_removing_declared_fee_shares() {
        let contract_id = Identifier::new([1u8; 32]);
        assert_refused(
            sixty_forty().validate_update_v3(
                &with_roles(&[]),
                contract_id,
                PlatformVersion::latest(),
            ),
            FEE_SHARES_CHANGE,
        );
        // A V2 config cannot carry them either, and is refused as a lowered config
        assert_refused(
            sixty_forty().validate_update_v3(
                &DataContractConfig::V2(DataContractConfigV2::default()),
                contract_id,
                PlatformVersion::latest(),
            ),
            "can not lower its config from version 3 to version 2",
        );
    }
}
