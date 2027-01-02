//! The contract of `packages/dash-contract-example`. A build takes a while, so the tests of one
//! binary share it.

use dash_contract_build::{build, Package, Project};
use dpp::version::PlatformVersion;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn example() -> &'static Package {
    static EXAMPLE: OnceLock<Package> = OnceLock::new();
    EXAMPLE.get_or_init(|| build_in(&source(), "example"))
}

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../dash-contract-example")
}

fn build_in(directory: &Path, target: &str) -> Package {
    let mut project = Project::find(directory).expect("expected the example");
    project.target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(target);
    build(&project, PlatformVersion::latest()).expect("expected the example to build")
}

/// The example after a change of its files, which `change` gets with their paths.
#[allow(dead_code)]
pub fn example_with(name: &str, change: impl Fn(&str, String) -> String) -> Package {
    let copy = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-source"));
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "interface/Cargo.toml",
        "interface/src/lib.rs",
        "points/Cargo.toml",
        "points/src/lib.rs",
        "scores/Cargo.toml",
        "scores/src/lib.rs",
        "scores/src/comments.rs",
        "scores/src/settings.rs",
    ] {
        let text = std::fs::read_to_string(source().join(file)).expect("expected a file");
        // The copy finds the SDK where it is.
        let text = text.replace("../rs-", &format!("{}/rs-", packages.display()));
        let target = copy.join(file);
        std::fs::create_dir_all(target.parent().expect("expected a directory"))
            .expect("expected to make a directory");
        std::fs::write(target, change(file, text)).expect("expected to write a file");
    }
    build_in(&copy, "example")
}
