//! The engine of the node, and the modules it has compiled.

use crate::error::Error;
use crate::profile::admission_profile;
use dashvm::abi::Id;
use dashvm::validation::{prepare_module, PreparedModule, Profile};
use dashvm::{CompiledModule, ModuleFacts, Runtime};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use moka::sync::Cache;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Bytes of memory the modules that stay loaded may take.
const CACHED_MODULE_BYTES: u64 = 256 << 20;

static SHARED: OnceLock<ContractRuntime> = OnceLock::new();

/// Runs contracts, and keeps the modules it compiled.
///
/// A version is compiled in the background once it is deployed, which the evonodes give each
/// other time for. Whether that is done, and what is in memory, changes how long a call takes,
/// never what it costs or does: a call pays for the code it loads by its size, loaded or not.
pub struct ContractRuntime {
    engine: Runtime,
    modules: Cache<ModuleKey, Arc<CompiledModule>>,
    /// What was found out about each module this process compiled or loaded so far.
    known: Mutex<BTreeMap<ModuleKey, ModuleFacts>>,
    deployments: Mutex<Deployments>,
    were_committed: Condvar,
}

/// The contracts that were given code lately.
#[derive(Default)]
struct Deployments {
    /// By blocks that may never be committed.
    executed: BTreeSet<Identifier>,
    /// The same, once a block was committed. Whether it was theirs, the state tells.
    committed: BTreeSet<Identifier>,
}

/// The code of a module, and the protocol version whose prices are built into it.
pub type ModuleKey = (Id, u32);

/// A module of a contract that a block runs.
pub(crate) struct ModuleSource<'a, 'db: 'a> {
    pub(crate) drive: &'a Drive,
    pub(crate) contract_id: Identifier,
    pub(crate) code_hash: Id,
    pub(crate) transaction: TransactionArg<'db, 'a>,
    pub(crate) platform_version: &'a PlatformVersion,
}

impl ModuleSource<'_, '_> {
    fn key(&self) -> ModuleKey {
        (self.code_hash, self.platform_version.protocol_version)
    }

    fn prepared(&self) -> Result<PreparedModule, Error> {
        let code = stored_module(
            self.drive,
            self.contract_id,
            self.code_hash,
            self.transaction,
            self.platform_version,
        )?;
        prepare_stored(
            &code,
            self.contract_id,
            &stored_profile(self.platform_version)?,
        )
    }
}

impl ContractRuntime {
    /// Starts an engine that keeps the modules it compiled in memory.
    pub fn new() -> Result<Self, Error> {
        Ok(Self::with(Runtime::new()?))
    }

    /// Starts an engine that keeps them in a directory too, where nothing but this node may
    /// write.
    pub fn keeping_artifacts_in(directory: &Path) -> Result<Self, Error> {
        Ok(Self::with(Runtime::keeping_artifacts_in(directory)?))
    }

    fn with(engine: Runtime) -> Self {
        Self {
            engine,
            modules: Cache::builder()
                .max_capacity(CACHED_MODULE_BYTES)
                .weigher(|_, module: &Arc<CompiledModule>| {
                    u32::try_from(module.memory_bytes()).unwrap_or(u32::MAX)
                })
                .build(),
            known: Mutex::default(),
            deployments: Mutex::default(),
            were_committed: Condvar::new(),
        }
    }

