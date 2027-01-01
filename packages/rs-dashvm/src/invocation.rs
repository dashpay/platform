//! One contract frame: the instances of its modules, and the functions they import.

use crate::budget::Budget;
use crate::error::{Failure, NodeFault, Stop};
use crate::program::Program;
use crate::runtime::{Host, RuntimeLimits};
use dashvm_abi::codec::{decode_counted, encode};
use dashvm_abi::host::{HostRequest, HostResponse};
use dashvm_abi::imports;
use std::collections::BTreeMap;
use std::ptr::NonNull;
use std::sync::Arc;
use wasmtime::{
    AsContextMut, Caller, Engine, Error, Global, Instance, Linker, Memory, ResourceLimiter, Store,
    StoreContextMut, Trap, Val,
};

const PAGE_BYTES: usize = 65_536;

/// The state behind the functions one contract frame imports.
pub(crate) struct Invocation {
    host: HostPointer,
    program: Arc<Program>,
    limits: RuntimeLimits,
    /// What is left while the host runs. While a guest runs, its counters hold the units, the
    /// stack and the frames.
    budget: Budget,
    memory: MemoryLeft,
    instances: BTreeMap<String, Handles>,
    /// The modules being executed, the running one last.
    running: Vec<Running>,
    /// What `read` copies out next.
    pending: Vec<u8>,
    /// Why the call stops, set by whatever stopped it.
    stop: Option<Stop>,
}

/// The memory a call may still use, which the engine asks for as a guest grows.
struct MemoryLeft {
    pages: u32,
    fault: Option<NodeFault>,
}

struct Running {
    module: String,
    handles: Handles,
    returned: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Handles {
    instance: Instance,
    memory: Memory,
    /// The table of the lines used last.
    lines: Option<Memory>,
    units: Global,
    stack: Global,
    frames: Global,
}

/// The host of a running call. A store cannot hold a borrow, so it holds this instead.
struct HostPointer(NonNull<dyn Host>);

impl HostPointer {
    #[allow(unsafe_code)]
    fn new(host: &mut dyn Host) -> Self {
        // SAFETY: only the lifetime changes. `run` creates the pointer from a borrow it holds
        // until it returns, and the store that owns it is gone by then.
        Self(unsafe {
            std::mem::transmute::<NonNull<dyn Host + '_>, NonNull<dyn Host + 'static>>(
                NonNull::from(host),
            )
        })
    }

