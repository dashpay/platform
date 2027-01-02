//! Runs the compiler with the flags a contract is always built with.

use crate::error::{BuildError, Result};
use crate::project::{output, toolchain, Project};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use wasmparser::Parser;

const TARGET: &str = "wasm32-unknown-unknown";

/// The stack of the compiled code, in its own memory. The network bounds how deep calls nest by
/// itself, so this only has to be enough.
const STACK_BYTES: u32 = 128 * 1024;

/// The settings that decide what the bytes are and how the code behaves. The workspace's own
/// profile chooses the rest, such as the optimization level.
const PROFILE: [&str; 5] = [
    "profile.release.lto=\"fat\"",
    "profile.release.codegen-units=1",
    "profile.release.panic=\"abort\"",
    "profile.release.overflow-checks=true",
    "profile.release.strip=\"symbols\"",
];

/// The modules as they are deployed.
pub fn release(project: &Project) -> Result<BTreeMap<String, Vec<u8>>> {
    compile(project, "release", None)
}

/// The modules as they describe themselves.
pub fn describe(project: &Project) -> Result<BTreeMap<String, Vec<u8>>> {
    compile(project, "describe", Some("dash-sdk-contract/describe"))
}

fn compile(
    project: &Project,
    purpose: &str,
    feature: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    project
        .config
        .modules
        .iter()
        .map(|(name, module)| {
            Ok((
                name.clone(),
                compile_module(project, name, &module.package, purpose, feature)?,
            ))
        })
        .collect()
}

fn compile_module(
    project: &Project,
    name: &str,
    package: &str,
    purpose: &str,
    feature: Option<&str>,
) -> Result<Vec<u8>> {
    let mut build = project.cargo("rustc");
    build
        .args(["--release", "--target", TARGET, "--lib"])
        // Cargo leaves the link time optimization out for a library it also builds as an `rlib`.
        .args(["--crate-type", "cdylib", "--package", package])
        .arg("--message-format=json-render-diagnostics")
        // The two builds differ in a feature, and would rebuild everything in turn.
        .env(
            "CARGO_TARGET_DIR",
            project.target.join("dash-contract").join(purpose),
        )
        .env("CARGO_ENCODED_RUSTFLAGS", flags(project)?.join("\x1f"))
        .env_remove("RUSTFLAGS");
    for setting in PROFILE {
        build.args(["--config", setting]);
    }
    if let Some(feature) = feature {
        build.args(["--features", feature]);
    }

    let built = artifacts(&output(build)?);
    let path = built.get(package).ok_or_else(|| {
        BuildError::Config(format!(
            "module {name}: the package {package} has no library target"
        ))
    })?;
    let wasm = std::fs::read(path).map_err(BuildError::file(path))?;
    without_custom_sections(&wasm).map_err(|error| BuildError::content(path, error))
}

/// The flags that keep the machine a contract is built on out of its bytes, and those the linker
/// needs.
fn flags(project: &Project) -> Result<Vec<String>> {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cargo")));
    // The compiler names its own sources by this path, unless they are installed.
    let version = rustc(project, "-vV")?;
    let commit = version
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash: "))
        .unwrap_or("unknown");
    let sources = Path::new(rustc(project, "--print=sysroot")?.trim()).join("lib/rustlib/src/rust");

    let mut places = vec![(project.root.clone(), "/contract".to_string())];
    places.extend(
        project
            .local_packages
            .iter()
            .filter(|(_, directory)| !directory.starts_with(&project.root))
            .map(|(name, directory)| (directory.clone(), format!("/{name}"))),
    );
    places.extend(cargo_home.map(|home| (home, "/cargo".to_string())));
    places.push((sources, format!("/rustc/{commit}")));

    let mut flags = vec![format!("-Clink-arg=-zstack-size={STACK_BYTES}")];
    flags.extend(
        places
            .iter()
            .map(|(place, name)| format!("--remap-path-prefix={}={name}", place.display())),
    );
    Ok(flags)
}

fn rustc(project: &Project, argument: &str) -> Result<String> {
    let mut rustc = toolchain("rustc", &project.root);
    rustc.arg(argument);
    output(rustc)
}

#[derive(Deserialize)]
struct Message {
    reason: String,
    target: Option<Target>,
    package_id: Option<String>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    crate_types: Vec<String>,
    name: String,
}

/// The modules cargo reports, by the package they belong to.
fn artifacts(messages: &str) -> BTreeMap<String, PathBuf> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .filter(|message| message.reason == "compiler-artifact")
        .filter_map(|message| {
            let target = message.target?;
            let wasm = message
                .filenames
                .into_iter()
                .find(|path| is_wasm(path) && target.crate_types.iter().any(|ty| ty == "cdylib"))?;
            Some((package_name(&message.package_id?, &target.name), wasm))
        })
        .collect()
}

fn is_wasm(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "wasm")
}

/// The name in a package id like `path+file:///contract/scores#0.1.0`, which only names the
/// package after the `#` if its directory has another name.
fn package_name(id: &str, target: &str) -> String {
    let (location, version) = id.rsplit_once('#').unwrap_or((id, ""));
    match version.rsplit_once('@') {
        Some((name, _)) => name,
        None => location.rsplit(['/', '\\']).next().unwrap_or(target),
    }
    .to_string()
}

/// Leaves out what the compiler says about itself, which the network does not store.
fn without_custom_sections(wasm: &[u8]) -> wasmparser::Result<Vec<u8>> {
    const CUSTOM: u8 = 0;
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    for payload in Parser::new(0).parse_all(wasm) {
        let Some((kind, contents)) = payload?.as_section() else {
            continue;
        };
        if kind != CUSTOM {
            module.push(kind);
            push_length(&mut module, contents.len());
            module.extend_from_slice(&wasm[contents]);
        }
    }
    Ok(module)
}

fn push_length(module: &mut Vec<u8>, mut length: usize) {
    while length > 0x7f {
        module.push(length as u8 | 0x80);
        length >>= 7;
    }
    module.push(length as u8);
}
