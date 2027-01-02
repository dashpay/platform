//! Measures what the prices and limits of the latest protocol version are worth on this machine:
//! how long a computation unit takes in the worst loops known and when modules of the worst shapes
//! known are loaded, and how long compiling takes compared with the estimate admission bounds.
//!
//! `cargo run --release -p dashvm --example measure`

use dashvm::abi::codec::encode;
use dashvm::abi::host::{HostRequest, HostResponse, StoragePayer};
use dashvm::abi::manifest::{Manifest, ManifestV0, Module, Policy};
use dashvm::abi::value::{Properties, Value};
use dashvm::abi::ABI_VERSION;
use dashvm::validation::{prepare_module, Profile};
use dashvm::{Budget, CompiledModule, Host, NodeFault, Program, Refused, Runtime, RuntimeLimits};
use platform_version::version::PlatformVersion;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;

/// How often each of the shapes is loaded and run.
const LOADS: u32 = 20;
const UNITS: u64 = 25_000_000;
const HEADER: &str = r#"
    (import "dash" "call" (func (param i32 i32) (result i32)))
    (import "dash" "read" (func (param i32)))
    (import "dash" "ret" (func (param i32 i32)))
    (import "dash" "reject" (func (param i32 i32 i32)))"#;

struct Silent;

impl Host for Silent {
    fn request(&mut self, _: HostRequest, _: &mut Budget) -> Result<HostResponse, Refused> {
        Ok(HostResponse::Done)
    }
}

/// The processor time of this thread where the system tells it, as the machine may be shared.
fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let now = || {
        let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
        text.split(' ')
            .next()?
            .parse()
            .ok()
            .map(Duration::from_nanos)
    };
    let (clock, start) = (Instant::now(), now());
    let result = work();
    let elapsed = clock.elapsed();
    let on_processor = start
        .zip(now())
        .map(|(start, end)| end.saturating_sub(start));
    (result, on_processor.unwrap_or(elapsed))
}

/// A module of these functions, whose entry has the index after them.
fn module(pages: usize, functions: &str, locals: &str, before: &str, body: &str) -> String {
    format!(
        r#"(module {HEADER} (memory (export "memory") {pages}) {functions}
            (func (export "run") (param i32) (local {locals}) {before} (loop {body} (br 0))))"#
    )
}

