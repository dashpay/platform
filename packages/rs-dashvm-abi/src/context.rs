//! Who called, with what, in which block. The host fills it in; a guest cannot forge it.

use crate::{Bucket, Id};
use alloc::string::String;
use alloc::vec::Vec;
use bincode::{DecodeUntrusted, Encode};

/// The immediate caller of a method.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Caller {
    /// The identity that signed the transaction.
    Identity(Id),
    /// Another contract, through a cross-contract call.
    Contract(Id),
    /// A scheduled job of a contract.
    Job {
        /// The contract that scheduled it.
        contract_id: Id,
        /// The job.
        job_id: Id,
    },
}

/// The block a call executes in. The time is the block's, never a node's clock.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Block {
    /// Its height.
    pub height: u64,
    /// Its time in milliseconds.
    pub time_ms: u64,
    /// The Core height it locked.
    pub core_height: u32,
    /// Its epoch.
    pub epoch: u16,
}

/// Something of value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, DecodeUntrusted)]
pub enum Asset {
    /// Platform credits.
    Credits,
    /// A token, by its id.
    Token(Id),
}

/// An amount of an asset.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Amount {
    /// What is moved.
    pub asset: Asset,
    /// How much of it.
    pub amount: u64,
}

/// A right the signer delegates to the contract it calls, and that contract may pass on, whole
/// or in part, to the contracts it calls. Nothing else of the signer's authority is delegated.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Right {
    /// Move up to this much of an asset from the signer to the contract.
    Pull(Amount),
}

/// Everything the host tells a method about its call.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Context {
    /// The identity that signed the transaction. A scheduled call has none.
    pub signer: Option<Id>,
    /// The immediate caller.
    pub caller: Caller,
    /// The contract executing.
    pub contract_id: Id,
    /// The identity that owns the contract executing.
    pub contract_owner_id: Id,
    /// The executable version that executes.
    pub version: u32,
    /// The method called.
    pub method: String,
    /// The block.
    pub block: Block,
    /// What was deposited with this call, already credited to `deposit_bucket`.
    pub deposits: Vec<Amount>,
    /// The bucket the deposits went to.
    pub deposit_bucket: Bucket,
    /// The rights delegated to this call, less what it has used.
    pub rights: Vec<Right>,
}
