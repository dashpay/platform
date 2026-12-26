//! The commands that need no network.

use crate::print;
use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Subcommand};
use dash_contract_build::compare::{compare, Changes};
use dash_contract_build::estimate::estimate_deployment;
use dash_contract_build::{build, Package, Project, PACKAGE_VARIABLE};
use dpp::platform_value::Bytes32;
use dpp::version::PlatformVersion;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum Local {
    /// Builds the contract, checks it by the rules of the network and writes the package
    Build {
        #[command(flatten)]
        source: Source,
        /// Where to write the package [default: `dash-contract/package` in the target directory]
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Builds the contract without writing it, and compares it with an earlier package
    Check {
        #[command(flatten)]
        source: Source,
        /// The package of the version it replaces
        #[arg(long)]
        against: Option<PathBuf>,
    },
    /// Prints the data contract the code and the configuration declare
    Schema {
        #[command(flatten)]
        source: Source,
    },
    /// Builds the contract and runs the tests of its workspace
    Test {
        #[command(flatten)]
        source: Source,
        /// Arguments for `cargo test`
        #[arg(last = true)]
        arguments: Vec<String>,
    },
    /// Prints what a built package holds
    Inspect {
        #[command(flatten)]
        built: Built,
    },
    /// Prints what it costs at least to deploy a built package. What a call costs is measured by
    /// tests
    Estimate {
        #[command(flatten)]
        built: Built,
        /// The package that is deployed already, so that the contract exists and its modules need
        /// not be stored again
        #[arg(long)]
        against: Option<PathBuf>,
    },
}

/// The source of a contract.
#[derive(Args)]
pub struct Source {
    /// The workspace of the contract
    #[arg(long, default_value = ".")]
    path: PathBuf,
    /// The protocol version whose rules apply [default: the latest]
    #[arg(long)]
    protocol_version: Option<u32>,
}

/// A package a build wrote.
#[derive(Args)]
pub struct Built {
    /// The package [default: where `build` writes it]
    #[arg(long)]
    package: Option<PathBuf>,
}

impl Source {
    fn build(&self) -> Result<(Project, Package)> {
        let project = Project::find(&self.path)?;
        let platform_version = match self.protocol_version {
            Some(version) => PlatformVersion::get(version)?,
            None => PlatformVersion::latest(),
        };
        let package = build(&project, platform_version)?;
        Ok((project, package))
    }
}

impl Built {
    pub fn read(&self) -> Result<Package> {
        match &self.package {
            Some(directory) => read(directory),
            None => read(&Project::find(Path::new("."))?.output()),
        }
    }
}

fn read(directory: &Path) -> Result<Package> {
    Package::read(directory).context("is this what `cargo dash-contract build` wrote?")
}

impl Local {
    pub fn run(self) -> Result<()> {
        match self {
            Self::Build { source, output } => {
                let (project, package) = source.build()?;
                let output = output.unwrap_or_else(|| project.output());
                package.write(&output)?;
                eprintln!("wrote {}", output.display());
                print(&summary(&package))
            }
            Self::Check { source, against } => {
                let (_, package) = source.build()?;
                let Some(against) = against else {
                    return print(&summary(&package));
                };
                let platform_version = PlatformVersion::get(package.protocol_version)?;
                let changes = compare(&read(&against)?, &package, platform_version)?;
                print(&changes)?;
                ensure_deployable(&changes)
            }
            Self::Schema { source } => {
                let (_, package) = source.build()?;
                print(&package.contract)
            }
            Self::Test { source, arguments } => {
                let (project, package) = source.build()?;
                let output = std::path::absolute(project.output())?;
                package.write(&output)?;
                let status = project
                    .cargo("test")
                    .args(arguments)
                    .env(PACKAGE_VARIABLE, output)
                    .status()
                    .context("cargo cannot be started")?;
                ensure!(status.success(), "the tests failed");
                Ok(())
            }
            Self::Inspect { built } => {
                let package = built.read()?;
                print(&json!({
                    "summary": summary(&package),
                    "manifest": package.manifest,
                    "interface": package.interface,
                }))
            }
            Self::Estimate { built, against } => {
                let package = built.read()?;
                let stored: Option<BTreeSet<_>> = against
                    .map(|against| {
                        let modules = read(&against)?.modules;
                        anyhow::Ok(modules.values().map(|module| module.hash).collect())
                    })
                    .transpose()?;
                let platform_version = PlatformVersion::get(package.protocol_version)?;
                let cost = estimate_deployment(&package, stored.as_ref(), platform_version)?;
                print(&json!({
                    "transitions": cost.transitions,
                    "registrationCredits": cost.registration,
                    "storageCredits": cost.storage,
                    "admissionCredits": cost.admission,
                    "pollCredits": cost.poll,
                    "totalCredits": cost.total(),
                }))
            }
        }
    }
}

fn ensure_deployable(changes: &Changes) -> Result<()> {
    if !changes.schema_refusals.is_empty() {
        bail!("Platform would refuse the update of the data contract");
    }
    if !changes.is_compatible() {
        eprintln!("warning: contracts and jobs that call a removed or changed method will fail");
    }
    Ok(())
}

fn summary(package: &Package) -> serde_json::Value {
    let modules: serde_json::Map<_, _> = package
        .modules
        .iter()
        .map(|(name, module)| {
            let module = json!({
                "hash": Bytes32::from(module.hash),
                "bytes": module.code.len(),
                "operators": module.operators,
            });
            (name.clone(), module)
        })
        .collect();
    json!({
        "name": package.interface.name,
        "manifestHash": Bytes32::from(package.manifest_hash),
        "protocolVersion": package.protocol_version,
        "modules": modules,
    })
}
