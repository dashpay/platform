use versioned_feature_core::FeatureVersion;

#[derive(Clone, Debug, Default)]
pub struct ConsensusVersions {
    pub tenderdash_consensus_version: FeatureVersion,
    /// Block policy override. Witness limits are taken from the effective chain parameters.
    pub block: Option<ConsensusBlockParams>,
    /// Full evidence override; `None` leaves the chain's evidence parameters unchanged.
    pub evidence: Option<ConsensusEvidenceParams>,
    /// Activates segregated witnesses and the full consensus parameter commitment together.
    pub segregated_witness_active: bool,
    /// Default block witness limit in bytes. The effective limit comes from the chain.
    pub max_witness_bytes: i64,
    /// Default number of recent blocks whose witnesses a node retains.
    pub witness_retention: i64,
}

/// Block size and gas limits installed together with the chain's witness limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsensusBlockParams {
    /// Maximum serialized block size in bytes.
    pub max_bytes: i64,
    /// Maximum gas per block, with -1 meaning unlimited.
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
