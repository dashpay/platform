//! Decides whether code may be stored and deployed.

use crate::error::Error;
use crate::profile::{admission_profile, limits};
use dashvm::abi::manifest::Manifest;
use dashvm::abi::Id;
use dashvm::validation::{
    prepare_bundle, prepare_module, validate_manifest, BundleError, ModuleError, Profile,
    AVAILABLE_CAPABILITIES,
};
use dpp::consensus::basic::smart_contract::{
    InvalidSmartContractManifestError, InvalidSmartContractModuleError,
};
use dpp::consensus::state::smart_contract::ContractModuleNotStoredError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::fee::Credits;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::prelude::DataContract;
use dpp::smart_contract::fee::CodeSize;
use dpp::smart_contract::{manifest_hash, module_hash};
use dpp::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// Modules, by their hash.
pub type Modules = BTreeMap<Id, BinaryData>;

/// Whether code is let in, and what finding out costs either way.
#[derive(Debug, Clone, PartialEq)]
pub struct Admission<T> {
    /// What is let in, or why it is not.
    pub result: Result<T, ConsensusError>,
    /// What checking it costs.
    pub fee: Credits,
}

/// A version that may be deployed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedVersion {
    /// The hash of its manifest.
    pub manifest_hash: Bytes32,
    /// The modules that are not stored yet.
    pub new_modules: Modules,
}

/// Checks each of these modules by itself.
pub fn admit_code(
    modules: &[BinaryData],
    platform_version: &PlatformVersion,
) -> Result<Admission<Modules>, Error> {
    let modules = by_hash(modules);
    let checked = check_modules(&modules, &admission_profile(platform_version)?);
    admission(checked, modules.clone(), &modules, platform_version)
}

/// Checks modules a transition brings along, for the mempool.
///
/// # Parameters
/// - `checked_before`: see [`precheck_version`].
pub fn precheck_code(
    modules: &[BinaryData],
    checked_before: bool,
    platform_version: &PlatformVersion,
) -> Result<Admission<Modules>, Error> {
    let modules = by_hash(modules);
    let profile = admission_profile(platform_version)?;
    let checked = precheck_modules(&modules, checked_before, &profile);
    admission(checked, modules.clone(), &modules, platform_version)
}

/// Checks a version of `contract`: its manifest, and every module it binds, whether the
/// transition carries it or `stored` finds it.
pub fn admit_version(
    contract: &DataContract,
    manifest: &Manifest,
    carried: &[BinaryData],
    mut stored: impl FnMut(Id) -> Result<Option<Vec<u8>>, Error>,
    platform_version: &PlatformVersion,
) -> Result<Admission<AdmittedVersion>, Error> {
    let mut code = by_hash(carried);
    let mut new_modules = code.clone();
    let profile = admission_profile(platform_version)?;
    let checked = match validate_manifest(manifest, &profile.bundle, &AVAILABLE_CAPABILITIES) {
        Err(error) => Err(refused_bundle(manifest, error)),
        Ok(_) => {
            let mut missing = None;
            let mut seen = BTreeSet::new();
            let mut bytes = 0u64;
            for module in manifest.modules() {
                if !seen.insert(module.code_hash) {
                    continue;
                }
                if let Some(bytes) = stored(module.code_hash)? {
                    new_modules.remove(&module.code_hash);
                    code.insert(module.code_hash, bytes.into());
                }
                let Some(found) = code.get(&module.code_hash) else {
                    missing = Some(module.code_hash);
                    break;
                };
                // `prepare_bundle` refuses the version at this module, so no later one is read.
                bytes = bytes.saturating_add(found.len() as u64);
                if bytes > profile.bundle.max_code_bytes.into() {
                    break;
                }
            }
            if let Some(hash) = missing {
                Err(ContractModuleNotStoredError::new(Bytes32::new(hash)).into())
            } else {
                let bytes: BTreeMap<_, _> = code
                    .iter()
                    .map(|(hash, module)| (*hash, module.as_slice()))
                    .collect();
                prepare_bundle(manifest, &bytes, &profile, &AVAILABLE_CAPABILITIES)
                    .map_err(|error| refused_bundle(manifest, error))
                    .and_then(|prepared| {
                        check_guarded_types(contract, manifest)?;
                        Ok(prepared.operators.into())
                    })
            }
        }
    };
    let version = AdmittedVersion {
        manifest_hash: manifest_hash(manifest)?,
        new_modules,
    };
    admission(checked, version, &code, platform_version)
}

