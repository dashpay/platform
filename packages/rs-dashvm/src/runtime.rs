use crate::artifacts::{self, Artifacts};
use crate::budget::Budget;
use crate::error::{NodeFault, Refused, Stop};
use crate::invocation::{self, Invocation};
use crate::program::Program;
use dashvm_abi::host::{HostRequest, HostResponse};
use dashvm_abi::Id;
use dashvm_validation::PreparedModule;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;
use wasmtime::{Config, Engine, Inlining, InstancePre, Linker, Module, OptLevel, Strategy};

/// The native stack compiled code may use. A native frame holds no more than sixteen bytes for
/// each byte of the logical frame, and a fixed part, so the logical stack always ends first.
const GUEST_STACK_BYTES: usize = 32 << 20;

/// What the host has left once the guest used all of its stack.
const HOST_STACK_BYTES: usize = 16 << 20;

/// What a loaded module takes beside its machine code: its share of the memory map of the process,
/// which has only so many entries, and for each unit loading it costs, which counts what it holds.
const MODULE_BYTES: usize = 64 << 10;
const BYTES_PER_LOAD_UNIT: u64 = 2;

/// Answers what a guest asks for.
pub trait Host {
    /// Performs one request. `budget` is what the guest has left; what the host uses for it is
    /// taken from there. A call to another contract runs that contract from inside this one.
    ///
    /// A refusal ends the call. The host keeps the reason.
    fn request(
        &mut self,
        request: HostRequest,
        budget: &mut Budget,
    ) -> Result<HostResponse, Refused>;
}

/// The bounds and prices of what a guest and the host exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLimits {
    /// Units every call to the host costs.
    pub host_call_units: u32,
    /// Units every item of a request costs that is read when it is decoded.
    pub request_item_units: u32,
    /// Units entering a module costs.
    pub module_entry_units: u32,
    /// Units every byte costs that is copied in or out of a guest.
    pub byte_units: u32,
    /// Units each copy between a guest and the host costs beside that, unless it copies nothing.
    pub copy_units: u32,
    /// Bytes of the table of the lines a module used last, which is emptied when it is entered.
    pub line_table_bytes: u32,
    /// Bytes of an encoded request.
    pub request_bytes: u32,
    /// Bytes an entry returns.
    pub return_bytes: u32,
    /// Bytes of the message of a rejection.
    pub message_bytes: u32,
}

/// Compiles and runs modules.
pub struct Runtime {
    engine: Engine,
    engine_id: Id,
    linker: Linker<Invocation>,
    artifacts: Option<Artifacts>,
}

/// A module ready to run.
pub struct CompiledModule {
    pub(crate) instance: InstancePre<Invocation>,
    pub(crate) initial_pages: u32,
    /// Pages of the table of the lines used last, which count against no limit.
    pub(crate) table_pages: u32,
    pub(crate) facts: ModuleFacts,
    memory_bytes: usize,
}

impl CompiledModule {
    /// What it takes of the memory of this node, about.
    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes
    }

    /// What is worth remembering of it.
    pub fn facts(&self) -> ModuleFacts {
        self.facts
    }
}

/// What stays known of a module that was compiled or loaded once. It says what running it costs,
/// and is enough to load what was kept of it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModuleFacts {
    /// The name its machine code is kept under.
    pub artifact: Id,
    /// What loading it costs a call, in computation units.
    pub load_units: u64,
    /// What creating an instance of it costs.
    pub instance_units: u64,
}

impl Runtime {
    /// Starts the engine.
    pub fn new() -> Result<Self, NodeFault> {
        Self::with(&config())
    }

    fn with(config: &Config) -> Result<Self, NodeFault> {
        let fault = |error| NodeFault::new("the engine does not start", error);
        let engine = Engine::new(config).map_err(fault)?;
        let mut linker = Linker::new(&engine);
        invocation::link(&mut linker).map_err(fault)?;
        Ok(Self {
            engine_id: artifacts::id_of(&engine),
            engine,
            linker,
            artifacts: None,
        })
    }

