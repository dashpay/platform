//! Build, submit and verify a batch in wire order.
mod builder;
mod bundle;
mod intent;
mod item;
mod result;
pub use builder::BatchBuilder;
pub use bundle::{BatchBundleSigner, BundleSignatures};
pub use intent::{BatchAttempt, BatchIntent, SplitBatchTransport};
pub use item::{BatchItem, DocumentAction};
pub use result::*;
#[cfg(all(test, feature = "mocks"))]
mod tests;
