use dashvm_abi::manifest::{
    Callers, Capability, Deposits, Manifest, ManifestV0, Method, Module, Policy, Predicate,
    ReceiptPolicy, TokenDeposits,
};
use dashvm_abi::predicate::DocumentAction;
use dashvm_abi::{Id, ABI_VERSION};
use dashvm_validation::{prepare_bundle, validate_manifest, BundleError, Profile};
use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use platform_version::version::system_limits::smart_contracts::{
    SmartContractCompileUnits, SmartContractModuleLimits, SmartContractVersionLimits,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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
        max_control_points_per_function: 8,
        max_merged_values_per_function: 200,
        max_nesting: 6,
        max_table_entries: 16,
        max_memory_pages: 4,
    },
    bundle: SmartContractVersionLimits {
        max_modules: 3,
        max_methods: 4,
        max_predicates: 2,
        max_code_bytes: 1_000,
        max_operators: 10,
        max_compile_units: 4,
        max_load_units: 1_000_000,
        max_load_units_per_byte: 8,
        compile_units: SmartContractCompileUnits {
            per_type: 0,
            per_function: 1,
            per_operator: 0,
            per_computed_float: 0,
            per_control_point: 0,
            per_merged_value: 0,
            per_line_lookup: 150,
            kept_values_divisor: 2,
            live_values_divisor: u64::MAX,
        },
        max_name_bytes: 8,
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
const AVAILABLE: &[Capability] = &[
    Capability::ReadDocuments,
    Capability::Credits,
    Capability::Tokens,
];

fn code(marker: i32) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 1)
            (func (export "run") (param i32) (drop (i32.const {marker})))
            (func (export "value") (result i32) (i32.const 1)))"#
    ))
    .expect("a module")
}

fn module(name: &str, marker: i32, dependencies: &[&str]) -> Module {
    Module {
        name: name.to_string(),
        code_hash: Sha256::digest(code(marker)).into(),
        exports: vec!["run".to_string()],
        dependencies: dependencies.iter().map(ToString::to_string).collect(),
    }
}

fn method(name: &str, module: &str) -> Method {
    Method {
        name: name.to_string(),
        module: module.to_string(),
        export: "run".to_string(),
        callers: Callers::default(),
        deposits: Deposits::default(),
        while_frozen: false,
    }
}

fn manifest() -> ManifestV0 {
    ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![module("a", 1, &["b"]), module("b", 2, &[])],
        methods: vec![method("go", "a"), method("stop", "b")],
        predicates: vec![Predicate {
            document_type: "note".to_string(),
            action: DocumentAction::Create,
            module: "b".to_string(),
            export: "run".to_string(),
            max_units: 1_000,
        }],
        capabilities: vec![Capability::ReadDocuments],
        policy: Policy::default(),
    }
}

fn check(manifest: ManifestV0) -> Result<(), BundleError> {
    validate_manifest(&Manifest::V0(manifest), &PROFILE.bundle, AVAILABLE)
}

fn blobs(markers: &[i32]) -> BTreeMap<Id, Vec<u8>> {
    markers
        .iter()
        .map(|marker| (Sha256::digest(code(*marker)).into(), code(*marker)))
        .collect()
}

#[test]
fn should_admit_a_version() {
    assert_eq!(check(manifest()), Ok(()));
    let prepared = prepare_bundle(
        &Manifest::V0(manifest()),
        &blobs(&[1, 2]),
        &PROFILE,
        AVAILABLE,
    )
    .expect("admitted");
    assert_eq!(prepared.modules.len(), 2);
}

