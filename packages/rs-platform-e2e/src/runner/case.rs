use crate::context::CaseContext;
use futures::future::BoxFuture;
use std::{sync::Arc, time::Duration};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Tier {
    Smoke,
    #[default]
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    CoreRpc,
    Faucet,
    MinProtocol(u32),
    FastBlocks,
}

#[derive(Debug, Clone, Copy)]
pub enum Funding {
    AssetLock(u64),
    UnbroadcastAssetLock(u64),
    Payment(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fixture {
    SharedDocumentsContract,
}

#[derive(Clone, Copy)]
pub struct ExpectedFailure {
    pub step: &'static str,
    pub fingerprint: Fingerprint,
    pub issue: &'static str,
}

#[derive(Clone, Copy)]
pub enum Fingerprint {
    ConsensusCode(u32),
    ErrorContains(&'static str),
}

pub type CaseFn = fn(Arc<CaseContext>) -> BoxFuture<'static, anyhow::Result<()>>;
#[derive(Clone, Copy)]
pub struct Case {
    pub name: &'static str,
    pub tier: Tier,
    pub requires: &'static [Requirement],
    pub steps: &'static [&'static str],
    pub funding: &'static [Funding],
    pub fixtures: &'static [Fixture],
    pub core_blocks: u8,
    pub timeout: Duration,
    pub legacy: &'static [&'static str],
    pub expected_failure: Option<ExpectedFailure>,
    pub run: CaseFn,
}

#[macro_export]
macro_rules! case {
    ($name:literal, $tier:ident, [$($legacy:literal),*], $run:expr) => {
        $crate::runner::Case {
            name: $name,
            tier: $crate::runner::Tier::$tier,
            requires: &[],
            steps: &[],
            funding: &[],
            fixtures: &[],
            core_blocks: 0,
            timeout: std::time::Duration::from_secs(300),
            legacy: &[$($legacy),*],
            expected_failure: None,
            run: |ctx| Box::pin(($run)(ctx)),
        }
    };
}

/// Offline funding estimate in slots and duffs, including one split transaction.
pub fn declared_cost(cases: &[Case]) -> (usize, u128) {
    let shared = cases
        .iter()
        .any(|case| case.fixtures.contains(&Fixture::SharedDocumentsContract));
    let slots = cases
        .iter()
        .flat_map(|case| case.funding.iter().copied())
        .chain(shared.then_some(Funding::AssetLock(30_000_000)));
    let mut cost = 0;
    let mut count = 0;
    for slot in slots {
        count += 1;
        cost += match slot {
            Funding::AssetLock(amount) | Funding::UnbroadcastAssetLock(amount) => {
                u128::from(amount) + 2_000
            }
            Funding::Payment(amount) => u128::from(amount) + 1_000,
        };
    }
    if count > 0 {
        cost += 100_000;
    }
    (count, cost)
}
