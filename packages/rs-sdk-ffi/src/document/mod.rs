//! Document operations

mod action_fee;
mod create;
mod delete;
mod erase;
mod helpers;
mod json;
mod price;
mod purchase;
mod put;
mod queries;
mod replace;
mod transfer;
mod util;

// Re-export functions from submodules
pub use action_fee::{
    convert_action_fee_agreement, dash_sdk_document_action_fee_quote, AgreedFeeMultiplierJson,
    DocumentActionFeeAgreementJson,
};
pub use create::{dash_sdk_document_create, DashSDKDocumentCreateParams};
pub use delete::{
    dash_sdk_document_delete, dash_sdk_document_delete_and_wait,
    dash_sdk_document_delete_and_wait_with_wait_result,
};
pub use erase::{
    dash_sdk_document_erase, dash_sdk_document_erase_and_wait,
    dash_sdk_document_erase_and_wait_with_wait_result,
};
pub use price::{
    dash_sdk_document_update_price_of_document,
    dash_sdk_document_update_price_of_document_and_wait,
    dash_sdk_document_update_price_of_document_and_wait_with_wait_result,
};
pub use purchase::{
    dash_sdk_document_purchase, dash_sdk_document_purchase_and_wait,
    dash_sdk_document_purchase_and_wait_with_wait_result,
};
pub use put::{
    dash_sdk_document_put_to_platform, dash_sdk_document_put_to_platform_and_wait,
    dash_sdk_document_put_to_platform_and_wait_with_wait_result,
};
pub use queries::average::dash_sdk_document_average;
pub use queries::info::dash_sdk_document_get_info;
pub use queries::sum::dash_sdk_document_sum;
pub use queries::{
    dash_sdk_document_count, dash_sdk_document_fetch, dash_sdk_document_fetch_history,
    dash_sdk_document_search, DashSDKDocumentHistoryFilter, DashSDKDocumentSearchParams,
};
pub use replace::{
    dash_sdk_document_replace_on_platform, dash_sdk_document_replace_on_platform_and_wait,
    dash_sdk_document_replace_on_platform_and_wait_with_wait_result,
};
pub use transfer::{
    dash_sdk_document_transfer_to_identity, dash_sdk_document_transfer_to_identity_and_wait,
    dash_sdk_document_transfer_to_identity_and_wait_with_wait_result,
};
pub use util::dash_sdk_document_handle_destroy;

// Re-export helper functions for use by submodules
pub(crate) use helpers::{build_document_from_properties, parse_document_properties_json};
pub use helpers::{
    convert_gas_fees_paid_by, convert_state_transition_creation_options, convert_token_payment_info,
};
pub(crate) use json::document_to_json;

// The where clause reader of the document queries, which the subscription filters share.
pub(crate) use queries::count::{json_to_platform_value, parse_where_operator, WhereClauseJson};