    /// Starts the engine, and has it keep the machine code it makes in a directory.
    ///
    /// Nothing but this node may write there: what is found there runs.
    pub fn keeping_artifacts_in(directory: &Path) -> Result<Self, NodeFault> {
        let artifacts = Artifacts::open(directory).map_err(|error| {
            NodeFault::new("the directory for compiled contracts cannot be used", error)
        })?;
        Ok(Self {
            artifacts: Some(artifacts),
            ..Self::new()?
        })
    }

    /// Compiles a module, or takes what was kept of it.
    pub fn compile(&self, prepared: &PreparedModule) -> Result<Arc<CompiledModule>, NodeFault> {
        let facts = ModuleFacts {
            artifact: self.artifact_of(prepared),
            load_units: prepared.load_units,
            instance_units: prepared.instance_units,
        };
        let module = match self.kept(&facts.artifact) {
            Some(module) => module,
            None => self.translated_and_kept(&prepared.wasm, &facts.artifact)?,
        };
        self.linked(module, facts)
    }

    /// Loads what this runtime kept of a module it compiled or loaded before. `None` if nothing
    /// is there.
    pub fn reload(&self, facts: ModuleFacts) -> Result<Option<Arc<CompiledModule>>, NodeFault> {
        self.kept(&facts.artifact)
            .map(|module| self.linked(module, facts))
            .transpose()
    }

    /// Whether it keeps the machine code of a module, whole.
    pub fn keeps(&self, prepared: &PreparedModule) -> bool {
        let name = self.artifact_of(prepared);
        self.artifacts
            .as_ref()
            .is_some_and(|artifacts| artifacts.read(&name).is_some())
    }

    /// Compiles an instrumented module only to keep its machine code, for another process.
    pub fn compile_for_others(&self, wasm: &[u8]) -> Result<(), NodeFault> {
        let name = artifacts::name_of(&self.engine_id, wasm);
        self.translated_and_kept(wasm, &name).map(|_| ())
    }

    fn linked(&self, module: Module, facts: ModuleFacts) -> Result<Arc<CompiledModule>, NodeFault> {
        let initial_pages = module
            .get_export(dashvm_abi::imports::MEMORY)
            .and_then(|export| export.memory().map(|memory| memory.minimum()))
            .and_then(|pages| u32::try_from(pages).ok())
            .ok_or_else(|| NodeFault("a module exports no memory".to_string()))?;
        let instance = self
            .linker
            .instantiate_pre(&module)
            .map_err(|error| NodeFault::new("a module does not link", error))?;
        let table_pages = module
            .get_export(dashvm_abi::imports::LINES_MEMORY)
            .and_then(|export| export.memory().map(|memory| memory.minimum()))
            .and_then(|pages| u32::try_from(pages).ok())
            .unwrap_or_default();
        let image = module.image_range();
        let image_bytes = (image.end as usize).saturating_sub(image.start as usize);
        let held_bytes = facts.load_units.saturating_mul(BYTES_PER_LOAD_UNIT);
        Ok(Arc::new(CompiledModule {
            instance,
            initial_pages,
            table_pages,
            facts,
            memory_bytes: image_bytes
                .saturating_add(MODULE_BYTES)
                .saturating_add(usize::try_from(held_bytes).unwrap_or(usize::MAX)),
        }))
    }

    /// Deletes the machine code kept before `time`, except that of `needed`, which names it as
    /// [`Self::artifact_of`] does.
    pub fn delete_artifacts_except(&self, needed: &BTreeSet<Id>, time: SystemTime) {
        if let Some(Err(error)) = self
            .artifacts
            .as_ref()
            .map(|artifacts| artifacts.retain(needed, time))
        {
            tracing::warn!(%error, "compiled contracts nobody needs are not deleted");
        }
    }

    /// The name under which the machine code of a module is kept.
    pub fn artifact_of(&self, prepared: &PreparedModule) -> Id {
        artifacts::name_of(&self.engine_id, &prepared.wasm)
    }

