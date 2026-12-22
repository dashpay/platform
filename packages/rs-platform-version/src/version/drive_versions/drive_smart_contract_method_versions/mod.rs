use versioned_feature_core::OptionalFeatureVersion;

pub mod v1;
pub mod v2;

/// How Drive stores what belongs to smart contracts, one version for each kind of record: the
/// methods that write, read, prove and verify a record change together. `None` (not active)
/// before protocol version 17.
#[derive(Clone, Debug, Default)]
pub struct DriveSmartContractMethodVersions {
    /// Whether a contract has code, which version runs, and whether it is frozen or wiped.
    pub state: OptionalFeatureVersion,
    /// Manifests and modules.
    pub code: OptionalFeatureVersion,
    /// The credits in a contract's buckets.
    pub credits: OptionalFeatureVersion,
    /// Receipts and the index of the ones that expire.
    pub receipts: OptionalFeatureVersion,
    /// Scheduled calls and the queue of the ones that are due.
    pub jobs: OptionalFeatureVersion,
    /// What the evonodes vote on, and their votes.
    pub polls: OptionalFeatureVersion,
    /// The removal of what a wiped contract stored.
    pub wipe: OptionalFeatureVersion,
}