    #[allow(unsafe_code)]
    fn get(&mut self) -> &mut dyn Host {
        // SAFETY: see `new`. The pointer is unique, and `&mut self` keeps it from being used
        // twice at once: a host that runs another contract does so in a store of its own.
        unsafe { self.0.as_mut() }
    }
}

/// Adds the functions a module may import.
pub(crate) fn link(linker: &mut Linker<Invocation>) -> wasmtime::Result<()> {
    linker.func_wrap(imports::MODULE, imports::CALL, call)?;
    linker.func_wrap(imports::MODULE, imports::READ, read)?;
    linker.func_wrap(imports::MODULE, imports::RETURN, ret)?;
    linker.func_wrap(imports::MODULE, imports::REJECT, reject)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    engine: &Engine,
    program: Arc<Program>,
    module: &str,
    export: &str,
    arguments: Vec<u8>,
    limits: RuntimeLimits,
    budget: &mut Budget,
    host: &mut dyn Host,
) -> Result<Vec<u8>, Stop> {
    let mut store = Store::try_new(
        engine,
        Invocation {
            host: HostPointer::new(host),
            program,
            limits,
            budget: *budget,
            memory: MemoryLeft {
                pages: budget.pages,
                fault: None,
            },
            instances: BTreeMap::new(),
            running: Vec::new(),
            pending: Vec::new(),
            stop: None,
        },
    )
    .map_err(|error| NodeFault::new("no store", error))?;
    store.limiter(|invocation| &mut invocation.memory);

    let result = enter(&mut store.as_context_mut(), module, export, arguments);
    *budget = store.data().budget;
    result.map_err(|error| stop_of(&mut store.as_context_mut(), error))
}

/// Runs a function of a module, on the budget in the store.
fn enter(
    store: &mut StoreContextMut<Invocation>,
    module: &str,
    export: &str,
    arguments: Vec<u8>,
) -> wasmtime::Result<Vec<u8>> {
    let bytes = arguments.len() as u64;
    let limits = store.data().limits;
    let units = bytes
        .saturating_mul(u64::from(limits.byte_units))
        .saturating_add(u64::from(limits.module_entry_units));
    let charged = store.data_mut().budget.charge(units);
    charged.map_err(|failure| fail(store, failure))?;
    let length = i32::try_from(arguments.len())
        .map_err(|_| fail(store, Failure::TooLong("the arguments")))?;

    let handles = instance_of(store, module)?;
    let entry = handles
        .instance
        .get_typed_func::<i32, ()>(&mut *store, export)
        .map_err(|_| {
            let unknown = Failure::UnknownFunction {
                module: module.to_string(),
                export: export.to_string(),
            };
            fail(store, unknown)
        })?;

    store.data_mut().pending = arguments;
    store.data_mut().running.push(Running {
        module: module.to_string(),
        handles,
        returned: Vec::new(),
    });
    forget_lines(store, &handles);
    give_budget(store, &handles)?;
    let result = entry.call(&mut *store, length);
    // What stopped the call while the host ran said why, and left the budget with the host.
    if let (Err(_), true) = (&result, store.data().stop.is_some()) {
        return result.map(|()| Vec::new());
    }
    let spent = take_budget(store, &handles)?;
    if let Err(error) = result {
        if let Some(no_memory) = store.data_mut().memory.fault.take() {
            return Err(fault(store, no_memory));
        }
        if let Some(failure) = spent {
            return Err(fail(store, failure));
        }
        return Err(match error.downcast_ref::<Trap>() {
            Some(Trap::StackOverflow) | None => {
                fault(store, NodeFault::new("a call broke off", &error))
            }
            Some(_) => fail(store, Failure::Trapped),
        });
    }
    // The lines of its last segment may have cost more than there was.
    if let Some(failure) = spent {
        return Err(fail(store, failure));
    }
    let finished = store.data_mut().running.pop();
    Ok(finished.map(|running| running.returned).unwrap_or_default())
}

/// The instance of a module, created when it is first called.
fn instance_of(store: &mut StoreContextMut<Invocation>, module: &str) -> wasmtime::Result<Handles> {
    if let Some(handles) = store.data().instances.get(module) {
        return Ok(*handles);
    }
    let program = store.data().program.clone();
    let Some(bound) = program.modules.get(module) else {
        let missing = NodeFault(format!("the program has no module {module}"));
        return Err(fault(store, missing));
    };
    let charged = store
        .data_mut()
        .budget
        .charge(bound.code.facts.instance_units);
    charged.map_err(|failure| fail(store, failure))?;
    if bound.code.initial_pages > store.data().memory.pages {
        return Err(fail(store, Failure::OutOfMemory));
    }
    // Each takes gigabytes of addresses, however little memory it uses.
    match store.data().budget.instances.checked_sub(1) {
        Some(left) => store.data_mut().budget.instances = left,
        None => return Err(fail(store, Failure::OutOfMemory)),
    }
    store.data_mut().memory.pages += bound.code.table_pages;
    let instance = bound
        .code
        .instance
        .instantiate(&mut *store)
        .map_err(|error| {
            fault(
                store,
                NodeFault::new("a module cannot be instantiated", error),
            )
        })?;
    let memory = instance.get_memory(&mut *store, imports::MEMORY);
    let lines = instance.get_memory(&mut *store, imports::LINES_MEMORY);
    let units = instance.get_global(&mut *store, imports::UNITS_GLOBAL);
    let stack = instance.get_global(&mut *store, imports::STACK_GLOBAL);
    let frames = instance.get_global(&mut *store, imports::FRAMES_GLOBAL);
    let (Some(memory), Some(units), Some(stack), Some(frames)) = (memory, units, stack, frames)
    else {
        let missing = NodeFault(format!("module {module} is not instrumented"));
        return Err(fault(store, missing));
    };
    let handles = Handles {
        instance,
        memory,
        lines,
        units,
        stack,
        frames,
    };
    store
        .data_mut()
        .instances
        .insert(module.to_string(), handles);
    Ok(handles)
}

/// Has a module go on as one that used no line yet. Code that ran in between leaves little of its memory
/// in the caches, and what a run costs must not depend on what the module did before it.
fn forget_lines(store: &mut StoreContextMut<Invocation>, handles: &Handles) {
    let bytes = store.data().limits.line_table_bytes as usize;
    if let Some(lines) = handles.lines {
        let table = lines.data_mut(store);
        let used = table.len().min(bytes);
        table[..used].fill(0);
    }
}

/// Hands the budget to the counters of a module that is about to run.
fn give_budget(store: &mut StoreContextMut<Invocation>, handles: &Handles) -> wasmtime::Result<()> {
    let budget = store.data().budget;
    let units = i64::try_from(budget.units).unwrap_or(i64::MAX);
    let stack = i32::try_from(budget.stack).unwrap_or(i32::MAX);
    let frames = i32::try_from(budget.frames).unwrap_or(i32::MAX);
    handles.units.set(&mut *store, Val::I64(units))?;
    handles.stack.set(&mut *store, Val::I32(stack))?;
    handles.frames.set(&mut *store, Val::I32(frames))
}

/// Takes the budget back from the counters of a module, and says which of them ran out.
fn take_budget(
    store: &mut StoreContextMut<Invocation>,
    handles: &Handles,
) -> wasmtime::Result<Option<Failure>> {
    let units = handles.units.get(&mut *store).i64();
    let stack = handles.stack.get(&mut *store).i32();
    let frames = handles.frames.get(&mut *store).i32();
    let (Some(units), Some(stack), Some(frames)) = (units, stack, frames) else {
        return Err(fault(
            store,
            NodeFault("a counter has another type".to_string()),
        ));
    };
    let budget = &mut store.data_mut().budget;
    budget.units = u64::try_from(units).unwrap_or(0);
    budget.stack = u32::try_from(stack).unwrap_or(0);
    budget.frames = u32::try_from(frames).unwrap_or(0);
    Ok(if units < 0 {
        Some(Failure::OutOfUnits)
    } else if stack < 0 || frames < 0 {
        Some(Failure::StackOverflow)
    } else {
        None
    })
}

fn call(mut caller: Caller<'_, Invocation>, request: i32, length: i32) -> wasmtime::Result<i32> {
    let mut store = caller.as_context_mut();
    let handles = begin(&mut store)?;
    let limits = store.data().limits;
    let bytes = copy_in(
        &mut store,
        &handles,
        request,
        length,
        limits.request_bytes,
        "a request",
    )?;
    let item_units = u64::from(limits.request_item_units);
    let budget = &mut store.data_mut().budget;
    let (request, items) = decode_counted::<HostRequest>(&bytes, budget.units / item_units.max(1));
    let charged = budget.charge(items.saturating_mul(item_units));
    charged.map_err(|failure| fail(&mut store, failure))?;
    let request = request.map_err(|_| fail(&mut store, Failure::BadRequest))?;
    let runs_code = matches!(
        request,
        HostRequest::CallModule { .. } | HostRequest::CallContract(_)
    );
    let response = match request {
        HostRequest::CallModule {
            module,
            export,
            arguments,
        } => {
            allow_module_call(&mut store, &module, &export)?;
            HostResponse::Returned(enter(&mut store, &module, &export, arguments)?)
        }
        request => {
            let invocation = store.data_mut();
            invocation.budget.pages = invocation.memory.pages;
            let answered = invocation
                .host
                .get()
                .request(request, &mut invocation.budget);
            answered.map_err(|refused| stop(&mut store, Stop::Refused(refused)))?
        }
    };
    let response = encode(&response).map_err(|error| {
        fault(
            &mut store,
            NodeFault::new("an answer cannot be encoded", error),
        )
    })?;
    let charged = store
        .data_mut()
        .budget
        .charge((response.len() as u64).saturating_mul(u64::from(limits.byte_units)));
    charged.map_err(|failure| fail(&mut store, failure))?;
    let length = i32::try_from(response.len())
        .map_err(|_| fail(&mut store, Failure::TooLong("an answer")))?;
    store.data_mut().pending = response;
    if runs_code {
        forget_lines(&mut store, &handles);
    }
    give_budget(&mut store, &handles)?;
    Ok(length)
}

/// Copies what `call` announced, or the arguments. Their bytes were charged when they arrived.
fn read(mut caller: Caller<'_, Invocation>, target: i32) -> wasmtime::Result<()> {
    let mut store = caller.as_context_mut();
    let handles = begin(&mut store)?;
    let pending = std::mem::take(&mut store.data_mut().pending);
    charge_copy(&mut store, pending.len())?;
    handles
        .memory
        .write(&mut store, target as u32 as usize, &pending)
        .map_err(|_| fail(&mut store, Failure::BadRange))?;
    give_budget(&mut store, &handles)
}

fn ret(mut caller: Caller<'_, Invocation>, value: i32, length: i32) -> wasmtime::Result<()> {
    let mut store = caller.as_context_mut();
    let handles = begin(&mut store)?;
    let limit = store.data().limits.return_bytes;
    let bytes = copy_in(&mut store, &handles, value, length, limit, "the result")?;
    if let Some(running) = store.data_mut().running.last_mut() {
        running.returned = bytes;
    }
    give_budget(&mut store, &handles)
}

fn reject(
    mut caller: Caller<'_, Invocation>,
    code: i32,
    message: i32,
    length: i32,
) -> wasmtime::Result<()> {
    let mut store = caller.as_context_mut();
    let handles = begin(&mut store)?;
    let limit = store.data().limits.message_bytes;
    let message = copy_in(&mut store, &handles, message, length, limit, "the message")?;
    // What is not text becomes a character of three bytes for each byte.
    let mut message = String::from_utf8_lossy(&message).into_owned();
    message.truncate(message.floor_char_boundary(limit as usize));
    let rejection = Failure::Rejected {
        code: code as u32,
        message,
    };
    Err(fail(&mut store, rejection))
}

/// Starts a host function: takes the budget from the module that called it, and charges the
/// call.
fn begin(store: &mut StoreContextMut<Invocation>) -> wasmtime::Result<Handles> {
    let Some(handles) = store.data().running.last().map(|running| running.handles) else {
        return Err(fault(store, NodeFault("no module is running".to_string())));
    };
    take_budget(store, &handles)?;
    let units = u64::from(store.data().limits.host_call_units);
    let charged = store.data_mut().budget.charge(units);
    charged.map_err(|failure| fail(store, failure))?;
    Ok(handles)
}

/// Charges for where a copy between a guest and the host starts, which no cache may hold.
fn charge_copy(store: &mut StoreContextMut<Invocation>, bytes: usize) -> wasmtime::Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    let units = u64::from(store.data().limits.copy_units);
    let charged = store.data_mut().budget.charge(units);
    charged.map_err(|failure| fail(store, failure))
}

