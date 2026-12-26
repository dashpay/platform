#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Why the host refused what a contract asked for. Append only: it is stored in receipts.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted, Error)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractRequestRefusal {
    #[error("it is not a request the host understands")]
    Malformed,
    #[error("it points outside the memory of the module")]
    BadRange,
    #[error("it is longer than a request, a result or a message may be")]
    TooLong,
    #[error("the version does not declare the capability it needs")]
    Undeclared,
    #[error("the network does not provide it")]
    Unavailable,
    #[error("a predicate can only read")]
    ReadOnly,
    #[error("the call has made as many requests as it may")]
    TooManyRequests,
    #[error("the call has made as many writes as it may")]
    TooManyWrites,
    #[error("the call has read as much as it may")]
    TooMuchRead,
    #[error("there is no such function")]
    UnknownFunction,
    #[error("there is no such contract")]
    UnknownContract,
    #[error("there is no such document type")]
    UnknownDocumentType,
    #[error("there is no such document")]
    UnknownDocument,
    #[error("there is no such identity")]
    UnknownIdentity,
    #[error("there is no such token")]
    UnknownToken,
    #[error("the query is not one an index answers")]
    InvalidQuery,
    #[error("the data does not fit the document type")]
    InvalidData,
    #[error("the bucket has no valid name")]
    InvalidBucket,
    #[error("the amount is zero or too large")]
    InvalidAmount,
    #[error("the role has no valid name")]
    InvalidRole,
    #[error("the schedule is not one a job may have")]
    InvalidSchedule,
    #[error("the bucket does not hold that much")]
    BalanceTooLow,
    #[error("the caller gave no right to take that much")]
    NoRight,
    #[error("the contract does not own the document")]
    NotOwned,
    #[error("the contract is running already, further up the calls")]
    Reentrant,
    #[error("contracts call each other too deeply")]
    TooDeep,
    #[error("the called contract is stopped")]
    ContractStopped,
    #[error("the called method can not be called like this")]
    MethodNotCallable,
    #[error("the called contract does not take the deposit")]
    DepositNotAccepted,
    #[error("the version does not allow it")]
    PolicyForbids,
    #[error("the call has had the host do as much work as it may")]
    TooMuchWork,
    #[error("it is not a point of the curve that can be used")]
    InvalidPoint,
}
