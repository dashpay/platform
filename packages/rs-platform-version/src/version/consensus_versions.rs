use versioned_feature_core::FeatureVersion;

#[derive(Clone, Debug, Default)]
pub struct ConsensusVersions {
    pub tenderdash_consensus_version: FeatureVersion,
    /// Full block override; `None` leaves the chain's block parameters unchanged.
    pub block: Option<ConsensusBlockParams>,
    /// Full evidence override; `None` leaves the chain's evidence parameters unchanged.
    pub evidence: Option<ConsensusEvidenceParams>,
}

/// Block limits installed together because Tenderdash replaces the full block message: a
/// field left out of the update is reset to its zero value, not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsensusBlockParams {
    /// Maximum serialized block bytes; must be positive.
    pub max_bytes: i64,
    /// Maximum gas per block; must be positive. It is sent with `max_bytes` so that changing
    /// the byte limit keeps the gas limit the chain already runs with.
    pub max_gas: i64,
}

/// Evidence limits installed together because Tenderdash replaces the full evidence message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsensusEvidenceParams {
    /// Maximum serialized evidence bytes per block; zero prevents inclusion.
    pub max_bytes: i64,
    /// Maximum evidence age in blocks; must be positive even when inclusion is disabled.
    pub max_age_num_blocks: i64,
    /// Maximum evidence age in seconds; must be positive even when inclusion is disabled.
    pub max_age_duration_seconds: i64,
}