fn copy_in(
    store: &mut StoreContextMut<Invocation>,
    handles: &Handles,
    start: i32,
    length: i32,
    limit: u32,
    what: &'static str,
) -> wasmtime::Result<Vec<u8>> {
    let (start, length) = (start as u32 as usize, length as u32);
    if length > limit {
        return Err(fail(store, Failure::TooLong(what)));
    }
    let units = u64::from(length) * u64::from(store.data().limits.byte_units);
    let charged = store.data_mut().budget.charge(units);
    charged.map_err(|failure| fail(store, failure))?;
    charge_copy(store, length as usize)?;
    let bytes = start
        .checked_add(length as usize)
        .and_then(|end| handles.memory.data(&mut *store).get(start..end))
        .map(<[u8]>::to_vec);
    bytes.ok_or_else(|| fail(store, Failure::BadRange))
}

/// Whether the running module names the other one as a dependency, and that one exports the
/// function to the version.
fn allow_module_call(
    store: &mut StoreContextMut<Invocation>,
    module: &str,
    export: &str,
) -> wasmtime::Result<()> {
    let invocation = store.data();
    let allowed = invocation
        .running
        .last()
        .and_then(|running| invocation.program.modules.get(&running.module))
        .is_some_and(|caller| caller.dependencies.contains(module))
        && invocation
            .program
            .modules
            .get(module)
            .is_some_and(|callee| callee.exports.contains(export));
    if allowed {
        return Ok(());
    }
    let unknown = Failure::UnknownFunction {
        module: module.to_string(),
        export: export.to_string(),
    };
    Err(fail(store, unknown))
}

