//! The only way to a validator's signature.
//!
//! Dash Core signs whatever it is asked to and remembers nothing, so two processes, a lost log or
//! a bug can make one validator sign two votes for the same round. [`Guard`] stands in front of
//! Dash Core: it takes typed requests, works out what is signed itself, and keeps a record on disk
//! of the last position it signed for and of the block it is locked on. It checks each vote
//! against that record without trusting the state machine that asks.
//!
//! Nothing else can construct a [`SigningRequest`], so nothing else can ask a [`QuorumSigner`].

mod core;
mod guard;
mod record;

pub use self::core::CoreSigner;
pub use guard::{Guard, GuardError, Quorum, QuorumSigner, Refusal, SignerError, SigningRequest};
pub use record::{FileRecord, Lock, Position, Record, RecordStep, RecordStore};
