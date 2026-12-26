//! Local structure checks for new and retained state transitions.

mod before_sending;
mod before_signing;
mod mode;
mod placeholder_signer;
mod refusal;
mod structure;
#[cfg(all(test, feature = "mocks"))]
mod tests;

pub use mode::LocalValidation;
pub(crate) use placeholder_signer::PLACEHOLDER_ASSET_LOCK_KEY;
pub use placeholder_signer::{PlaceholderSigner, PLACEHOLDER_NONCE};
pub use structure::ensure_valid_state_transition_structure;