fn fail(store: &mut StoreContextMut<Invocation>, failure: Failure) -> Error {
    stop(store, Stop::Failure(failure))
}

fn fault(store: &mut StoreContextMut<Invocation>, fault: NodeFault) -> Error {
    stop(store, Stop::Fault(fault))
}

/// Records why the call stops, and gives the engine an error to unwind with.
fn stop(store: &mut StoreContextMut<Invocation>, stop: Stop) -> Error {
    let error = Error::msg(stop.to_string());
    store.data_mut().stop.get_or_insert(stop);
    error
}

fn stop_of(store: &mut StoreContextMut<Invocation>, error: Error) -> Stop {
    store
        .data_mut()
        .stop
        .take()
        .unwrap_or_else(|| Stop::Fault(NodeFault::new("a call broke off", error)))
}

impl ResourceLimiter for MemoryLeft {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let pages = u32::try_from(desired.saturating_sub(current).div_ceil(PAGE_BYTES));
        let left = pages.ok().and_then(|pages| self.pages.checked_sub(pages));
        match left {
            Some(left) if maximum.is_none_or(|maximum| desired <= maximum) => {
                self.pages = left;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn memory_grow_failed(&mut self, error: Error) -> wasmtime::Result<()> {
        // The growth was within every limit, so another node may manage it.
        self.fault = Some(NodeFault::new("a memory cannot grow", &error));
        Err(error)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // Tables have the fixed size admission allowed.
        Ok(true)
    }
}
