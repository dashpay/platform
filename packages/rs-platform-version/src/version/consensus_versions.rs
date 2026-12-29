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
    /// How validators order blocks before they run them; `None` as long as they run a block to
    /// vote for it.
    pub ordering: Option<ConsensusOrderingParams>,
}

/// How validators order blocks before the two blocks below them have run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsensusOrderingParams {
    /// Whether blocks are ordered ahead. Without it validators run each block to vote for it, with
    /// the lists of a term and everything else that this version changes.
    pub is_ahead: bool,
    /// How long the members of a quorum stay its validators at least. The term ends with the first
    /// pass through the proposers that is over then.
    pub validator_term_ms: u64,
    /// The same on local networks.
    pub local_validator_term_ms: u64,
    /// The least time between a block and the next one.
    pub block_interval_ms: u32,
    /// How long to wait for a proposal.
    pub propose_ms: u32,
    /// How much longer to wait in each further round.
    pub propose_delta_ms: u32,
    /// How long to wait for more votes.
    pub vote_ms: u32,
    /// How much longer to wait in each further round.
    pub vote_delta_ms: u32,
    /// How often a proposer shows that it is there.
    pub proposer_heartbeat_ms: u32,
    /// How long a proposer may be silent.
    pub proposer_silence_ms: u32,
    /// How long a proposal may be on its way.
    pub message_delay_ms: u32,
    /// How far the clocks of validators may be apart.
    pub precision_ms: u32,
    /// How many batches that ran in part may be rolled back while a block is built from its order.
    pub batch_rewind_limit: u16,
    /// What the transitions of an order may cost to run.
    pub costs: OrderCosts,
}

/// The longest that parts of a state transition can take to run, in microseconds, on a slow evonode
/// whose caches are cold. An order is judged by them before anybody ran it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderCosts {
    /// The most that an order may cost. A transition that costs more by itself has to come alone.
    pub limit: u32,
    /// The part of that, one of so many, that has to be left beside a transition of the usual kind. One
    /// that leaves less counts as long: only one runs in a block, beside others up to the limit.
    pub rest_share: u32,
    /// The most that a transition may cost at all.
    pub longest: u32,
    /// Any transition.
    pub transition: u32,
    /// Each kilobyte of a transition and its witness, or a part of one.
    pub kilobyte: u32,
    /// Each signature for an address. That of an identity is part of its transition.
    pub signature: u32,
    /// Each signature of 96 bytes, whoever gave it, on top of the above. Two curves have such, which
    /// take far longer to check than the others. Other post-quantum ones count by their size. Each check
    /// that an asset lock may need counts as one.
    pub curve_signature: u32,
    /// Each signature of SLH-DSA, whoever gave it, on top of the above.
    pub hash_signature: u32,
    /// Each platform address that it takes from or pays to, beside the two of a plain payment.
    pub address: u32,
    /// Each key that an identity gets or disables.
    pub identity_key: u32,
    /// Each document or token transition of a batch.
    pub batch_member: u32,
    /// Each level of each index entry that a document may have to write. This and the next six only
    /// count as far as they are more than the above, and only a block that knows the contract can
    /// tell.
    pub index_level_written: u32,
    /// Each level of each index entry that may have to go.
    pub index_level_removed: u32,
    /// Each level that a document writes before one that ranks what is below it, for each of those. In
    /// nanoseconds.
    pub write_before_ranking_nanos: u32,
    /// Each reference or role that a document may have to look up.
    pub reference: u32,
    /// Each other contract that a transition may have to load.
    pub contract_loaded: u32,
    /// Each kilobyte of any contract that it has to load, its own included.
    pub contract_loaded_kilobyte: u32,
    /// Each property of its types, if it is stored as definitions.
    pub contract_property_built: u32,
    /// Each property of its types, if it has schemas and that is more than its bytes.
    pub contract_property_parsed: u32,
    /// How long the contracts of a transition may take to load that surely have a place in the cache.
    pub contracts_kept: u32,
    /// Each document that a reference may have to be compared with to find the first one.
    pub candidate_compared: u32,
    /// A thousand steps of checking strings against the patterns of their type. Each byte of them
    /// takes up to one for each state that a pattern compiles to.
    pub pattern_steps: u32,
    /// Each kilobyte that a stored document of a type can hold, each time that a block goes through it.
    pub document_kilobyte: u32,
    /// A hundred elements of lists in such a document, on top of that.
    pub document_elements: u32,
    /// How many times a block goes through a document to change it: it reads and decodes the old one,
    /// and copies, encodes, hashes and writes the new one.
    pub passes_of_a_change: u32,
    /// The same for what is sent, new or in place of an old one. Each value is also checked against the
    /// rules of the type.
    pub passes_of_a_creation: u32,
    /// The same for one that goes.
    pub passes_of_a_deletion: u32,
    /// Each member of a group, whose approval goes with the last one that an action needs.
    pub group_member: u32,
    /// Each epoch that a claim of an evonode may have to read, with all who proposed in it.
    pub claimed_epoch: u32,
    /// Each tree that a document may create in a window that expires, and each entry of such a window
    /// in the queue: what it takes a later block to remove it, with the cleanup of its storage.
    pub expiring_tree: u32,
    /// A document that a transition writes and that expires, and each of its index levels, those that
    /// the draw of a value writes included: what it takes a later block to delete it.
    pub expiring_weight: u32,
    /// Each of those index levels in an index that has a drawn value, on top of that. The creation does
    /// not count writing these, so an order has room for more of them.
    pub expiring_drawn_level: u32,
    /// A transition that registers or changes a contract.
    pub contract: u32,
    /// Each kilobyte of such a one, on top of the above. Its rules may take long to compile, and what
    /// it names has to be looked up.
    pub contract_kilobyte: u32,
    /// Each kilobyte that its types grow by when their references to definitions and roles are written
    /// out.
    pub contract_unpacked_kilobyte: u32,
    /// Each shielded bundle, whose proof has to be verified.
    pub bundle: u32,
    /// Each action of a shielded bundle.
    pub bundle_action: u32,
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
