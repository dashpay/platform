//! Transaction and witness codecs for the split form of a state transition.

mod bundle;
mod codec;
mod slots;
mod types;
mod wire;

pub use codec::split_signed_part;
pub use slots::SlotDeclaration;
pub use types::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
    StateTransitionForm,
};
pub use wire::{ENVELOPE_MARKER, ENVELOPE_VERSION, SPLIT_FORM_VERSION};

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod tests;