/// Loops that never end, so that each uses all of its units.
fn loops() -> Vec<(&'static str, String)> {
    let many = |step: &str| step.repeat(100);
    let chain = |ty: &str, start: &str, step: &str| {
        module(
            1,
            "",
            ty,
            &format!("(local.set 1 {start})"),
            &format!("(local.get 1) {} (local.set 1)", many(step)),
        )
    };
    // Follows links from line to line, each to one no cache holds.
    let chase = |pages: usize| {
        let lines = pages * 1024;
        let link = format!(
            "(loop (i32.store (i32.mul (local.get 1) (i32.const 64)) (i32.mul (i32.rem_u
                (i32.add (local.get 1) (i32.const 40503)) (i32.const {lines})) (i32.const 64)))
                (br_if 0 (i32.lt_u (local.tee 1 (i32.add (local.get 1) (i32.const 1)))
                    (i32.const {lines})))) (local.set 1 (i32.const 0))"
        );
        let follow = many("(local.set 1 (i32.load (local.get 1)))");
        module(pages, "", "i32", &link, &follow)
    };
    let zero = "(i32.load (i32.const 0))";
    let every = |one: &dyn Fn(usize) -> String| (1..=480).map(one).collect::<String>();
    // Each brings every local to another one, some places further.
    let shuffles: String = (1..=7)
        .map(|places| {
            let values = every(&|local| format!("(local.get {local})"));
            let shifted =
                every(&|local| format!("(local.set {})", (480 + places - local) % 480 + 1));
            format!("(if (i32.eqz (local.get 0)) (then) (else {values} {shifted}))")
        })
        .collect();
    // Each function calls the next one, which lies elsewhere in the code.
    let descent = |functions: usize| {
        let place = |index: usize| index * 3_989 % functions;
        let mut bodies = vec![String::new(); functions];
        for index in 0..functions {
            let next = index + 1;
            bodies[place(index)] = if next % 450 == 0 || next == functions {
                "(func)".to_string()
            } else {
                format!("(func (call {}))", 4 + place(next))
            };
        }
        let heads: String = (0..functions)
            .step_by(450)
            .map(|index| format!("(call {})", 4 + place(index)))
            .collect();
        module(1, &bodies.concat(), "", "", &heads)
    };
    let skipped = format!(
        "(if (local.get 0) (then {}))",
        "(i64.store offset=80000000 (local.get 0) (i64.const 1234567890123))".repeat(20)
    );
    let skipping = format!("(func (param i32) {})", skipped.repeat(250));
    let skips = (4..28)
        .map(|index| format!("(call {index} (i32.const 0))"))
        .collect::<String>();
    let maps = {
        let map = Value::Map(Properties::from_iter([(String::new(), Value::Null)]));
        let properties =
            Properties::from_iter([("a".to_string(), Value::Array(vec![map; 60_000]))]);
        let document_type = "a".to_string();
        let request = HostRequest::CreateDocument {
            document_type,
            properties,
            storage_payer: StoragePayer::Call,
        };
        let bytes = encode(&request).unwrap_or_default();
        let data: String = bytes.iter().map(|byte| format!("\\{byte:02x}")).collect();
        format!(
            r#"(module {HEADER} (memory (export "memory") 4) (data (i32.const 0) "{data}")
                (func (export "run") (param i32) (loop
                    (drop (call 0 (i32.const 0) (i32.const {}))) (br 0))))"#,
            bytes.len()
        )
    };
    vec![
        (
            "integer arithmetic",
            chain(
                "i64",
                "(i64.const 1)",
                "(i64.const 7) (i64.xor) (i64.const 3) (i64.add)",
            ),
        ),
        ("an empty loop", module(1, "", "", "", "")),
        (
            "divisions",
            chain(
                "i64",
                "(i64.const -1)",
                "(local.get 1) (i64.div_u) (i64.const -9) (i64.or)",
            ),
        ),
        (
            "products of subnormal floats",
            chain(
                "f64",
                "(f64.const 0x0.8p-1022)",
                "(f64.const 0x1.0000000000001p0) (f64.mul)",
            ),
        ),
        (
            "square roots",
            chain("f64", "(f64.const 1.7)", "(f64.sqrt)"),
        ),
        (
            "calls of an empty function",
            module(1, "(func)", "", "", &many("(call 4)")),
        ),
        (
            "requests to the host",
            module(
                1,
                "",
                "",
                "",
                &many("(drop (call 0 (i32.const 0) (i32.const 1)))"),
            ),
        ),
        (
            "branches not taken that shuffle locals",
            module(
                1,
                "",
                &"i64 ".repeat(480),
                &every(&|local| format!("(local.set {local} (i64.load (i32.const {local})))")),
                &shuffles,
            ),
        ),
        (
            "roots in a branch not taken",
            module(
                1,
                "",
                "f64",
                "",
                &format!(
                    "(local.set 1 (f64.load (i32.const 8))) (loop
                        (if {zero} (then (f64.store (i32.const 8) (local.get 1) {})))
                        (br_if 0 {zero}))",
                    "(f64.sqrt)".repeat(8_000)
                ),
            ),
        ),
        ("requests with many small maps", maps),
        (
            "fills and copies of nothing",
            module(
                1,
                "",
                "",
                "",
                &many(&format!(
                    "(memory.fill {nothing}) (memory.copy {nothing})",
                    nothing = "(i32.const 64) (i32.const 0) (i32.const 0)"
                )),
            ),
        ),
        (
            "growth by nothing",
            module(1, "", "", "", &many("(drop (memory.grow (i32.const 0)))")),
        ),
        ("calls 450 deep", descent(450)),
        ("calls 450 deep over 2 MiB of code", descent(9_900)),
        (
            "jumps over code that never runs",
            module(1, &skipping.repeat(24), "", "", &skips),
        ),
        ("a chain of links over 4 MiB", chase(64)),
        ("a chain of links over 8 MiB", chase(128)),
        (
            "new pages",
            module(
                0,
                "",
                "i32",
                "",
                &format!(
                    "(local.set 1 (i32.shl (memory.grow (i32.const 1)) (i32.const 16))) {}",
                    (0..16)
                        .map(|page| format!(
                            "(i32.store offset={} (local.get 1) (i32.const 1))",
                            page * 4096
                        ))
                        .collect::<String>()
                ),
            ),
        ),
    ]
}

