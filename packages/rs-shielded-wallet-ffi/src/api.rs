//! The exported calls: each runs its [`session`](crate::session) call on the library's runtime
//! and blocks the calling thread until it returns. A host calls them off its main thread.

use std::future::Future;
use std::sync::LazyLock;

use tokio::runtime::Runtime;

use crate::session::{self, Addresses, Poll, ProposalQuote, SessionError, SessionResult, Spend};

/// `None` when the operating system refused the runtime's threads; every call then fails with
/// that as its error instead of the library ending the host's process.
static RUNTIME: LazyLock<Result<Runtime, String>> =
    LazyLock::new(|| Runtime::new().map_err(|e| format!("start runtime: {e}")));

/// A failed call, as UniFFI hands it to Kotlin and Swift. The variant is the wallet's class of
/// the failure; see [`SessionError`].
#[derive(Debug, thiserror::Error)]
pub enum DashError {
    #[error("{message}")]
    Internal { message: String },
    #[error("{message}")]
    NotSent { message: String },
    #[error("{message}")]
    MaybeSent { message: String },
}

impl From<SessionError> for DashError {
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Failed(message) => Self::Internal { message },
            SessionError::NotSent(message) => Self::NotSent { message },
            SessionError::MaybeSent(message) => Self::MaybeSent { message },
        }
    }
}

fn block_on<T>(future: impl Future<Output = SessionResult<T>>) -> Result<T, DashError> {
    let runtime = RUNTIME.as_ref().map_err(|message| DashError::Internal {
        message: message.clone(),
    })?;
    Ok(runtime.block_on(future)?)
}

fn ready<T>(result: SessionResult<T>) -> Result<T, DashError> {
    Ok(result?)
}

pub fn set_document_directory(path: String) -> Result<(), DashError> {
    ready(session::set_document_directory(path))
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
    ready(session::derive_viewing_key(mnemonic_seed, network))
}

pub fn derive_shielded_address_from_seed(
    mnemonic_seed: String,
    network: String,
    account: u32,
) -> Result<String, DashError> {
    ready(session::derive_shielded_address_from_seed(
        mnemonic_seed,
        network,
        account,
    ))
}

pub fn warm_up_prover() -> Result<(), DashError> {
    ready(session::warm_up_prover())
}

pub fn is_prover_ready() -> bool {
    session::is_prover_ready()
}
