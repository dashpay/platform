//! Randomness no participant can predict or choose.
//!
//! A value is asked for in one transaction and read in a later one. No protocol version offers
//! it yet: a version that declares the capability is refused when it is deployed, and nothing
//! here falls back to a block hash or a clock.
//!
//! A value stays the same however often it is read, but who calls the method that reads it also
//! chooses what the call may cost, and so can let it fail if the value is not to their liking. Let
//! anybody make that call, and don't let one result cost more than another.

use crate::context::{id, Context};
use crate::error::{Error, Result};
use crate::host::ask;
use crate::identifier::Identifier;
use core::marker::PhantomData;
pub use dashvm_abi::host::Randomness;
use dashvm_abi::host::{HostRequest, HostResponse};

/// The network's randomness.
pub struct Random<'c>(PhantomData<&'c mut Context>);

impl<'c> Random<'c> {
    pub(crate) fn new(_: &'c mut Context) -> Self {
        Self(PhantomData)
    }

    /// Asks for a value. `domain` separates the requests of one contract. Whatever the value
    /// decides has to be fixed before asking.
    pub fn request(&mut self, domain: &[u8]) -> Result<Identifier> {
        id(&HostRequest::RequestRandomness {
            domain: domain.to_vec(),
        })
    }

    /// The value a request led to, or that it is not final.
    pub fn get(&self, request: Identifier) -> Result<Randomness> {
        match ask(&HostRequest::GetRandomness {
            request_id: request.0,
        }) {
            HostResponse::Randomness(randomness) => Ok(randomness),
            _ => Err(Error::HOST),
        }
    }
}
