//! Checks on a version as a whole: its manifest, and the modules the manifest binds.

use crate::error::BundleError;
use crate::instrument::{prepare_module, PreparedModule};
use crate::profile::Profile;
use dashvm_abi::codec::{decode_canonical, encode};
use dashvm_abi::manifest::{Capability, Deposits, Manifest, Module, ReceiptPolicy, TokenDeposits};
use dashvm_abi::{Id, ABI_VERSION};
use platform_version::version::system_limits::smart_contracts::SmartContractVersionLimits;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// A version that was admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedBundle {
    /// The instrumented modules, by the hash of their canonical bytes.
    pub modules: BTreeMap<Id, PreparedModule>,
    /// How many instructions they have together.
    pub operators: u32,
}

/// Checks everything about a manifest that can be checked without the code.
pub fn validate_manifest(
    manifest: &Manifest,
    limits: &SmartContractVersionLimits,
    available: &[Capability],
) -> Result<(), BundleError> {
    let bytes = encode(manifest).map_err(BundleError::Codec)?;
    decode_canonical::<Manifest>(&bytes).map_err(BundleError::Codec)?;
    if manifest.abi_version() != ABI_VERSION {
        return Err(BundleError::AbiVersion {
            actual: manifest.abi_version(),
            expected: ABI_VERSION,
        });
    }

    let (modules, methods) = (manifest.modules(), manifest.methods());
    let predicates = manifest.predicates();
    if modules.is_empty() {
        return Err(BundleError::Empty("modules"));
    }
    at_most("modules", modules.len() as u64, limits.max_modules)?;
    at_most("methods", methods.len() as u64, limits.max_methods)?;
    at_most("predicates", predicates.len() as u64, limits.max_predicates)?;
    ascending("modules", modules.iter().map(|module| &module.name))?;
    ascending("methods", methods.iter().map(|method| &method.name))?;
    ascending(
        "predicates",
        predicates
            .iter()
            .map(|predicate| (&predicate.document_type, predicate.action)),
    )?;
    ascending("capabilities", manifest.capabilities())?;

    for module in modules {
        name(&module.name, limits)?;
        ascending("exports of a module", &module.exports)?;
        ascending("dependencies of a module", &module.dependencies)?;
        at_most(
            "exports of a module",
            module.exports.len() as u64,
            limits.max_methods,
        )?;
        for export in &module.exports {
            name(export, limits)?;
        }
        for dependency in &module.dependencies {
            known(manifest, dependency, &module.name)?;
        }
    }
    acyclic(manifest)?;

    for method in methods {
        name(&method.name, limits)?;
        name(&method.export, limits)?;
        known(manifest, &method.module, &method.name)?;
        deposits(manifest, &method.deposits, limits)?;
    }
    for predicate in predicates {
        name(&predicate.export, limits)?;
        known(manifest, &predicate.module, &predicate.document_type)?;
        if predicate.max_units == 0 || predicate.max_units > limits.max_predicate_units {
            return Err(BundleError::OutOfRange("the units of a predicate"));
        }
    }
    for capability in manifest.capabilities() {
        if !available.contains(capability) {
            return Err(BundleError::Capability(*capability));
        }
    }

    let policy = manifest.policy();
    deposits(manifest, &policy.deposits, limits)?;
    if policy.notice_ms > limits.max_notice_ms {
        return Err(BundleError::OutOfRange("the promised notice"));
    }
    if let ReceiptPolicy::KeepFor(kept_ms) = policy.receipts {
        if kept_ms == 0 || kept_ms > limits.max_receipt_ms {
            return Err(BundleError::OutOfRange("the time receipts are kept"));
        }
    }
    Ok(())
}

