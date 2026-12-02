use std::collections::BTreeMap;

use platform_value::Value;
use platform_version::version::PlatformVersion;

use crate::data_contract::document_type::property_names;
use crate::data_contract::errors::DataContractError;

mod v0;
mod v1;

/// Parses the `requiredSince` keyword: the contract version from which the
/// property is required. The document wire format encodes a required property
/// without a presence flag, so requiredness that varies by contract version
/// must be resolvable per property from the current schema alone: a top-level
/// property through the per-document contract version stamp of document
/// serialization format 3, a member of an object by always carrying the
/// presence flag.
///
/// Versioned on `apply_required_since` in the platform version's document
/// type schema versions. `None` selects the behavior of the versions that
/// predate the keyword: it is ignored entirely, so their parses stay
/// byte-for-byte identical to what they always produced. 0 (protocol version
/// 14) admits it on top-level properties only; 1 (protocol version 15) on an
/// object's members too.
pub(crate) fn apply_required_since(
    inner_properties: &BTreeMap<String, &Value>,
    is_required: bool,
    is_top_level: bool,
    platform_version: &PlatformVersion,
) -> Result<Option<u32>, DataContractError> {
    apply_declared_required_since(
        inner_properties
            .get(property_names::REQUIRED_SINCE)
            .map(|written| DeclaredRequiredSince::Written(written)),
        is_required,
        is_top_level,
        platform_version,
    )
}

/// The `requiredSince` a property declares, before it is held to the rules: as a schema writes
/// it, read as an integer only once the rules on where it may stand are met, or as a typed
/// definition holds it.
pub(crate) enum DeclaredRequiredSince<'a> {
    /// The value under `requiredSince` in a schema.
    Written(&'a Value),
    /// The contract version a definition holds.
    Typed(u32),
}

impl DeclaredRequiredSince<'_> {
    /// The contract version declared. A schema's value that is no such integer is refused here.
    fn version(&self) -> Result<u32, DataContractError> {
        match self {
            DeclaredRequiredSince::Written(written) => written
                .to_integer()
                .map_err(|e| DataContractError::ValueWrongType(e.to_string())),
            DeclaredRequiredSince::Typed(version) => Ok(*version),
        }
    }
}

/// [`apply_required_since`] on what a property declares, `None` where it declares none: the
/// rules of the generation the protocol version selects, for a schema and for a definition.
pub(crate) fn apply_declared_required_since(
    declared: Option<DeclaredRequiredSince<'_>>,
    is_required: bool,
    is_top_level: bool,
    platform_version: &PlatformVersion,
) -> Result<Option<u32>, DataContractError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_required_since
    {
        None => Ok(None),
        Some(0) => v0::apply_required_since_v0(declared, is_required, is_top_level),
        Some(1) => v1::apply_required_since_v1(declared, is_required),
        Some(version) => Err(DataContractError::Unsupported(format!(
            "apply_required_since version {version} is not supported"
        ))),
    }
}
