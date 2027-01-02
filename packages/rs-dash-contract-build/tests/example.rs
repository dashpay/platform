//! Builds the contract of `packages/dash-contract-example`.

use dash_contract_build::compare::{compare, Changes};
use dash_contract_build::estimate::{estimate_deployment, plan_upload};
use dash_contract_build::{build, client, Package, Project};
use dpp::version::PlatformVersion;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

fn project(target: &str) -> Project {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dash-contract-example");
    let mut project = Project::find(&directory).expect("expected the example");
    project.target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(target);
    project
}

/// The built example. A build takes a while, so the tests share one.
fn example() -> &'static Package {
    static EXAMPLE: OnceLock<Package> = OnceLock::new();
    EXAMPLE.get_or_init(|| {
        build(&project("example"), PlatformVersion::latest())
            .expect("expected the example to build")
    })
}

#[test]
fn should_put_what_the_modules_declare_into_one_manifest() {
    let manifest = serde_json::to_value(&example().manifest).expect("expected a manifest");
    let names = |of: &str, key: &str| -> Vec<String> {
        manifest[of]
            .as_array()
            .expect("expected a list")
            .iter()
            .map(|entry| entry[key].as_str().expect("expected a name").to_string())
            .collect()
    };
    assert_eq!(names("modules", "name"), ["points", "scores"]);
    assert_eq!(manifest["modules"][0]["exports"], json!(["add_points"]));
    assert_eq!(manifest["modules"][1]["dependencies"], json!(["points"]));
    assert_eq!(
        names("methods", "name"),
        [
            "score.add",
            "score.addPair",
            "score.combined",
            "score.create",
            "score.high",
            "score.total",
            "settings.setMaxPoints"
        ]
    );
    assert_eq!(names("predicates", "action"), ["create", "replace"]);
}

#[test]
fn should_write_the_schemas_of_the_stored_structs() {
    let schemas = &example().contract["documentSchemas"];
    assert_eq!(schemas["score"]["creationRestrictionMode"], 2);
    assert_eq!(
        schemas["score"]["properties"]["points"],
        json!({ "type": "i64", "position": 1, "minimum": 0, "maximum": 1_000_000 })
    );
    assert_eq!(
        schemas["score"]["indices"][0],
        json!({
            "name": "byClass",
            "properties": [{ "class": "asc" }],
            "countable": true,
            "summable": "points"
        })
    );
    // What only `configure` can say.
    assert_eq!(
        schemas["comment"]["properties"]["score"]["refersTo"]["type"],
        "permanentDocument"
    );
}

#[test]
fn should_build_the_same_bytes_in_another_place() {
    let again = build(&project("example-again"), PlatformVersion::latest())
        .expect("expected the example to build");
    assert_eq!(&again, example());

    let here = env!("CARGO_MANIFEST_DIR").as_bytes();
    let here = &here[..here.len() - "/rs-dash-contract-build".len()];
    for (name, module) in &again.modules {
        assert!(
            !module.code.windows(here.len()).any(|bytes| bytes == here),
            "the module {name} says where it was built"
        );
    }
}

#[test]
fn should_read_back_what_it_wrote() {
    let directory = tempfile::tempdir().expect("expected a directory");
    example()
        .write(directory.path())
        .expect("expected to write a package");
    let read = Package::read(directory.path()).expect("expected to read a package");
    assert_eq!(&read, example());

    let module = directory.path().join("modules/points.wasm");
    std::fs::write(&module, b"something else").expect("expected to write a file");
    let error = Package::read(directory.path()).expect_err("expected an error");
    assert!(error.to_string().contains("is not the module"), "{error}");
}

#[test]
fn should_keep_every_module_in_the_directory_of_its_package() {
    let mut package = example().clone();
    let (_, module) = package.modules.pop_first().expect("expected a module");
    package.modules.insert("../points".to_string(), module);
    let directory = tempfile::tempdir().expect("expected a directory");
    let error = package
        .write(&directory.path().join("package"))
        .expect_err("expected an error");
    assert!(
        error.to_string().contains("is not the name of a module"),
        "{error}"
    );
    assert!(!directory.path().join("package/points.wasm").exists());
}

#[test]
fn should_say_what_a_new_version_breaks() {
    let old = example();
    let platform_version = PlatformVersion::latest();
    let same = compare(old, old, platform_version).expect("expected to compare");
    assert_eq!(
        same,
        Changes {
            reused_modules: vec!["points".to_string(), "scores".to_string()],
            ..Default::default()
        }
    );
    assert!(same.is_compatible());

    let mut new = old.clone();
    new.interface
        .methods
        .retain(|method| method.name != "score.add");
    new.contract["documentSchemas"]["score"]["properties"]["points"]["maximum"] = json!(10);
    let changes = compare(old, &new, platform_version).expect("expected to compare");
    assert_eq!(changes.removed_methods, ["score.add"]);
    assert!(changes.schema_changed);
    assert!(!changes.schema_refusals.is_empty());
    assert!(!changes.is_compatible());
}

#[test]
fn should_send_only_the_modules_that_are_not_stored() {
    let package = example();
    let platform_version = PlatformVersion::latest();
    let none = BTreeSet::new();
    let plan = plan_upload(package, &none, platform_version).expect("expected a plan");
    let sent = |plan: &dash_contract_build::estimate::UploadPlan| {
        plan.stored.iter().map(Vec::len).sum::<usize>() + plan.deployed.len()
    };
    assert_eq!(sent(&plan), 2);

    let points = BTreeSet::from([package.modules["points"].hash]);
    let plan = plan_upload(package, &points, platform_version).expect("expected a plan");
    assert_eq!(sent(&plan), 1);

    let mut too_large = package.clone();
    let module = too_large.modules.get_mut("points").expect("expected it");
    module.code.resize(110_000, 0);
    plan_upload(&too_large, &none, platform_version)
        .expect_err("expected no transition to carry the module and a signature");

    let cost = |stored| {
        estimate_deployment(package, stored, platform_version).expect("expected an estimate")
    };
    assert!(cost(Some(&points)).total() < cost(Some(&none)).total());
    // A contract that does not exist yet has to be created: 0.1 Dash and more.
    assert_eq!(cost(Some(&none)).registration, 0);
    assert!(cost(None).registration > 10_000_000_000);
}

#[test]
fn should_generate_typed_clients() {
    let interface = &example().interface;
    let rust = client::rust(interface);
    assert!(rust.contains("pub trait ScoreBoard {"), "{rust}");
    assert!(
        rust.contains("fn score_total(class: String) -> CountAndSum;"),
        "{rust}"
    );
    let typescript = client::typescript(interface);
    assert!(
        typescript.contains("export class ScoreBoard {"),
        "{typescript}"
    );
    // `class` cannot name a parameter in JavaScript.
    assert!(
        typescript.contains("scoreTotal(options: ContractCallOptions, class_: string)"),
        "{typescript}"
    );
}
