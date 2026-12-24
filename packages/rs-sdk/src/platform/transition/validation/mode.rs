/// Whether to check a transition locally before submitting it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LocalValidation {
    /// Confirm a potential refusal against the network's protocol version.
    #[default]
    Enforced,
    /// Skip local structure checks. Size limits, protocol gates, key selection
    /// and checks in offline builders still apply.
    Skipped,
}
