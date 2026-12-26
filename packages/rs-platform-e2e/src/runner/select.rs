use super::{Case, Requirement, Tier};
use crate::{config::E2eConfig, context::NetworkFacts};

#[derive(clap::Args, Default)]
pub struct Selection {
    #[arg(value_name = "FILTER")]
    pub filters: Vec<String>,
    #[arg(long, default_value = "full", value_enum)]
    pub tier: Tier,
    #[arg(long)]
    pub exact: bool,
    #[arg(long)]
    pub skip: Vec<String>,
}

pub enum Planned {
    Run(Case),
    Skip(Case, String),
}

impl Selection {
    pub fn matching(&self, cases: &[Case]) -> Vec<Case> {
        cases
            .iter()
            .copied()
            .filter(|c| {
                let matches = |p: &String| {
                    if self.exact {
                        c.name == p
                    } else {
                        c.name.contains(p)
                    }
                };
                (self.tier == Tier::Full || c.tier == Tier::Smoke)
                    && (self.filters.is_empty() || self.filters.iter().any(matches))
                    && !self.skip.iter().any(matches)
            })
            .collect()
    }
}

pub fn select(
    cases: &[Case],
    opts: &Selection,
    facts: &NetworkFacts,
    config: &E2eConfig,
) -> Vec<Planned> {
    opts.matching(cases)
        .into_iter()
        .map(|case| {
            let reason = case.requires.iter().find_map(|req| match req {
                Requirement::CoreRpc if config.core_rpc.is_none() => Some("no Core RPC".into()),
                Requirement::Faucet if config.faucet.is_none() => Some("no faucet key".into()),
                Requirement::FastBlocks if facts.core_block_seconds > 60 => Some(format!(
                    "Core block interval {}s exceeds 60s",
                    facts.core_block_seconds
                )),
                Requirement::MinProtocol(n) if facts.protocol_version < *n => Some(format!(
                    "requires protocol {n}, network is at {}",
                    facts.protocol_version
                )),
                _ => None,
            });
            match reason {
                Some(why) => Planned::Skip(case, why),
                None => Planned::Run(case),
            }
        })
        .collect()
}
