pub mod withdrawal {
    pub use crate::v1::document_types::withdrawal::NAME;

    pub const REGISTERED_PAYOUT_KIND: u8 = 1;

    pub mod properties {
        pub use crate::v1::document_types::withdrawal::properties::*;

        pub const KIND: &str = "kind";
        pub const POLICY_COMMITMENT: &str = "policyCommitment";
        pub const CORE_FEE: &str = "coreFee";
        pub const OUTPUTS: &str = "outputs";
    }
}
