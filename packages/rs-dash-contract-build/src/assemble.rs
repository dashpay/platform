//! Puts the declarations of all modules together, and holds the result to the node's checks.

use crate::client;
use crate::error::{BuildError, Result};
use crate::package::{BuiltModule, Interface, Package};
use crate::project::Project;
use crate::schema::document_schema;
use dash_sdk_contract::declare::{CollectionSpec, Declaration, EntrySpec, PredicateSpec};
use dashvm::abi::manifest::{Manifest, ManifestV0, Method, Module, Predicate};
use dashvm::abi::{Id, ABI_VERSION};
use dashvm::validation::{prepare_bundle, Profile, AVAILABLE_CAPABILITIES};
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::{DataContract, Identifier};
use dpp::smart_contract::{manifest_hash, module_hash};
use dpp::version::PlatformVersion;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMAS: &str = "documentSchemas";

/// What stands for the id of the contract in the file of its data contract. The id is only known
/// once an identity creates it, and a token its own code issues has to name it.
const OWN_ID: &str = "$contractId";

pub fn assemble(
    project: &Project,
    declarations: BTreeMap<String, Vec<Declaration>>,
    code: BTreeMap<String, Vec<u8>>,
    platform_version: &PlatformVersion,
) -> Result<Package> {
    let mut collections: BTreeMap<String, CollectionSpec> = BTreeMap::new();
    let mut entries: BTreeMap<String, Vec<EntrySpec>> = BTreeMap::new();
    let mut predicates = vec![];
    for (module, declarations) in declarations {
        let entries = entries.entry(module.clone()).or_default();
        for declaration in declarations {
            match declaration {
                Declaration::Collection(collection) => {
                    // Two modules can share the crate a struct is declared in.
                    let name = collection.name.clone();
                    let before = collections.insert(name.clone(), collection.clone());
                    if before.is_some_and(|before| before != collection) {
                        return Err(BuildError::Declaration(format!(
                            "two modules declare the document type {name} differently"
                        )));
                    }
                }
                Declaration::Entry(entry) => entries.push(entry),
                Declaration::Predicate(predicate) => predicates.push((module.clone(), predicate)),
            }
        }
    }

    let interface = Interface {
        name: project.config.name.clone(),
        methods: entries.values().flatten().cloned().collect(),
        collections: collections.values().cloned().collect(),
    };
    client::check(&interface)?;
    let contract = contract(project, &collections)?;
    draft_contract(&contract, 1, platform_version)?;
    let manifest = manifest(project, &entries, &predicates, &code)?;
    let hashed: BTreeMap<Id, &Vec<u8>> = code
        .values()
        .map(|module| (module_hash(module), module))
        .collect();
    let profile = Profile::of(platform_version)
        .ok_or(BuildError::NotActive(platform_version.protocol_version))?;
    let prepared = prepare_bundle(&manifest, &hashed, &profile, &AVAILABLE_CAPABILITIES)?;
    for (_, predicate) in &predicates {
        if contract[SCHEMAS].get(&predicate.collection).is_none() {
            return Err(BuildError::Declaration(format!(
                "a predicate guards {}, which is no document type of the contract",
                predicate.collection
            )));
        }
    }

    let modules = code
        .into_iter()
        .map(|(name, code)| {
            let hash = module_hash(&code);
            let operators = prepared
                .modules
                .get(&hash)
                .map(|module| module.operators)
                .unwrap_or_default();
            let module = BuiltModule {
                code,
                hash,
                operators,
            };
            (name, module)
        })
        .collect();
    Ok(Package {
        manifest_hash: manifest_hash(&manifest).map_err(Box::new)?.to_buffer(),
        manifest,
        modules,
        contract,
        interface,
        protocol_version: platform_version.protocol_version,
    })
}

/// The data contract: the native parts the author wrote, and the declared document types.
fn contract(project: &Project, collections: &BTreeMap<String, CollectionSpec>) -> Result<Value> {
    let mut contract = match &project.config.contract {
        Some(file) => {
            let path = project.root.join(file);
            let text = std::fs::read_to_string(&path).map_err(BuildError::file(&path))?;
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| match value {
                    Value::Object(contract) => Some(contract),
                    _ => None,
                })
                .ok_or_else(|| BuildError::content(&path, "expected a JSON object"))?
        }
        None => Map::new(),
    };
    let mut schemas = match contract.remove(SCHEMAS) {
        Some(Value::Object(schemas)) => schemas,
        None => Map::new(),
        Some(_) => {
            return Err(BuildError::Declaration(format!(
                "`{SCHEMAS}` of the data contract is not an object"
            )))
        }
    };
    for (name, collection) in collections {
        if schemas
            .insert(name.clone(), document_schema(collection)?)
            .is_some()
        {
            return Err(BuildError::Declaration(format!(
                "the data contract and the code both declare the document type {name}"
            )));
        }
    }
    contract.insert(SCHEMAS.to_string(), Value::Object(schemas));
    contract
        .entry("$formatVersion")
        .or_insert_with(|| json!("1"));
    Ok(Value::Object(contract))
}

