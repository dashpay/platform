#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
mod invalid_identity_public_key_type_error;
#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
mod invalid_signature_public_key_error;
#[cfg(feature = "state-transition-validation")]
mod public_key_mismatch_error;
#[cfg(feature = "state-transition-validation")]
mod public_key_security_level_not_met_error;
// Every build with state transitions: the decoders of a build without `validation` refuse a
// contract transition carrying a format not active at the protocol version with it too
#[cfg(feature = "state-transitions")]
mod state_transition_error;
#[cfg(feature = "state-transition-validation")]
mod state_transition_is_not_signed_error;
#[cfg(any(
    all(feature = "state-transitions", feature = "validation"),
    feature = "state-transition-validation",
    feature = "state-transition-signing",
    feature = "state-transition-validation"
))]
mod wrong_public_key_purpose_error;

#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
pub use invalid_identity_public_key_type_error::*;
#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
pub use invalid_signature_public_key_error::*;
#[cfg(feature = "state-transition-validation")]
pub use public_key_mismatch_error::*;
#[cfg(feature = "state-transition-validation")]
pub use public_key_security_level_not_met_error::*;
#[cfg(feature = "state-transitions")]
pub use state_transition_error::*;
#[cfg(feature = "state-transition-validation")]
pub use state_transition_is_not_signed_error::*;
#[cfg(any(
    all(feature = "state-transitions", feature = "validation"),
    feature = "state-transition-validation",
    feature = "state-transition-signing",
    feature = "state-transition-validation"
))]
pub use wrong_public_key_purpose_error::*;
