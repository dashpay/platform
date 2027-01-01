use dashvm::abi::codec::{decode, encode};
use dashvm::abi::host::{ContractCall, HashFunction, HostRequest, HostResponse, StoragePayer};
use dashvm::abi::manifest::{Manifest, ManifestV0, Module, Policy};
use dashvm::abi::value::{Properties, Value};
use dashvm::abi::ABI_VERSION;
use dashvm::validation::sha2::{Digest, Sha256};
use dashvm::validation::{prepare_module, Profile};
use dashvm::{Budget, Failure, Host, NodeFault, Program, Refused, Runtime, RuntimeLimits, Stop};
use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use platform_version::version::system_limits::smart_contracts::{
    SmartContractCompileUnits, SmartContractModuleLimits, SmartContractVersionLimits,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::tempdir;

const PROFILE: Profile = Profile {
    module: SmartContractModuleLimits {
        max_instrumented_bytes: 4_000_000,
        max_types: 1_000,
        max_imports: 8,
        max_functions: 1_000,
        max_globals: 1_000,
        max_exports: 100,
        max_data_segments: 100,
        max_element_segments: 100,
        max_parameters: 128,
        max_locals: 1_024,
        max_operators_per_function: 100_000,
        max_control_points_per_function: 4_096,
        max_merged_values_per_function: 500_000,
        max_nesting: 512,
        max_table_entries: 1_000,
        max_memory_pages: 64,
    },
    bundle: SmartContractVersionLimits {
        max_modules: 16,
        max_methods: 100,
        max_predicates: 100,
        max_code_bytes: 1_000_000,
        max_operators: 1_000_000,
        max_compile_units: u64::MAX,
        max_load_units: 1_000_000,
        max_load_units_per_byte: 8,
        compile_units: SmartContractCompileUnits {
            per_type: 0,
            per_function: 0,
            per_operator: 0,
            per_computed_float: 0,
            per_control_point: 0,
            per_merged_value: 0,
            per_line_lookup: 150,
            kept_values_divisor: 2,
            live_values_divisor: u64::MAX,
        },
        max_name_bytes: 64,
        max_predicate_units: 1_000_000,
        max_notice_ms: 1,
        max_receipt_ms: 1,
        max_listed_tokens: 1,
    },
    weights: FeeSmartContractUnits {
        simple: 1,
        multiply: 2,
        memory: 4,
        far_memory: 500,
        near_lines: 16,
        line_bytes: 64,
        fill: 100,
        divide: 8,
        slow: 16,
        grow: 20,
        call: 16,
        call_indirect: 24,
        local: 1,
        merged_values: 8,
        skipped_code: 64,
        long_jump: 4,
        far_code: 128,
        far_jump: 6,
        copied_byte: 1,
        table_entry: 30,
        memory_page: 65_536,
        instance: 1_000,
        segment: 10,
        loaded_module: 30_000,
        loaded_type: 1_000,
        loaded_type_value: 40,
        loaded_function: 100,
        loaded_callable: 200,
        loaded_callable_value: 14,
        loaded_operator: 3,
        loaded_medium_operator: 12,
        loaded_large_operator: 40,
        loaded_merged_value: 6,
        loaded_line_lookup: 30,
        loaded_item: 200,
        loaded_table_entry: 4,
        frame_bytes: 64,
    },
};
const LIMITS: RuntimeLimits = RuntimeLimits {
    host_call_units: 100,
    request_item_units: 64,
    module_entry_units: 400,
    byte_units: 1,
    copy_units: 500,
    line_table_bytes: 16 * 4,
    request_bytes: 1_024,
    return_bytes: 64,
    message_bytes: 16,
};
const BUDGET: Budget = Budget {
    units: 25_000_000,
    stack: 1 << 20,
    frames: 512,
    pages: 64,
    instances: 3,
};
const HEADER: &str = r#"
    (import "dash" "call" (func (param i32 i32) (result i32)))
    (import "dash" "read" (func (param i32)))
    (import "dash" "ret" (func (param i32 i32)))
    (import "dash" "reject" (func (param i32 i32 i32)))"#;

/// Answers each request with the hash of it, and refuses the hash of nothing.
struct Echo {
    seen: Vec<HostRequest>,
    units: u64,
}

impl Host for Echo {
    fn request(
        &mut self,
        request: HostRequest,
        budget: &mut Budget,
    ) -> Result<HostResponse, Refused> {
        self.seen.push(request.clone());
        budget.charge(self.units).map_err(|_| Refused)?;
        match request {
            HostRequest::Hash { data, .. } if data.is_empty() => Err(Refused),
            HostRequest::Hash { data, .. } => Ok(HostResponse::Id(Sha256::digest(data).into())),
            _ => Ok(HostResponse::Done),
        }
    }
}

struct Outcome {
    result: Result<Vec<u8>, Stop>,
    budget: Budget,
    seen: Vec<HostRequest>,
}

/// Runs `run` of the first module.
fn run_program(modules: &[(&str, String, &[&str])], arguments: &[u8], budget: Budget) -> Outcome {
    let runtime = Runtime::new().expect("a runtime");
    run_on(&runtime, modules, arguments, budget)
}

fn run_on(
    runtime: &Runtime,
    modules: &[(&str, String, &[&str])],
    arguments: &[u8],
    budget: Budget,
) -> Outcome {
    run_compiled(
        runtime,
        &compile(runtime, modules),
        modules[0].0,
        arguments,
        budget,
    )
}

fn compile(runtime: &Runtime, modules: &[(&str, String, &[&str])]) -> Arc<Program> {
    compile_for(&PROFILE, runtime, modules)
}

fn compile_for(
    profile: &Profile,
    runtime: &Runtime,
    modules: &[(&str, String, &[&str])],
) -> Arc<Program> {
    let mut compiled = BTreeMap::new();
    let mut listed = Vec::new();
    for (name, text, dependencies) in modules {
        let wasm = wat::parse_str(format!(
            r#"(module {HEADER} (memory (export "memory") 1) {text})"#
        ))
        .expect("a module");
        let hash: [u8; 32] = Sha256::digest(&wasm).into();
        let prepared = prepare_module(&wasm, profile).expect("admitted");
        compiled.insert(hash, runtime.compile(&prepared).expect("compiled"));
        listed.push(Module {
            name: name.to_string(),
            code_hash: hash,
            exports: vec!["run".to_string()],
            dependencies: dependencies.iter().map(ToString::to_string).collect(),
        });
    }
    listed.sort_by(|one, other| one.name.cmp(&other.name));
    let manifest = Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules: listed,
        methods: vec![],
        predicates: vec![],
        capabilities: vec![],
        policy: Policy::default(),
    });
    let program = Program::new(&manifest, modules[0].0, |hash| {
        Ok::<_, NodeFault>(compiled[&hash].clone())
    });
    Arc::new(program.expect("bound"))
}