/// Functions that take long to compile for their size, each as large as one may be.
fn functions() -> Vec<(&'static str, String)> {
    let locals = |count: usize| "i64 ".repeat(count);
    let live = 1_000;
    let loads: String = (0..live)
        .map(|offset| format!("(i64.load offset={offset} (local.get 0))"))
        .collect();
    let folds = "(i64.xor)".repeat(live - 1);
    vec![
        (
            "additions",
            format!(
                "(func (param i32) (result i32) (local.get 0) {})",
                "(local.get 0) (i32.add)".repeat(8_000)
            ),
        ),
        (
            "branches",
            format!(
                "(func (param i32) {})",
                "(block (br_if 0 (local.get 0)))".repeat(2_000)
            ),
        ),
        (
            "branches while many values are alive",
            format!(
                "(func (param i32) (result i64) {loads} {} {folds})",
                "(block (br_if 0 (local.get 0)))".repeat(500)
            ),
        ),
        (
            "calls while many values are alive",
            format!(
                "(func) (func (param i32) (result i64) {loads} {} {folds})",
                "(call 4)".repeat(3_000)
            ),
        ),
        (
            "locals that change between branches",
            format!(
                "(func (param i32) (local {}) {})",
                locals(100),
                (0..1_900)
                    .map(|index| format!(
                        "(block (br_if 0 (local.get 0)) (local.set {} (i64.load (local.get 0))))",
                        1 + index % 100
                    ))
                    .collect::<String>()
            ),
        ),
        (
            "conversions between floats",
            format!(
                "(func (param f64) (result f64) (local.get 0) {})",
                "(f32.demote_f64) (f64.promote_f32)".repeat(8_000)
            ),
        ),
        ("many small functions", "(func)".repeat(9_000)),
    ]
}

