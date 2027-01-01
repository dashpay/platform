use dashvm_validation::{prepare_module, ModuleError, PreparedModule, Profile};
use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use platform_version::version::system_limits::smart_contracts::{
    SmartContractCompileUnits, SmartContractModuleLimits, SmartContractVersionLimits,
};

const PROFILE: Profile = Profile {
    module: SmartContractModuleLimits {
        max_instrumented_bytes: 100_000,
        max_types: 16,
        max_imports: 8,
        max_functions: 16,
        max_globals: 8,
        max_exports: 16,
        max_data_segments: 4,
        max_element_segments: 4,
        max_parameters: 8,
        max_locals: 32,
        max_operators_per_function: 64,
        max_control_points_per_function: 20,
        max_merged_values_per_function: 200,
        max_nesting: 6,
        max_table_entries: 16,
        max_memory_pages: 4,
    },
    bundle: SmartContractVersionLimits {
        max_modules: 4,
        max_methods: 8,
        max_predicates: 4,
        max_code_bytes: 100_000,
        max_operators: 1_000,
        max_compile_units: 1_000_000,
        max_load_units: 1_000_000,
        max_load_units_per_byte: 8,
        compile_units: SmartContractCompileUnits {
            per_type: 500,
            per_function: 600,
            per_operator: 25,
            per_computed_float: 75,
            per_control_point: 100,
            per_merged_value: 10,
            per_line_lookup: 150,
            kept_values_divisor: 2,
            live_values_divisor: 8,
        },
        max_name_bytes: 64,
        max_predicate_units: 1_000,
        max_notice_ms: 1_000,
        max_receipt_ms: 1_000,
        max_listed_tokens: 2,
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
        grow: 16,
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

fn prepare(text: &str) -> Result<PreparedModule, ModuleError> {
    prepare_module(&wat::parse_str(text).expect("a module"), &PROFILE)
}

fn with_body(body: &str) -> Result<PreparedModule, ModuleError> {
    prepare(&format!(
        r#"(module (memory (export "memory") 1) (func (export "run") (param i32) {body}))"#
    ))
}

#[test]
fn should_admit_a_module_and_report_what_the_host_can_call() {
    let prepared = prepare(
        r#"(module
            (import "dash" "call" (func (param i32 i32) (result i32)))
            (import "dash" "read" (func (param i32)))
            (import "dash" "ret" (func (param i32 i32)))
            (import "dash" "reject" (func (param i32 i32 i32)))
            (memory (export "memory") 1 2)
            (global (mut i32) (i32.const 7))
            (table 3 funcref)
            (data (i32.const 8) "dash")
            (func (export "run") (param i32) (drop (i32.const 1)))
            (func (export "other") (result i32) (i32.const 1)))"#,
    )
    .expect("admitted");
    assert_eq!(prepared.entries.iter().collect::<Vec<_>>(), ["run"]);
    assert_eq!(prepared.operators, 5);
    assert_eq!(
        prepared.instance_units,
        65_536 + 4 + 1 + 1_000 + 10 + 3 * 30
    );
    wasmparser::validate(&prepared.wasm).expect("the instrumented module is valid");
}

#[test]
fn should_tell_what_a_module_takes_to_load_and_to_compile() {
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1) (func)
            (func (param i32) (local i32) (block (br_if 0 (local.get 0)))))"#,
    )
    .expect("a module");
    let prepared = prepare_module(&wasm, &PROFILE).expect("admitted");
    let (code_bytes, export) = (15, 200);
    let least = 30_000 + wasm.len() as u64 - code_bytes + export;
    let loaded_types = 2 * 1_000 + 40;
    let (small, medium) = (2 * 3, 4 * 12);
    let merged = 2 * 6;
    assert_eq!(
        prepared.load_units,
        least + loaded_types + 2 * 100 + small + medium + merged
    );
    let types = 2 * 500;
    let empty = 600 + 25 + 2 * 10;
    let branching = 600 + 5 * 25 + 2 * 100 + 5 * 2 / 8 + (2 + 2) * (2 + 1) * 10;
    assert_eq!(prepared.compile_units, types + empty + branching);
}

#[test]
fn should_tell_that_a_computed_float_takes_longer_to_compile() {
    let units = |ty: &str, instruction: &str| {
        let wasm = wat::parse_str(format!(
            r#"(module (memory (export "memory") 1)
                (func (param {ty}) (drop ({instruction} (local.get 0)))))"#
        ))
        .expect("a module");
        let prepared = prepare_module(&wasm, &PROFILE).expect("admitted");
        prepared.compile_units
    };
    assert_eq!(units("f64", "f64.sqrt"), units("f64", "f64.neg") + 75);
    assert_eq!(units("f64", "f32.demote_f64"), units("i64", "i64.clz") + 75);
}

