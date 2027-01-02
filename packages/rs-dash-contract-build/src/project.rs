//! The workspace a contract is built from.

use crate::config::Config;
use crate::error::{BuildError, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The environment variable `cargo dash-contract` takes a private key from.
pub const KEY_VARIABLE: &str = "DASH_PRIVATE_KEY";

/// The environment variable `cargo dash-contract test` names the built package in.
pub const PACKAGE_VARIABLE: &str = "DASH_CONTRACT_PACKAGE";

/// The workspace of a contract.
#[derive(Clone, Debug)]
pub struct Project {
    /// Where its `Cargo.toml` lies.
    pub root: PathBuf,
    /// Where cargo puts what it builds.
    pub target: PathBuf,
    /// What it says about the contract.
    pub config: Config,
    /// Where the packages lie that come from neither a registry nor a repository, by name and
    /// version.
    pub local_packages: BTreeMap<String, PathBuf>,
}

/// The part of `cargo metadata` a build reads.
#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    metadata: Option<WorkspaceMetadata>,
    packages: Vec<PackageMetadata>,
}

#[derive(Deserialize)]
struct PackageMetadata {
    name: String,
    version: String,
    manifest_path: PathBuf,
    source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct WorkspaceMetadata {
    dash_contract: Option<serde_json::Value>,
}

impl Project {
    /// Finds the workspace a directory belongs to.
    pub fn find(directory: &Path) -> Result<Self> {
        let mut locate = toolchain("cargo", directory);
        locate.args(["locate-project", "--workspace", "--message-format=plain"]);
        let manifest = output(locate)?;
        let root = Path::new(manifest.trim_end())
            .parent()
            .ok_or_else(|| BuildError::content(directory, "cargo names no workspace"))?;
        let mut metadata = cargo(root, "metadata");
        metadata.arg("--format-version=1");
        let metadata: Metadata = serde_json::from_str(&output(metadata)?)
            .map_err(|error| BuildError::content(root, error))?;
        let config = metadata
            .metadata
            .and_then(|metadata| metadata.dash_contract)
            .ok_or_else(|| {
                BuildError::Config(format!(
                    "{} has no such table",
                    metadata.workspace_root.join("Cargo.toml").display()
                ))
            })?;
        let config = serde_json::from_value(config)
            .map_err(|error| BuildError::Config(error.to_string()))?;
        let local_packages = metadata
            .packages
            .into_iter()
            .filter(|package| package.source.is_none())
            .filter_map(|package| {
                let directory = package.manifest_path.parent()?.to_path_buf();
                Some((format!("{}-{}", package.name, package.version), directory))
            })
            .collect();
        Ok(Self {
            local_packages,
            root: metadata.workspace_root,
            target: metadata.target_directory,
            config,
        })
    }

    /// Starts a subcommand of the cargo the workspace names, which holds to its lock file if
    /// there is one.
    pub fn cargo(&self, subcommand: &str) -> Command {
        cargo(&self.root, subcommand)
    }

    /// Where the results of a build are written unless the caller names another place.
    pub fn output(&self) -> PathBuf {
        self.target.join("dash-contract").join("package")
    }
}

fn cargo(root: &Path, subcommand: &str) -> Command {
    let mut command = toolchain("cargo", root);
    command.arg(subcommand);
    if root.join("Cargo.lock").exists() {
        command.arg("--locked");
    }
    command
}

/// A program of the toolchain a directory names, not of the one that started this process. What
/// it starts, such as build scripts and tests, does not get to see the private key.
pub(crate) fn toolchain(program: &str, directory: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(directory)
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove(KEY_VARIABLE)
        .stderr(Stdio::inherit());
    command
}

/// The output of a program that has to succeed.
pub(crate) fn output(mut command: Command) -> Result<String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command.output().map_err(|error| BuildError::NotStarted {
        program: name.clone(),
        error,
    })?;
    if !output.status.success() {
        let task = command.get_args().next().unwrap_or_default();
        return Err(BuildError::Failed(format!(
            "{name} {}",
            task.to_string_lossy()
        )));
    }
    String::from_utf8(output.stdout).map_err(|error| BuildError::content(name, error))
}
