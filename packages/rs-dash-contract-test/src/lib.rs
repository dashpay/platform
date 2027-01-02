//! Tests smart contracts, in three ways. Each is slower than the one before, and shows more:
//!
//! 1. [`MemoryHost::serve`] calls the functions of a contract as ordinary Rust functions. It
//!    shows whether the logic is right.
//! 2. [`Compiled`] runs the built modules in DashVM, against the same host. It shows what the
//!    code does once it is WebAssembly, and how many computation units it takes.
//! 3. `Sandbox`, with the feature `platform`, creates the contract on a Platform of its own and
//!    sends it signed transactions. It shows what the network does, fees included.
//!
//! [`MemoryHost::for_package`] holds a document to its schema and to its unique indexes. It does
//! not know the other rules of Platform, such as which index can answer a query, so a contract
//! that passes the first two ways can still fail in the third.
//!
//! This is a harness: it panics on everything that is not about the contract under test.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod compiled;
mod memory;
mod query;
#[cfg(feature = "platform")]
mod sandbox;

pub use compiled::{Answer, Compiled, Failure};
pub use dash_contract_build as build;
pub use memory::{MemoryHost, Refusal};
#[cfg(feature = "platform")]
pub use sandbox::{Account, Receipt, Sandbox};

use dash_contract_build::{Package, PACKAGE_VARIABLE};
use std::path::Path;
use std::sync::OnceLock;

/// The contract under test, which `cargo dash-contract test` builds before it runs the tests.
pub fn package() -> &'static Package {
    static PACKAGE: OnceLock<Package> = OnceLock::new();
    PACKAGE.get_or_init(|| {
        let directory = std::env::var_os(PACKAGE_VARIABLE)
            .expect("expected the tests to be run by `cargo dash-contract test`");
        Package::read(Path::new(&directory)).expect("expected a built package")
    })
}

/// The arguments of a call, in order.
///
/// ```
/// let arguments = dash_contract_test::arguments!["chess".to_string(), 7i64];
/// assert_eq!(arguments.len(), 2);
/// ```
#[macro_export]
macro_rules! arguments {
    ($($argument:expr),* $(,)?) => {
        ::std::vec![$($crate::argument($argument)),*]
    };
}

/// A value as an argument of a call.
pub fn argument(
    value: impl dash_sdk_contract::value::ContractType,
) -> dash_sdk_contract::value::Value {
    value.into_value()
}
