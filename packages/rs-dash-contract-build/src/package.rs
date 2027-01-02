//! What a build results in, and how it lies on the disk.

use crate::assemble::data_contract;
use crate::client;
use crate::error::{BuildError, Result};
use dash_sdk_contract::declare::{CollectionSpec, EntrySpec};
use dashvm::validation::is_valid_name;
use dashvm_abi::codec::{decode_canonical, encode};
use dashvm_abi::manifest::Manifest;
use dashvm_abi::Id;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::platform_value::Bytes32;
use dpp::prelude::{DataContract, Identifier, IdentityNonce};
use dpp::smart_contract::{manifest_hash, module_hash};
use dpp::version::PlatformVersion;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const MANIFEST: &str = "manifest.bin";
const READABLE_MANIFEST: &str = "manifest.json";
const CONTRACT: &str = "contract.json";
const INTERFACE: &str = "interface.json";
const RECORD: &str = "build.json";
const RUST_CLIENT: &str = "client.rs";
const TYPESCRIPT_CLIENT: &str = "client.ts";
const MODULES: &str = "modules";

/// One built version of a contract.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    /// The manifest.
    pub manifest: Manifest,
    /// Its hash, which names the version.
    pub manifest_hash: Id,
    /// The modules, by name.
    pub modules: BTreeMap<String, BuiltModule>,
    /// The data contract as JSON, without an id, an owner and a version. `$contractId` stands for
    /// its id.
    pub contract: Value,
    /// What callers need to know, which is not deployed.
    pub interface: Interface,
    /// The protocol version whose rules it was checked against.
    pub protocol_version: u32,
}

/// One module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltModule {
    /// Its canonical bytes.
    pub code: Vec<u8>,
    /// Their SHA-256.
    pub hash: Id,
    /// How many instructions they hold.
    pub operators: u32,
}

/// The types behind the names of a manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    /// What the generated clients call the contract.
    pub name: String,
    /// The entries of all modules, those between the modules included.
    pub methods: Vec<EntrySpec>,
    /// The document types the code declares.
    pub collections: Vec<CollectionSpec>,
}

impl Interface {
    /// The methods others can call.
    pub fn callable(&self) -> impl Iterator<Item = &EntrySpec> {
        self.methods.iter().filter(|entry| entry.method.is_some())
    }
}

/// What the build was made with. It is for people: nothing trusts it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    protocol_version: u32,
    manifest_hash: Bytes32,
    modules: BTreeMap<String, ModuleRecord>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModuleRecord {
    hash: Bytes32,
    bytes: usize,
    operators: u32,
}

impl Package {
    /// The bytes of the manifest, whose hash names the version.
    pub fn manifest_bytes(&self) -> Result<Vec<u8>> {
        encode(&self.manifest).map_err(|error| BuildError::content(MANIFEST, error))
    }

    /// The data contract an identity creates with this nonce.
    pub fn new_contract(
        &self,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract> {
        let id = DataContract::generate_data_contract_id_v0(owner_id, identity_nonce);
        data_contract(&self.contract, id, owner_id, 1, platform_version)
    }

    /// The next version of a data contract, or `None` if this package declares it as it is.
    pub fn updated_contract(
        &self,
        current: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Option<DataContract>> {
        let next = data_contract(
            &self.contract,
            current.id(),
            current.owner_id(),
            current.version().saturating_add(1),
            platform_version,
        )?;
        let same = next.document_types() == current.document_types()
            && next.config() == current.config()
            && next.schema_defs() == current.schema_defs()
            && next.tokens() == current.tokens()
            && next.groups() == current.groups()
            && next.keywords() == current.keywords()
            && next.description() == current.description();
        Ok((!same).then_some(next))
    }

    /// Writes the package to a directory, and takes what lay there before out of it.
    pub fn write(&self, directory: &Path) -> Result<()> {
        let modules = directory.join(MODULES);
        let files = self
            .modules
            .iter()
            .map(|(name, module)| Ok((module_file(&modules, name)?, module)))
            .collect::<Result<Vec<_>>>()?;
        if modules.exists() {
            fs::remove_dir_all(&modules).map_err(BuildError::file(&modules))?;
        }
        fs::create_dir_all(&modules).map_err(BuildError::file(&modules))?;
        for (file, module) in files {
            write(&file, &module.code)?;
        }
        write(&directory.join(MANIFEST), &self.manifest_bytes()?)?;
        write_json(&directory.join(READABLE_MANIFEST), &self.manifest)?;
        write_json(&directory.join(CONTRACT), &self.contract)?;
        write_json(&directory.join(INTERFACE), &self.interface)?;
        write(
            &directory.join(RUST_CLIENT),
            client::rust(&self.interface).as_bytes(),
        )?;
        write(
            &directory.join(TYPESCRIPT_CLIENT),
            client::typescript(&self.interface).as_bytes(),
        )?;
        let record = Record {
            protocol_version: self.protocol_version,
            manifest_hash: self.manifest_hash.into(),
            modules: self
                .modules
                .iter()
                .map(|(name, module)| {
                    let record = ModuleRecord {
                        hash: module.hash.into(),
                        bytes: module.code.len(),
                        operators: module.operators,
                    };
                    (name.clone(), record)
                })
                .collect(),
        };
        write_json(&directory.join(RECORD), &record)
    }

    /// Reads a package a build wrote.
    pub fn read(directory: &Path) -> Result<Self> {
        let path = directory.join(MANIFEST);
        let manifest: Manifest =
            decode_canonical(&read(&path)?).map_err(|error| BuildError::content(&path, error))?;
        let record: Record = read_json(&directory.join(RECORD))?;
        let modules = manifest
            .modules()
            .iter()
            .map(|module| {
                let path = module_file(&directory.join(MODULES), &module.name)?;
                let code = read(&path)?;
                let hash = module_hash(&code);
                if hash != module.code_hash {
                    return Err(BuildError::content(
                        &path,
                        "this is not the module the manifest names",
                    ));
                }
                let operators = record
                    .modules
                    .get(&module.name)
                    .map(|module| module.operators)
                    .unwrap_or_default();
                let built = BuiltModule {
                    code,
                    hash,
                    operators,
                };
                Ok((module.name.clone(), built))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            manifest_hash: manifest_hash(&manifest).map_err(Box::new)?.to_buffer(),
            manifest,
            modules,
            contract: read_json(&directory.join(CONTRACT))?,
            interface: read_json(&directory.join(INTERFACE))?,
            protocol_version: record.protocol_version,
        })
    }
}

/// Where a module lies. The manifest may be anybody's, and a name no module may have could lead
/// out of the package.
fn module_file(modules: &Path, name: &str) -> Result<PathBuf> {
    if !is_valid_name(name, u8::MAX) {
        return Err(BuildError::content(
            modules,
            format!("{name:?} is not the name of a module"),
        ));
    }
    Ok(modules.join(format!("{name}.wasm")))
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes).map_err(BuildError::file(path))
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut json =
        serde_json::to_vec_pretty(value).map_err(|error| BuildError::content(path, error))?;
    json.push(b'\n');
    write(path, &json)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(BuildError::file(path))
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&read(path)?).map_err(|error| BuildError::content(path, error))
}
