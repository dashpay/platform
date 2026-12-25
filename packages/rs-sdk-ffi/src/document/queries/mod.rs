//! Document query operations

/// Average-side FFI entry (`dash_sdk_document_average`). Wraps the
/// rs-sdk `DocumentSplitAverages::fetch` flow.
pub mod average;
pub mod count;
pub mod fetch;
pub mod history;
pub mod info;
pub mod random_values;
pub mod search;
/// Sum-side FFI entry (`dash_sdk_document_sum`). Wraps the rs-sdk
/// `DocumentSplitSums::fetch` flow.
pub mod sum;

pub use count::dash_sdk_document_count;
pub use fetch::dash_sdk_document_fetch;
pub use history::{dash_sdk_document_fetch_history, DashSDKDocumentHistoryFilter};
pub use random_values::{
    dash_sdk_document_fetch_pending_random_values, dash_sdk_document_wait_for_random_values,
};
pub use search::{dash_sdk_document_search, DashSDKDocumentSearchParams};
// `sum::dash_sdk_document_sum` and `average::dash_sdk_document_average`
// are exported via their `#[no_mangle] extern "C"` declarations; no
// re-export needed (and clippy flags re-exports as unused because nothing
// inside the crate calls them by path).