fn run_compiled(
    runtime: &Runtime,
    program: &Arc<Program>,
    module: &str,
    arguments: &[u8],
    budget: Budget,
) -> Outcome {
    let mut left = budget;
    let mut host = Echo {
        seen: vec![],
        units: 1_000,
    };
    let result = runtime.run(
        program,
        module,
        "run",
        arguments.to_vec(),
        &LIMITS,
        &mut left,
        &mut host,
    );
    Outcome {
        result,
        budget: left,
        seen: host.seen,
    }
}

fn run(text: &str, arguments: &[u8]) -> Outcome {
    run_program(&[("main", text.to_string(), &[])], arguments, BUDGET)
}

fn failure(outcome: Outcome) -> Failure {
    match outcome.result {
        Err(Stop::Failure(failure)) => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// `(data ..)` at an offset, and the instructions that send it as a request.
fn request(offset: u32, request: &HostRequest) -> (String, String) {
    let bytes = encode(request).expect("encoded");
    let hex: String = bytes.iter().map(|byte| format!("\\{byte:02x}")).collect();
    (
        format!(r#"(data (i32.const {offset}) "{hex}")"#),
        format!("(call 0 (i32.const {offset}) (i32.const {}))", bytes.len()),
    )
}

const RETURN_ARGUMENTS: &str = r#"(func (export "run") (param i32)
    (call 1 (i32.const 100)) (call 2 (i32.const 100) (local.get 0)))"#;

#[test]
fn should_hand_over_arguments_and_the_result() {
    let outcome = run(RETURN_ARGUMENTS, b"hello");
    assert_eq!(outcome.result.expect("returned"), b"hello");
    let entry = 400;
    let instance = 65_536 + 1_000;
    let code = 1 + 16 + 1 + 1 + 16;
    let copies = 5 + (100 + 500) + (100 + 500 + 5);
    assert_eq!(
        BUDGET.units - outcome.budget.units,
        entry + instance + code + copies
    );
    assert_eq!(
        (outcome.budget.stack, outcome.budget.frames),
        (BUDGET.stack, BUDGET.frames)
    );
}

#[test]
fn should_answer_requests_and_refuse_on_the_hosts_behalf() {
    let hash = |data: &[u8]| HostRequest::Hash {
        function: HashFunction::Sha256,
        data: data.to_vec(),
    };
    let (data, call) = request(0, &hash(b"dash"));
    let body = format!(
        r#"{data} (func (export "run") (param i32) (local $n i32)
            (local.set 1 {call}) (call 1 (i32.const 200)) (call 2 (i32.const 200) (local.get 1)))"#
    )
    .replace("(local $n i32)", "(local i32)");
    let outcome = run(&body, b"");
    let answer = decode::<HostResponse>(&outcome.result.expect("returned")).expect("decoded");
    assert_eq!(answer, HostResponse::Id(Sha256::digest(b"dash").into()));
    assert_eq!(outcome.seen, [hash(b"dash")]);

    let (data, call) = request(0, &hash(b""));
    let outcome = run(
        &format!(r#"{data} (func (export "run") (param i32) (drop {call}))"#),
        b"",
    );
    assert!(matches!(outcome.result, Err(Stop::Refused(Refused))));
}

#[test]
fn should_name_each_failure() {
    let entry = |body: &str| format!(r#"(func (export "run") (param i32) {body})"#);
    let cases = [
        ("(unreachable)", Failure::Trapped),
        ("(drop (i32.div_u (i32.const 1) (local.get 0)))", Failure::Trapped),
        ("(drop (i32.load (i32.const -1)))", Failure::Trapped),
        ("(loop (br 0))", Failure::OutOfUnits),
        ("(call 2 (i32.const 65530) (i32.const 7))", Failure::BadRange),
        ("(call 2 (i32.const -1) (i32.const 2))", Failure::BadRange),
        ("(call 2 (i32.const 0) (i32.const 65))", Failure::TooLong("the result")),
        ("(drop (call 0 (i32.const 0) (i32.const -1)))", Failure::TooLong("a request")),
        ("(drop (call 0 (i32.const 0) (i32.const 0)))", Failure::BadRequest),
        (
            "(i32.store (i32.const 0) (i32.const 0x6f6e)) (call 3 (i32.const 7) (i32.const 0) (i32.const 2))",
            Failure::Rejected { code: 7, message: "no".to_string() },
        ),
        // Each byte that is not text takes three to write down, and the limit is 16.
        (
            "(memory.fill (i32.const 0) (i32.const 255) (i32.const 16)) (call 3 (i32.const 7) (i32.const 0) (i32.const 16))",
            Failure::Rejected { code: 7, message: "\u{fffd}".repeat(5) },
        ),
    ];
    for (body, expected) in cases {
        assert_eq!(failure(run(&entry(body), b"")), expected, "{body}");
    }
    let endless = r#"(func (export "run") (param i32) (call 4 (local.get 0)))"#;
    assert_eq!(failure(run(endless, b"")), Failure::StackOverflow);
}

/// However large its frames are, a guest reaches its logical limit before the native one.
#[test]
fn should_end_the_logical_stack_before_the_native_one() {
    let recursion = |locals: usize, live: usize| {
        let locals = "i64 ".repeat(locals);
        let push = "(i64.load (local.get 0)) ".repeat(live);
        let use_up = "(i64.xor) ".repeat(live);
        format!(
            r#"(func (export "run") (param i32) (drop (call 5 (local.get 0))))
               (func (param i32) (result i64) (local {locals})
                {push} (call 5 (i32.add (local.get 0) (i32.const 1))) {use_up})"#
        )
    };
    for (locals, live) in [
        (0, 0),
        (1_000, 0),
        (0, 4),
        (0, 200),
        (1_000, 5_000),
        (0, 5_400),
    ] {
        let body = recursion(locals, live);
        assert_eq!(
            failure(run(&body, b"")),
            Failure::StackOverflow,
            "{locals} locals, {live} live values"
        );
    }
}

/// A function that calls itself and may bring one of two values for each of `values` locals to each
/// of `blocks` places. All these values are in use at once, and each place leads back to the start of
/// a loop, which keeps the machine code from using the same part of its frame for all places.
fn recursion_that_merges(ty: &str, values: usize, blocks: usize, stores: usize) -> String {
    let every = |write: &dyn Fn(usize) -> String| (0..values).map(write).collect::<String>();
    let (one, other) = (|value| 1 + value, |value| 1 + values + value);
    let table = |first: usize| {
        let places: String = (first..first + blocks)
            .map(|depth| format!("{depth} "))
            .collect();
        format!("(br_table {places} (i32.load8_u (local.get 0)))")
    };
    format!(
        r#"(func (export "run") (param i32) (call 5 (local.get 0)))
           (func (param i32) (local {locals})
            (call 5 (i32.add (local.get 0) (i32.const 1)))
            {load}
            (block (loop (br_if 1 (i32.load (local.get 0)))
                {copy} {stored} {open} (block (br_if 0 (local.get 0)) {outer}) {rotate} {stored} {inner} {close}))
            {store})"#,
        locals = format!("{ty} ").repeat(2 * values),
        load = every(&|value| format!(
            "(local.set {} ({ty}.load (i32.const {})))",
            other(value),
            8 * value
        )),
        copy = every(&|value| format!("(local.set {} (local.get {}))", one(value), other(value))),
        stored = (0..stores / 2)
            .map(|store| format!(
                "({ty}.store offset={} (local.get 0) (local.get {}))",
                8 * store,
                one(store % values)
            ))
            .collect::<String>(),
        open = "(block ".repeat(blocks),
        outer = table(1),
        rotate = every(&|value| format!(
            "(local.set {} (local.get {}))",
            other(value),
            one((value + 1) % values)
        )),
        inner = table(0),
        close = (1..=blocks)
            .map(|ended| format!(") (br {})", blocks - ended))
            .collect::<String>(),
        store = every(&|value| format!(
            "({ty}.store (i32.const {}) (local.get {}))",
            8 * value,
            one(value)
        )),
    )
}

/// How deep the native stack goes differs between processors, and running out of it is a fault of
/// the node. Twice the logical stack still ends first when no counted byte stands for more than the
/// 16 it may.
#[test]
fn should_count_the_values_a_frame_keeps_apart_for_each_place_they_meet_at() {
    for (ty, values, blocks, stores) in [
        ("f64", 30, 480, 0),
        ("f64", 125, 160, 0),
        ("i64", 125, 160, 0),
        ("f64", 125, 160, 20),
        ("f32", 125, 160, 20),
        ("i64", 125, 160, 20),
        ("f64", 60, 330, 50),
        ("i32", 125, 160, 3_800),
    ] {
        let body = recursion_that_merges(ty, values, blocks, stores);
        let budget = Budget {
            stack: 2 * BUDGET.stack,
            ..BUDGET
        };
        assert_eq!(
            failure(run_program(&[("main", body, &[])], b"", budget)),
            Failure::StackOverflow,
            "{values} {ty} values that meet at {blocks} places, with {stores} stores"
        );
    }
}

#[test]
fn should_spend_the_whole_budget_when_it_runs_out() {
    let outcome = run(r#"(func (export "run") (param i32) (loop (br 0)))"#, b"");
    assert_eq!(outcome.budget.units, 0);
}

#[test]
fn should_charge_an_infinite_growth_and_bound_the_memory() {
    let grow = |pages: i32| {
        let body = format!(
            r#"(func (export "run") (param i32)
                (i32.store (i32.const 0) (memory.grow (i32.const {pages})))
                (call 2 (i32.const 0) (i32.const 4)))"#
        );
        run(&body, b"")
    };
    assert_eq!(grow(63).result.expect("grown"), 1i32.to_le_bytes());
    // One page past the module's maximum, and past the call's.
    let refused = grow(64);
    assert_eq!(refused.result.expect("refused"), (-1i32).to_le_bytes());
    assert_eq!(refused.budget.pages, BUDGET.pages);
    assert!(BUDGET.units - refused.budget.units > 65 * 65_536);
    assert_eq!(failure(grow(-1)), Failure::OutOfUnits);

    let small = Budget { pages: 8, ..BUDGET };
    let body = r#"(func (export "run") (param i32)
        (i32.store (i32.const 0) (memory.grow (i32.const 8))) (call 2 (i32.const 0) (i32.const 4)))"#;
    let outcome = run_program(&[("main", body.to_string(), &[])], b"", small);
    assert_eq!(outcome.result.expect("refused"), (-1i32).to_le_bytes());
}

#[test]
fn should_charge_a_bulk_copy_by_its_length() {
    let copy = |length: u32| {
        let body = format!(
            r#"(func (export "run") (param i32)
                (memory.fill (i32.const 0) (i32.const 1) (i32.const {length})))"#
        );
        BUDGET.units - run(&body, b"").budget.units
    };
    assert_eq!(copy(1_000) - copy(1), 999);
}

#[test]
fn should_charge_for_starting_a_fill_or_a_copy_of_nothing() {
    let used = |instruction: &str| {
        let nothing = "(i32.const 64) (i32.const 0) (i32.const 0)";
        let filled = "(memory.fill (i32.const 64) (i32.const 0) (i32.const 0))";
        // The line it starts in was used, so only the instruction and its three operands count.
        let body = format!(
            r#"(func (export "run") (param i32) {filled} (drop (i32.load (i32.const 0))) {})"#,
            match instruction {
                "" => String::new(),
                instruction => format!("({instruction} {nothing})"),
            }
        );
        BUDGET.units - run(&body, b"").budget.units
    };
    let nothing_more = used("");
    assert_eq!(used("memory.fill") - nothing_more, 100 + 3);
    assert_eq!(used("memory.copy") - nothing_more, 4 + 3);
}

#[test]
fn should_charge_for_growing_a_memory_by_nothing() {
    let used = |instructions: &str| {
        let body = format!(r#"(func (export "run") (param i32) {instructions})"#);
        BUDGET.units - run(&body, b"").budget.units
    };
    let growth = used("(drop (memory.grow (i32.const 0)))");
    assert_eq!(growth - used("(drop (i32.const 0))"), 20);
}

/// How many accesses of a program cost more because their line was not used lately.
fn far_accesses(modules: &[(&str, String, &[&str])]) -> u64 {
    let runtime = Runtime::new().expect("a runtime");
    let mut profile = PROFILE;
    // A jump over longer code costs more, which is not what is counted here.
    profile.weights.loaded_line_lookup = 0;
    let mut all_alike = profile;
    all_alike.weights.near_lines = 0;
    let used = |profile| {
        let program = compile_for(profile, &runtime, modules);
        let once = || {
            let outcome = run_compiled(&runtime, &program, modules[0].0, b"", BUDGET);
            outcome.result.expect("returned");
            BUDGET.units - outcome.budget.units
        };
        let units = once();
        assert_eq!(once(), units, "each call starts without lines");
        units
    };
    let extra = used(&profile) - used(&all_alike);
    let price = u64::from(PROFILE.weights.far_memory);
    assert_eq!(extra % price, 0);
    extra / price
}

fn far_accesses_of(body: &str) -> u64 {
    let run = format!(r#"(func (export "run") (param i32) (local i32) {body})"#);
    far_accesses(&[("main", run, &[])])
}

#[test]
fn should_charge_more_for_lines_that_were_not_used_lately() {
    let load = |address: u32| format!("(drop (i32.load (i32.const {address})))");
    let loads = |addresses: &[u32]| -> String { addresses.iter().copied().map(load).collect() };
    let of_loads = |addresses: &[u32]| far_accesses_of(&loads(addresses));
    assert_eq!(of_loads(&[]), 0);
    assert_eq!(of_loads(&[0, 4, 60, 0]), 1);
    assert_eq!(of_loads(&[0, 64, 0, 64]), 2);
    // Each of 16 lines has a place, and the one after them takes that of the first.
    let sixteen: Vec<_> = (0..16).map(|line| 64 * line).collect();
    assert_eq!(of_loads(&[&sixteen[..], &sixteen[..]].concat()), 16);
    assert_eq!(of_loads(&[0, 1_024, 0, 1_024]), 4);
    // What reaches into the next line pays for the one it starts in.
    assert_eq!(of_loads(&[62, 64]), 2);
    // Where it goes counts, and not what it is made of.
    let offset = "(drop (i64.load offset=60 (i32.const 4))) (f64.store offset=1 (i32.const 63) (f64.const 0))";
    assert_eq!(far_accesses_of(offset), 1);
    let body = "(local.set 1 (i32.const 64000)) (loop (drop (i32.load8_u (local.get 1)))
        (br_if 0 (local.tee 1 (i32.sub (local.get 1) (i32.const 32)))))";
    assert_eq!(far_accesses_of(body), 1_001);
}

#[test]
fn should_charge_a_copy_for_the_lines_it_starts_in() {
    let copy = |to: u32, from: u32, bytes: u32| {
        format!("(memory.copy (i32.const {to}) (i32.const {from}) (i32.const {bytes}))")
    };
    let fill = |to: u32, bytes: u32| {
        format!("(memory.fill (i32.const {to}) (i32.const 1) (i32.const {bytes}))")
    };
    assert_eq!(far_accesses_of(&copy(0, 64, 1)), 2);
    assert_eq!(far_accesses_of(&copy(0, 8, 1)), 1);
    assert_eq!(far_accesses_of(&copy(0, 1_024, 0)), 2);
    assert_eq!(far_accesses_of(&fill(0, 1)), 1);
    // The bytes pay for the other lines, which do not count as used.
    let used = "(drop (i32.load (i32.const 128)))";
    assert_eq!(far_accesses_of(&format!("{} {used}", fill(0, 1_000))), 2);
    let beside = [copy(4_096, 64, 100), copy(4_100, 68, 100), fill(4_150, 0)];
    assert_eq!(far_accesses_of(&beside.concat()), 2);
}

/// Accesses of every kind in every order cost what the rule says, and do what they did before.
#[test]
fn should_charge_as_the_rule_says_whatever_a_module_does() {
    for seed in 1..=8u32 {
        let mut state = seed;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(13_904_223);
            (state >> 8) % below
        };
        let mut places = [None; 16];
        let mut far = 0;
        let mut look_up = |address: u32| {
            let line = address / 64;
            if places[line as usize % 16].replace(line) != Some(line) {
                far += 1;
            }
        };
        let mut body = String::new();
        for _ in 0..400 {
            let (address, offset) = (random(3_000), random(3) * random(200));
            let at = format!("offset={offset} (i32.const {address})");
            let sum = |load: String| format!("(local.set 1 (i32.add (local.get 1) {load}))");
            body += &match random(12) {
                0 => sum(format!("(i32.load8_s {at})")),
                1 => sum(format!("(i32.load16_u {at})")),
                2 => sum(format!("(i32.load {at})")),
                3 => sum(format!("(i32.wrap_i64 (i64.load {at}))")),
                4 => sum(format!("(i32.reinterpret_f32 (f32.load {at}))")),
                5 => format!("(i32.store8 {at} (local.get 1))"),
                6 => format!("(i32.store {at} (local.get 1))"),
                7 => format!("(i64.store32 {at} (i64.extend_i32_u (local.get 1)))"),
                8 => format!("(f32.store {at} (f32.convert_i32_s (local.get 1)))"),
                9 => format!("(f64.store {at} (f64.convert_i32_u (local.get 1)))"),
                kind => {
                    let (other, bytes) = (random(3_000), random(70));
                    look_up(address);
                    let to = format!("(i32.const {address})");
                    if kind == 10 {
                        look_up(other);
                        body +=
                            &format!("(memory.copy {to} (i32.const {other}) (i32.const {bytes}))");
                    } else {
                        body += &format!("(memory.fill {to} (local.get 1) (i32.const {bytes}))");
                    }
                    continue;
                }
            };
            look_up(address + offset);
        }
        assert_eq!(far_accesses_of(&body), far, "seed {seed}");

        let result = |profile: &Profile| {
            let run = format!(
                r#"(func (export "run") (param i32) (local i32) {body}
                    (i32.store (i32.const 0) (local.get 1))
                    (loop (local.set 1 (i32.add (i32.mul (local.get 1) (i32.const 31))
                            (i32.load8_u (local.get 0))))
                        (br_if 0 (i32.lt_u (local.tee 0 (i32.add (local.get 0) (i32.const 1)))
                            (i32.const 4000))))
                    (i32.store (i32.const 0) (local.get 1)) (call 2 (i32.const 0) (i32.const 4)))"#
            );
            let runtime = Runtime::new().expect("a runtime");
            let program = compile_for(profile, &runtime, &[("main", run, &[])]);
            let outcome = run_compiled(&runtime, &program, "main", b"", BUDGET);
            outcome.result.expect("returned")
        };
        let mut all_alike = PROFILE;
        all_alike.weights.near_lines = 0;
        assert_eq!(result(&PROFILE), result(&all_alike), "seed {seed}");
    }
}

