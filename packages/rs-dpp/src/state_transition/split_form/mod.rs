//! Transaction and witness codecs for the split form of a state transition.

mod address;
mod asset_lock_usage_tag;
mod batch_bundle;
mod bundle;
mod codec;
mod in_form;
mod sighash;
#[cfg(feature = "state-transition-signing")]
pub mod sign;
mod slots;
mod types;
mod verify;
mod wire;
mod witness_bytes;

pub use address::AddressSlot;
pub use batch_bundle::{split_batch_bundle, SplitBatchBundle};
pub(crate) use bundle::fill_proof_lengths;
#[cfg(feature = "shielded-client")]
pub(crate) use codec::require_split_form;
pub use codec::{
    decode_for_metering, slot_message, split_signed_part, split_transaction_len,
    validate_broadcast_size, SlotMessageBuffer,
};
pub use in_form::StateTransitionInForm;
pub use sighash::split_bundle_sighashes;
pub use slots::SlotDeclaration;
pub use types::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
    StateTransitionForm,
};
pub use verify::{
    verify_address_entry, verify_asset_lock_key_entry, verify_identity_key_entry,
    verify_proof_of_possession_entry,
};
pub use wire::{ENVELOPE_MARKER, ENVELOPE_VERSION, SPLIT_FORM_VERSION};
pub use witness_bytes::DeclaredWitnessBytes;

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod tests;
