//! Atomic batches of document and token items: one tagged list in, the outcome in its two
//! parts with the state before its block, and a typed refusal out.

mod error_json;
mod execute;
mod intent_json;
mod item;
mod result_json;
#[cfg(test)]
pub(crate) mod tests;

pub use error_json::{
    batch_error_to_dash_sdk_error, batch_error_to_json, EXECUTION_NOT_PROVED_TAG,
    INSUFFICIENT_BALANCE_TAG, MISSING_DETAIL_TAG, REFUSED_TAG,
};
pub use execute::{dash_sdk_batch_execute, execute_batch, BatchFailure};
pub use intent_json::{
    batch_failure_to_json, signed_batch_to_json, BatchIntentAttempt, BatchIntentState, SignedBatch,
};
pub use item::{
    batch_items_from_json, BatchItemJson, GasFeesPaidByJson, TokenDistributionJson,
    TokenEmergencyActionJson, TokenGroupJson, TokenPaymentJson, TokenPriceTierJson,
    TokenPricingJson, MAX_BATCH_DOCUMENT_PROPERTIES, MAX_BATCH_ITEMS_JSON_BYTES,
    MAX_BATCH_JSON_DEPTH, MAX_BATCH_JSON_ITEMS, MIN_BATCH_ITEMS,
};
pub use result_json::{
    batch_item_kind_to_json, batch_result_to_json, entry_state_to_json, metadata_to_json,
    proof_guarantee_to_json, receipt_to_json, refusal_state_around_block_to_json,
    state_before_block_to_json, state_entry_to_json, state_key_to_json, state_value_to_json,
    OTHER_ENTRY_STATE_TAG, OTHER_ITEM_KIND_TAG, OTHER_STATE_BEFORE_BLOCK_TAG, OTHER_STATE_KEY_TAG,
    OTHER_STATE_VALUE_TAG,
};
