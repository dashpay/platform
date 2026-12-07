//! Compiles a shared role of a contract (`config.roles`), as declared in the typed
//! definition's reference grammar, into the target a permission rule naming it reads, versioned
//! on the reference parse a role is read through.

mod compiled;
mod v0;

pub(in crate::data_contract) use compiled::{is_role_name, located, role_target_refusal};

use crate::data_contract::document_type::definition::v0::reference::Reference;
use crate::data_contract::document_type::permissions::RoleTarget;
use crate::version::PlatformVersion;
use crate::ProtocolError;

/// The role `declaration`, compiled: each leaf read through the shared reference parse of
/// `platform_version`, which reads the actor (`apply_property_reference` 2 and later). The inner
/// `Err` is the refusal of a declaration no role takes (see the module documentation): a
/// keyword of the reference grammar a role does not take, the document's owner as a value, the
/// actor named other than as `"$actorId"`, a lookup that consumes or constrains, a function, a
/// target named from the acted-on document, a number written as a float of magnitude 2^52 or
/// more, an `anyOf` or `allOf` of fewer than two operands, directly inside the same combinator
/// or beside another keyword, one nested deeper than
/// [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`](crate::data_contract::document_type::permissions::MAX_ROLE_EXPRESSION_DECODE_DEPTH), the
/// bound the compiled role is read back from bytes under, and whatever the reference parse
/// refuses; it is the rest of a message naming the role. The outer `Err` is an internal error:
/// a table selecting a reference parse that does not read the actor.
pub fn compile_role(
    declaration: &Reference,
    platform_version: &PlatformVersion,
) -> Result<Result<RoleTarget, String>, ProtocolError> {
    let reads_the_actor = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
        .is_some_and(|version| version >= 2);
    if !reads_the_actor {
        return Err(ProtocolError::UnknownVersionError(format!(
            "a shared role is compiled through apply_property_reference 2 or later, which reads \
             the actor; protocol version {} selects {:?}",
            platform_version.protocol_version,
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .apply_property_reference
        )));
    }
    v0::compile_role_v0(declaration, platform_version)
}