/// The data contract of a package as a node reads it, held to the rules of a protocol version.
pub fn data_contract(
    contract: &Value,
    id: Identifier,
    owner_id: Identifier,
    version: u32,
    platform_version: &PlatformVersion,
) -> Result<DataContract> {
    let base58 = |id: Identifier| json!(id.to_string(Encoding::Base58));
    let mut contract = contract.clone();
    name_contract(&mut contract, &base58(id));
    contract["id"] = base58(id);
    contract["ownerId"] = base58(owner_id);
    contract["version"] = json!(version);
    DataContract::from_json(contract, true, platform_version)
        .map_err(|error| BuildError::Contract(Box::new(error)))
}

/// The data contract as if some identity created it. A rule about the real owner is only checked
/// by the node.
pub fn draft_contract(
    contract: &Value,
    version: u32,
    platform_version: &PlatformVersion,
) -> Result<DataContract> {
    let nobody = Identifier::new([1; 32]);
    data_contract(contract, nobody, nobody, version, platform_version)
}

/// Puts the id of the contract where its author wrote [`OWN_ID`].
fn name_contract(value: &mut Value, id: &Value) {
    match value {
        Value::String(text) if text == OWN_ID => *value = id.clone(),
        Value::Array(values) => values.iter_mut().for_each(|value| name_contract(value, id)),
        Value::Object(entries) => entries
            .values_mut()
            .for_each(|value| name_contract(value, id)),
        _ => {}
    }
}

fn manifest(
    project: &Project,
    entries: &BTreeMap<String, Vec<EntrySpec>>,
    predicates: &[(String, PredicateSpec)],
    code: &BTreeMap<String, Vec<u8>>,
) -> Result<Manifest> {
    let modules = project
        .config
        .modules
        .iter()
        .map(|(name, module)| {
            let exports: BTreeSet<String> = entries
                .get(name)
                .into_iter()
                .flatten()
                .filter(|entry| entry.method.is_none())
                .map(|entry| entry.name.clone())
                .collect();
            Module {
                name: name.clone(),
                code_hash: code
                    .get(name)
                    .map(|code| module_hash(code))
                    .unwrap_or_default(),
                exports: exports.into_iter().collect(),
                dependencies: module.dependencies.iter().cloned().collect(),
            }
        })
        .collect();

    let mut methods = BTreeMap::new();
    for (module, entry) in entries
        .iter()
        .flat_map(|(module, entries)| entries.iter().map(move |entry| (module, entry)))
    {
        let Some(spec) = &entry.method else { continue };
        let method = Method {
            name: entry.name.clone(),
            module: module.clone(),
            export: entry.name.clone(),
            callers: spec.callers,
            deposits: spec.deposits.clone(),
            while_frozen: spec.while_frozen,
        };
        if let Some(before) = methods.insert(entry.name.clone(), method) {
            return Err(BuildError::Declaration(format!(
                "the modules {} and {module} both have a method {}",
                before.module, entry.name
            )));
        }
    }

    let mut guards = BTreeMap::new();
    for (module, spec) in predicates {
        for action in &spec.actions {
            let predicate = Predicate {
                document_type: spec.collection.clone(),
                action: *action,
                module: module.clone(),
                export: spec.export.clone(),
                max_units: spec.max_units,
            };
            let guarded = (spec.collection.clone(), *action);
            if let Some(before) = guards.insert(guarded, predicate) {
                return Err(BuildError::Declaration(format!(
                    "{} and {} both decide on {action:?} of {}",
                    before.export, spec.export, spec.collection
                )));
            }
        }
    }

    Ok(Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules,
        methods: methods.into_values().collect(),
        predicates: guards.into_values().collect(),
        capabilities: project.config.capabilities.iter().copied().collect(),
        policy: project.config.policy.policy()?,
    }))
}
