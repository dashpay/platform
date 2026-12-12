use crate::version::PlatformVersion;

/// Whether `platform_version` registers document permissions: whether a contract whose
/// document types declare `permissions` can be registered at it, the generation that checks
/// them being selected (`validate_permissions`). A client that builds such a contract at a
/// protocol version it has not confirmed with the network asks this, rather than keeping a
/// rule of its own.
pub fn registers_document_permissions(platform_version: &PlatformVersion) -> bool {
    platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
        .is_some()
}