    /// The runtime of this process. A compiled module depends on nothing but its code and the
    /// protocol version, so whatever runs in the process can share it.
    pub fn shared() -> Result<&'static ContractRuntime, Error> {
        if let Some(runtime) = SHARED.get() {
            return Ok(runtime);
        }
        let started = Self::new()?;
        Ok(SHARED.get_or_init(|| started))
    }

    /// Makes this the runtime of the process, unless one was started before.
    pub fn share(self) -> &'static ContractRuntime {
        SHARED.get_or_init(|| self)
    }

    pub(crate) fn engine(&self) -> &Runtime {
        &self.engine
    }

    /// Remembers that a block being executed gives a contract code, which is compiled in the
    /// background once a block is committed. Nothing is done for a block that is not.
    pub fn deployed(&self, contract_id: Identifier) {
        lock(&self.deployments).executed.insert(contract_id);
    }

    /// Has the code compiled in the background that the committed block deployed.
    pub fn block_committed() {
        let Some(runtime) = SHARED.get() else {
            return;
        };
        let mut deployments = lock(&runtime.deployments);
        if !deployments.executed.is_empty() {
            let executed = std::mem::take(&mut deployments.executed);
            deployments.committed.extend(executed);
            runtime.were_committed.notify_all();
        }
    }

    /// The contracts that were given code since this was last asked. Waits for the first one, but
    /// not longer than `patience`.
    pub(crate) fn take_deployed(&self, patience: Duration) -> BTreeSet<Identifier> {
        let waited = self.were_committed.wait_timeout_while(
            lock(&self.deployments),
            patience,
            |deployments| deployments.committed.is_empty(),
        );
        let (mut deployments, _) = waited.unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut deployments.committed)
    }

    /// What is known of a module without compiling it, if anything is.
    pub(crate) fn known(&self, key: &ModuleKey) -> Option<ModuleFacts> {
        lock(&self.known).get(key).copied()
    }

    /// The names under which the machine code of the known modules is kept.
    pub(crate) fn known_artifacts(&self) -> BTreeSet<Id> {
        let known = lock(&self.known);
        known.values().map(|facts| facts.artifact).collect()
    }

    /// Compiles a module or finds what was kept of it, and remembers what running it costs.
    pub(crate) fn get_ready(&self, key: ModuleKey, prepared: &PreparedModule) -> Result<(), Error> {
        self.loaded(key, || Ok(prepared.clone())).map(|_| ())
    }

    /// What a module costs to load and to run. It is the same on every node.
    pub(crate) fn facts(&self, source: &ModuleSource) -> Result<ModuleFacts, Error> {
        match self.known(&source.key()) {
            Some(facts) => Ok(facts),
            None => self.module(source).map(|module| module.facts()),
        }
    }

    /// A module ready to run.
    pub(crate) fn module(&self, source: &ModuleSource) -> Result<Arc<CompiledModule>, Error> {
        self.loaded(source.key(), || source.prepared())
    }

    /// A module from memory, or from where its machine code is kept, or else compiled. Whoever
    /// asks for it meanwhile waits.
    fn loaded(
        &self,
        key: ModuleKey,
        prepare: impl FnOnce() -> Result<PreparedModule, Error>,
    ) -> Result<Arc<CompiledModule>, Error> {
        let load = || {
            if let Some(facts) = self.known(&key) {
                if let Some(module) = self.engine.reload(facts)? {
                    return Ok(module);
                }
            }
            let module = self.engine.compile(&prepare()?)?;
            lock(&self.known).insert(key, module.facts());
            Ok(module)
        };
        self.modules.try_get_with(key, load).map_err(Error::Module)
    }
}

/// What a panic interrupted here is whole all the same.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn stored_module(
    drive: &Drive,
    contract_id: Identifier,
    code_hash: Id,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, Error> {
    drive
        .fetch_contract_module(
            contract_id,
            code_hash,
            transaction,
            &mut vec![],
            platform_version,
        )?
        .ok_or_else(|| {
            Error::Corrupted(format!(
                "contract {contract_id} has no module {}",
                Identifier::new(code_hash)
            ))
        })
}

pub(crate) fn stored_profile(platform_version: &PlatformVersion) -> Result<Profile, Error> {
    Ok(admission_profile(platform_version)?.for_stored_code())
}

pub(crate) fn prepare_stored(
    code: &[u8],
    contract_id: Identifier,
    profile: &Profile,
) -> Result<PreparedModule, Error> {
    prepare_module(code, profile).map_err(|error| {
        Error::Corrupted(format!(
            "contract {contract_id} stores a module that is not valid: {error}"
        ))
    })
}
