//! Compiles in the background what blocks will run.

use crate::code::{prepare_stored, stored_module, stored_profile, ContractRuntime, ModuleKey};
use crate::error::Error;
use dashvm::abi::Id;
use dpp::prelude::{Identifier, TimestampMillis};
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime};

/// Contracts whose state is read at once.
const CONTRACTS_PER_READ: u16 = 100;

/// How long an order holds in which contracts are compiled, while the evonodes set the time of
/// others.
const ORDER_HOLDS_FOR: Duration = Duration::from_secs(10);

/// When a module that failed to compile is tried again: it may have been this node that failed.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// How long it takes at most to notice that the node stops.
const PATIENCE: Duration = Duration::from_secs(1);

/// What a node has compiled in the background: every version that can be called or waits to be.
/// That is what it finds missing when it starts, which after an update of the node can be all of
/// them, and what each block deploys.
pub struct BackgroundCompiler<'a> {
    /// The runtime of the node.
    pub runtime: &'a ContractRuntime,
    /// Its state.
    pub drive: &'a Drive,
    /// The time and the protocol version of the last block. `None` before the first.
    pub last_block: &'a dyn Fn() -> Option<(TimestampMillis, &'static PlatformVersion)>,
    /// Compiles an instrumented module and keeps its machine code where the runtime does. A
    /// module it fails on is tried again later, unless a block runs it before.
    pub compile: &'a dyn Fn(&[u8]) -> Result<(), String>,
    /// Whether the node stops.
    pub is_stopping: &'a dyn Fn() -> bool,
}

/// The modules that failed to compile.
pub type Failures = BTreeMap<ModuleKey, CompileFailure>;

/// Which contracts a module failed to compile for, and when.
pub struct CompileFailure {
    contracts: BTreeSet<Identifier>,
    at: Instant,
}

/// The modules of a contract that wait to be compiled, in the order in which they are: those of
/// versions that can be called already first, then those of the version that activates soonest. The
/// ones whose time is not set come last, in the order of their deployment.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Task {
    activates_at_ms: TimestampMillis,
    deployed_at_ms: TimestampMillis,
    contract_id: Identifier,
    modules: BTreeSet<Id>,
}

