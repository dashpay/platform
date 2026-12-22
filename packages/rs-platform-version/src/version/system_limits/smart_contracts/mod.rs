//! The limits of smart contracts.

pub mod v1;

/// What the code of a contract may consist of, how much a call may use, and how the evonodes
/// decide about contracts. `None` in [`SystemLimits`](super::SystemLimits) before protocol
/// version 17, where no contract has code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractLimits {
    /// Bytes of a smart contract state transition. It carries code, so it may be as long as a
    /// contract create.
    pub max_state_transition_size: u64,
    pub module: SmartContractModuleLimits,
    pub version: SmartContractVersionLimits,
    pub call: SmartContractCallLimits,
    pub jobs: SmartContractJobLimits,
    pub polls: SmartContractPollLimits,
    /// Elements of a wiped contract one block removes.
    pub wipe_elements_per_block: u16,
    /// Receipts past the time their contract keeps them that one block removes.
    pub expired_receipts_per_block: u16,
}

/// Limits of one WebAssembly module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractModuleLimits {
    /// Bytes once the metering instructions are added.
    pub max_instrumented_bytes: u32,
    pub max_types: u32,
    /// The host has few functions, but a module may name one more than once.
    pub max_imports: u32,
    pub max_functions: u32,
    pub max_globals: u32,
    pub max_exports: u32,
    pub max_data_segments: u32,
    pub max_element_segments: u32,
    pub max_parameters: u32,
    /// Locals of a function, its parameters included.
    pub max_locals: u32,
    /// Every target of a branch table counts as one.
    pub max_operators_per_function: u32,
    /// The places of a function that split or join its control flow. The time and the memory
    /// the compiler takes grow with their square.
    pub max_control_points_per_function: u32,
    /// The locals of a function times its control points, which is how many values the compiler
    /// may have to carry to where control flow meets.
    pub max_merged_values_per_function: u32,
    pub max_nesting: u32,
    pub max_table_entries: u32,
    /// Pages of 64 KiB one module's memory may grow to.
    pub max_memory_pages: u32,
}

/// Limits of the modules and the manifest of one executable version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractVersionLimits {
    pub max_modules: u16,
    pub max_methods: u16,
    pub max_predicates: u16,
    /// Canonical bytes of all modules together.
    pub max_code_bytes: u32,
    pub max_operators: u32,
    /// What compiling all modules together may take. One unit is about a microsecond of one core
    /// of a server.
    pub max_compile_units: u64,
    /// What loading all of its modules may cost a call, in computation units: so many, and so many
    /// more for each byte of code. It bounds the machine code every evonode keeps of it, which can
    /// be hundreds of times longer than the code.
    pub max_load_units: u64,
    pub max_load_units_per_byte: u64,
    pub compile_units: SmartContractCompileUnits,
    /// Bytes of a module, method, export or bucket name.
    pub max_name_bytes: u8,
    /// Computation units one evaluation of a predicate may use.
    pub max_predicate_units: u64,
    /// The longest notice a contract may promise.
    pub max_notice_ms: u64,
    /// The longest a contract may keep receipts that expire.
    pub max_receipt_ms: u64,
    /// Tokens a deposit rule may list.
    pub max_listed_tokens: u16,
}

/// What the parts of a module take to compile, at the most that was measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractCompileUnits {
    pub per_type: u64,
    pub per_function: u64,
    pub per_operator: u64,
    /// For each instruction that computes a float, on top: another NaN than the canonical one is
    /// replaced after it.
    pub per_computed_float: u64,
    pub per_control_point: u64,
    /// For each value merged by a function.
    pub per_merged_value: u64,
    /// The product of the operators and the control points of a function that takes one unit: a
    /// value may stay alive across all of its control flow.
    pub live_values_divisor: u64,
}

/// Limits of one call, which everything it runs shares, and of the calls of one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractCallLimits {
    pub max_units: u64,
    /// Units the state transitions of a block may use together, for calls and for predicates.
    /// The scheduled calls of a block have units of their own.
    pub max_units_per_block: u64,
    /// The processing they may cost before the block starts no other one. It bounds what the
    /// host does for them, which costs next to no units. The host does no more than this for a
    /// single one either.
    pub max_processing_fee_per_block: u64,
    /// Bytes of the logical stack: a fixed part for each frame, eight for each of its locals
    /// and operands and one for each instruction of its function.
    pub max_stack_bytes: u32,
    pub max_frames: u32,
    /// Contracts that may be executing inside each other, the first included.
    pub max_contract_depth: u8,
    /// Pages of 64 KiB all memories may take together.
    pub max_memory_pages: u32,
    /// Modules that may be loaded at the same time, those of every contract together.
    pub max_instances: u32,
    pub max_argument_bytes: u32,
    pub max_return_bytes: u32,
    /// The longest value a receipt holds whole. It holds the hash of a longer one.
    pub max_receipt_return_bytes: u32,
    pub max_request_bytes: u32,
    /// Bytes of the message a contract rejects a call with.
    pub max_message_bytes: u32,
    pub max_host_calls: u32,
    pub max_read_bytes: u64,
    /// Documents, payments and jobs one call may write.
    pub max_writes: u32,
    pub max_documents_per_query: u16,
    /// Recipients of one request to pay.
    pub max_payments: u16,
    /// Assets one call may take as deposits, and rights it may delegate.
    pub max_amounts: u16,
    /// Conditions of one query, properties it orders by and properties it groups by, each.
    pub max_query_clauses: u16,
}

/// Limits of scheduled calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractJobLimits {
    /// Runs of one block.
    pub max_per_block: u16,
    /// Jobs one block looks at. Those that cannot run or cannot pay are removed, and take no place
    /// from the runs.
    pub max_examined_per_block: u16,
    /// Units the scheduled calls of a block may use together.
    pub max_units_per_block: u64,
    /// The processing they may cost before the block starts no other one, and what the host does
    /// at most for a single one.
    pub max_processing_fee_per_block: u64,
    /// Units one run may use.
    pub max_units: u64,
    pub max_attempts: u8,
    pub min_period_ms: u64,
    pub min_retry_interval_ms: u64,
    /// How far ahead a call may be scheduled.
    pub max_delay_ms: u64,
    /// Bytes of the arguments of a scheduled call, which the state holds until it ran.
    pub max_argument_bytes: u32,
}

/// How the evonodes decide about contracts. One evonode that is not banned has one vote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartContractPollLimits {
    /// The share of the evonodes that must report a version ready: at least this share.
    pub ready_share_numerator: u32,
    pub ready_share_denominator: u32,
    /// The share of the evonodes that must back an action against a contract: more than this
    /// share.
    pub action_share_numerator: u32,
    pub action_share_denominator: u32,
    /// How long an action can be backed.
    pub action_window_ms: u64,
    /// A version activates as long after it is ready as it took to become ready, within these
    /// bounds.
    pub min_activation_wait_ms: u64,
    pub max_activation_wait_ms: u64,
    /// Polls whose votes one block counts.
    pub max_counted_per_block: u16,
    /// Changes of its vote one evonode may make in one poll.
    pub max_vote_changes: u16,
}