/// Code that ran in between used the caches for itself.
#[test]
fn should_forget_the_lines_once_other_code_ran() {
    let used = "(drop (i32.load (i32.const 40000)))";
    let main = |request: &HostRequest| {
        let (data, call) = self::request(0, request);
        format!(
            r#"{data} (func (export "run") (param i32) {used} (drop {call}) {used} (drop {call}) {used})"#
        )
    };
    let library = format!(r#"(func (export "run") (param i32) {used} {used})"#);
    let call = HostRequest::CallModule {
        module: "library".to_string(),
        export: "run".to_string(),
        arguments: vec![],
    };
    let modules: [(&str, String, &[&str]); 2] = [
        ("main", main(&call), &["library"]),
        ("library", library, &[]),
    ];
    assert_eq!(far_accesses(&modules), 3 + 2);
    let call = HostRequest::CallContract(ContractCall {
        contract_id: [1; 32],
        method: "run".to_string(),
        arguments: vec![],
        deposits: vec![],
        rights: vec![],
        bucket: "main".to_string(),
    });
    assert_eq!(far_accesses(&[("main", main(&call), &[])]), 3);
    let hash = HostRequest::Hash {
        function: HashFunction::Sha256,
        data: vec![1],
    };
    assert_eq!(far_accesses(&[("main", main(&hash), &[])]), 1);
}

/// An address is a sum that may wrap. The access is outside the memory then, whatever its line costs.
#[test]
fn should_charge_the_same_for_an_access_past_the_last_address() {
    let far = u64::from(PROFILE.weights.far_memory);
    // The sum is taken modulo 2^32. In the last 64 bytes it is counted as line 0, as an empty place is.
    for (address, offset, extra) in [
        (0u32, u32::MAX, 0),
        (u32::MAX, 0, 0),
        (u32::MAX - 63, 0, 0),
        (u32::MAX - 64, 0, far),
        (0, u32::MAX - 64, far),
        (u32::MAX, u32::MAX, 0),
        (1 << 31, 1 << 31, far),
    ] {
        for access in [
            format!("(drop (i32.load offset={offset} (i32.const {address})))"),
            format!("(i64.store offset={offset} (i32.const {address}) (i64.const 1))"),
        ] {
            let text = format!(r#"(func (export "run") (param i32) {access})"#);
            let (entry, instance, code) = (400, 65_536 + 1_000, 1 + 4 + 1);
            let needed = entry + instance + code + extra;
            let with = |units| {
                let budget = Budget { units, ..BUDGET };
                failure(run_program(&[("main", text.clone(), &[])], b"", budget))
            };
            assert_eq!(with(needed), Failure::Trapped, "{access}");
            assert_eq!(with(needed - 1), Failure::OutOfUnits, "{access}");
        }
    }
}

#[test]
fn should_end_a_call_that_cannot_pay_for_its_lines() {
    let run = |accesses: usize, units: u64| {
        let body: String = (0..accesses)
            .map(|line| format!("(i32.store (i32.const {}) (i32.const 1))", 64 * line))
            .collect();
        let text = format!(r#"(func (export "run") (param i32) {body})"#);
        let budget = Budget { units, ..BUDGET };
        run_program(&[("main", text, &[])], b"", budget)
    };
    let needed = BUDGET.units - run(3, BUDGET.units).budget.units;
    let enough = run(3, needed);
    assert!(enough.result.is_ok());
    assert_eq!(enough.budget.units, 0);
    // The last access is also the last thing it does.
    let outcome = run(3, needed - 1);
    assert_eq!(outcome.budget.units, 0);
    assert_eq!(failure(outcome), Failure::OutOfUnits);
    assert_eq!(failure(run(3, needed - 1_200)), Failure::OutOfUnits);
}

/// The table of the lines is no memory of the module's.
#[test]
fn should_not_count_the_lines_as_memory_of_the_module() {
    let body = r#"(func (export "run") (param i32)
        (i32.store (i32.const 0) (memory.size)) (call 2 (i32.const 0) (i32.const 4)))"#;
    let pages = |pages| {
        let modules: [(&str, String, &[&str]); 1] = [("main", body.to_string(), &[])];
        run_program(&modules, b"", Budget { pages, ..BUDGET })
    };
    let outcome = pages(1);
    assert_eq!(outcome.budget.pages, 1);
    assert_eq!(outcome.result.expect("returned"), 1i32.to_le_bytes());
    assert_eq!(failure(pages(0)), Failure::OutOfMemory);
}

#[test]
fn should_charge_for_the_values_that_change_where_control_flow_meets() {
    let used = |body: &str| {
        let locals = "i64 ".repeat(64);
        let text = format!(r#"(func (export "run") (param i32) (local {locals}) {body})"#);
        BUDGET.units - run(&text, b"").budget.units
    };
    let set: String = (1..=64)
        .map(|local| format!("(local.set {local} (i64.const 1))"))
        .collect();
    let leave = "(br_if 0 (local.get 0))";
    let one_way = used(&format!("(block {set}) {leave}"));
    let after_a_block = used(&format!("(block {set} {leave})"));
    let around_a_loop = used(&format!("(loop {set} {leave})"));
    assert_eq!(after_a_block - one_way, (64 + 1) / 8 + 1);
    // The way back also passes over all of it.
    assert_eq!(around_a_loop, after_a_block + 9);
}

#[test]
fn should_charge_for_jumps_over_much_code() {
    let used = |body: &str| {
        let text = format!(r#"(func (export "run") (param i32) {body})"#);
        BUDGET.units - run(&text, b"").budget.units
    };
    // Each takes 47 units to load.
    let stores = |count| "(i64.store offset=8 (local.get 0) (i64.const 1))".repeat(count);
    let skips = |count| used(&format!("(if (local.get 0) (then {}))", stores(count)));
    let near = skips(0);
    // What a jump passes over by itself costs one already. Three stores are over two parts of 64 units, which
    // are a third one, and over 128, which cost one more.
    assert_eq!(skips(1) - near, 1);
    assert_eq!(skips(3) - near, 3);
    assert_eq!(skips(100) - near, 9, "the most a jump costs");
    let otherwise = |count| {
        let then = stores(count);
        used(&format!("(if (local.get 0) (then {then}) (else (nop)))"))
    };
    // To where the other half starts, and from its end to where the whole ends.
    assert_eq!(otherwise(100) - otherwise(0), 2 * 9);
    let out = |count| used(&format!("(block (br 0) {})", stores(count)));
    assert_eq!(out(100) - out(0), 9);
    let once = used(&format!("(loop {} (br_if 0 (local.get 0)))", stores(100)));
    let straight = used(&format!("(block {}) (br_if 0 (local.get 0))", stores(100)));
    assert_eq!(once - straight, 4 + 6);
}

#[test]
fn should_charge_for_what_a_request_becomes() {
    let maps = |count| {
        let map = Value::Map(Properties::from_iter([(String::new(), Value::Null)]));
        let properties = Properties::from_iter([("a".to_string(), Value::Array(vec![map; count]))]);
        let (data, send) = request(
            0,
            &HostRequest::CreateDocument {
                document_type: "a".to_string(),
                properties,
                storage_payer: StoragePayer::Call,
            },
        );
        let text = format!(r#"{data} (func (export "run") (param i32) (drop {send}))"#);
        BUDGET.units - run(&text, b"").budget.units
    };
    // Four items of a byte for each. The bytes are paid twice, as part of the module too.
    assert_eq!(maps(200) - maps(100), 100 * (4 * 64 + 4 + 4));
}

/// An engine that moves computations around may copy one into every branch that uses it, or do it
/// where no unit paid for it.
#[test]
fn should_not_become_more_machine_code_than_loading_pays_for() {
    let computation = "(i64.trunc_sat_f64_u) (f64.convert_i64_u)".repeat(250);
    let branches: String = (0..100)
        .map(|branch| {
            format!(
                "(if (i32.eqz (i32.load offset=16 (i32.const 0)))
                    (then (f64.store offset={} (i32.const 0) (local.get 1))))",
                64 + 8 * branch
            )
        })
        .collect();
    let text = format!(
        r#"(module {HEADER} (memory (export "memory") 1)
            (func (export "run") (param i32) (local f64)
                (f64.load offset=8 (i32.const 0)) {computation} (local.set 1) {branches}))"#
    );
    let wasm = wat::parse_str(text).expect("a module");
    let prepared = prepare_module(&wasm, &PROFILE).expect("admitted");
    let directory = tempdir().expect("a directory");
    let runtime = Runtime::keeping_artifacts_in(directory.path()).expect("a runtime");
    runtime.compile(&prepared).expect("compiled");
    let artifact = fs::metadata(only_file_in(directory.path())).expect("kept");
    assert!(
        artifact.len() <= 4 * prepared.load_units,
        "{} bytes for {} units",
        artifact.len(),
        prepared.load_units
    );
}

#[test]
fn should_let_a_module_call_only_its_dependencies() {
    let call = HostRequest::CallModule {
        module: "library".to_string(),
        export: "run".to_string(),
        arguments: b"to the library".to_vec(),
    };
    let (data, call) = request(0, &call);
    let main = format!(
        r#"{data} (global (mut i32) (i32.const 0)) (func (export "run") (param i32) (local i32)
            (drop {call})
            (local.set 1 {call}) (call 1 (i32.const 200)) (call 2 (i32.const 200) (local.get 1)))"#
    );
    // The library counts its calls in its own memory.
    let library = r#"(func (export "run") (param i32)
        (i32.store8 (i32.const 0) (i32.add (i32.load8_u (i32.const 0)) (i32.const 1)))
        (call 2 (i32.const 0) (i32.const 1)))"#;
    let outcome = run_program(
        &[
            ("main", main.clone(), &["library"]),
            ("library", library.to_string(), &[]),
        ],
        b"",
        BUDGET,
    );
    assert!(outcome.seen.is_empty());
    let answer = decode::<HostResponse>(&outcome.result.expect("returned")).expect("decoded");
    assert_eq!(answer, HostResponse::Returned(vec![2]));
    assert_eq!(outcome.budget.frames, BUDGET.frames);

    let one_instance = Budget {
        instances: 1,
        ..BUDGET
    };
    let outcome = run_program(
        &[
            ("main", main.clone(), &["library"]),
            ("library", library.to_string(), &[]),
        ],
        b"",
        one_instance,
    );
    assert_eq!(outcome.budget.instances, 1);
    assert_eq!(failure(outcome), Failure::OutOfMemory);

    let outcome = run_program(
        &[("main", main, &[]), ("library", library.to_string(), &[])],
        b"",
        BUDGET,
    );
    assert!(matches!(
        failure(outcome),
        Failure::UnknownFunction { module, .. } if module == "library"
    ));
}

#[test]
fn should_name_the_failure_of_the_module_that_failed() {
    let call = HostRequest::CallModule {
        module: "library".to_string(),
        export: "run".to_string(),
        arguments: vec![],
    };
    let (data, call) = request(0, &call);
    let main = format!(r#"{data} (func (export "run") (param i32) (drop {call}))"#);
    let outcome = run_program(
        &[
            ("main", main, &["library"]),
            (
                "library",
                r#"(func (export "run") (param i32) (loop (br 0)))"#.to_string(),
                &[],
            ),
        ],
        b"",
        BUDGET,
    );
    assert_eq!(outcome.budget.units, 0);
    assert_eq!(failure(outcome), Failure::OutOfUnits);
}

/// The memory of all modules counts together, that they start with too.
#[test]
fn should_not_create_an_instance_the_memory_left_does_not_hold() {
    let call = HostRequest::CallModule {
        module: "library".to_string(),
        export: "run".to_string(),
        arguments: vec![],
    };
    let (data, call) = request(0, &call);
    let main = format!(r#"{data} (func (export "run") (param i32) (drop {call}))"#);
    let library = r#"(func (export "run") (param i32))"#;
    let modules: [(&str, String, &[&str]); 2] = [
        ("main", main, &["library"]),
        ("library", library.to_string(), &[]),
    ];
    let with_pages = |pages| run_program(&modules, b"", Budget { pages, ..BUDGET });
    assert!(with_pages(2).result.is_ok());
    assert_eq!(failure(with_pages(1)), Failure::OutOfMemory);
}

fn only_file_in(directory: &Path) -> PathBuf {
    let mut files = fs::read_dir(directory).expect("a directory");
    let file = files.next().expect("a file").expect("an entry").path();
    assert!(files.next().is_none());
    file
}

#[cfg(target_os = "linux")]
fn files_open_in(directory: &Path) -> usize {
    fs::read_dir("/proc/self/fd")
        .expect("the open files")
        .filter_map(|file| fs::read_link(file.ok()?.path()).ok())
        .filter(|file| file.starts_with(directory))
        .count()
}

#[test]
fn should_load_again_what_it_kept() {
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1) (func (export "run") (param i32)))"#,
    )
    .expect("a module");
    let prepared = prepare_module(&wasm, &PROFILE).expect("admitted");
    let forgets = Runtime::new().expect("a runtime");
    let compiled = forgets.compile(&prepared).expect("compiled");
    assert!(forgets.reload(compiled.facts()).expect("asked").is_none());

    let directory = tempdir().expect("a directory");
    let runtime = Runtime::keeping_artifacts_in(directory.path()).expect("a runtime");
    assert!(!runtime.keeps(&prepared));
    runtime
        .compile_for_others(&prepared.wasm)
        .expect("compiled");
    assert!(runtime.keeps(&prepared));
    let compiled = runtime.compile(&prepared).expect("loaded");
    let facts = compiled.facts();
    assert_eq!(facts.load_units, prepared.load_units);
    let again = runtime.reload(facts).expect("loaded").expect("kept");
    assert_eq!(again.facts(), facts);
    assert!(again.memory_bytes() > 0);
    #[cfg(target_os = "linux")]
    assert_eq!(files_open_in(directory.path()), 0, "one for each module");

    let file = only_file_in(directory.path());
    let kept = fs::read(&file).expect("kept");
    fs::write(&file, &kept[1..]).expect("damaged");
    assert!(runtime.reload(facts).expect("asked").is_none());
    fs::write(&file, kept).expect("repaired");
    assert!(runtime.reload(facts).expect("asked").is_some());

    runtime.delete_artifacts_except(
        &BTreeSet::new(),
        SystemTime::now() + Duration::from_secs(60),
    );
    assert!(runtime.reload(facts).expect("asked").is_none());
}

