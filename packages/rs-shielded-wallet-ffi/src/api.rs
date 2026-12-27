//! The exported calls: each runs its [`session`](crate::session) call on one of the library's own
//! threads and blocks the calling thread until it returns. A host calls them off its main thread.

use std::future::Future;
use std::sync::LazyLock;

use platform_wallet::error::panicked_payment_class;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::{JoinError, JoinHandle};
use zeroize::Zeroizing;

use crate::registry::Owner;
use crate::session::{
    self, confirmation_refused, delivery_error, spend_refused, Addresses, Poll, ProposalQuote,
    SessionError, SessionResult, Spend,
};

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
    NotSent { reason: String, retryable: bool },
    #[error("{reason}")]
    MaybeSent { reason: String },
}

impl From<SessionError> for DashError {
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Failed(reason) => Self::Internal { reason },
            SessionError::NotSent { reason, retryable } => Self::NotSent { reason, retryable },
            SessionError::MaybeSent(reason) => Self::MaybeSent { reason },
        }
    }
}

/// The runtime, for a thread that may wait on it.
fn runtime() -> Result<&'static Runtime, String> {
    // Tokio panics when a thread that drives a runtime waits on another one. A host reaches this
    // only by calling the library from inside a runtime of its own.
    if Handle::try_current().is_ok() {
        return Err("call this from a thread that is not running a Tokio runtime".into());
    }
    RUNTIME.as_ref().map_err(Clone::clone)
}

/// Start a call on one of the library's threads and wait for it. The calling thread only waits,
/// so its own stack size does not matter. A call that could not start is classed by `refused`, one
/// that panicked by `unfinished`: an error for the host either way, never a crash.
fn run<T>(
    start: impl FnOnce(&Runtime) -> JoinHandle<SessionResult<T>>,
    refused: impl FnOnce(String) -> SessionError,
    unfinished: impl FnOnce(String) -> SessionError,
) -> Result<T, DashError> {
    let runtime = runtime().map_err(refused)?;
    let result = runtime
        .block_on(start(runtime))
        .unwrap_or_else(|join: JoinError| {
            Err(unfinished(format!("the call did not finish: {join}")))
        });
    Ok(result?)
}

/// Run a call that moves no value.
fn block_on<T: Send + 'static>(
    future: impl Future<Output = SessionResult<T>> + Send + 'static,
) -> Result<T, DashError> {
    run(
        |runtime| runtime.spawn(future),
        SessionError::Failed,
        SessionError::Failed,
    )
}

/// Run a call that spends. A panic may strike after the payment was sent, so it is classed as the
/// wallet classes a payment call that panicked, not as an ordinary failure. `refused` classes one
/// that could not start.
fn spend<T: Send + 'static>(
    refused: fn(String) -> SessionError,
    future: impl Future<Output = SessionResult<T>> + Send + 'static,
) -> Result<T, DashError> {
    run(
        |runtime| runtime.spawn(future),
        refused,
        |reason| delivery_error(panicked_payment_class(), reason),
    )
}

/// Run a call that makes no request, so that building the proving key or deriving keys does not
/// depend on the caller's stack either.
fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> SessionResult<T> + Send + 'static,
) -> Result<T, DashError> {
    run(
        |runtime| runtime.spawn_blocking(call),
        SessionError::Failed,
        SessionError::Failed,
    )
}

pub fn set_document_directory(path: String) -> Result<(), DashError> {
    blocking(|| session::set_document_directory(path))
}

/// One user of the library, such as one React Native instance. The wallets it opens are there for no
/// other: under the alias of another host's wallet it finds nothing open.
#[derive(Default)]
pub struct WalletHost {
    owner: Owner,
}

