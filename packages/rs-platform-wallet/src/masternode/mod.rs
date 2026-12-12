//! Masternodes / evonodes as the wallet layer sees them.

pub mod key_candidates;
pub mod list;
pub mod locator;
pub mod record;
mod special_tx;
#[cfg(test)]
pub(super) mod test_fixtures;
pub mod tracked;
pub mod update_registrar;
pub mod update_service;

use crate::changeset::PlatformWalletPersistence;
use crate::manager::PlatformWalletManager;
use crate::wallet::platform_wallet::WalletId;
pub use key_candidates::{
    live_provider_key_candidates_blocking, provider_key_candidates, ProviderKeyCandidate,
    MAX_PROVIDER_KEY_CANDIDATES,
};
pub use list::{
    find_in_summaries, CurrentMasternodeList, MasternodeListQuery, MasternodeListSummary,
};
pub use locator::{
    locate_in_summaries, parse_locator_input, parse_secret_for_role, verify_masternode_key,
    verify_masternode_key_id, verify_masternode_key_text, KeyVerification, LocateOptions,
    LocatorMatchKind, LocatorParseError, LocatorSecret, MasternodeKeyReference, MasternodeKeyRole,
    MasternodeLocateError, MasternodeLocateMatch, MasternodeLocateResult, MasternodeLocator,
    MasternodeLocatorInput, ParsedLocatorInput, PlatformLookup,
};
pub use record::{
    aggregate_masternodes, provider_payload_fields, ListMembership, MasternodeRecord,
    MasternodeSource, MasternodeStatus, ProviderPayloadFields,
};
use std::collections::HashMap;
pub use tracked::{
    capabilities_for_roles, snapshot_from_json, snapshot_to_json, MasternodeCapabilities,
    PlatformKeySnapshot, RegistrationDetails, TrackedMasternode, TrackedMasternodeSnapshot,
};
pub use update_registrar::{
    execute_masternode_update_registrar, prepare_masternode_update_registrar,
    MasternodeUpdateRegistrarParams, OwnerSecret,
};
pub use update_service::{
    broadcast_special_transaction_guarded, execute_masternode_update_service,
    execute_masternode_update_service_with_values, prepare_masternode_update_service,
    prepare_masternode_update_service_with_values, MasternodeUpdateServiceParams,
    UpdateServiceValues,
};

/// A wallet's masternodes plus the network they belong to.
#[derive(Debug, Clone)]
pub struct WalletMasternodes {
    pub network: dashcore::Network,
    pub records: Vec<MasternodeRecord>,
}

impl WalletMasternodes {
    /// The record for `pro_tx_hash` (wire order), if this wallet has one.
    pub fn find(&self, pro_tx_hash: &[u8; 32]) -> Option<&MasternodeRecord> {
        self.records
            .iter()
            .find(|mn| &mn.pro_tx_hash == pro_tx_hash)
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// List a wallet's masternodes with DML status and derive-and-compare operator /
    /// platform-node key ownership. Blocking.
    pub fn wallet_masternodes_blocking(&self, wallet_id: &WalletId) -> Option<WalletMasternodes> {
        let (network, txs, dml, operator_index, platform_index) =
            self.provider_masternode_txs_blocking(wallet_id)?;
        let membership = |pro_tx_hash: &[u8; 32]| match &dml {
            None => ListMembership::ListUnavailable,
            Some(map) => match map.get(pro_tx_hash) {
                Some(true) => ListMembership::ValidEntry,
                Some(false) => ListMembership::InvalidEntry,
                None => ListMembership::Absent,
            },
        };
        let mut records =
            aggregate_masternodes(txs.iter().map(|(h, p, tx)| (*h, *p, tx)), membership);
        let platform_ownership_checked = !platform_index.is_empty();
        for (idx, mn) in records.iter_mut().enumerate() {
            mn.order_index = idx as u32;
            mn.source = MasternodeSource::Wallet;
            mn.operator_key_index = mn
                .operator_public_key
                .and_then(|k| operator_index.get(&k).copied());
            mn.platform_key_index = mn
                .platform_node_id
                .and_then(|id| platform_index.get(&id).copied());
            mn.platform_ownership_checked = platform_ownership_checked;
        }
        Some(WalletMasternodes { network, records })
    }

    /// Map of wire-order proTxHash -> `WalletId` across every loaded wallet. Blocking.
    pub fn wallet_masternode_index_blocking(&self) -> HashMap<[u8; 32], WalletId> {
        let mut index = HashMap::new();
        for wallet_id in self.list_wallet_ids_blocking() {
            if let Some(masternodes) = self.wallet_masternodes_blocking(&wallet_id) {
                for record in masternodes.records {
                    index.entry(record.pro_tx_hash).or_insert(wallet_id);
                }
            }
        }
        index
    }

    /// Snapshot SPV, SDK, network, wallet index, and tracked set into a `Send + Sync` locator.
    pub fn masternode_locator_blocking(&self) -> MasternodeLocator {
        MasternodeLocator {
            spv: self.spv_arc(),
            sdk: self.sdk_arc(),
            network: self.sdk().network,
            in_wallet: self.wallet_masternode_index_blocking(),
            tracked: self.tracked_masternode_hashes(),
        }
    }

    /// Merged key references for `pro_tx_hash` (wire order) from DML, wallets, and tracked rows.
    pub fn masternode_key_reference_blocking(
        &self,
        pro_tx_hash: &[u8; 32],
    ) -> Option<MasternodeKeyReference> {
        let from_list = self
            .spv()
            .masternode_list_summaries_blocking()
            .and_then(|summaries| {
                summaries
                    .iter()
                    .find(|s| &s.pro_tx_hash == pro_tx_hash)
                    .map(MasternodeKeyReference::from_summary)
            });
        let from_wallet = self
            .list_wallet_ids_blocking()
            .into_iter()
            .find_map(|wallet_id| {
                self.wallet_masternodes_blocking(&wallet_id)?
                    .find(pro_tx_hash)
                    .map(MasternodeKeyReference::from_record)
            });
        let from_tracked = self
            .tracked_masternode(pro_tx_hash)
            .map(|tracked| tracked.key_reference());
        [from_list, from_wallet, from_tracked]
            .into_iter()
            .flatten()
            .reduce(|merged, next| merged.merged_with(&next))
    }
}