#[test]
fn should_refuse_a_manifest_that_is_not_well_formed() {
    type Change = fn(&mut ManifestV0);
    let changes: &[(&str, Change)] = &[
        ("another ABI", |m| m.abi_version += 1),
        ("no modules", |m| m.modules.clear()),
        ("too many modules", |m| {
            m.modules = ["a", "b", "c", "d"].map(|name| module(name, 1, &[])).into();
        }),
        ("modules out of order", |m| m.modules.reverse()),
        ("a method twice", |m| m.methods[1] = m.methods[0].clone()),
        ("an empty name", |m| m.methods[0].name.clear()),
        ("a long name", |m| m.methods[1].name = "stopstops".into()),
        ("a name with a space", |m| {
            m.methods[1].name = "st op".into()
        }),
        ("an unknown dependency", |m| {
            m.modules[0].dependencies = vec!["z".into()]
        }),
        ("a module that needs itself", |m| {
            m.modules[1].dependencies = vec!["b".into()]
        }),
        ("a circle", |m| m.modules[1].dependencies = vec!["a".into()]),
        ("a method of an unknown module", |m| {
            m.methods[0].module = "z".into()
        }),
        ("a predicate without units", |m| {
            m.predicates[0].max_units = 0
        }),
        ("a predicate with too many units", |m| {
            m.predicates[0].max_units = 1_001
        }),
        ("a capability this version lacks", |m| {
            m.capabilities = vec![Capability::Randomness]
        }),
        ("a capability twice", |m| {
            m.capabilities = vec![Capability::ReadDocuments, Capability::ReadDocuments];
        }),
        ("credits it cannot move", |m| {
            m.methods[0].deposits.credits = true
        }),
        ("tokens it cannot move", |m| {
            m.policy.deposits.tokens = TokenDeposits::Any
        }),
        ("tokens out of order", |m| {
            m.capabilities.push(Capability::Tokens);
            m.policy.deposits.tokens = TokenDeposits::Listed(vec![[2; 32], [1; 32]]);
        }),
        ("too long a notice", |m| m.policy.notice_ms = 1_001),
        ("receipts kept for no time", |m| {
            m.policy.receipts = ReceiptPolicy::KeepFor(0)
        }),
        ("receipts kept for too long", |m| {
            m.policy.receipts = ReceiptPolicy::KeepFor(1_001)
        }),
    ];
    for (what, change) in changes {
        let mut changed = manifest();
        change(&mut changed);
        assert!(check(changed).is_err(), "{what} was admitted");
    }
}

#[test]
fn should_refuse_code_that_does_not_fit_the_manifest() {
    let prepare = |manifest: ManifestV0, code: BTreeMap<Id, Vec<u8>>| {
        prepare_bundle(&Manifest::V0(manifest), &code, &PROFILE, AVAILABLE)
    };
    assert_eq!(
        prepare(manifest(), blobs(&[1])),
        Err(BundleError::MissingCode("b".to_string()))
    );
    assert_eq!(
        prepare(manifest(), blobs(&[1, 2, 3])),
        Err(BundleError::UnusedCode)
    );
    let mut swapped = blobs(&[1, 2]);
    let hash = Id::from(Sha256::digest(code(2)));
    swapped.insert(hash, code(3));
    assert_eq!(
        prepare(manifest(), swapped),
        Err(BundleError::CodeHash("b".to_string()))
    );
    let mut wrong_type = manifest();
    wrong_type.methods[0].export = "value".to_string();
    assert!(matches!(
        prepare(wrong_type, blobs(&[1, 2])),
        Err(BundleError::UnknownExport { .. })
    ));
    let mut three = manifest();
    three.modules.push(module("c", 3, &[]));
    assert!(matches!(
        prepare(three, blobs(&[1, 2, 3])),
        Err(BundleError::TooMany {
            what: "instructions",
            ..
        })
    ));
    let mut less_time = PROFILE;
    less_time.bundle.max_compile_units -= 1;
    assert!(matches!(
        prepare_bundle(
            &Manifest::V0(manifest()),
            &blobs(&[1, 2]),
            &less_time,
            AVAILABLE
        ),
        Err(BundleError::TooMany {
            what: "units of compile time",
            ..
        })
    ));
    let mut loads_faster = PROFILE;
    loads_faster.bundle.max_load_units = 0;
    let bytes = (code(1).len() + code(2).len()) as u64;
    assert!(matches!(
        prepare_bundle(
            &Manifest::V0(manifest()),
            &blobs(&[1, 2]),
            &loads_faster,
            AVAILABLE
        ),
        Err(BundleError::TooMany {
            what: "units loading takes",
            limit,
            ..
        }) if limit == 8 * bytes
    ));
}

#[test]
fn should_admit_modules_that_share_code() {
    let mut shared = manifest();
    shared.modules[1] = module("b", 1, &[]);
    let prepared =
        prepare_bundle(&Manifest::V0(shared), &blobs(&[1]), &PROFILE, AVAILABLE).expect("admitted");
    assert_eq!(prepared.modules.len(), 1);
}
