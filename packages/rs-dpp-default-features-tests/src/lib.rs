//! Tests of dpp as a client builds it: without its `validation` feature. dpp's own tests
//! always build with `validation`, because its dev-dependency on itself turns it on, so what
//! dpp does without it is tested here, in `tests/`. The library is empty.
//!
//! dpp is built on its default features only, which turn on `json-conversion` (a test needs it
//! to write a contract in format version 3) and not `validation`. Cargo builds dpp once for
//! every crate in a build, with every feature any of them asks for, so the tests are kept out
//! of workspace-wide builds, which would give them a dpp with `validation`, and refuse to
//! compile against one. Run them alone:
//!
//! ```text
//! cargo test -p dpp-default-features-tests --test untrusted_decoder --test role_shape
//! ```