/// Checks a whole version, and instruments its modules. `code` holds the canonical bytes of
/// every module, by hash.
pub fn prepare_bundle(
    manifest: &Manifest,
    code: &BTreeMap<Id, impl AsRef<[u8]>>,
    profile: &Profile,
    available: &[Capability],
) -> Result<PreparedBundle, BundleError> {
    validate_manifest(manifest, &profile.bundle, available)?;

    let named: BTreeSet<&Id> = manifest
        .modules()
        .iter()
        .map(|module| &module.code_hash)
        .collect();
    if code.keys().any(|hash| !named.contains(hash)) {
        return Err(BundleError::UnusedCode);
    }

    let mut prepared = BTreeMap::new();
    let (mut bytes, mut operators) = (0usize, 0u32);
    let (mut compile_units, mut load_units) = (0u64, 0u64);
    for module in manifest.modules() {
        if prepared.contains_key(&module.code_hash) {
            continue;
        }
        let wasm = code
            .get(&module.code_hash)
            .ok_or_else(|| BundleError::MissingCode(module.name.clone()))?
            .as_ref();
        bytes = bytes.saturating_add(wasm.len());
        at_most("bytes of code", bytes as u64, profile.bundle.max_code_bytes)?;
        if Id::from(Sha256::digest(wasm)) != module.code_hash {
            return Err(BundleError::CodeHash(module.name.clone()));
        }
        let instrumented = prepare_module(wasm, profile).map_err(|error| BundleError::Module {
            module: module.name.clone(),
            error,
        })?;
        operators = operators.saturating_add(instrumented.operators);
        at_most("instructions", operators, profile.bundle.max_operators)?;
        compile_units = compile_units.saturating_add(instrumented.compile_units);
        at_most(
            "units of compile time",
            compile_units,
            profile.bundle.max_compile_units,
        )?;
        load_units = load_units.saturating_add(instrumented.load_units);
        prepared.insert(module.code_hash, instrumented);
    }
    at_most(
        "units loading takes",
        load_units,
        (bytes as u64)
            .saturating_mul(profile.bundle.max_load_units_per_byte)
            .saturating_add(profile.bundle.max_load_units),
    )?;

    for module in manifest.modules() {
        for export in &module.exports {
            entry(&prepared, module, export)?;
        }
    }
    let entries = manifest
        .methods()
        .iter()
        .map(|method| (&method.module, &method.export))
        .chain(
            manifest
                .predicates()
                .iter()
                .map(|predicate| (&predicate.module, &predicate.export)),
        );
    for (module, export) in entries {
        if let Some(module) = manifest.module(module) {
            entry(&prepared, module, export)?;
        }
    }
    Ok(PreparedBundle {
        modules: prepared,
        operators,
    })
}

fn entry(
    prepared: &BTreeMap<Id, PreparedModule>,
    module: &Module,
    export: &str,
) -> Result<(), BundleError> {
    if prepared
        .get(&module.code_hash)
        .is_some_and(|prepared| prepared.entries.contains(export))
    {
        return Ok(());
    }
    Err(BundleError::UnknownExport {
        module: module.name.clone(),
        export: export.to_string(),
    })
}

fn at_most(
    what: &'static str,
    actual: impl Into<u64>,
    limit: impl Into<u64>,
) -> Result<(), BundleError> {
    let (actual, limit) = (actual.into(), limit.into());
    if actual > limit {
        return Err(BundleError::TooMany {
            what,
            actual,
            limit,
        });
    }
    Ok(())
}

fn ascending<T: PartialOrd>(
    what: &'static str,
    items: impl IntoIterator<Item = T>,
) -> Result<(), BundleError> {
    let mut previous = None;
    for item in items {
        if previous.as_ref().is_some_and(|previous| *previous >= item) {
            return Err(BundleError::Order(what));
        }
        previous = Some(item);
    }
    Ok(())
}

/// Whether a module, a method, an export or a bucket may have this name.
pub fn is_valid_name(name: &str, max_bytes: u8) -> bool {
    !name.is_empty()
        && name.len() <= usize::from(max_bytes)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn name(name: &str, limits: &SmartContractVersionLimits) -> Result<(), BundleError> {
    if !is_valid_name(name, limits.max_name_bytes) {
        return Err(BundleError::Name(name.to_string()));
    }
    Ok(())
}

fn known(manifest: &Manifest, module: &str, by: &str) -> Result<(), BundleError> {
    if manifest.module(module).is_none() {
        return Err(BundleError::UnknownModule {
            by: by.to_string(),
            module: module.to_string(),
        });
    }
    Ok(())
}

fn deposits(
    manifest: &Manifest,
    deposits: &Deposits,
    limits: &SmartContractVersionLimits,
) -> Result<(), BundleError> {
    name(&deposits.bucket, limits)?;
    if let TokenDeposits::Listed(tokens) = &deposits.tokens {
        if tokens.is_empty() {
            return Err(BundleError::Empty("listed tokens"));
        }
        at_most(
            "listed tokens",
            tokens.len() as u64,
            limits.max_listed_tokens,
        )?;
        ascending("listed tokens", tokens)?;
    }
    // What the code cannot move would be locked in the contract.
    if deposits.credits && !manifest.declares(Capability::Credits) {
        return Err(BundleError::Undeclared(Capability::Credits));
    }
    if deposits.tokens != TokenDeposits::None && !manifest.declares(Capability::Tokens) {
        return Err(BundleError::Undeclared(Capability::Tokens));
    }
    Ok(())
}

/// Removes modules whose dependencies are all removed, until none is left or none can be.
fn acyclic(manifest: &Manifest) -> Result<(), BundleError> {
    let mut left: Vec<&Module> = manifest.modules().iter().collect();
    let mut removed = BTreeSet::new();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|module| {
            let free = module
                .dependencies
                .iter()
                .all(|dependency| removed.contains(dependency.as_str()));
            if free {
                removed.insert(module.name.as_str());
            }
            !free
        });
        if left.len() == before {
            return Err(BundleError::Cycle(left[0].name.clone()));
        }
    }
    Ok(())
}