#[test]
fn should_keep_what_it_compiled_and_mistrust_what_it_finds() {
    let returns = |value: i32| {
        format!(
            r#"(func (export "run") (param i32)
                (i32.store (i32.const 0) (i32.const {value}))
                (call 2 (i32.const 0) (i32.const 4)))"#
        )
    };
    let run_in = |directory: &Path, value: i32| {
        let runtime = Runtime::keeping_artifacts_in(directory).expect("a runtime");
        let modules = [("main", returns(value), [].as_slice())];
        let outcome = run_on(&runtime, &modules, b"", BUDGET);
        let returned = outcome.result.expect("returned");
        let value = i32::from_le_bytes(returned.try_into().expect("four bytes"));
        (value, outcome.budget.units)
    };
    let (first, second) = (tempdir().expect("one"), tempdir().expect("two"));
    let (value, units) = run_in(first.path(), 1);
    assert_eq!(value, 1);
    assert_eq!(run_in(second.path(), 2), (2, units));
    let file = only_file_in(first.path());
    let kept = fs::read(&file).expect("kept");

    // It runs what it kept instead of compiling again.
    fs::copy(only_file_in(second.path()), &file).expect("copied");
    assert_eq!(run_in(first.path(), 1), (2, units));

    for damaged in [&kept[1..], &kept[..kept.len() - 1], &[]] {
        fs::write(&file, damaged).expect("damaged");
        assert_eq!(run_in(first.path(), 1), (1, units));
        assert_eq!(fs::read(&file).expect("kept"), kept);
    }

    let runtime = Runtime::keeping_artifacts_in(first.path()).expect("a runtime");
    runtime.delete_artifacts_except(&BTreeSet::new(), SystemTime::UNIX_EPOCH);
    assert!(file.exists());
    let name = file.file_name().expect("a name").to_str().expect("text");
    let name = hash_of_hex(name);
    let later = SystemTime::now() + Duration::from_secs(60);
    runtime.delete_artifacts_except(&BTreeSet::from([name]), later);
    assert!(file.exists());
    runtime.delete_artifacts_except(&BTreeSet::new(), later);
    assert!(!file.exists());
}

