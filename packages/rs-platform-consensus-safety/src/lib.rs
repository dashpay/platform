//! The only way to a validator's signature.
//!
//! Dash Core signs whatever it is asked to and remembers nothing, so two processes, a lost log or
//! a bug can make one validator sign two votes for the same round. [`Guard`] stands in front of
//! Dash Core: it takes typed requests, works out what is signed itself, and keeps a record on disk
//! of the last position it signed for and of the block it is locked on. It checks each vote
//! against that record without trusting the state machine that asks.
//!
//! Nothing else can construct a [`SigningRequest`], so nothing else can ask a [`QuorumSigner`].
//!
//! The seed of a decided block is the one thing it signs without looking at that position. It is
//! signed when votes for the next height may be, and has a record of its own.
//!
//! What it cannot see: whether the prevotes that justify a new lock are real, which it takes the
//! state machine's word for; and that its record was replaced by an older copy. Never restore the
//! record from a backup.

mod core;
mod guard;
mod places;
mod record;

pub use self::core::{CoreQuorum, CoreRpc, CoreSigner};
pub use guard::{Guard, GuardError, Quorum, QuorumSigner, Refusal, SignerError, SigningRequest};
pub use places::PlacedRecord;
pub use record::{
    FileRecord, Lock, Position, Record, RecordStep, RecordStore, SeedRecord, SignedSeed,
};
