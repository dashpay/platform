//! Asks a module what it declares.

use crate::error::{BuildError, Result};
use dash_sdk_contract::declare::{Declaration, EXPORT_PREFIX};
use dashvm::abi::codec::decode;
use dashvm::abi::host::{HostRequest, HostResponse};
use dashvm::abi::manifest::{Manifest, ManifestV0, Module, Policy};
use dashvm::abi::{Id, ABI_VERSION};
use dashvm::validation::{prepare_module, Profile};
use dashvm::{Budget, Failure, Host, NodeFault, Program, Refused, Runtime, RuntimeLimits, Stop};
use dpp::version::PlatformVersion;
use std::sync::Arc;

/// More than any description takes, so that one that never ends is noticed.
const UNITS: u64 = 1_000_000_000;

/// A module that describes itself is told nothing.
struct NoHost;

impl Host for NoHost {
    fn request(
        &mut self,
        _: HostRequest,
        _: &mut Budget,
    ) -> std::result::Result<HostResponse, Refused> {
        Err(Refused)
    }
}

/// The declarations of a module, in the order of their names.
pub fn run(
    module: &str,
    wasm: &[u8],
    platform_version: &PlatformVersion,
) -> Result<Vec<Declaration>> {
    let failed = |message: String| BuildError::Describe {
        module: module.to_string(),
        message,
    };
    let not_active = BuildError::NotActive(platform_version.protocol_version);
    let (Some(profile), Some(mut limits)) = (
        Profile::of(platform_version),
        RuntimeLimits::of(platform_version),
    ) else {
        return Err(not_active);
    };
    // The descriptions are not deployed, so the limits of what is do not apply to them.
    let profile = profile.for_stored_code();
    limits.return_bytes = u32::MAX;

    let prepared = prepare_module(wasm, &profile).map_err(|error| failed(error.to_string()))?;
    let runtime = Runtime::new().map_err(|fault| failed(fault.to_string()))?;
    let compiled = runtime
        .compile(&prepared)
        .map_err(|fault| failed(fault.to_string()))?;
    let program = Program::new(&manifest(module), module, |_| {
        Ok::<_, NodeFault>(compiled.clone())
    })
    .map_err(|fault| failed(fault.to_string()))?;
    let program = Arc::new(program);

    prepared
        .entries
        .iter()
        .filter(|export| export.starts_with(EXPORT_PREFIX))
        .map(|export| {
            let mut budget = Budget::of(platform_version, UNITS)
                .ok_or(BuildError::NotActive(platform_version.protocol_version))?;
            let described = runtime
                .run(
                    &program,
                    module,
                    export,
                    vec![],
                    &limits,
                    &mut budget,
                    &mut NoHost,
                )
                .map_err(|stop| failed(reason(export, stop)))?;
            decode(&described).map_err(|_| {
                failed(format!(
                    "{export} was built with another version of dash-sdk-contract"
                ))
            })
        })
        .collect()
}

fn reason(export: &str, stop: Stop) -> String {
    match stop {
        Stop::Failure(Failure::Rejected { message, .. }) => message,
        stop => format!("{export}: {stop}"),
    }
}

fn manifest(module: &str) -> Manifest {
    Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![Module {
            name: module.to_string(),
            code_hash: Id::default(),
            exports: vec![],
            dependencies: vec![],
        }],
        methods: vec![],
        predicates: vec![],
        capabilities: vec![],
        policy: Policy::default(),
    })
}
