use crate::changeset::Merge;
use crate::wallet::{PlatformAddressTag, PlatformAddressWallet};
use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use key_wallet::PlatformP2PKHAddress;
use std::collections::{BTreeMap, BTreeSet};

/// Compute the `PlatformAddressBalanceEntry` diff for one sync pass.
pub(crate) fn compute_address_balance_diff(
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    found: &BTreeMap<(PlatformAddressTag, PlatformP2PKHAddress), AddressFunds>,
    absent: &BTreeSet<(PlatformAddressTag, PlatformP2PKHAddress)>,
    absent_as_of_height: u64,
) -> Vec<PlatformAddressBalanceEntry> {
    let mut entries = Vec::new();

    for (&(tag, p2pkh), &funds) in found {
        if let Some(existing) = before.get(&tag) {
            // Skip when unchanged, or when the scanned pin is OLDER than
            // the committed pin — a stale-but-valid proof from a lagging
            // node must not clobber a row a fresher reconcile committed
            // (mirrors `commit_reconciliation`'s height-freshness rule,
            // and `sync_finished`'s scratch merge applies the same guard
            // so memory and disk stay in agreement).
            if existing == &funds || existing.as_of_height > funds.as_of_height {
                continue;
            }
        }
        let (wallet_id, account_index, address_index) = tag;
        entries.push(PlatformAddressBalanceEntry {
            wallet_id,
            account_index,
            address_index,
            address: p2pkh,
            funds,
        });
    }

    for &(tag, p2pkh) in absent {
        if found.contains_key(&(tag, p2pkh)) {
            continue;
        }
        let Some(existing) = before.get(&tag) else {
            continue;
        };
        if existing.balance == 0 && existing.nonce == 0 {
            continue;
        }
        // A stale absence proof must not zero a row pinned by a fresher
        // proof or transition reconcile: on a lagging node an address
        // funded seconds ago legitimately does not exist yet at the scan
        // checkpoint, but the committed row is newer truth.
        if existing.as_of_height > absent_as_of_height {
            continue;
        }
        let (wallet_id, account_index, address_index) = tag;
        entries.push(PlatformAddressBalanceEntry {
            wallet_id,
            account_index,
            address_index,
            address: p2pkh,
            funds: AddressFunds {
                balance: 0,
                nonce: 0,
                as_of_height: absent_as_of_height,
            },
        });
    }

    entries
}

impl PlatformAddressWallet {
    /// Sync platform address balances across every platform payment
    /// account on the wallet in a single trunk/branch/compact scan.
    pub async fn sync_balances(
        &self,
        config: Option<AddressSyncConfig>,
    ) -> Result<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>, PlatformWalletError>
    {
        let mut guard = self.provider.write().await;
        let provider = guard.as_mut().ok_or_else(|| {
            PlatformWalletError::AddressSync(
                "Platform address provider not initialized — call initialize() first".into(),
            )
        })?;

        let last_sync_timestamp = provider.last_sync_timestamp();
        provider.prepare_for_sync().await?;

        let before: BTreeMap<PlatformAddressTag, AddressFunds> =
            AddressProvider::current_balances(&*provider)
                .map(|(tag, _p2pkh, funds)| (tag, funds))
                .collect();

        let result = self
            .core()
            .sdk
            .sync_address_balances(&mut *provider, config, last_sync_timestamp)
            .await?;

        let mut cs = PlatformAddressChangeSet {
            addresses: compute_address_balance_diff(
                &before,
                &result.found,
                &result.absent,
                result.checkpoint_height,
            ),
            ..Default::default()
        };
        if result.new_sync_height > 0 {
            cs.sync_height = Some(result.new_sync_height);
        }
        if result.new_sync_timestamp > 0 {
            cs.sync_timestamp = Some(result.new_sync_timestamp);
        }
        if result.last_known_recent_block > 0 {
            cs.last_known_recent_block = Some(result.last_known_recent_block);
        }

        provider.update_sync_state(&result);

        if !cs.is_empty() {
            if let Err(e) = self.asset_locks.persister.store(cs.into()) {
                tracing::error!("Failed to persist address sync changeset: {}", e);
            }
        }
        drop(guard);

        Ok(result)
    }
}

#[cfg(test)]
mod tests;
