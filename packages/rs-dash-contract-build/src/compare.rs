//! What a new version changes for those who use the contract.

use crate::assemble::draft_contract;
use crate::error::{BuildError, Result};
use crate::package::Package;
use dash_sdk_contract::declare::EntrySpec;
use dashvm_abi::Id;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::validate_update::DataContractUpdateValidationMethodsV0;
use dpp::version::PlatformVersion;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// The differences between two versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// Methods only the new version has.
    pub added_methods: Vec<String>,
    /// Methods only the old version has. Contracts and jobs that call them fail once the new
    /// version is active.
    pub removed_methods: Vec<String>,
    /// Methods whose arguments, result, callers or deposits are different.
    pub changed_methods: Vec<String>,
    /// Modules whose bytes the network has already, which cost nothing to store again.
    pub reused_modules: Vec<String>,
    /// Modules that have to be stored.
    pub new_modules: Vec<String>,
    /// Whether the document types changed, so that the data contract has to be updated first.
    pub schema_changed: bool,
    /// Why Platform would refuse the update of the data contract.
    pub schema_refusals: Vec<String>,
}

impl Changes {
    /// Whether everything that worked with the old version works with the new one.
    pub fn is_compatible(&self) -> bool {
        self.removed_methods.is_empty()
            && self.changed_methods.is_empty()
            && self.schema_refusals.is_empty()
    }
}

/// Compares a new version with the one before. Whether the document types may change like this
/// is decided by Platform's own rules for contract updates.
pub fn compare(
    old: &Package,
    new: &Package,
    platform_version: &PlatformVersion,
) -> Result<Changes> {
    let (before, after) = (methods(old), methods(new));
    let known: BTreeSet<Id> = old.modules.values().map(|module| module.hash).collect();
    let (reused, stored): (Vec<_>, Vec<_>) = new
        .modules
        .iter()
        .partition(|(_, module)| known.contains(&module.hash));
    let names = |modules: Vec<(&String, _)>| {
        modules
            .into_iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
    };

    let schema_changed = old.contract != new.contract;
    let mut schema_refusals = vec![];
    if schema_changed {
        let current = draft_contract(&old.contract, 1, platform_version)?;
        let updated = draft_contract(&new.contract, 2, platform_version)?;
        let result = current
            .validate_update(&updated, &BlockInfo::default(), platform_version)
            .map_err(|error| BuildError::Contract(Box::new(error)))?;
        schema_refusals = result.errors.iter().map(ToString::to_string).collect();
    }
    Ok(Changes {
        added_methods: missing(&after, &before),
        removed_methods: missing(&before, &after),
        changed_methods: before
            .iter()
            .filter(|(name, entry)| after.get(*name).is_some_and(|after| after != *entry))
            .map(|(name, _)| name.to_string())
            .collect(),
        reused_modules: names(reused),
        new_modules: names(stored),
        schema_changed,
        schema_refusals,
    })
}

fn methods(package: &Package) -> BTreeMap<&str, &EntrySpec> {
    package
        .interface
        .callable()
        .map(|entry| (entry.name.as_str(), entry))
        .collect()
}

fn missing(here: &BTreeMap<&str, &EntrySpec>, there: &BTreeMap<&str, &EntrySpec>) -> Vec<String> {
    here.keys()
        .filter(|name| !there.contains_key(*name))
        .map(|name| name.to_string())
        .collect()
}
