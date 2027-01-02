//! How a package reaches the network, and what that costs at least.
//!
//! This reads the fee schedule and asks no node. What a call costs depends on what it does; the
//! test harness measures that.

use crate::error::{BuildError, Result};
use crate::package::Package;
use dashvm_abi::Id;
use dpp::fee::Credits;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::smart_contract::fee::CodeSize;
use dpp::version::PlatformVersion;
use std::collections::BTreeSet;

/// Room for everything of a transition but the code and the manifest. Most of it is for the
/// signature, which takes 7,856 bytes with the largest kind of key.
const ENVELOPE_BYTES: usize = 9 * 1024;

/// The transitions that deploy a package.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UploadPlan {
    /// The modules of each transition that only stores code, which come first.
    pub stored: Vec<Vec<BinaryData>>,
    /// The modules the deployment carries itself.
    pub deployed: Vec<BinaryData>,
}

/// What the deployment of a package costs at least, in credits. Storage is refunded in part if
/// it is freed, which code never is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeploymentCost {
    /// How many transitions act on the contract. Creating it takes another one.
    pub transitions: usize,
    /// Creating the contract, if there is none yet.
    pub registration: Credits,
    /// Storing the new modules and the manifest.
    pub storage: Credits,
    /// Checking the modules.
    pub admission: Credits,
    /// The poll in which the evonodes report that they are ready.
    pub poll: Credits,
}

impl DeploymentCost {
    /// The sum of the parts.
    pub fn total(&self) -> Credits {
        self.registration
            .saturating_add(self.storage)
            .saturating_add(self.admission)
            .saturating_add(self.poll)
    }
}

/// Spreads the modules the network does not have yet over transitions of the size a protocol
/// version allows.
pub fn plan_upload(
    package: &Package,
    stored: &BTreeSet<Id>,
    platform_version: &PlatformVersion,
) -> Result<UploadPlan> {
    let limits = platform_version
        .system_limits
        .smart_contracts
        .as_ref()
        .ok_or(BuildError::NotActive(platform_version.protocol_version))?;
    let room = usize::try_from(limits.max_state_transition_size)
        .unwrap_or(usize::MAX)
        .saturating_sub(ENVELOPE_BYTES);

    let manifest = package.manifest_bytes()?.len();
    if manifest > room {
        return Err(BuildError::Declaration(format!(
            "the manifest has {manifest} bytes, and one transition carries {room}"
        )));
    }
    let mut sent = stored.clone();
    let mut left = vec![];
    for (name, module) in &package.modules {
        if !sent.insert(module.hash) {
            continue;
        }
        if module.code.len() > room {
            return Err(BuildError::Declaration(format!(
                "module {name} has {} bytes, and one transition carries {room}: split it",
                module.code.len()
            )));
        }
        left.push(BinaryData::from(module.code.clone()));
    }
    // The large ones first, each into the first transition that has room for it.
    left.sort_by_key(|module| std::cmp::Reverse(module.len()));
    let mut bins = vec![(manifest, vec![])];
    for module in left {
        let fitting = bins
            .iter_mut()
            .find(|(used, _)| used.saturating_add(module.len()) <= room);
        match fitting {
            Some((used, modules)) => {
                *used += module.len();
                modules.push(module);
            }
            None => bins.push((module.len(), vec![module])),
        }
    }
    let mut bins = bins.into_iter().map(|(_, modules)| modules);
    Ok(UploadPlan {
        deployed: bins.next().unwrap_or_default(),
        stored: bins.collect(),
    })
}

/// What it costs at least to deploy a package, to a contract that has these modules already or to
/// one that has to be created first.
pub fn estimate_deployment(
    package: &Package,
    stored: Option<&BTreeSet<Id>>,
    platform_version: &PlatformVersion,
) -> Result<DeploymentCost> {
    let registration = match stored {
        Some(_) => 0,
        // Who creates it and when makes no difference.
        None => package
            .new_contract(Identifier::default(), 1, platform_version)?
            .registration_cost(platform_version)
            .map_err(Box::new)?,
    };
    let plan = plan_upload(
        package,
        stored.unwrap_or(&BTreeSet::new()),
        platform_version,
    )?;
    let fees = &platform_version.fee_version;
    // Code is checked when it is stored ahead, and again with the version that runs it.
    let stored_ahead = package.modules.values().filter(|module| {
        let mut sent = plan.stored.iter().flatten();
        sent.any(|code| code.as_slice() == module.code)
    });
    let checked =
        package
            .modules
            .values()
            .chain(stored_ahead)
            .fold(CodeSize::default(), |size, module| CodeSize {
                modules: size.modules + 1,
                bytes: size.bytes + module.code.len() as u64,
                operators: size.operators + u64::from(module.operators),
            });
    let bytes = plan
        .stored
        .iter()
        .flatten()
        .chain(&plan.deployed)
        .map(|module| module.len())
        .sum::<usize>()
        + package.manifest_bytes()?.len();
    let byte_price = fees
        .storage
        .storage_disk_usage_credit_per_byte
        .saturating_add(fees.storage.storage_processing_credit_per_byte);
    Ok(DeploymentCost {
        transitions: plan.stored.len() + 1,
        registration,
        storage: byte_price.saturating_mul(bytes as u64),
        admission: checked
            .admission_fee(&fees.smart_contract)
            .map_err(Box::new)?,
        poll: fees.smart_contract.version_poll_fee,
    })
}
