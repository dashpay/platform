use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use dpp::address_funds::PlatformAddress;
use key_wallet::PlatformP2PKHAddress;

use super::p2pqkh::book::P2pqkhPass;
use super::p2pqkh::scan::{config_for, split, ScanProvider, ScanTag};
use super::provider::PlatformPaymentAddressProvider;
use super::{is_height_at_least_as_fresh, is_zero_funds};
use crate::changeset::Merge;
use crate::wallet::{PlatformAddressTag, PlatformAddressWallet};
use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, PlatformWalletError};

/// Compute the persistence diff for one sync pass:
/// 1. Found entries that differ from `before` and are not older than the committed height pin.
/// 2. Absent entries (not also re-found during catch-up) that previously carried non-zero funds
///    and whose height pin is not newer than `absent_as_of_height` (emitted as zeroed entries).
pub(crate) fn compute_address_balance_diff(
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    found: &BTreeMap<(PlatformAddressTag, PlatformP2PKHAddress), AddressFunds>,
    absent: &BTreeSet<(PlatformAddressTag, PlatformP2PKHAddress)>,
    absent_as_of_height: u64,
) -> Vec<PlatformAddressBalanceEntry> {
    let mut entries = Vec::new();

    for (&(tag, p2pkh), &funds) in found {
        let existing = before.get(&tag);
        if existing == Some(&funds) || !is_height_at_least_as_fresh(existing, funds.as_of_height) {
            continue;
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
        if is_zero_funds(*existing)
            || !is_height_at_least_as_fresh(Some(existing), absent_as_of_height)
        {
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
    /// Sync platform address balances across every platform payment account (both `P2pkh` and
    /// `P2pqkh` addresses) in one combined scan/incremental pass, returning the `P2pkh` result.
    ///
    /// Fails with [`PlatformWalletError::WalletNotFound`] if the wallet was removed mid-pass.
    pub async fn sync_balances(
        &self,
        config: Option<AddressSyncConfig>,
    ) -> Result<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>, PlatformWalletError>
    {
        self.run_pass(config, async |provider, config, last_sync_timestamp| {
            self.sdk
                .sync_address_balances(provider, config, last_sync_timestamp)
                .await
        })
        .await
    }

    /// [`Self::sync_balances`] parameterized by the pass runner (substituted in model tests).
    pub(crate) async fn run_pass(
        &self,
        config: Option<AddressSyncConfig>,
        pass: impl AsyncFnOnce(
            &mut ScanProvider<'_>,
            Option<AddressSyncConfig>,
            Option<u64>,
        )
            -> Result<AddressSyncResult<ScanTag, PlatformAddress>, dash_sdk::Error>,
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

        let p2pqkh = self.p2pqkh_book().clone();
        let began_at = p2pqkh.brought_in();
        let config = config_for(config, &p2pqkh, provider.last_sync_height());
        let mut both = ScanProvider::new(provider, p2pqkh);
        let result = pass(&mut both, config, last_sync_timestamp).await?;
        let (result, mut p2pqkh) = split(result);
        p2pqkh.began_at = began_at;

        self.finish_pass(provider, &before, &result, &p2pqkh)
            .await?;
        drop(guard);
        Ok(result)
    }

    /// Commit and persist the outcome of a completed sync pass while holding the provider lock.
    pub(crate) async fn finish_pass(
        &self,
        provider: &mut PlatformPaymentAddressProvider,
        before: &BTreeMap<PlatformAddressTag, AddressFunds>,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
        p2pqkh: &P2pqkhPass,
    ) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        if !self.is_registered(&wm) {
            return Err(PlatformWalletError::WalletNotFound(format!(
                "{}: removed while its platform address sync ran; nothing was stored",
                hex::encode(self.wallet_id)
            )));
        }

        let mut cs = PlatformAddressChangeSet {
            addresses: compute_address_balance_diff(
                before,
                &result.found,
                &result.absent,
                result.checkpoint_height,
            ),
            ..Default::default()
        };
        // Persist the cursor whole whenever the pass did work (`new_sync_height > 0`).
        if result.new_sync_height > 0 {
            cs.sync_height = Some(result.new_sync_height);
            cs.sync_timestamp = Some(result.new_sync_timestamp);
            cs.last_known_recent_block = Some(result.last_known_recent_block);
            provider.update_sync_state(result);
        }

        let recorded = self.p2pqkh_book_mut().apply_pass(self.wallet_id, p2pqkh);
        cs.p2pqkh_addresses = self.with_rows_awaiting_storage(recorded);

        if !cs.is_empty() {
            let rows: Vec<_> = cs.p2pqkh_addresses.iter().map(|entry| entry.hash).collect();
            match self.store_registered(&wm, |persister| persister.store(cs.into())) {
                Ok(Ok(())) => {
                    let mut awaiting = self.p2pqkh_unstored();
                    for hash in &rows {
                        awaiting.remove(hash);
                    }
                }
                Ok(Err(e)) => {
                    tracing::error!("Failed to persist address sync changeset: {}", e);
                    self.await_storage_of(rows);
                }
                Err(_) => {}
            }
        }
        drop(wm);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::platform_addresses::test_harness::{funds, funds_at, p2pkh_raw};
    use crate::wallet::platform_wallet::WalletId;

    const WALLET: WalletId = [7u8; 32];

    fn tag(index: u32) -> PlatformAddressTag {
        (WALLET, 0, index)
    }

    #[test]
    fn absent_diff_handles_funded_nonzero_nonce_empty_and_unknown() {
        let cases: &[(&str, Option<AddressFunds>, bool)] = &[
            ("previously funded", Some(funds(294_627_247_940, 5)), true),
            ("never funded", None, false),
            ("zero balance nonzero nonce", Some(funds(0, 9)), true),
            ("already default zero", Some(funds(0, 0)), false),
        ];
        for &(label, before_funds, expect_zero) in cases {
            let before = before_funds
                .map(|f| BTreeMap::from([(tag(0), f)]))
                .unwrap_or_default();
            let absent = BTreeSet::from([(tag(0), p2pkh_raw(1))]);
            let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 0);
            if expect_zero {
                assert_eq!(entries.len(), 1, "{label}");
                assert_eq!(entries[0].address, p2pkh_raw(1));
                assert_eq!(entries[0].funds, funds(0, 0));
            } else {
                assert!(entries.is_empty(), "{label}");
            }
        }
    }

    #[test]
    fn found_changed_unchanged_overlap_and_combined_diff() {
        let before = BTreeMap::from([
            (tag(0), funds(100, 1)),
            (tag(1), funds(200, 2)),
            (tag(2), funds(999, 3)),
        ]);
        let found = BTreeMap::from([
            ((tag(0), p2pkh_raw(10)), funds(250, 2)), // changed + also in absent (find wins)
            ((tag(1), p2pkh_raw(20)), funds(200, 2)), // unchanged (skipped)
        ]);
        let absent = BTreeSet::from([
            (tag(0), p2pkh_raw(10)), // re-found at tip
            (tag(2), p2pkh_raw(30)), // genuinely absent
        ]);

        let mut entries = compute_address_balance_diff(&before, &found, &absent, 0);
        entries.sort_by_key(|e| e.address_index);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].address_index, entries[0].funds),
            (0, funds(250, 2))
        );
        assert_eq!(
            (
                entries[1].address_index,
                entries[1].address,
                entries[1].funds
            ),
            (2, p2pkh_raw(30), funds(0, 0))
        );
    }

    #[test]
    fn stale_height_pins_do_not_clobber_fresher_rows() {
        let before = BTreeMap::from([(tag(0), funds_at(9_985_071_720, 0, 379_731))]);
        let p = p2pkh_raw(0);

        // Lagging found and lagging absent both ignored.
        let stale_found = BTreeMap::from([((tag(0), p), funds_at(0, 0, 379_728))]);
        assert!(
            compute_address_balance_diff(&before, &stale_found, &BTreeSet::new(), 379_728)
                .is_empty()
        );
        let absent = BTreeSet::from([(tag(0), p)]);
        assert!(
            compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_728).is_empty()
        );

        // Newer found emits.
        let fresh_found = BTreeMap::from([((tag(0), p), funds_at(5, 1, 379_740))]);
        let entries =
            compute_address_balance_diff(&before, &fresh_found, &BTreeSet::new(), 379_740);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].funds, funds_at(5, 1, 379_740));

        // Checkpoint at/after pin zeroes absent row.
        let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_731);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].funds, funds_at(0, 0, 379_731));
    }
}
