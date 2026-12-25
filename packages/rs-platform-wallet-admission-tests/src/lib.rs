//! Tests of what the wallet keeps for a fee against the check Drive admits a transition with.
//!
//! Drive admits a transition on its own estimate of the fee, made before anything is applied.
//! The wallet cannot run that estimate, so it follows it with figures of its own. Here Drive's
//! check runs in process on transitions funded with exactly what the wallet keeps, and the
//! tests fail when the two part. That takes Drive's server side, which the wallet does not
//! depend on, so the tests live in a crate of their own. The library is empty; the tests are in
//! `tests/`.
