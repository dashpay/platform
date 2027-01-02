//! Compiles the modules of contracts in a process of its own.
//!
//! Anybody can deploy code, and every evonode compiles it before anyone has looked at it. So code
//! the compiler cannot cope with must cost the node no more than that process.

use drive_contracts::dashvm::Runtime;
#[cfg(unix)]
use nix::sys::resource::{setrlimit, Resource};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// The command of this binary that compiles one module.
pub const COMMAND: &str = "compile-contract-module";

/// Bytes of address space the process gets. The limits of admission keep it far below that.
///
/// Not on macOS: a process there starts with more address space reserved than this, and
/// `setrlimit` refuses a limit below that with `EINVAL`, so the compiler would never start.
#[cfg(all(unix, not(target_os = "macos")))]
const ADDRESS_SPACE_BYTES: u64 = 8 << 30;

/// How long a module may take. The limits of admission are about a tenth of that.
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How often the server looks whether the process ended.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Starts processes that compile.
pub struct CompilerProcess {
    /// The binary with the command.
    pub binary: PathBuf,
    /// Where the machine code is kept.
    pub directory: PathBuf,
    /// Ends the process with the server.
    pub cancel: CancellationToken,
}

impl CompilerProcess {
    /// Compiles one instrumented module, and keeps its machine code.
    pub fn compile(&self, wasm: &[u8]) -> Result<(), String> {
        let mut child = Command::new(&self.binary)
            .arg(COMMAND)
            .arg(&self.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("the compiler does not start: {error}"))?;
        let ended = self.wait(&mut child, wasm);
        if ended.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        ended
    }

    fn wait(&self, child: &mut Child, wasm: &[u8]) -> Result<(), String> {
        let started = Instant::now();
        if let Some(mut input) = child.stdin.take() {
            input
                .write_all(wasm)
                .map_err(|error| format!("the compiler takes no module: {error}"))?;
        }
        loop {
            let status = child
                .try_wait()
                .map_err(|error| format!("the compiler cannot be waited for: {error}"))?;
            if let Some(status) = status {
                if status.success() {
                    return Ok(());
                }
                let mut said = String::new();
                if let Some(output) = &mut child.stderr {
                    let _ = output.read_to_string(&mut said);
                }
                return Err(format!("the compiler ended with {status}: {}", said.trim()));
            }
            if started.elapsed() > TIMEOUT {
                return Err("the compiler takes too long".to_string());
            }
            if self.cancel.is_cancelled() {
                return Err("the node stops".to_string());
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

/// What the process does: compiles the module it reads from the standard input, and keeps the
/// machine code in `directory`.
pub fn run(directory: &Path) -> Result<(), String> {
    #[cfg(unix)]
    setrlimit(Resource::RLIMIT_CORE, 0, 0).map_err(|error| error.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    setrlimit(
        Resource::RLIMIT_AS,
        ADDRESS_SPACE_BYTES,
        ADDRESS_SPACE_BYTES,
    )
    .map_err(|error| error.to_string())?;
    let mut wasm = vec![];
    std::io::stdin()
        .read_to_end(&mut wasm)
        .map_err(|error| error.to_string())?;
    let runtime = Runtime::keeping_artifacts_in(directory).map_err(|error| error.to_string())?;
    runtime
        .compile_for_others(&wasm)
        .map_err(|error| error.to_string())
}
