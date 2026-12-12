use crate::changeset::Merge;
use crate::wallet::{PlatformAddressTag, PlatformAddressWallet};
use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use key_wallet::PlatformP2PKHAddress;
use std::collections::{BTreeMap, BTreeSet};

/// Compute the `PlatformAddressBalanceEntry` diff for one sync pass.
///
/// Pure function over the three inputs that drive a BLAST diff so it can
/// be unit-tested without an `Sdk` or network:
///
/// * `before` — the provider's known balances keyed by the SDK `Tag`,
///   snapshotted *before* the sync call.
/// * `found` — `result.found`: addresses proven present this pass, with
///   their fresh funds.
/// * `absent` — `result.absent`: addresses proven absent this pass.
///
/// Two kinds of entries are emitted:
///
/// 1. **Found-and-changed.** For each `(tag, p2pkh)` in `found` whose
///    funds differ from the pre-sync snapshot, emit an entry carrying the
///    new funds. Unchanged found entries are skipped (no-op persist).
/// 2. **Absent-but-previously-funded.** For each `(tag, p2pkh)` in
///    `absent` that the snapshot tracked with non-default funds (balance
///    or nonce non-zero), emit a **zeroed** entry (balance 0, nonce 0).
///    A proven-absent address has no balance and no nonce in state, so
///    resetting both is correct — without this the persister never learns
///    the cached balance went away after a chain reset, and the stale
///    value lingers as an identity-creation funding source.
///
/// `found` and `absent` are NOT guaranteed disjoint: the SDK's full
/// scan can prove an address absent at the trunk/branch checkpoint and
/// then re-find it during incremental catch-up (a credit op between
/// checkpoint and tip inserts into `found` without removing the earlier
/// absent proof). The catch-up find reflects the chain tip, so it wins —
/// the zero-emission loop skips any address that is also in `found`.
pub(crate) fn compute_address_balance_diff(
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    found: &BTreeMap<(PlatformAddressTag, PlatformP2PKHAddress), AddressFunds>,
    absent: &BTreeSet<(PlatformAddressTag, PlatformP2PKHAddress)>,
    absent_as_of_height: u64,
) -> Vec<PlatformAddressBalanceEntry> {
    let mut entries = Vec::new();

    // 1. Found-and-changed.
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

    // 2. Absent-but-previously-funded — zero out cached balances that the
    //    new chain no longer knows about.
    for &(tag, p2pkh) in absent {
        // Absent at the checkpoint but re-found during incremental
        // catch-up — the find is newer (tip), so never zero it.
        if found.contains_key(&(tag, p2pkh)) {
            continue;
        }
        // Only emit when we actually had non-default cached funds for the
        // address. An address that was already empty (or never cached)
        // doesn't need a zeroing write.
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
            // Absent in state ⇒ no balance and no nonce. Reset both. The
            // absence was proven by the tree scan, so the zero is pinned
            // at the scan's checkpoint height (`absent_as_of_height`) —
            // a later re-credit carries a higher pin and wins.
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
    ///
    /// The unified provider presents pending addresses from every
    /// account at once, so the SDK performs one combined sync instead
    /// of N per-account syncs. This is the "BLAST sync" path: fewer
    /// network round trips, one GroveDB proof covering all addresses.
    ///
    /// The change-set is computed as a diff around the SDK call —
    /// snapshot the provider's known balances before, iterate
    /// `result.found` after, emit entries whose funds differ (or are
    /// new). `result.found` carries the full `(tag, p2pkh)` identity
    /// the SDK used, so we don't need a second snapshot.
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

        // Snapshot pre-sync balances keyed by the SDK's `Tag`. That
        // same tag is what `result.found` will be keyed on, so the
        // diff is a direct `before.get(&tag) != Some(&funds)` check.
        let before: BTreeMap<PlatformAddressTag, AddressFunds> =
            AddressProvider::current_balances(&*provider)
                .map(|(tag, _p2pkh, funds)| (tag, funds))
                .collect();

        let result = self
            .core()
            .sdk
            .sync_address_balances(&mut *provider, config, last_sync_timestamp)
            .await?;

        // Found-and-changed entries plus zeroing entries for addresses
        // proven absent this pass that previously carried cached funds.
        // The latter is what zeroes a stale balance after a chain reset.
        let mut cs = PlatformAddressChangeSet {
            addresses: compute_address_balance_diff(
                &before,
                &result.found,
                &result.absent,
                // Absence is only ever proven by the trunk/branch scan,
                // so its checkpoint height pins the zeroing entries.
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

        // Persist BEFORE releasing the provider lock. The reconciliation
        // seam (`reconcile_address_infos`) serializes on this lock and
        // persists its proof-attested entries while holding it too, so
        // both writers' stores are totally ordered by the lock: whichever
        // commits its seed later also lands on disk later, and an older
        // diff can never overwrite a fresher row.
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
