//! The exported calls: each runs its [`session`](crate::session) call on one of the library's own
//! threads and blocks the calling thread until it returns. A host calls them off its main thread.

use std::future::Future;
use std::sync::LazyLock;

use tokio::runtime::{Builder, Runtime};

use crate::session::{self, Addresses, Poll, ProposalQuote, SessionError, SessionResult, Spend};

/// Stack of the library's threads, the size `platform-wallet-ffi` runs the wallet on: proof
/// checking recurses through GroveDB deeper than a host's worker thread allows (about 512 KiB
/// on an iOS dispatch thread, 1 MiB on a Kotlin `Dispatchers.IO` thread).
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// `Err` when the operating system refused the runtime's threads; every call then fails with
/// that as its error instead of the library ending the host's process.
static RUNTIME: LazyLock<Result<Runtime, String>> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
        .map_err(|e| format!("start runtime: {e}"))
});

/// A failed call, as UniFFI hands it to Kotlin and Swift. The variant is the wallet's class of
/// the failure; see [`SessionError`].
///
/// The field is `reason`, not `message`: UniFFI's Kotlin gives each variant a property of the
/// field's name, and one named `message` collides with `Throwable.message`.
#[derive(Debug, thiserror::Error)]
pub enum DashError {
    #[error("{reason}")]
    Internal { reason: String },
    #[error("{reason}")]
    NotSent { reason: String },
    #[error("{reason}")]
    MaybeSent { reason: String },
}

impl From<SessionError> for DashError {
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Failed(reason) => Self::Internal { reason },
            SessionError::NotSent(reason) => Self::NotSent { reason },
            SessionError::MaybeSent(reason) => Self::MaybeSent { reason },
        }
    }
}

/// Run `future` on one of the library's threads and wait for it. The calling thread only waits,
/// so its own stack size does not matter.
fn block_on<T: Send + 'static>(
    future: impl Future<Output = SessionResult<T>> + Send + 'static,
) -> Result<T, DashError> {
    let runtime = RUNTIME.as_ref().map_err(|reason| DashError::Internal {
        reason: reason.clone(),
    })?;
    match runtime.block_on(runtime.spawn(future)) {
        Ok(result) => Ok(result?),
        // The call panicked or the runtime is shutting down: an error for the host, not a crash.
        Err(join) => Err(DashError::Internal {
            reason: format!("the call did not finish: {join}"),
        }),
    }
}

/// Run a call that makes no request on one of the library's threads and wait for it, so that
/// building the proving key or deriving keys does not depend on the caller's stack either.
fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> SessionResult<T> + Send + 'static,
) -> Result<T, DashError> {
    let runtime = RUNTIME.as_ref().map_err(|reason| DashError::Internal {
        reason: reason.clone(),
    })?;
    match runtime.block_on(runtime.spawn_blocking(call)) {
        Ok(result) => Ok(result?),
        Err(join) => Err(DashError::Internal {
            reason: format!("the call did not finish: {join}"),
        }),
    }
}

pub fn set_document_directory(path: String) -> Result<(), DashError> {
    blocking(|| session::set_document_directory(path))
}

pub fn initialize(
    mnemonic_seed: String,
    account: u32,
    alias: String,
    network_name: String,
    default_host: String,
    default_port: u32,
) -> Result<(), DashError> {
    block_on(session::initialize(
        mnemonic_seed,
        account,
        alias,
        network_name,
        default_host,
        default_port,
    ))
}

pub fn stop(alias: String) -> Result<String, DashError> {
    block_on(session::stop(alias))
}

pub fn start_sync(alias: String) -> Result<(), DashError> {
    block_on(session::start_sync(alias))
}

pub fn stop_sync(alias: String) -> Result<(), DashError> {
    block_on(session::stop_sync(alias))
}

pub fn derive_shielded_address(alias: String) -> Result<Addresses, DashError> {
    block_on(session::derive_shielded_address(alias))
}

pub fn platform_receive_address(alias: String, account: u32) -> Result<String, DashError> {
    block_on(session::platform_receive_address(alias, account))
}

pub fn poll(alias: String) -> Result<Poll, DashError> {
    block_on(session::poll(alias))
}

pub fn propose_transfer(
    alias: String,
    amount_credits: String,
    to_address: String,
    memo: Option<String>,
) -> Result<ProposalQuote, DashError> {
    block_on(session::propose_transfer(
        alias,
        amount_credits,
        to_address,
        memo,
    ))
}

pub fn create_transfer(
    alias: String,
    proposal_id: String,
    mnemonic_seed: String,
) -> Result<Spend, DashError> {
    block_on(session::create_transfer(alias, proposal_id, mnemonic_seed))
}

pub fn unshield(
    alias: String,
    to_address: String,
    amount_credits: String,
    mnemonic_seed: String,
) -> Result<String, DashError> {
    block_on(session::unshield(
        alias,
        to_address,
        amount_credits,
        mnemonic_seed,
    ))
}

pub fn shielded_withdraw(
    alias: String,
    to_core_address: String,
    amount_credits: String,
    core_fee_per_byte: u32,
    mnemonic_seed: String,
) -> Result<String, DashError> {
    block_on(session::shielded_withdraw(
        alias,
        to_core_address,
        amount_credits,
        core_fee_per_byte,
        mnemonic_seed,
    ))
}

pub fn is_valid_address(address: String, network: String) -> bool {
    session::is_valid_address(address, network)
}

pub fn derive_viewing_key(mnemonic_seed: String, network: String) -> Result<String, DashError> {
    blocking(|| session::derive_viewing_key(mnemonic_seed, network))
}

pub fn derive_shielded_address_from_seed(
    mnemonic_seed: String,
    network: String,
    account: u32,
) -> Result<String, DashError> {
    blocking(move || session::derive_shielded_address_from_seed(mnemonic_seed, network, account))
}

pub fn warm_up_prover() -> Result<(), DashError> {
    blocking(session::warm_up_prover)
}

pub fn is_prover_ready() -> bool {
    session::is_prover_ready()
}
