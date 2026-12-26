//! What a contract's workspace says about it in `[workspace.metadata.dash-contract]`.
//!
//! ```toml
//! [workspace.metadata.dash-contract]
//! # What the generated clients call the contract.
//! name = "score-board"
//! # Tokens, groups, configuration: everything of a data contract but its document types. The
//! # string `$contractId` in it stands for the id the contract gets when it is created.
//! contract = "contract.json"
//! # What the code may ask of Platform. Anything else is refused when it is asked for.
//! capabilities = ["readDocuments", "writeDocuments", "credits"]
//!
//! [workspace.metadata.dash-contract.policy]
//! update = "ownerWithContractApproval"
//! notice-ms = 86400000
//! receipts = { keepFor = 2592000000 }
//! deposits = { credits = true, bucket = "donations" }
//!
//! [workspace.metadata.dash-contract.modules.scores]
//! package = "scores"
//! dependencies = ["points"]
//! ```

use crate::error::{BuildError, Result};
use dashvm::abi::manifest::{
    Capability, Deposits, Policy, ReceiptPolicy, TokenDeposits, UpdatePolicy,
};
use dashvm::abi::{Id, MAIN_BUCKET};
use dpp::prelude::Identifier;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// The configuration of a contract.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    /// What the generated clients call the contract.
    pub name: String,
    /// A JSON file with the parts of the data contract no code declares, beside the workspace's
    /// `Cargo.toml`.
    pub contract: Option<String>,
    /// What the modules may ask of the host.
    #[serde(default)]
    pub capabilities: BTreeSet<Capability>,
    /// The rules the version runs under.
    #[serde(default)]
    pub policy: PolicyConfig,
    /// The modules, by name.
    pub modules: BTreeMap<String, ModuleConfig>,
}

/// One module.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ModuleConfig {
    /// The package of the workspace it is built from, which has a `cdylib` target.
    pub package: String,
    /// The modules it calls.
    #[serde(default)]
    pub dependencies: BTreeSet<String>,
}

/// The rules a version runs under.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case", default)]
pub struct PolicyConfig {
    /// Who may replace it.
    pub update: Option<UpdatePolicy>,
    /// How long before a change the contract promises to announce it.
    pub notice_ms: u64,
    /// Which receipts are kept.
    pub receipts: Option<ReceiptPolicy>,
    /// What the contract takes in outside of a method call.
    pub deposits: DepositsConfig,
}

/// What a contract takes in outside of a method call.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case", default)]
pub struct DepositsConfig {
    /// Whether credits are taken.
    pub credits: bool,
    /// Whether every token is taken.
    pub any_token: bool,
    /// The tokens that are taken, by their ids in base58.
    pub tokens: Vec<String>,
    /// The bucket they go to.
    pub bucket: Option<String>,
}

impl PolicyConfig {
    pub(crate) fn policy(&self) -> Result<Policy> {
        let deposits = &self.deposits;
        let tokens = match (deposits.any_token, deposits.tokens.as_slice()) {
            (true, []) => TokenDeposits::Any,
            (false, []) => TokenDeposits::None,
            (false, tokens) => {
                let ids: BTreeSet<Id> = tokens.iter().map(|id| token(id)).collect::<Result<_>>()?;
                TokenDeposits::Listed(ids.into_iter().collect())
            }
            (true, _) => {
                return Err(BuildError::Config(
                    "`any-token` takes the listed `tokens` already".to_string(),
                ))
            }
        };
        let default = Policy::default();
        Ok(Policy {
            update: self.update.unwrap_or(default.update),
            notice_ms: self.notice_ms,
            receipts: self.receipts.unwrap_or(default.receipts),
            deposits: Deposits {
                credits: deposits.credits,
                tokens,
                bucket: deposits
                    .bucket
                    .clone()
                    .unwrap_or_else(|| MAIN_BUCKET.to_string()),
            },
        })
    }
}

fn token(id: &str) -> Result<Id> {
    Identifier::from_base58_text(id)
        .map(|id| id.to_buffer())
        .ok_or_else(|| BuildError::Config(format!("{id} is not the id of a token")))
}
