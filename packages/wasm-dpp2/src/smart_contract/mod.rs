//! Contracts with code (protocol version 17): the types of a contract's state in TypeScript,
//! and the transition that acts on one.

pub mod transition;
mod types;
pub mod values;

pub use transition::SmartContractTransitionWasm;