    /// `None` also for what this engine finds it cannot run. It is loaded from the bytes that were
    /// checked, not from their file, which each loaded module would keep open.
    #[allow(unsafe_code)]
    fn kept(&self, name: &Id) -> Option<Module> {
        let artifact = self.artifacts.as_ref()?.read(name)?;
        // SAFETY: `Module::serialize` made these bytes: their checksum holds, and they come from a
        // directory only this node writes to.
        unsafe { Module::deserialize(&self.engine, artifact) }
            .inspect_err(|error| tracing::warn!(%error, "a compiled contract is not loaded"))
            .ok()
    }

    fn translated_and_kept(&self, wasm: &[u8], name: &Id) -> Result<Module, NodeFault> {
        let module = Module::new(&self.engine, wasm)
            .map_err(|error| NodeFault::new("a module does not compile", error))?;
        let Some(artifacts) = &self.artifacts else {
            return Ok(module);
        };
        let saved = module
            .serialize()
            .map_err(|error| error.to_string())
            .and_then(|artifact| {
                artifacts
                    .save(name, &artifact)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = saved {
            tracing::warn!(error, "a compiled contract is not kept");
        }
        Ok(module)
    }

    /// Runs one function of a program and returns the bytes it returned.
    ///
    /// `budget` holds what is left afterwards, whatever the outcome, except that memory and
    /// instances are given back.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        program: &Arc<Program>,
        module: &str,
        export: &str,
        arguments: Vec<u8>,
        limits: &RuntimeLimits,
        budget: &mut Budget,
        host: &mut dyn Host,
    ) -> Result<Vec<u8>, Stop> {
        let (pages, instances) = (budget.pages, budget.instances);
        let result = stacker::grow(GUEST_STACK_BYTES + HOST_STACK_BYTES, || {
            invocation::run(
                &self.engine,
                program.clone(),
                module,
                export,
                arguments,
                *limits,
                budget,
                host,
            )
        });
        budget.pages = pages;
        budget.instances = instances;
        result
    }
}

/// Fixes everything that could make two nodes disagree: which features exist, how a NaN looks,
/// how much native stack there is. Metering is not here, since the modules meter themselves.
///
/// Admission refuses a module with a second memory. The engine takes one, as metering adds it.
///
/// The optimizer is off, so that the machine code does what the module says, which is what the units
/// were measured for.
fn config() -> Config {
    let mut config = Config::new();
    config
        .strategy(Strategy::Cranelift)
        .cranelift_opt_level(OptLevel::None)
        .cranelift_nan_canonicalization(true)
        .compiler_inlining(Inlining::No)
        .async_stack_size(GUEST_STACK_BYTES + HOST_STACK_BYTES)
        .max_wasm_stack(GUEST_STACK_BYTES)
        .memory_init_cow(false)
        .wasm_backtrace_max_frames(None)
        .generate_address_map(false)
        .native_unwind_info(false)
        .wasm_multi_value(false)
        .wasm_multi_memory(true)
        .wasm_memory64(false)
        .wasm_extended_const(false)
        .wasm_tail_call(false)
        .wasm_simd(false)
        .wasm_relaxed_simd(false)
        .wasm_bulk_memory(true);
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::ModuleVersionStrategy;

    #[test]
    fn should_not_take_the_machine_code_of_another_engine_for_its_own() {
        let id_of = |config: &Config| Runtime::with(config).expect("an engine").engine_id;
        let ours = id_of(&config());
        assert_eq!(ours, id_of(&config()));
        assert_ne!(ours, id_of(config().cranelift_opt_level(OptLevel::Speed)));
        assert_ne!(ours, id_of(config().cranelift_nan_canonicalization(false)));
        let release = ModuleVersionStrategy::Custom("48.0.13".to_string());
        let other = config().module_version(release).map(|config| id_of(config));
        assert_ne!(ours, other.expect("a version"));
    }
}
