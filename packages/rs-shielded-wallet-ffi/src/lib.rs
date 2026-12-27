//! The Dash Platform shielded wallet as one small native library.
//!
//! It is for a host wallet that wants shielded DASH and nothing else of Platform, and has little
//! room for it: it links only what a shielded wallet reaches, and exports a handful of calls for
//! React Native. A host that wants identities, names, DashPay or tokens uses the Swift, Kotlin or
//! React Native SDK instead.
//!
//! The crate started from EdgeApp/dash-shielded-native (MIT, Copyright (c) 2026 Airbitz, Inc.) and
//! keeps its call names. It holds no wallet logic: [`session`] turns a host's strings into
//! `platform-wallet` calls, and [`api`] runs them on the library's own threads.
//!
//! A platform reaches [`api`] through one of two doors, which only convert arguments and results:
//! `c_api`, the C functions Swift calls, and `jni_api`, the methods of a Kotlin object. Both hand a
//! result over as an [`answer::Answer`].

mod answer;
mod api;
#[cfg(not(target_os = "android"))]
mod c_api;
#[cfg(not(target_os = "ios"))]
mod jni_api;
mod registry;
mod session;

pub use api::*;
pub use session::{Addresses, Poll, ProposalQuote, SessionError, Spend, Transaction};
