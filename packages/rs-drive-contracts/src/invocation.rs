//! Calls of contracts, and gifts to them.

use crate::code::ContractRuntime;
use crate::error::Error;
use crate::native::NativeRules;
use crate::session::{Entry, Frame, Purpose, Session};
use dashvm::abi::context::{Amount, Caller};
use dashvm::abi::manifest::{Manifest, Method};
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::smart_contract::asset::{ContractAmount, ContractRight};
use dpp::smart_contract::message::ContractMessage;
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::smart_contract::state::{ContractExecutionState, ContractStop};
use dpp::smart_contract::ComputationUnits;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use std::sync::Arc;

pub use crate::session::{Allowance, Signer};

/// The block contracts run in, and what of the node they run on.
pub struct Environment<'a, 'db: 'a> {
    /// The storage.
    pub drive: &'a Drive,
    /// The transaction of the block.
    pub transaction: &'a Transaction<'db>,
    /// The block.
    pub block_info: BlockInfo,
    /// The engine.
    pub runtime: &'a ContractRuntime,
    /// The rules every transaction goes by.
    pub native: &'a dyn NativeRules,
    /// The protocol version.
    pub platform_version: &'a PlatformVersion,
}

/// A contract, and the version of its code that runs.
#[derive(Clone)]
pub struct Executable {
    /// The contract.
    pub contract: Arc<DataContractFetchInfo>,
    /// Its state.
    pub state: ContractExecutionState,
    /// The number of the version.
    pub version: u32,
    /// The manifest of the version.
    pub manifest: Arc<Manifest>,
}

/// A call of a method, by a transaction or a job.
pub struct Call<'m> {
    /// What runs. The caller checked that it may.
    pub executable: Executable,
    /// The method.
    pub method: &'m Method,
    /// Who calls.
    pub caller: Caller,
    /// The identity that signed. A job has none.
    pub signer: Option<Signer>,
    /// Who pays for the storage the call takes, except what a contract chooses to pay for, and is
    /// owed its refund.
    pub payer_id: Identifier,
    /// Names the invocation. It is the id of its receipt.
    pub invocation_id: Identifier,
    /// The encoded arguments.
    pub arguments: Vec<u8>,
    /// What the signer gives the contract with the call.
    pub deposits: Vec<ContractAmount>,
    /// What the contract may do on the signer's behalf.
    pub rights: Vec<ContractRight>,
    /// What the call may use.
    pub allowance: Allowance,
}

/// Something an identity gives a contract without calling it.
pub struct Gift<'m> {
    /// The contract.
    pub contract_id: Identifier,
    /// The bucket that receives it.
    pub bucket: &'m str,
    /// What it is.
    pub amounts: Vec<ContractAmount>,
    /// The identity.
    pub signer: Signer,
    /// Names the invocation.
    pub invocation_id: Identifier,
    /// What it may cost.
    pub allowance: Allowance,
}

/// How an invocation ended, and what it costs.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The bytes it returned, or why it failed. What a failed one wrote is still in the
    /// transaction: the caller undoes it.
    pub outcome: Result<Vec<u8>, ContractCallFailure>,
    /// The computation units it used.
    pub units: ComputationUnits,
    /// What it costs, the units included, before the fee increase of the signer.
    pub fee: FeeResult,
    /// The price of the processing it took, the units included. An invocation that ran out of
    /// credits pays less.
    pub work: Credits,
    /// The credits it took from the signer, deposits included.
    pub taken: Credits,
    /// The price of the storage that contracts chose to pay for. It is not a part of `fee`: it is
    /// out of their buckets already, and the caller owes it to the fee pools.
    pub storage_paid_by_contracts: FeeResult,
    /// What it published, in order. A failed one published nothing.
    pub messages: Vec<ContractMessage>,
}

/// Runs a call.
pub fn call(env: &Environment<'_, '_>, call: Call) -> Result<Report, Error> {
    let Call {
        executable,
        method,
        caller,
        signer,
        payer_id,
        invocation_id,
        arguments,
        deposits,
        rights,
        allowance,
    } = call;
    let purpose = Purpose {
        invocation_id,
        signer,
        payer_id,
        read_only: false,
    };
    let frame = Frame {
        contract: executable.contract,
        state: executable.state,
        version: executable.version,
        manifest: executable.manifest,
        caller,
        method: method.name.clone(),
        deposits: deposits.into_iter().map(Amount::from).collect(),
        deposit_bucket: method.deposits.bucket.clone(),
        rights: rights
            .into_iter()
            .map(|ContractRight::Pull { amount }| amount.into())
            .collect(),
    };
    let entry = Entry {
        module: &method.module,
        export: &method.export,
    };
    let session = Session::new(env, purpose, allowance)?;
    session.serve(frame, entry, arguments, |session, frame| {
        frame.deposits.iter().try_for_each(|deposit| {
            session.take_from_signer(frame.id(), &frame.deposit_bucket, deposit)
        })
    })
}

/// Hands a contract a gift. No code runs.
pub fn give(env: &Environment<'_, '_>, gift: Gift) -> Result<Report, Error> {
    let purpose = Purpose {
        invocation_id: gift.invocation_id,
        signer: Some(gift.signer),
        payer_id: gift.signer.identity_id,
        read_only: false,
    };
    let session = Session::new(env, purpose, gift.allowance)?;
    session.serve_natively(|session| {
        gift.amounts.iter().try_for_each(|amount| {
            session.take_from_signer(gift.contract_id, gift.bucket, &(*amount).into())
        })
    })
}

/// Whether a scheduled call may name a method: one of its own contract if jobs may call it, and one
/// of another contract if contracts may as well.
pub fn takes_jobs_of(method: &Method, scheduler_id: Identifier, target_id: Identifier) -> bool {
    method.callers.jobs && (scheduler_id == target_id || method.callers.contracts)
}

/// What keeps a method from being called, if anything does. A contract that froze itself can
/// still be called through the methods it keeps open for that.
pub fn why_not_callable(state: &ContractExecutionState, method: &Method) -> Option<ContractStop> {
    state
        .stop()
        .filter(|stop| !(method.while_frozen && *stop == ContractStop::FrozenByContract))
}
