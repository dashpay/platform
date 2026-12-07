//! Compiles a shared role of a contract (`config.roles`), as declared in the typed
//! definition's reference grammar, into the target a permission rule naming it reads, versioned
//! on `compile_role`.

mod compiled;
mod v0;

pub(in crate::data_contract) use compiled::{is_role_name, located, role_target_refusal};

use crate::data_contract::document_type::definition::v0::reference::Reference;
use crate::data_contract::document_type::permissions::RoleTarget;
use crate::version::PlatformVersion;
use crate::ProtocolError;

/// The role `declaration`, compiled by the generation of the role compiler `platform_version`
/// selects (`compile_role`). The inner `Err` is the refusal of a declaration no role takes, the
/// rest of a message naming the role; generation 0 refuses a keyword of the reference grammar a
/// role does not take, the document's owner as a value, the actor named other than as
/// `"$actorId"`, a lookup that consumes or constrains, a function, a target named from the
/// acted-on document, a number written as a float of magnitude 2^52 or more, an `anyOf` or
/// `allOf` of fewer than two operands, directly inside the same combinator or beside another
/// keyword, one nested deeper than
/// [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`](crate::data_contract::document_type::permissions::MAX_ROLE_EXPRESSION_DECODE_DEPTH),
/// the bound the compiled role is read back from bytes under, and whatever the reference parse
/// refuses. The outer `Err` is an internal error: a table selecting no role compiler, or one
/// this build does not know, where a caller compiles a role.
pub fn compile_role(
    declaration: &Reference,
    platform_version: &PlatformVersion,
) -> Result<Result<RoleTarget, String>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .compile_role
    {
        Some(0) => v0::compile_role_v0(declaration, platform_version),
        // Only a table selecting the permission checks compiles a role, and it selects a
        // compiler: anything else is a mis-built table
        None => Err(ProtocolError::UnknownVersionError(format!(
            "compile_role is not active at protocol version {}, where a shared role is compiled",
            platform_version.protocol_version
        ))),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "compile_role".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
    use crate::data_contract::config::role::ContractRole;
    use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;
    use serde_json::json;

    /// A role finding a member document by the actor.
    fn member_role() -> ContractRole {
        serde_json::from_value(json!({
            "$formatVersion": "0",
            "documentType": "member",
            "findBy": { "memberId": "$actorId" }
        }))
        .expect("the role reads")
    }

    /// A role is compiled by the generation the table selects for the role compiler, and by
    /// none where it selects none: whatever the reference parse reads, a table that selects no
    /// role compiler compiles no role, an internal error, as no caller reaches it there.
    #[test]
    fn should_compile_a_role_only_where_the_table_selects_a_role_compiler() {
        let role = member_role();
        compile_role(role.declaration(), &TEST_PLATFORM_V5)
            .expect("the mock selects a role compiler")
            .expect("the role compiles");

        let mut no_compiler = TEST_PLATFORM_V5.clone();
        no_compiler
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .compile_role = None;
        assert_eq!(
            no_compiler
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .apply_property_reference,
            Some(2),
            "the reference parse still reads the actor"
        );
        assert!(matches!(
            compile_role(role.declaration(), &no_compiler),
            Err(ProtocolError::UnknownVersionError(_))
        ));

        let mut unknown = TEST_PLATFORM_V5.clone();
        unknown
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .compile_role = Some(1);
        assert!(matches!(
            compile_role(role.declaration(), &unknown),
            Err(ProtocolError::UnknownVersionMismatch { .. })
        ));
    }
}