#[test]
fn should_ask_more_to_load_what_becomes_long_machine_code() {
    let load_units = |functions: &str| {
        let text = format!(r#"(module (memory (export "memory") 1) {functions})"#);
        prepare(&text).expect("admitted").load_units
    };
    let body = |body: &str| load_units(&format!("(func (param i32) (local i64 i64) {body})"));
    let set = |local: u32| format!("(local.set {local} (i64.load (local.get 0)))");
    let (first, second) = (set(1), set(2));
    let leave = "(br_if 0 (local.get 0))";
    let before = body(&format!("{first} {second} (block {leave} {leave})"));
    let inside = body(&format!("(block {first} {leave} {second} {leave})"));
    let nested = body(&format!("(block (block {first} {second}) {leave} {leave})"));
    assert_eq!(inside - before, 2 * 3 * 6, "two values on three ways");
    assert_eq!(nested - inside, 3 + 12, "another block");
    let once = body(&format!("(loop {first} {second})"));
    let again = body(&format!("(loop {first} {second} {leave})"));
    assert_eq!(again - once, 3 + 12 + (2 + 1) * 2 * 6);

    let conversion = |name: &str| body(&format!("(drop ({name} (f64.load (local.get 0))))"));
    assert_eq!(
        conversion("i64.trunc_f64_u") - conversion("i64.reinterpret_f64"),
        40 - 3
    );

    let unreachable_from_outside = load_units("(table 2 2 funcref) (func (param i64 i64))");
    let in_the_table =
        load_units("(table 2 2 funcref) (func (param i64 i64)) (elem (i32.const 0) func 0 0)");
    let element_bytes = 10;
    assert_eq!(
        in_the_table - unreachable_from_outside,
        200 + 2 * 14 + 200 + element_bytes
    );
}

#[test]
fn should_give_the_same_bytes_for_the_same_module() {
    let text = "(block (br_if 0 (local.get 0)) (return))";
    assert_eq!(with_body(text), with_body(text));
}

#[test]
fn should_refuse_what_is_not_admitted() {
    let refused = [
        (
            "a start function",
            r#"(module (memory (export "memory") 1) (func) (start 0))"#,
        ),
        (
            "a foreign import",
            r#"(module (import "env" "call" (func (param i32 i32) (result i32))) (memory (export "memory") 1))"#,
        ),
        (
            "an unknown host function",
            r#"(module (import "dash" "time" (func (result i64))) (memory (export "memory") 1))"#,
        ),
        (
            "a host function of another type",
            r#"(module (import "dash" "call" (func (param i64))) (memory (export "memory") 1))"#,
        ),
        (
            "an imported memory",
            r#"(module (import "dash" "memory" (memory 1)))"#,
        ),
        (
            "an imported memory beside its own",
            r#"(module (import "dash" "memory" (memory 1)) (memory (export "memory") 1))"#,
        ),
        (
            "a load from another memory",
            r#"(module (memory (export "memory") 1) (func (drop (i32.load 1 (i32.const 0)))))"#,
        ),
        (
            "a store to another memory",
            r#"(module (memory (export "memory") 1) (func (i32.store 1 (i32.const 0) (i32.const 0))))"#,
        ),
        (
            "the size of another memory",
            r#"(module (memory (export "memory") 1) (func (drop (memory.size 1))))"#,
        ),
        (
            "a copy from another memory",
            r#"(module (memory (export "memory") 1) (func (memory.copy 0 1 (i32.const 0) (i32.const 0) (i32.const 0))))"#,
        ),
        (
            "a fill of another memory",
            r#"(module (memory (export "memory") 1) (func (memory.fill 1 (i32.const 0) (i32.const 0) (i32.const 0))))"#,
        ),
        ("a memory that is not exported", "(module (memory 1))"),
        ("no memory", "(module)"),
        (
            "a reserved name",
            r#"(module (memory (export "memory") 1) (func (export "__dashvm_units")))"#,
        ),
        (
            "the name of the lines used last",
            r#"(module (memory (export "memory") 1) (export "__dashvm_lines" (memory 0)))"#,
        ),
        (
            "two memories",
            r#"(module (memory (export "memory") 1) (memory 1))"#,
        ),
        (
            "a memory of 64-bit addresses",
            r#"(module (memory (export "memory") i64 1))"#,
        ),
        (
            "a shared memory",
            r#"(module (memory (export "memory") 1 1 shared))"#,
        ),
        (
            "a vector",
            r#"(module (memory (export "memory") 1) (func (drop (v128.const i64x2 0 0))))"#,
        ),
        (
            "a tail call",
            r#"(module (memory (export "memory") 1) (func (return_call 0)))"#,
        ),
        (
            "several results",
            r#"(module (memory (export "memory") 1) (func (result i32 i32) (i32.const 1) (i32.const 2)))"#,
        ),
        (
            "a passive segment",
            r#"(module (memory (export "memory") 1) (data "x"))"#,
        ),
        (
            "a reference",
            r#"(module (memory (export "memory") 1) (func (drop (ref.null func))))"#,
        ),
        (
            "a data segment past the end",
            r#"(module (memory (export "memory") 1) (data (i32.const 65533) "dash"))"#,
        ),
        (
            "an element segment past the end",
            r#"(module (memory (export "memory") 1) (table 1 funcref) (func) (elem (i32.const 1) 0))"#,
        ),
        (
            "a custom section",
            r#"(module (memory (export "memory") 1) (@custom "name" "x"))"#,
        ),
    ];
    for (what, text) in refused {
        let error = prepare(text).expect_err(what);
        assert_eq!(
            error == ModuleError::Section("custom sections"),
            what == "a custom section",
            "{what}: {error}"
        );
    }
}

#[test]
fn should_accept_each_limit_and_refuse_one_more() {
    let check = |what: &str, build: &dyn Fn(usize) -> String, limit: usize| {
        prepare(&build(limit)).unwrap_or_else(|error| panic!("{what} at the limit: {error}"));
        assert!(
            matches!(prepare(&build(limit + 1)), Err(ModuleError::TooMany { .. })),
            "{what} past the limit"
        );
    };
    let module = |inner: String| format!(r#"(module (memory (export "memory") 1) {inner})"#);
    check(
        "types",
        &|n| {
            let types = ["i32", "i64", "f32", "f64"];
            let pairs = (0..n).map(|i| {
                format!(
                    "(type (func (param {} {})))",
                    types[i % 4],
                    types[i / 4 % 4]
                )
            });
            let mut all: Vec<_> = pairs.take(16).collect();
            if n > 16 {
                all.push("(type (func))".to_string());
            }
            module(all.concat())
        },
        16,
    );
    check("functions", &|n| module("(func)".repeat(n)), 16);
    check(
        "globals",
        &|n| module("(global i32 (i32.const 0))".repeat(n)),
        8,
    );
    check(
        "parameters",
        &|n| module(format!("(func (param {}))", "i32 ".repeat(n))),
        8,
    );
    check(
        "locals",
        &|n| module(format!("(func (local {}))", "i32 ".repeat(n))),
        32,
    );
    // The end of the function counts too.
    check(
        "instructions",
        &|n| module(format!("(func {})", "nop ".repeat(n - 1))),
        64,
    );
    check(
        "blocks",
        &|n| module(format!("(func {})", "(block) ".repeat(n))),
        20,
    );
    check(
        "nesting",
        &|n| {
            module(format!(
                "(func {} {})",
                "(block ".repeat(n - 1),
                ")".repeat(n - 1)
            ))
        },
        6,
    );
    check(
        "data segments",
        &|n| module(r#"(data (i32.const 0) "x")"#.repeat(n)),
        4,
    );
    check(
        "table entries",
        &|n| module(format!("(table {n} funcref)")),
        16,
    );
    // A branch table has one more place it may go to than it has targets.
    let table = |places| format!("(br_table {} (i32.const 0))", "0 ".repeat(places));
    check(
        "instructions, with those of branch tables",
        &|n| {
            let nops = "nop ".repeat(n - 12);
            module(format!("(func {} {nops})", table(10)))
        },
        64,
    );
    let calls = |n| "(call_indirect (type 0) (i32.const 0)) ".repeat(n);
    check(
        "calls through a table",
        &|n| {
            let table = "(type (func)) (table 1 funcref)";
            module(format!("{table} (func {})", calls(n)))
        },
        20,
    );
    check(
        "branch targets",
        &|n| module(format!("(func {})", table(n))),
        20,
    );
    // Eight locals, that of the metering and the result, and the end of the function beside the
    // places of the table.
    check(
        "merged values",
        &|n| {
            let (locals, places) = ("i32 ".repeat(8), n.div_ceil(10) - 1);
            module(format!("(func (local {locals}) {})", table(places)))
        },
        200,
    );
    let memory = |n| format!(r#"(module (memory (export "memory") {n}))"#);
    check("memory pages", &memory, 4);
}

#[test]
fn should_prepare_stored_code_whatever_the_limits_became() {
    let wasm = |nops| {
        let body = "nop ".repeat(nops);
        wat::parse_str(format!(
            r#"(module (memory (export "memory") 1) (func {body}))"#
        ))
        .expect("a module")
    };
    let stored = PROFILE.for_stored_code();
    let admitted = prepare_module(&wasm(63), &PROFILE);
    assert!(admitted.is_ok());
    assert_eq!(prepare_module(&wasm(63), &stored), admitted);

    assert!(prepare_module(&wasm(64), &PROFILE).is_err());
    assert!(prepare_module(&wasm(64), &stored).is_ok());
}

#[test]
fn should_refuse_malformed_bytes_without_a_panic() {
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1) (table 2 funcref) (elem (i32.const 0) 0)
           (func (export "run") (param i32) (loop (br_if 0 (local.get 0)))))"#,
    )
    .expect("a module");
    prepare_module(&wasm, &PROFILE).expect("admitted");
    for end in 0..wasm.len() {
        let _ = prepare_module(&wasm[..end], &PROFILE);
    }
    for index in 0..wasm.len() {
        for bit in 0..8 {
            let mut changed = wasm.clone();
            changed[index] ^= 1 << bit;
            if let Ok(prepared) = prepare_module(&changed, &PROFILE) {
                wasmparser::validate(&prepared.wasm).expect("valid once instrumented");
            }
        }
    }
}