/// Checks what a transition brings along, for the mempool. The modules that are stored are left
/// to the block: loading and checking them again costs the node more than an unconfirmed
/// transition has paid for. They are priced at the most there can be, so a signer whose
/// transition is let in can pay for whatever the block finds.
///
/// # Parameters
/// - `checked_before`: whether the mempool holds the transition already. The modules it carries are
///   the same then, and are not checked again after every block.
pub fn precheck_version(
    contract: &DataContract,
    manifest: &Manifest,
    carried: &[BinaryData],
    checked_before: bool,
    platform_version: &PlatformVersion,
) -> Result<Admission<AdmittedVersion>, Error> {
    let profile = admission_profile(platform_version)?;
    let carried = by_hash(carried);
    let checked = validate_manifest(manifest, &profile.bundle, &AVAILABLE_CAPABILITIES)
        .map_err(|error| refused_bundle(manifest, error))
        .and_then(|_| check_guarded_types(contract, manifest))
        .and_then(|()| precheck_modules(&carried, checked_before, &profile));
    let version = AdmittedVersion {
        manifest_hash: manifest_hash(manifest)?,
        new_modules: carried.clone(),
    };
    let mut admission = admission(checked, version, &carried, platform_version)?;
    let is_stored = |hash: &Id| !carried.contains_key(hash);
    if manifest
        .modules()
        .iter()
        .any(|module| is_stored(&module.code_hash))
    {
        admission.fee = CodeSize::worst_case_stored_fee(
            &limits(platform_version)?.version,
            &platform_version.fee_version.smart_contract,
            &platform_version.fee_version.storage,
        )?;
    }
    Ok(admission)
}

/// Prices a check. One that failed is charged as if every byte of `code` were an instruction,
/// which is the most there can be.
fn admission<T>(
    checked: Result<u64, ConsensusError>,
    admitted: T,
    code: &Modules,
    platform_version: &PlatformVersion,
) -> Result<Admission<T>, Error> {
    let mut size = CodeSize::of(code.values());
    size.operators = *checked.as_ref().unwrap_or(&size.bytes);
    let fees = &platform_version.fee_version.smart_contract;
    Ok(Admission {
        result: checked.map(|_| admitted),
        fee: size.admission_fee(fees)?,
    })
}

fn by_hash(modules: &[BinaryData]) -> Modules {
    modules
        .iter()
        .map(|module| (module_hash(module.as_slice()), module.clone()))
        .collect()
}

/// The instructions all of these modules hold.
fn check_modules(modules: &Modules, profile: &Profile) -> Result<u64, ConsensusError> {
    modules
        .iter()
        .try_fold(0, |operators: u64, (hash, module)| {
            let prepared = prepare_module(module.as_slice(), profile)
                .map_err(|error: ModuleError| refused_module(*hash, error.to_string()))?;
            Ok(operators.saturating_add(prepared.operators.into()))
        })
}

/// The most instructions these modules can hold, once they are checked. The price of a transition
/// stays the same like this while it waits, whether or not they are checked again.
fn precheck_modules(
    modules: &Modules,
    checked_before: bool,
    profile: &Profile,
) -> Result<u64, ConsensusError> {
    if !checked_before {
        check_modules(modules, profile)?;
    }
    Ok(CodeSize::of(modules.values()).bytes)
}

/// A predicate can only guard a document type of its own contract whose documents Platform reads.
fn check_guarded_types(contract: &DataContract, manifest: &Manifest) -> Result<(), ConsensusError> {
    for predicate in manifest.predicates() {
        let name = &predicate.document_type;
        let reason = match contract.document_type_for_name(name) {
            Err(_) => "which the contract does not have",
            Ok(document_type) if document_type.private_document().is_some() => {
                "whose documents are private, so there is nothing to judge"
            }
            Ok(_) => continue,
        };
        return Err(InvalidSmartContractManifestError::new(format!(
            "a predicate guards the document type {name}, {reason}"
        ))
        .into());
    }
    Ok(())
}

fn refused_bundle(manifest: &Manifest, error: BundleError) -> ConsensusError {
    let hash = match &error {
        BundleError::Module { module, .. } => {
            manifest.module(module).map(|module| module.code_hash)
        }
        _ => None,
    };
    match hash {
        Some(hash) => refused_module(hash, error.to_string()),
        None => InvalidSmartContractManifestError::new(error.to_string()).into(),
    }
}

fn refused_module(hash: Id, reason: String) -> ConsensusError {
    InvalidSmartContractModuleError::new(Bytes32::new(hash), reason).into()
}
