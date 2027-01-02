use drive_abci::contract_compiler::CompilerProcess;
use drive_contracts::dashvm::validation::{prepare_module, Profile};
use drive_contracts::dashvm::Runtime;
use platform_version::version::PlatformVersion;
use std::path::Path;
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

fn compiler(directory: &Path) -> CompilerProcess {
    CompilerProcess {
        binary: env!("CARGO_BIN_EXE_drive-abci").into(),
        directory: directory.to_path_buf(),
        cancel: CancellationToken::new(),
    }
}

#[test]
fn should_keep_what_another_process_compiled() {
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1) (func (export "run") (param i32)))"#,
    )
    .expect("expected a module");
    let profile = Profile::of(PlatformVersion::latest()).expect("expected limits");
    let prepared = prepare_module(&wasm, &profile).expect("expected to admit it");
    let directory = tempdir().expect("expected a directory");
    let runtime = Runtime::keeping_artifacts_in(directory.path()).expect("expected an engine");
    assert!(!runtime.keeps(&prepared));
    compiler(directory.path())
        .compile(&prepared.wasm)
        .expect("expected to compile it");
    assert!(runtime.keeps(&prepared));
}

#[test]
fn should_survive_a_compiler_that_fails_or_is_stopped() {
    let directory = tempdir().expect("expected a directory");
    let compiler = compiler(directory.path());
    let error = compiler
        .compile(b"not a module")
        .expect_err("expected a failure");
    assert!(error.contains("does not compile"), "{error}");

    compiler.cancel.cancel();
    let error = compiler
        .compile(b"not a module")
        .expect_err("expected to stop");
    assert!(
        error.contains("stops") || error.contains("does not compile"),
        "{error}"
    );
}