impl WalletHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn initialize(
        &self,
        mnemonic_seed: String,
        account: u32,
        alias: String,
        network_name: String,
        default_host: String,
        default_port: u32,
    ) -> Result<(), DashError> {
        let mnemonic_seed = Zeroizing::new(mnemonic_seed);
        block_on(session::initialize(
            self.owner.clone(),
            mnemonic_seed,
            account,
            alias,
            network_name,
            default_host,
            default_port,
        ))
    }

    pub fn stop(&self, alias: String) -> Result<String, DashError> {
        block_on(session::stop(self.owner.clone(), alias))
    }

    /// This host goes away for good: closes the wallets it opened, and opens none any more. Returns at
    /// once. The wallets are already refusing calls by then, so an [`initialize`](Self::initialize) that
    /// follows waits for the close instead of finding the wallet open.
    pub fn abandon(&self) {
        for closing in session::abandon(&self.owner) {
            // A wallet is open, so the runtime started.
            if let Ok(runtime) = RUNTIME.as_ref() {
                runtime.spawn(closing);
            }
        }
    }

    pub fn start_sync(&self, alias: String) -> Result<(), DashError> {
        block_on(session::start_sync(self.owner.clone(), alias))
    }

    pub fn stop_sync(&self, alias: String) -> Result<(), DashError> {
        block_on(session::stop_sync(self.owner.clone(), alias))
    }

    pub fn derive_shielded_address(&self, alias: String) -> Result<Addresses, DashError> {
        block_on(session::derive_shielded_address(self.owner.clone(), alias))
    }

    pub fn platform_receive_address(
        &self,
        alias: String,
        account: u32,
    ) -> Result<String, DashError> {
        block_on(session::platform_receive_address(
            self.owner.clone(),
            alias,
            account,
        ))
    }

    pub fn poll(&self, alias: String) -> Result<Poll, DashError> {
        block_on(session::poll(self.owner.clone(), alias))
    }

    pub fn propose_transfer(
        &self,
        alias: String,
        amount_credits: String,
        to_address: String,
        memo: Option<String>,
    ) -> Result<ProposalQuote, DashError> {
        block_on(session::propose_transfer(
            self.owner.clone(),
            alias,
            amount_credits,
            to_address,
            memo,
        ))
    }

    pub fn create_transfer(
        &self,
        alias: String,
        proposal_id: String,
        mnemonic_seed: String,
    ) -> Result<Spend, DashError> {
        let mnemonic_seed = Zeroizing::new(mnemonic_seed);
        spend(
            confirmation_refused,
            session::create_transfer(self.owner.clone(), alias, proposal_id, mnemonic_seed),
        )
    }

    pub fn unshield(
        &self,
        alias: String,
        to_address: String,
        amount_credits: String,
        mnemonic_seed: String,
    ) -> Result<String, DashError> {
        let mnemonic_seed = Zeroizing::new(mnemonic_seed);
        spend(
            spend_refused,
            session::unshield(
                self.owner.clone(),
                alias,
                to_address,
                amount_credits,
                mnemonic_seed,
            ),
        )
    }

    pub fn shielded_withdraw(
        &self,
        alias: String,
        to_core_address: String,
        amount_credits: String,
        core_fee_per_byte: u32,
        mnemonic_seed: String,
    ) -> Result<String, DashError> {
        let mnemonic_seed = Zeroizing::new(mnemonic_seed);
        spend(
            spend_refused,
            session::shielded_withdraw(
                self.owner.clone(),
                alias,
                to_core_address,
                amount_credits,
                core_fee_per_byte,
                mnemonic_seed,
            ),
        )
    }
}

/// Nobody can reach its wallets any more.
impl Drop for WalletHost {
    fn drop(&mut self) {
        self.abandon();
    }
}

pub fn is_valid_address(address: String, network: String) -> bool {
    session::is_valid_address(address, network)
}

pub fn derive_viewing_key(mnemonic_seed: String, network: String) -> Result<String, DashError> {
    let mnemonic_seed = Zeroizing::new(mnemonic_seed);
    blocking(move || session::derive_viewing_key(mnemonic_seed, network))
}

pub fn derive_shielded_address_from_seed(
    mnemonic_seed: String,
    network: String,
    account: u32,
) -> Result<String, DashError> {
    let mnemonic_seed = Zeroizing::new(mnemonic_seed);
    blocking(move || session::derive_shielded_address_from_seed(mnemonic_seed, network, account))
}

pub fn warm_up_prover() -> Result<(), DashError> {
    blocking(session::warm_up_prover)
}

pub fn is_prover_ready() -> bool {
    session::is_prover_ready()
}

#[cfg(test)]
mod tests;
