//! Calls to other contracts, and to other modules of the same version.
//!
//! [`#[interface]`](macro@crate::interface) turns the list of a contract's methods into a typed
//! client:
//!
//! ```
//! use dash_sdk_contract::prelude::*;
//!
//! #[interface]
//! pub trait Scores {
//!     #[method(name = "score.total")]
//!     fn total(class: String) -> CountAndSum;
//! }
//!
//! #[entry]
//! pub fn is_popular(ctx: &mut Context, scores: ContractId, class: String) -> Result<bool> {
//!     Ok(Scores::contract(scores).total(ctx, class)?.count > 100)
//! }
//! # fn main() {}
//! ```

use crate::context::Context;
use crate::error::{Error, Result};
use crate::host::ask;
use crate::identifier::ContractId;
use crate::value::ContractType;
use alloc::string::String;
use alloc::vec::Vec;
use dashvm_abi::codec::{decode, encode};
use dashvm_abi::context::{Amount, Right};
use dashvm_abi::host::{ContractCall, HostRequest, HostResponse};
use dashvm_abi::value::Value;
use dashvm_abi::MAIN_BUCKET;

/// What a client calls.
#[derive(Clone, Debug, PartialEq)]
pub enum Callee {
    /// The latest version of another contract. It acts with its own authority, never with this
    /// contract's or the signer's.
    Contract(ContractCallee),
    /// Another module of the running version. It acts with this contract's authority.
    Module(String),
}

/// Another contract, and what is sent along with every call to it.
#[derive(Clone, Debug, PartialEq)]
pub struct ContractCallee {
    id: ContractId,
    deposits: Vec<Amount>,
    bucket: String,
    rights: Vec<Right>,
}

impl ContractCallee {
    /// Another contract.
    pub fn new(id: ContractId) -> Self {
        Self {
            id,
            deposits: Vec::new(),
            bucket: MAIN_BUCKET.into(),
            rights: Vec::new(),
        }
    }

    /// Deposits this too, from the main bucket unless [`Self::from_bucket`] says otherwise.
    pub fn depositing(mut self, amount: Amount) -> Self {
        self.deposits.push(amount);
        self
    }

    /// Takes the deposits from this bucket of the calling contract.
    pub fn from_bucket(mut self, name: &str) -> Self {
        self.bucket = name.into();
        self
    }

    /// Passes a right of the running call on, or a part of it.
    pub fn delegating(mut self, right: Right) -> Self {
        self.rights.push(right);
        self
    }
}

impl From<ContractCallee> for Callee {
    fn from(contract: ContractCallee) -> Self {
        Self::Contract(contract)
    }
}

impl Callee {
    /// Calls a function with arguments that are values already.
    pub fn call<R: ContractType>(
        &self,
        _: &mut Context,
        function: &str,
        arguments: Vec<Value>,
    ) -> Result<R> {
        let arguments = encode(&arguments).map_err(|_| Error::UNEXPECTED_VALUE)?;
        let request = match self {
            Self::Contract(ContractCallee {
                id,
                deposits,
                bucket,
                rights,
            }) => HostRequest::CallContract(ContractCall {
                contract_id: id.0,
                method: function.into(),
                arguments,
                bucket: bucket.clone(),
                deposits: deposits.clone(),
                rights: rights.clone(),
            }),
            Self::Module(module) => HostRequest::CallModule {
                module: module.clone(),
                export: function.into(),
                arguments,
            },
        };
        let HostResponse::Returned(result) = ask(&request) else {
            return Err(Error::HOST);
        };
        R::from_value(decode(&result).map_err(|_| Error::UNEXPECTED_VALUE)?)
    }
}

/// The arguments of a call.
#[doc(hidden)]
pub fn argument(value: impl ContractType) -> Value {
    value.into_value()
}
