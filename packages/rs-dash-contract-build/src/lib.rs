//! Builds a smart contract from its Rust source.
//!
//! A contract is a cargo workspace. Its `[workspace.metadata.dash-contract]` names the modules
//! and the rules no attribute can state ([`config`]). [`build`] compiles every module twice:
//!
//! 1. with the `describe` feature of `dash-sdk-contract`. Such a module exports what it
//!    declares, and running those exports in DashVM gives the document types, the methods and
//!    the predicates, with every type and constant resolved by the compiler;
//! 2. as it is deployed, with fixed flags, and without the custom sections admission refuses.
//!
//! The declarations of all modules and the configuration become one manifest and one data
//! contract. Both go through the checks of the node: DashVM's admission and Platform's
//! validation of data contracts. The tool has no rules of its own, and a [`Package`] is no
//! proof of anything: the node checks what is deployed again.
//!
//! The same source, toolchain and lock file give the same bytes, wherever they are built. The
//! toolchain is the one the workspace names, whichever one runs the build.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod assemble;
pub mod client;
pub mod compare;
mod compile;
pub mod config;
mod describe;
mod error;
pub mod estimate;
pub mod json;
mod package;
mod project;
mod schema;

pub use error::{BuildError, Result};
pub use package::{BuiltModule, Interface, Package};
pub use project::{Project, KEY_VARIABLE, PACKAGE_VARIABLE};

use dpp::version::PlatformVersion;
use std::collections::BTreeSet;

/// Builds the contract of a workspace for a protocol version.
pub fn build(project: &Project, platform_version: &PlatformVersion) -> Result<Package> {
    let described = compile::describe(project)?;
    let declarations = described
        .iter()
        .map(|(name, wasm)| Ok((name.clone(), describe::run(name, wasm, platform_version)?)))
        .collect::<Result<_>>()?;
    let modules = compile::release(project)?;
    let package = assemble::assemble(project, declarations, modules, platform_version)?;
    // A module no transition can carry is found here, and not once the contract is created.
    estimate::plan_upload(&package, &BTreeSet::new(), platform_version)?;
    Ok(package)
}