/// Modules that hold as much as they may of one kind of thing, or whose machine code is long for
/// what they hold, and do nothing.
fn shapes() -> Vec<(&'static str, String)> {
    let shape = |content: &str| {
        format!(
            r#"(module {HEADER} (memory (export "memory") 1)
                (func (export "run") (param i32)) {content})"#
        )
    };
    // Different types: the digits of the index choose the parameters.
    let types = |parameters: u32| -> String {
        (0..1_000)
            .map(|index| {
                let parameters: String = (0..parameters)
                    .map(|place| {
                        let digit = index >> (2 * place.min(15)) & 3;
                        ["i32 ", "i64 ", "f32 ", "f64 "][digit as usize]
                    })
                    .collect();
                format!("(type (func (param {parameters})))")
            })
            .collect()
    };
    let repeated = |count: usize, one: &dyn Fn(usize) -> String| -> String {
        shape(&(0..count).map(one).collect::<String>())
    };
    let conversions = "(i64.trunc_f64_u) (f64.convert_i64_u)".repeat(4_000);
    let load = |local: usize| format!("(local.set {local} (i64.load (i32.const {local})))");
    let every = |one: &dyn Fn(usize) -> String| (1..=480).map(one).collect::<String>();
    // Each way back to the start of the loop brings every local to another one.
    let shuffled = format!(
        "(func (param i32) (result i64) (local {}) {} (loop {} {} {}) (i64.const 0) {})",
        "i64 ".repeat(480),
        every(&load),
        every(&|local| format!("(local.get {local})")),
        every(&|local| format!("(local.set {local})")),
        (0..1_000)
            .map(|index| format!("(br_if 0 (i32.load offset={index} (local.get 0)))"))
            .collect::<String>(),
        every(&|local| format!("(local.get {local}) (i64.xor)")),
    );
    let indexes: String = (5..3_005).map(|index| format!("{index} ")).collect();
    vec![
        ("nothing", shape("")),
        (
            "conversions of floats",
            shape(&format!(
                "(func (param f64) (result f64) (local.get 0) {conversions})"
            )),
        ),
        (
            "roots of floats",
            shape(&format!(
                "(func (param f64) (result f64) (local.get 0) {})",
                "(f64.sqrt)".repeat(16_000)
            )),
        ),
        ("a loop that shuffles its locals", shape(&shuffled)),
        (
            "a table of functions of 128 floats",
            shape(&format!(
                "(table 3000 3000 funcref) (elem (i32.const 0) func {indexes}) {}",
                format!("(func (param {}))", "f64 ".repeat(128)).repeat(3_000)
            )),
        ),
        ("types", shape(&types(5))),
        ("types of 32 values", shape(&types(32))),
        (
            "a table whose last entry is set",
            shape("(table 10000 10000 funcref) (elem (i32.const 9999) func 4)"),
        ),
        (
            "a table whose entries are all called",
            format!(
                r#"(module {HEADER} (memory (export "memory") 1) (func)
                    (table 10000 10000 funcref) (elem (i32.const 0) func {})
                    (func (export "run") (param i32) (loop
                        (call_indirect (local.get 0))
                        (local.set 0 (i32.add (local.get 0) (i32.const 1)))
                        (br_if 0 (i32.lt_u (local.get 0) (i32.const 10000))))))"#,
                "4 ".repeat(10_000)
            ),
        ),
        ("functions", repeated(9_000, &|_| "(func)".to_string())),
        (
            "imports",
            format!(
                r#"(module {} (memory (export "memory") 1) (func (export "run") (param i32)))"#,
                r#"(import "dash" "read" (func (param i32)))"#.repeat(64)
            ),
        ),
        (
            "globals",
            repeated(1_000, &|_| "(global i32 (i32.const 0))".to_string()),
        ),
        (
            "exports",
            repeated(1_000, &|index| format!(r#"(export "{index}" (func 4))"#)),
        ),
        (
            "segments",
            repeated(1_000, &|index| {
                format!(r#"(data (i32.const {}) "a")"#, index * 64)
            }),
        ),
        (
            "bytes",
            shape(&format!(r#"(data (i32.const 0) "{}")"#, "a".repeat(60_000))),
        ),
    ]
}

/// A program of one module.
fn program_of(compiled: &Arc<CompiledModule>) -> Result<Arc<Program>, Box<dyn Error>> {
    let manifest = Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![Module {
            name: "main".to_string(),
            code_hash: [0; 32],
            exports: vec!["run".to_string()],
            dependencies: vec![],
        }],
        methods: vec![],
        predicates: vec![],
        capabilities: vec![],
        policy: Policy::default(),
    });
    let program = Program::new(&manifest, "main", |_| Ok::<_, NodeFault>(compiled.clone()))?;
    Ok(Arc::new(program))
}

fn main() -> Result<(), Box<dyn Error>> {
    let version = PlatformVersion::latest();
    let profile = Profile::of(version).ok_or("the latest version has no contracts with code")?;
    let limits = RuntimeLimits::of(version).ok_or("it has no limits either")?;
    let runtime = Runtime::new()?;

    println!("{:40} {:>10} {:>10}", "Running", "ns/unit", "ms");
    let mut worst: f64 = 0.0;
    for (name, text) in loops() {
        let prepared = prepare_module(&wat::parse_str(text)?, &profile)?;
        let compiled = runtime.compile(&prepared)?;
        let program = program_of(&compiled)?;
        let mut budget = Budget::of(version, UNITS).ok_or("it has no budget either")?;
        let (_, time) = timed(|| {
            let arguments = vec![];
            runtime.run(
                &program,
                "main",
                "run",
                arguments,
                &limits,
                &mut budget,
                &mut Silent,
            )
        });
        let used = UNITS - budget.units;
        let per_unit = time.as_secs_f64() * 1e9 / used as f64;
        worst = worst.max(per_unit);
        println!(
            "{name:40} {per_unit:10.2} {:10.1}",
            time.as_secs_f64() * 1e3
        );
    }

    let directory = tempdir()?;
    let keeping = Runtime::keeping_artifacts_in(directory.path())?;
    println!(
        "\n{:40} {:>10} {:>10} {:>10} {:>10}",
        "Loading, and creating an instance", "ns/unit", "ns/unit", "ms", "MiB"
    );
    for (name, text) in shapes() {
        let prepared = prepare_module(&wat::parse_str(text)?, &profile)?;
        let facts = keeping.compile(&prepared)?.facts();
        let (loaded, load_time) = timed(|| {
            (0..LOADS)
                .map(|_| keeping.reload(facts))
                .collect::<Result<Vec<_>, _>>()
        });
        let loaded = loaded?.pop().flatten().ok_or("it is not kept")?;
        let program = program_of(&loaded)?;
        let mut used = 0;
        let (ran, run_time) = timed(|| {
            (0..LOADS).try_for_each(|_| {
                let mut budget = Budget::of(version, UNITS).ok_or("it has no budget either")?;
                let arguments = vec![];
                keeping
                    .run(
                        &program,
                        "main",
                        "run",
                        arguments,
                        &limits,
                        &mut budget,
                        &mut Silent,
                    )
                    .map_err(|stop| format!("{stop:?}"))?;
                used += UNITS - budget.units;
                Ok::<_, Box<dyn Error>>(())
            })
        });
        ran?;
        let load_units = facts.load_units * u64::from(LOADS);
        let per_load_unit = load_time.as_secs_f64() * 1e9 / load_units as f64;
        let per_run_unit = run_time.as_secs_f64() * 1e9 / used as f64;
        worst = worst.max(per_load_unit).max(per_run_unit);
        println!(
            "{name:40} {per_load_unit:10.2} {per_run_unit:10.2} {:10.2} {:10.2}",
            load_time.as_secs_f64() * 1e3 / f64::from(LOADS),
            loaded.memory_bytes() as f64 / f64::from(1 << 20)
        );
    }

    let block = version
        .system_limits
        .smart_contracts
        .map(|limits| limits.call.max_units_per_block + limits.jobs.max_units_per_block)
        .unwrap_or_default();
    println!(
        "The calls and jobs of a block: {:.2} s at most\n",
        worst * block as f64 / 1e9
    );

    println!("{:40} {:>10} {:>10}", "Compiling", "µs/unit", "ms");
    let mut worst: f64 = 0.0;
    for (name, functions) in functions() {
        let text = format!(r#"(module {HEADER} (memory (export "memory") 1) {functions})"#);
        let prepared = prepare_module(&wat::parse_str(text)?, &profile)?;
        let (compiled, time) = timed(|| runtime.compile(&prepared));
        compiled?;
        let per_unit = time.as_secs_f64() * 1e6 / prepared.compile_units as f64;
        worst = worst.max(per_unit);
        println!(
            "{name:40} {per_unit:10.2} {:10.1}",
            time.as_secs_f64() * 1e3
        );
    }
    let units = profile.bundle.max_compile_units as f64;
    println!("One version: {:.0} s at most", worst * units / 1e6);
    Ok(())
}
