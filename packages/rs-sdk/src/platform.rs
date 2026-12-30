//! Platform DAPI requests.

// TODO: dash-platform-sdk should define a proper user-facing API hiding transport and serialization
// details, however we don't have any data model yet, so for now it will re-export proto
// generated types. Later these re-exports could be swapped with actual dash-platform-sdk's requests
// and while it will change the substance, the API structure will remain the same.

#[cfg(feature = "core_key_wallet")]
pub mod address_keys;
pub mod address_public_keys;
pub mod address_sync;
pub mod asset_lock_outpoint_info;
pub mod block_info_from_metadata;
pub mod blocks;
pub mod contract_fee_pots;
pub mod contract_fee_shares;
pub mod contract_groups;
pub mod contract_moderation;
pub mod dashpay;
pub mod data_contracts_by_range;
pub mod data_contracts_latest_versions;
pub mod decision_proposals;
mod delegate;
pub mod document_history;
pub mod documents;
pub mod dpns_usernames;
pub mod emergency_switches;
pub mod encrypted_for;
mod fetch;
pub mod fetch_current_no_parameters;
mod fetch_many;
mod fetch_unproved;
pub mod filtered_identity_keys;
pub mod group_actions;
pub mod identities_contract_keys_query;
pub mod identity_keys;
pub mod identity_keys_remaining_budgets;
pub mod identity_withdrawals;
#[cfg(feature = "key-exchange-contract")]
pub mod key_exchange;
pub mod moderation_charters;
pub mod private_document_entries;
#[cfg(test)]
mod private_document_envelope_tests;
pub mod private_document_exchange;
pub mod private_document_scan;
pub mod private_document_seal;
pub mod proved_identity;
pub mod query;
pub mod query_settings;
pub mod readable;
#[cfg(feature = "shielded")]
pub mod shielded;
pub mod smart_contracts;
mod stored_contract;
pub mod subscriptions;
mod system_data_contract;
pub mod tokens;
pub mod transition;
pub mod trunk_branch_sync;
pub mod types;
pub mod yes_no_vote_polls;

pub use dapi_grpc::platform::v0 as proto;
#[cfg(feature = "mocks")]
pub use dash_context_provider::MockContextProvider;
pub use dash_context_provider::{ContextProvider, QuorumKeyFuture, QuorumKeySource};
pub use documents::chained_document_query::ChainedDocumentQuery;
pub use documents::composite_document_query::{
    CompositeBinding, CompositeBindingSource, CompositeSubQuery, CompositeSubQueryKind,
};
pub use documents::document_history_query::DocumentHistoryQuery;
pub use documents::document_query::DocumentQuery;
/// Sdk-bound constructors for [`DocumentQuery`]. Must be in scope to call
/// [`DocumentQuery::new_with_data_contract_id`], which fetches the contract.
pub use documents::DocumentQuerySdk;
pub use dpp::{
    self as dpp,
    document::Document,
    prelude::{DataContract, Identifier, Identity, IdentityPublicKey, Revision},
};
pub use drive::query::DriveDocumentQuery;
pub use drive_proof_verifier::{ChainedDocuments, CompositeDocuments, CompositeSubQueryResult};
pub use rs_dapi_client as dapi;
pub use {
    fetch::Fetch,
    fetch_many::FetchMany,
    fetch_unproved::FetchUnproved,
    query::{
        IdentityKeysQuery, LimitQuery, ProposerBlockCountByIdsQuery, ProtocolRequirement, Query,
        QueryStartInfo, RecentAddressBalanceChangesQuery,
        RecentCompactedAddressBalanceChangesQuery, WireQuery, DEFAULT_EPOCH_QUERY_LIMIT,
    },
    query_settings::QuerySettings,
};
