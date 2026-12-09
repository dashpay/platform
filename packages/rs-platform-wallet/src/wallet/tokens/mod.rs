//! Read-only token queries: group-action discovery and event history.
//!
//! Per-(identity, token) balance bookkeeping lives on
//! [`crate::manager::identity_sync::IdentitySyncManager`] — there is
//! no `TokenWallet` anymore. Token *actions* (transfer / mint / burn
//! / freeze / unfreeze / claim / purchase / set-price / pause /
//! resume / destroy-frozen-funds / update-config) live on
//! [`IdentityWallet`](crate::wallet::identity::network::IdentityWallet)
//! since they're identity-as-actor operations.
//!
//! What stays in this module is the read-only surface (free functions
//! taking `&Sdk`): group-action discovery and a token's event history.

mod group_queries;
mod history;

pub use group_queries::{
    group_action_signers_external, pending_group_actions_external, GroupActionEntry,
    GroupActionParams, GroupActionSignerEntry,
};
pub use history::{
    token_config_update_history, token_emergency_action_history, token_history_by_date,
    token_history_by_identity, TokenHistoryEntry, TokenHistoryKind, TokenHistoryPage,
    TokenHistoryRole, TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION,
};