impl BackgroundCompiler<'_> {
    /// Compiles until the node stops.
    pub fn run(&self) {
        let mut failed = self.compile_stored();
        let mut waiting = BTreeSet::new();
        while !(self.is_stopping)() {
            waiting.extend(self.runtime.take_deployed(PATIENCE));
            let due = failed.extract_if(.., |_, failure| failure.at.elapsed() > RETRY_AFTER);
            waiting.extend(due.flat_map(|(_, failure)| failure.contracts));
            if self.compile_all(&waiting, &mut failed) {
                waiting.clear();
            }
        }
    }

    /// Compiles what is missing of the contracts in the state, and deletes the machine code nobody
    /// needs any more. Returns the modules it failed on.
    pub fn compile_stored(&self) -> Failures {
        let started = SystemTime::now();
        let mut failed = Failures::new();
        let Some(mut waiting) = logged(self.contracts_with_code()) else {
            return failed;
        };
        while !self.compile_all(&waiting, &mut failed) {
            if (self.is_stopping)() {
                return failed;
            }
            waiting.extend(self.runtime.take_deployed(Duration::ZERO));
        }
        let needed = self.runtime.known_artifacts();
        let engine = self.runtime.engine();
        engine.delete_artifacts_except(&needed, started);
        tracing::info!(modules = needed.len(), "every contract is compiled");
        failed
    }

    /// Compiles what these contracts wait for. Returns whether it is done, which it may not be when
    /// it is time to put the rest in order again.
    fn compile_all(&self, waiting: &BTreeSet<Identifier>, failed: &mut Failures) -> bool {
        let Some((time_ms, platform_version)) = (self.last_block)() else {
            return waiting.is_empty();
        };
        let mut tasks: Vec<Task> = waiting
            .iter()
            .filter_map(|contract_id| logged(self.tasks(*contract_id, time_ms, platform_version)))
            .flatten()
            .collect();
        tasks.sort();
        // After the reading: however long that takes, each round compiles something.
        let ordered_at = Instant::now();
        // Also for the last version this node knows, so that activating it finds them ready.
        let mut priced = vec![platform_version, PlatformVersion::latest()];
        priced.dedup_by_key(|version| version.protocol_version);
        for task in tasks {
            for (code_hash, priced) in task
                .modules
                .iter()
                .flat_map(|code_hash| priced.iter().map(move |priced| (*code_hash, *priced)))
            {
                let key = (code_hash, priced.protocol_version);
                if self.runtime.known(&key).is_some() {
                    continue;
                }
                if let Some(failure) = failed.get_mut(&key) {
                    failure.contracts.insert(task.contract_id);
                    continue;
                }
                if (self.is_stopping)() || ordered_at.elapsed() > ORDER_HOLDS_FOR {
                    return false;
                }
                let compiled = self.compile_module(key, priced, platform_version);
                if let Err(reason) = compiled {
                    if (self.is_stopping)() {
                        return false;
                    }
                    failed.insert(
                        key,
                        CompileFailure {
                            contracts: BTreeSet::from([task.contract_id]),
                            at: Instant::now(),
                        },
                    );
                    tracing::error!(
                        contract_id = %task.contract_id,
                        module = %Identifier::new(code_hash),
                        reason,
                        "a module of a contract does not compile"
                    );
                }
            }
        }
        true
    }

    /// # Parameters
    /// - `priced`: the protocol version whose prices the module gets.
    /// - `platform_version`: the version of the state it is read from.
    fn compile_module(
        &self,
        key: ModuleKey,
        priced: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(), String> {
        let reason = |error: Error| error.to_string();
        let code = stored_module(self.drive, key.0, None, platform_version).map_err(reason)?;
        let profile = stored_profile(priced).map_err(reason)?;
        let prepared = prepare_stored(&code, key.0, &profile).map_err(reason)?;
        if !self.runtime.engine().keeps(&prepared) {
            (self.compile)(&prepared.wasm)?;
        }
        // Where nothing can be kept, as on a full disk, this compiles it again, which is known to
        // end well by now.
        self.runtime.get_ready(key, &prepared).map_err(reason)
    }

    fn contracts_with_code(&self) -> Result<BTreeSet<Identifier>, Error> {
        let mut found = BTreeSet::new();
        let Some((_, platform_version)) = (self.last_block)() else {
            return Ok(found);
        };
        if platform_version.system_limits.smart_contracts.is_none() {
            return Ok(found);
        }
        loop {
            let contracts = self.drive.fetch_contracts_with_code(
                found.last().copied(),
                CONTRACTS_PER_READ,
                None,
                platform_version,
            )?;
            if contracts.is_empty() {
                return Ok(found);
            }
            found.extend(contracts);
        }
    }

    /// What a contract has a block run: the versions that can be called, the active one, whose
    /// predicates outlive its support, and the one that waits. Nothing if the block that deployed
    /// it was not committed.
    fn tasks(
        &self,
        contract_id: Identifier,
        time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Task>, Error> {
        let state = self.drive.fetch_contract_execution_state(
            contract_id,
            None,
            &mut vec![],
            platform_version,
        )?;
        let Some(state) = state else {
            return Ok(vec![]);
        };
        let state = state.v0();
        let mut running = Task {
            activates_at_ms: 0,
            deployed_at_ms: 0,
            contract_id,
            modules: BTreeSet::new(),
        };
        let mut tasks = vec![];
        for number in 1..=state.last_version {
            let Some(version) = self.drive.fetch_executable_version(
                contract_id,
                number,
                None,
                &mut vec![],
                platform_version,
            )?
            else {
                continue;
            };
            let bound = version.manifest().modules().iter();
            let modules = bound.map(|module| module.code_hash);
            let pending = state.pending.as_ref();
            if let Some(pending) = pending.filter(|pending| pending.version == number) {
                tasks.push(Task {
                    activates_at_ms: pending.activates_at_ms.unwrap_or(TimestampMillis::MAX),
                    deployed_at_ms: pending.deployed_at_ms,
                    contract_id,
                    modules: modules.collect(),
                });
            } else if version.is_callable_at(time_ms) || state.active_version == Some(number) {
                running.modules.extend(modules);
            }
        }
        tasks.push(running);
        Ok(tasks)
    }
}

fn logged<T>(result: Result<T, Error>) -> Option<T> {
    let log = |error: &Error| {
        tracing::error!(%error, "a contract is compiled when it is first called");
    };
    result.inspect_err(log).ok()
}
