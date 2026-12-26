//! Everything most contracts need.

pub use crate::assets::{credits, tokens, Amount, Asset, Recipient, Right};
pub use crate::context::Context;
pub use crate::documents::{Persistent, StoragePayer};
pub use crate::ensure;
pub use crate::error::{Error, Result};
pub use crate::identifier::{ContractId, DocumentId, Identifier, IdentityId, TokenId};
pub use crate::jobs::{AfterRetries, Job, OnFailure};
pub use crate::predicate::{DocumentAction, Write};
pub use crate::query::CountAndSum;
pub use crate::value::{Bytes, ContractType, Value};
pub use crate::{entry, interface, persistent, predicate, ContractType};
pub use alloc::string::{String, ToString};
pub use alloc::vec;
pub use alloc::vec::Vec;
pub use dashvm_abi::context::{Block, Caller};
