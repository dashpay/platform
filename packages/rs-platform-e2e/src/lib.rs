//! Offline-testable harness for live Platform cases.
pub mod cases;
pub mod config;
pub mod context;
pub mod contracts;
pub mod core;
#[cfg(test)]
mod fixture_tests;
pub mod fixtures;
pub mod identity;
#[cfg(test)]
mod legacy_manifest;
pub mod preflight;
pub mod runner;
pub mod sdk;
pub mod submit;
pub mod wait;
