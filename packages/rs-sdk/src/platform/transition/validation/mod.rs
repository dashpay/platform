//! Local structure checks for new and retained state transitions.

mod before_sending;
mod mode;
mod refusal;
mod structure;
#[cfg(all(test, feature = "mocks"))]
mod tests;

pub use mode::LocalValidation;
pub use structure::ensure_valid_state_transition_structure;
