//! Runs the commands that need no network on a contract made from the template.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn run(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-dash-contract"))
        .arg("dash-contract")
        .args(arguments)
        .current_dir(directory)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("expected the program to start")
}

fn json(directory: &Path, arguments: &[&str]) -> Value {
    let output = run(directory, arguments);
    assert!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("expected JSON on the standard output")
}

#[test]
fn should_build_the_contract_of_the_template() {
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let packages = packages.to_str().expect("expected a readable path");
    let parent = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("expected a directory");
    let made = run(parent.path(), &["new", "tally", "--sdk", packages]);
    assert!(made.status.success());
    let again = run(parent.path(), &["new", "tally", "--sdk", packages]);
    assert!(!again.status.success());

    let contract = parent.path().join("tally");
    let built = json(&contract, &["build"]);
    assert_eq!(built["name"], "tally");
    assert_eq!(
        json(&contract, &["inspect"])["summary"]["manifestHash"],
        built["manifestHash"]
    );
    assert_eq!(
        json(&contract, &["schema"])["documentSchemas"]["count"]["creationRestrictionMode"],
        2
    );
    assert_eq!(json(&contract, &["estimate"])["transitions"], 1);
    let changes = json(
        &contract,
        &["check", "--against", "target/dash-contract/package"],
    );
    assert_eq!(changes["schemaRefusals"], serde_json::json!([]));
}

/// The generated contract and the network's own crates must agree on the compiler, or what one
/// author builds is not what another can reproduce.
#[test]
fn should_name_the_compiler_of_this_repository() {
    let channel = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("channel"))
            .map(str::to_string)
            .expect("expected a channel")
    };
    assert_eq!(
        channel(include_str!("../template/rust-toolchain.toml.txt")),
        channel(include_str!("../../../rust-toolchain.toml"))
    );
}
