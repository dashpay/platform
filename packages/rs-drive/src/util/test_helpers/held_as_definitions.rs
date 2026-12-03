//! For tests: a contract held as typed definitions.
//!
//! A contract a fixture builds, or a system contract built from its JSON, holds JSON schemas,
//! and from protocol version 16 Drive stores a contract in the form it is held in: one held as
//! schemas in format version 2, one held as typed definitions in format version 4. A test of
//! what Drive does with a contract registered or updated from protocol version 16 needs it
//! held as definitions.

use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;

/// `contract` held as the typed definitions its schemas read as: built from its format version
/// 3, as a node builds the contract a transition of protocol version 16 carries, here without
/// validation. Panics when a schema of the contract reads as no definition.
pub(crate) fn held_as_definitions(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> DataContract {
    let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        contract,
        platform_version,
    )
    .expect("expected the contract's schemas to read as definitions");
    let held =
        DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
            .expect("expected the contract to build from its definitions");
    assert!(held.is_held_as_definitions());
    held
}
