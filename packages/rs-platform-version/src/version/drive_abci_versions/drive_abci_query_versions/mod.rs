pub mod v0;
pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;

use versioned_feature_core::{FeatureVersion, FeatureVersionBounds, OptionalFeatureVersion};

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryVersions {
    pub max_returned_elements: u16,
    /// Most keys a request answered with every key of an identity is answered with: `getIdentity`
    /// V0, `getIdentityByPublicKeyHash` V0 and `getIdentityByNonUniquePublicKeyHash` V0 and V1,
    /// with and without a proof. An identity that holds more is refused, with an error that names
    /// the requests that select keys. It is no limit on the keys an identity may hold, and no
    /// block reads it.
    ///
    /// `None` at the protocol versions that do not serve those requests: there an answer without
    /// a proof holds the first `IDENTITY_MAX_KEYS` (15,000) keys and a proved one every key.
    ///
    /// What a client accepts in one answer follows from it: the decode budget of an `Identity`
    /// (rs-dpp) is this many times the budget of one key, and an answer of this many of the
    /// largest key, proved or not, is inside the 4 MiB a gRPC client receives by default.
    pub max_whole_identity_keys: Option<u16>,
    pub response_metadata: FeatureVersion,
    pub proofs_query: FeatureVersion,
    pub asset_lock_outpoint_info: FeatureVersionBounds,
    pub document_query: FeatureVersionBounds,
    /// Composite document queries: the `sub_queries` of a `getDocuments` V1 request. `None`
    /// at the protocol versions that nodes of a release without the field can sign: such a
    /// node drops it and proves the plain page instead.
    ///
    /// The SDK reads it to know from which protocol version every node serves composite
    /// queries (`DocumentQuery::required_protocol_version` in `dash-platform-queries`). Nodes
    /// do not read it: a node whose release has the field serves it at every protocol version.
    /// Only whether it is set is read; the number selects nothing.
    pub document_sub_queries: OptionalFeatureVersion,
    /// Chained document queries: the `chained` join of a `getDocuments` V1 request. `None` at
    /// the protocol versions that nodes of a release without the field can sign: such a node
    /// drops it and proves the inner query instead.
    ///
    /// Read by the SDK and not by nodes, as [`Self::document_sub_queries`] is.
    pub chained_document_query: OptionalFeatureVersion,
    pub document_history: FeatureVersionBounds,
    /// `getPrivateDocumentEntries`: a page of the entries of a private document type's store.
    /// Served from protocol version 15, where Drive's private document entry methods are
    /// active; earlier versions answer that the feature is not active.
    pub private_document_entries: FeatureVersionBounds,
    /// Per-helper version slots for internal v1-document-query
    /// routing helpers. Separate from `document_query` (which
    /// versions the wire surface) because the helper output is
    /// consensus-relevant on the query path — adjusting the
    /// `(group_by × where)` routing table is a behavior change a
    /// future protocol version may need to make without re-cutting
    /// the wire shape.
    pub document_query_helpers: DriveAbciDocumentQueryHelperVersions,
    /// Per-helper version slots for the data contract queries. Separate from
    /// `data_contract_based_queries` (which versions the wire surface) because
    /// the helper output is consensus-relevant on the query path: it selects
    /// which state elements a query reads and proves.
    pub data_contract_query_helpers: DriveAbciDataContractQueryHelperVersions,
    pub prefunded_specialized_balances: DriveAbciQueryPrefundedSpecializedBalancesVersions,
    pub identity_based_queries: DriveAbciQueryIdentityVersions,
    pub token_queries: DriveAbciQueryTokenVersions,
    pub validator_queries: DriveAbciQueryValidatorVersions,
    pub data_contract_based_queries: DriveAbciQueryDataContractVersions,
    pub voting_based_queries: DriveAbciQueryVotingVersions,
    pub system: DriveAbciQuerySystemVersions,
    pub group_queries: DriveAbciQueryGroupVersions,
    pub contract_group_queries: DriveAbciQueryContractGroupVersions,
    pub contract_moderation_queries: DriveAbciQueryContractModerationVersions,
    pub address_funds_queries: DriveAbciQueryAddressFundsVersions,
    pub shielded_queries: DriveAbciQueryShieldedVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciDocumentQueryHelperVersions {
    /// Version of the helper that picks the `(group_by × where)`
    /// mode for `SELECT COUNT / SUM / AVG` and enforces the
    /// per-mode `accepts_limit()` contract. See
    /// `drive::query::aggregate_routing::compute_aggregate_mode_and_check_limit`,
    /// which drive-abci's v1 document query handler and the SDK's count,
    /// sum and average views both route through.
    ///
    /// The SDK reads it too, to know from which protocol version every node routes a ranked
    /// aggregate (from 1) and a having-range aggregate (from 2)
    /// (`DocumentQuery::required_protocol_version` in `dash-platform-queries`).
    pub compute_aggregate_mode_and_check_limit: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciDataContractQueryHelperVersions {
    /// Version of the helper that answers `getDataContractsLatestVersions`
    /// when the contracts themselves are not requested.
    ///
    /// * `0`: state holds no contract version items (before protocol
    ///   version 14); the answer is read from the serialized contracts and
    ///   the proof is the multi-contract proof, so it carries the contracts.
    /// * `1`: every contract has a version item beside it (`[64, id, 2] / 64`,
    ///   written from protocol version 14 and backfilled on its first block);
    ///   the answer is read from the item and the proof carries the items,
    ///   four bytes per contract, instead of the contracts.
    pub latest_versions_read: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryPrefundedSpecializedBalancesVersions {
    pub balance: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryTokenVersions {
    pub identity_token_balances: FeatureVersionBounds,
    pub identities_token_balances: FeatureVersionBounds,
    pub identities_token_infos: FeatureVersionBounds,
    pub identity_token_infos: FeatureVersionBounds,
    pub token_statuses: FeatureVersionBounds,
    pub token_total_supply: FeatureVersionBounds,
    pub token_direct_purchase_prices: FeatureVersionBounds,
    pub token_pre_programmed_distributions: FeatureVersionBounds,
    pub token_perpetual_distribution_last_claim: FeatureVersionBounds,
    pub token_contract_info: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryGroupVersions {
    pub group_info: FeatureVersionBounds,
    pub group_infos: FeatureVersionBounds,
    pub group_actions: FeatureVersionBounds,
    pub group_action_signers: FeatureVersionBounds,
}

/// The contract moderation queries: one identity's status on a moderated contract, one page of a
/// contract's banlist or suspension list, and the contract's fee pots.
#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryContractModerationVersions {
    pub contract_moderation_status: FeatureVersionBounds,
    pub contract_moderation_entries: FeatureVersionBounds,
    pub contract_document_removals: FeatureVersionBounds,
    /// A contract's seated moderation team's actions, active or closed, and each one's
    /// approvals
    pub contract_team_actions: FeatureVersionBounds,
    pub contract_team_action_signers: FeatureVersionBounds,
    /// How many moderation actions each member of a contract's seated team signed since the
    /// moderators pot was last paid out
    pub contract_moderation_action_counts: FeatureVersionBounds,
    /// The two fee pots a contract's document action fees collect in
    pub contract_fee_pots: FeatureVersionBounds,
    /// One identity's holding of a contract's fee shares, with the owner fee pot and what was
    /// paid out of it. The Drive reads it serves (`fetch_contract_fee_share_holding`,
    /// `prove_contract_fee_share_holding_state`) are not active before protocol version 16
    pub contract_fee_share_holding: FeatureVersionBounds,
    /// One page of the holders of a contract's fee shares. The Drive reads it serves
    /// (`fetch_contract_fee_share_holders`, `prove_contract_fee_share_holders`) are not active
    /// before protocol version 16
    pub contract_fee_share_holders: FeatureVersionBounds,
    /// One page of the open offers of a contract's fee shares for sale. The Drive reads it
    /// serves (`fetch_contract_fee_share_offers`, `prove_contract_fee_share_offers`) are not
    /// active before protocol version 16
    pub contract_fee_share_offers: FeatureVersionBounds,
}

/// The contract group queries: a group's stored information, one page of its members of one
/// kind, and the groups a contract belongs to.
#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryContractGroupVersions {
    pub contract_group_info: FeatureVersionBounds,
    pub contract_group_members: FeatureVersionBounds,
    pub contract_groups_for_contract: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryAddressFundsVersions {
    pub addresses_infos: FeatureVersionBounds,
    pub address_info: FeatureVersionBounds,
    pub addresses_trunk_state: FeatureVersionBounds,
    pub addresses_branch_state: FeatureVersionBounds,
    pub recent_address_balance_changes: FeatureVersionBounds,
    pub recent_compacted_address_balance_changes: FeatureVersionBounds,
    /// The public keys some P2PQKH addresses have stored (`getAddressesPublicKeys`). The
    /// Drive reads it serves (`fetch_address_public_keys`, `prove_address_public_keys`) are
    /// not active before protocol version 16, which refuses the query there.
    pub addresses_public_keys: FeatureVersionBounds,
    /// The most blocks one `getRecentAddressBalanceChanges` answer holds. The
    /// query handler proves at most this many and the proof verifier checks a
    /// proof against the same value, so a proved answer with fewer blocks is
    /// the end of the recent zone at its height. 100 in every table, the
    /// literal the handler and the verifier used before.
    ///
    /// Do not lower it in a future table without first changing the clients.
    /// The wallet's history pager treats a page shorter than its own version's
    /// cap as exhausted: before lowering this cap, have the SDK report
    /// exhaustion using the limit that verified the proof. SDK address sync
    /// reads Recent in one request: keep the cap large enough for the whole
    /// zone, or paginate Recent before advancing the sync height.
    pub recent_address_balance_changes_max_blocks: u16,
    /// The most compacted ranges one `getRecentCompactedAddressBalanceChanges`
    /// answer holds (kept small to bound the proof size). The query handler
    /// proves at most this many and the proof verifier checks a proof against
    /// the same value, so a proved answer with fewer ranges is the end of the
    /// compacted zone at its height. 25 in every table, the literal the
    /// handler and the verifier used before.
    ///
    /// Do not lower it in a future table without first changing the clients:
    /// the SDK address sync and the wallet's balance history treat a page
    /// shorter than this cap as the end of the query, reading the cap from
    /// their own platform version. Lowering it needs the SDK to report query
    /// exhaustion from the limit used for that proof before the cap changes.
    pub recent_compacted_address_balance_changes_max_ranges: u16,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryIdentityVersions {
    pub identity: FeatureVersionBounds,
    pub identities_contract_keys: FeatureVersionBounds,
    pub keys: FeatureVersionBounds,
    pub identity_nonce: FeatureVersionBounds,
    pub identity_contract_nonce: FeatureVersionBounds,
    pub keys_remaining_budgets: FeatureVersionBounds,
    pub balance: FeatureVersionBounds,
    pub identities_balances: FeatureVersionBounds,
    pub balance_and_revision: FeatureVersionBounds,
    pub identity_by_unique_public_key_hash: FeatureVersionBounds,
    pub identity_by_non_unique_public_key_hash: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryValidatorVersions {
    pub proposed_block_counts_by_evonode_ids: FeatureVersionBounds,
    pub proposed_block_counts_by_range: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryVotingVersions {
    pub vote_polls_by_end_date_query: FeatureVersionBounds,
    pub contested_resource_vote_state: FeatureVersionBounds,
    pub contested_resource_voters_for_identity: FeatureVersionBounds,
    pub contested_resource_identity_vote_status: FeatureVersionBounds,
    pub contested_resources: FeatureVersionBounds,
    /// A yes/no vote poll's status and tallies, by the poll's id. The Drive read it serves
    /// (`fetch_yes_no_vote_poll_state`) is not active before protocol version 15, which refuses
    /// the query there.
    pub yes_no_vote_poll_state: FeatureVersionBounds,
    /// A masternode's answer on a yes/no vote poll, by the poll's id. The Drive reads it serves
    /// (`fetch_identity_yes_no_vote`, `prove_identity_yes_no_vote`) are not active before
    /// protocol version 15, which refuses the query there.
    pub masternode_yes_no_vote: FeatureVersionBounds,
    /// The status of every emergency switch. The Drive reads it serves
    /// (`fetch_emergency_switch_statuses`, `prove_emergency_switch_statuses`) are not active
    /// before protocol version 16, which refuses the query there.
    pub emergency_switches: FeatureVersionBounds,
    /// The evonodes' flips of one emergency switch. The Drive reads it serves
    /// (`fetch_emergency_switch_flips`, `prove_emergency_switch_flips`) are not active before
    /// protocol version 16, which refuses the query there.
    pub emergency_switch_flips: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryDataContractVersions {
    pub data_contract: FeatureVersionBounds,
    pub data_contract_history: FeatureVersionBounds,
    pub data_contracts: FeatureVersionBounds,
    pub data_contracts_by_range: FeatureVersionBounds,
    pub data_contracts_latest_versions: FeatureVersionBounds,
    /// What is stored about a contract with code (`getContractExecution`). The Drive reads it
    /// serves are not active before protocol version 17, which refuses the query there.
    pub contract_execution: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQueryShieldedVersions {
    pub encrypted_notes: FeatureVersionBounds,
    pub anchors: FeatureVersionBounds,
    pub most_recent_anchor: FeatureVersionBounds,
    pub pool_state: FeatureVersionBounds,
    pub notes_count: FeatureVersionBounds,
    pub nullifiers: FeatureVersionBounds,
    /// Maximum number of MMR chunks a single `getShieldedEncryptedNotes`
    /// query may span.
    ///
    /// The wire-level cap on notes returned per query is therefore
    /// `max_query_chunks × (1 << SHIELDED_NOTES_CHUNK_POWER)` — today
    /// `chunk_power = 11` so each chunk holds 2048 notes. `start_index`
    /// must still be chunk-aligned (2048-note boundary); this cap only
    /// controls how many adjacent chunks one proof may cover.
    ///
    /// Expressed in chunks (not raw notes) so the MMR-shape coupling
    /// is explicit and the cap can be bumped independently of the
    /// chunk size. v0 = 1 (legacy single-chunk-per-query behaviour);
    /// v1 = 4 (8192-note responses, ~4× fewer round-trips on a cold
    /// 1M-note sync).
    pub max_query_chunks: u8,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciQuerySystemVersions {
    pub version_upgrade_state: FeatureVersionBounds,
    pub version_upgrade_vote_status: FeatureVersionBounds,
    pub epoch_infos: FeatureVersionBounds,
    pub current_quorums_info: FeatureVersionBounds,
    pub partial_status: FeatureVersionBounds,
    pub path_elements: FeatureVersionBounds,
    pub total_credits_in_platform: FeatureVersionBounds,
    pub finalized_epoch_infos: FeatureVersionBounds,
}
