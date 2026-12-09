//! Tests of the SDK's address tree scan against a real address tree.
//!
//! The SDK's own tests hand the scan trees built by hand, or responses recorded from a
//! network. Neither can hold whatever addresses a test wants in a tree large enough to need
//! branch queries. Here Drive builds the tree and proves each query the scan asks for, in
//! process, and the SDK's scan loop runs over those proofs. That takes Drive's server side,
//! which the SDK does not depend on, so the tests live in a crate of their own. The library is
//! empty; the tests are in `tests/`.