fn hash_of_hex(text: &str) -> [u8; 32] {
    let byte = |index: usize| u8::from_str_radix(&text[2 * index..][..2], 16).expect("hex");
    std::array::from_fn(byte)
}

/// The values the two processors would disagree on, and the units everything used. A change
/// here is a change of consensus.
#[test]
fn should_compute_the_pinned_results() {
    let body = r#"
        (func (param f64 f64) (result f64)
            (f64.div (f64.sqrt (local.get 0)) (local.get 1)))
        (func (export "run") (param i32)
            (i64.store (i32.const 0) (i64.reinterpret_f64 (call 4 (f64.const -1) (f64.const 3))))
            (i64.store (i32.const 8) (i64.reinterpret_f64 (call 4 (f64.const 2) (f64.const 3))))
            (i32.store (i32.const 16) (i32.reinterpret_f32
                (f32.demote_f64 (f64.reinterpret_i64 (i64.const 0xfff8000000000123)))))
            (i32.store (i32.const 20) (i32.reinterpret_f32
                (f32.add (f32.const nan:0x200000) (f32.const 1))))
            (i32.store (i32.const 24) (i32.trunc_sat_f64_s (f64.const nan)))
            (i32.store (i32.const 28) (i32.trunc_sat_f64_u (f64.const 1e300)))
            (i64.store (i32.const 32) (i64.reinterpret_f64
                (f64.min (f64.const -0) (f64.const 0))))
            (i64.store (i32.const 40) (i64.reinterpret_f64
                (f64.nearest (f64.const 2.5))))
            (call 2 (i32.const 0) (i32.const 48)))"#;
    let outcome = run(body, b"");
    let hex: String = outcome
        .result
        .expect("returned")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(hex, "000000000000f87f67fafedd7d2bde3f0000c07f0000c07f00000000ffffffff00000000000000800000000000000040");
    assert_eq!(BUDGET.units - outcome.budget.units, 68_299);
}
