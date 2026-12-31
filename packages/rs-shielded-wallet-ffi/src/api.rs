//! The calls of the library: each runs its [`session`](crate::session) call on one of the library's
//! own threads and blocks the calling thread until it returns. A host calls them off its main thread.
//!
//! A call takes its arguments as [`Arguments`], still unread when they did not convert, so what such
//! a failure means for a payment is decided here and not once per platform.

use std::collections::HashMap;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use platform_wallet::error::panicked_payment_class;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::{JoinError, JoinHandle};
use zeroize::Zeroizing;

use crate::registry::Owner;
use crate::session::{
    self, confirmation_refused, delivery_error, spend_refused, Addresses, Poll, ProposalQuote,
    SessionError, SessionResult, Spend, TransferHold,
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

/// The arguments of a call, or why they did not convert.
pub type Arguments<T> = Result<T, String>;

/// What a call puts at stake. It decides the class of a failure the wallet did not class.
#[derive(Clone, Copy)]
enum Stake {
    /// It moves no value.
    Nothing,
    /// It makes a payment.
    Payment,
    /// It confirms a proposed payment, which an earlier call may have sent already.
    Confirmation,
}

impl Stake {
    /// The call did not start.
    fn refused(self, reason: String) -> SessionError {
        match self {
            Self::Nothing => SessionError::Failed(reason),
            Self::Payment => spend_refused(reason),
            Self::Confirmation => confirmation_refused(reason),
        }
    }

    /// The call started and nobody knows how far it came, such as after a panic.
    fn unfinished(self, reason: String) -> SessionError {
        match self {
            Self::Nothing => SessionError::Failed(reason),
            Self::Payment | Self::Confirmation => delivery_error(panicked_payment_class(), reason),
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
/// so its own stack size does not matter. A panic becomes an error for the host, never a crash: one
/// in the call, and one on the way to it, as Tokio panics when the system has no thread left.
fn run<T>(
    stake: Stake,
    start: impl FnOnce(&Runtime) -> JoinHandle<SessionResult<T>>,
) -> SessionResult<T> {
    // Nothing the closure touches is used after a panic but the runtime, which survives one.
    catch_unwind(AssertUnwindSafe(|| wait_for(stake, start))).unwrap_or_else(|_| {
        Err(stake.unfinished("the call could not be run: the system may be out of threads".into()))
    })
}

fn wait_for<T>(
    stake: Stake,
    start: impl FnOnce(&Runtime) -> JoinHandle<SessionResult<T>>,
) -> SessionResult<T> {
    let runtime = runtime().map_err(|reason| stake.refused(reason))?;
    match runtime.block_on(start(runtime)) {
        Ok(Err(SessionError::Failed(reason))) => Err(stake.unfinished(reason)),
        Ok(result) => result,
        Err(join) => Err(stake.unfinished(did_not_finish(join))),
    }
}

fn did_not_finish(join: JoinError) -> String {
    format!("the call did not finish: {join}")
}

/// Run a call that makes no request, so that building the proving key or deriving keys does not
/// depend on the caller's stack either.
fn blocking<A: Send + 'static, T: Send + 'static>(
    arguments: Arguments<A>,
    call: impl FnOnce(A) -> SessionResult<T> + Send + 'static,
) -> SessionResult<T> {
    let arguments = arguments.map_err(SessionError::Failed)?;
    run(Stake::Nothing, |runtime| {
        runtime.spawn_blocking(move || call(arguments))
    })
}

/// The users of the library, such as React Native instances, by the number each was given. A number
/// is given once. The wallets a host opens are there for no other: under the alias of another
/// host's wallet it finds nothing open.
static HOSTS: LazyLock<Mutex<Hosts>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Hosts {
    last: u64,
    owners: HashMap<u64, Owner>,
}

/// Every change of the hosts is one step, so a panic elsewhere leaves them whole.
fn hosts() -> MutexGuard<'static, Hosts> {
    HOSTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run a call `host` makes on one of its wallets.
fn on_wallet<A, T, F>(
    stake: Stake,
    host: u64,
    arguments: Arguments<A>,
    call: impl FnOnce(Owner, A) -> F,
) -> SessionResult<T>
where
    T: Send + 'static,
    F: Future<Output = SessionResult<T>> + Send + 'static,
{
    let arguments = arguments.map_err(|reason| stake.refused(reason))?;
    let owner = hosts().owners.get(&host).cloned();
    let owner = owner.ok_or_else(|| stake.refused("this host went away".into()))?;
    run(stake, |runtime| runtime.spawn(call(owner, arguments)))
}

/// A new user of the library. Its number is what the calls on its wallets take first.
pub fn host_new() -> u64 {
    let mut hosts = hosts();
    hosts.last += 1;
    let host = hosts.last;
    hosts.owners.insert(host, Owner::default());
    host
}

/// `host` goes away for good: closes the wallets it opened, and opens none any more. Returns at
/// once. The wallets are already refusing calls by then, so an [`initialize`] of another host waits
/// for the close instead of finding the wallet open.
pub fn host_abandon(host: u64) {
    let Some(owner) = hosts().owners.remove(&host) else {
        return;
    };
    for closing in session::abandon(&owner) {
        // A wallet is open, so the runtime started.
        if let Ok(runtime) = RUNTIME.as_ref() {
            runtime.spawn(closing);
        }
    }
}

/// Where wallet files go. Call it before [`initialize`].
pub fn set_document_directory(path: Arguments<String>) -> SessionResult<()> {
    blocking(path, session::set_document_directory)
}

/// Arguments: mnemonic, account, alias, network, and the host and port of a devnet's node.
pub fn initialize(
    host: u64,
    arguments: Arguments<(Zeroizing<String>, u32, String, String, String, u32)>,
) -> SessionResult<()> {
    on_wallet(
        Stake::Nothing,
        host,
        arguments,
        |owner, (mnemonic_seed, account, alias, network, node_host, node_port)| {
            session::initialize(
                owner,
                mnemonic_seed,
                account,
                alias,
                network,
                node_host,
                node_port,
            )
        },
    )
}

pub fn stop(host: u64, alias: Arguments<String>) -> SessionResult<String> {
    on_wallet(Stake::Nothing, host, alias, session::stop)
}

pub fn start_sync(host: u64, alias: Arguments<String>) -> SessionResult<()> {
    on_wallet(Stake::Nothing, host, alias, session::start_sync)
}

pub fn stop_sync(host: u64, alias: Arguments<String>) -> SessionResult<()> {
    on_wallet(Stake::Nothing, host, alias, session::stop_sync)
}

pub fn derive_shielded_address(host: u64, alias: Arguments<String>) -> SessionResult<Addresses> {
    on_wallet(
        Stake::Nothing,
        host,
        alias,
        session::derive_shielded_address,
    )
}

/// Arguments: alias, account.
pub fn platform_receive_address(
    host: u64,
    arguments: Arguments<(String, u32)>,
) -> SessionResult<String> {
    on_wallet(
        Stake::Nothing,
        host,
        arguments,
        |owner, (alias, account)| session::platform_receive_address(owner, alias, account),
    )
}

pub fn poll(host: u64, alias: Arguments<String>) -> SessionResult<Poll> {
    on_wallet(Stake::Nothing, host, alias, session::poll)
}

/// Arguments: alias, amount in credits, recipient, memo.
pub fn propose_transfer(
    host: u64,
    arguments: Arguments<(String, String, String, Option<String>)>,
) -> SessionResult<ProposalQuote> {
    on_wallet(
        Stake::Nothing,
        host,
        arguments,
        |owner, (alias, amount_credits, to_address, memo)| {
            session::propose_transfer(owner, alias, amount_credits, to_address, memo)
        },
    )
}

/// Arguments: alias, proposal id, mnemonic.
pub fn create_transfer(
    host: u64,
    arguments: Arguments<(String, String, Zeroizing<String>)>,
) -> SessionResult<Spend> {
    on_wallet(
        Stake::Confirmation,
        host,
        arguments,
        |owner, (alias, proposal_id, mnemonic_seed)| {
            session::create_transfer(owner, alias, proposal_id, mnemonic_seed)
        },
    )
}

pub fn transfer_hold(host: u64, alias: Arguments<String>) -> SessionResult<TransferHold> {
    on_wallet(Stake::Nothing, host, alias, session::transfer_hold)
}

/// Arguments: alias, account, txid, the user's acknowledgement.
pub fn release_transfer_hold(
    host: u64,
    arguments: Arguments<(String, u32, String, bool)>,
) -> SessionResult<()> {
    on_wallet(
        Stake::Nothing,
        host,
        arguments,
        |owner, (alias, account, txid, acknowledged)| {
            session::release_transfer_hold(owner, alias, account, txid, acknowledged)
        },
    )
}

/// Arguments: alias, the user's acknowledgement.
pub fn release_unreadable_transfer_hold(
    host: u64,
    arguments: Arguments<(String, bool)>,
) -> SessionResult<()> {
    on_wallet(
        Stake::Nothing,
        host,
        arguments,
        |owner, (alias, acknowledged)| {
            session::release_unreadable_transfer_hold(owner, alias, acknowledged)
        },
    )
}

/// Arguments: alias, recipient, amount in credits, mnemonic.
pub fn unshield(
    host: u64,
    arguments: Arguments<(String, String, String, Zeroizing<String>)>,
) -> SessionResult<String> {
    on_wallet(
        Stake::Payment,
        host,
        arguments,
        |owner, (alias, to_address, amount_credits, mnemonic_seed)| {
            session::unshield(owner, alias, to_address, amount_credits, mnemonic_seed)
        },
    )
}

/// Arguments: alias, recipient, amount in credits, Core chain fee in duffs per byte, mnemonic.
pub fn shielded_withdraw(
    host: u64,
    arguments: Arguments<(String, String, String, u32, Zeroizing<String>)>,
) -> SessionResult<String> {
    on_wallet(
        Stake::Payment,
        host,
        arguments,
        |owner, (alias, to_core_address, amount_credits, core_fee_per_byte, mnemonic_seed)| {
            session::shielded_withdraw(
                owner,
                alias,
                to_core_address,
                amount_credits,
                core_fee_per_byte,
                mnemonic_seed,
            )
        },
    )
}

/// Arguments: address, network.
pub fn is_valid_address(arguments: Arguments<(String, String)>) -> SessionResult<bool> {
    blocking(arguments, |(address, network)| {
        Ok(session::is_valid_address(address, network))
    })
}

/// Arguments: mnemonic, network.
pub fn derive_viewing_key(
    arguments: Arguments<(Zeroizing<String>, String)>,
) -> SessionResult<String> {
    blocking(arguments, |(mnemonic_seed, network)| {
        session::derive_viewing_key(mnemonic_seed, network)
    })
}

/// Arguments: mnemonic, network, account.
pub fn derive_shielded_address_from_seed(
    arguments: Arguments<(Zeroizing<String>, String, u32)>,
) -> SessionResult<String> {
    blocking(arguments, |(mnemonic_seed, network, account)| {
        session::derive_shielded_address_from_seed(mnemonic_seed, network, account)
    })
}

pub fn warm_up_prover() -> SessionResult<()> {
    blocking(Ok(()), |()| session::warm_up_prover())
}

pub fn is_prover_ready() -> SessionResult<bool> {
    Ok(session::is_prover_ready())
}

#[cfg(test)]
mod tests;
