use crate::changeset::Merge;
use crate::wallet::{PlatformAddressTag, PlatformAddressWallet};
use crate::WalletResult;

use super::p2pqkh::book::{P2pqkhAddressBook, P2pqkhPass};
use super::p2pqkh::scan::{config_for, split, ScanProvider, ScanTag};
use super::provider::PlatformPaymentAddressProvider;
use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use dpp::address_funds::PlatformAddress;
use key_wallet::PlatformP2PKHAddress;
use std::collections::{BTreeMap, BTreeSet};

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
    ///
    /// The pass covers the wallet's `P2pqkh` addresses too: the ones it holds when the pass begins,
    /// on a network that has the address type. The network's protocol version alone decides that,
    /// not [`p2pqkh_addresses_active`](Self::p2pqkh_addresses_active), which is `false` for an SDK
    /// pinned below the version too. While the network does not have the type the pass is the one
    /// of a wallet without such addresses, and the first pass after it does scans the tree for
    /// them. A wallet that holds any asks the network's protocol version before a pass when
    /// nothing shows it yet, and the pass fails when that question does.
    ///
    /// While a search looks for addresses of key types the wallet does not hold
    /// (`PlatformAddressSyncManager::discover_p2pqkh_addresses`), the pass covers those too.
    ///
    /// What the pass learns of them is recorded in their address book when the pass ends
    /// ([`p2pqkh_addresses`](Self::p2pqkh_addresses)), and stored in the same write as the `P2pkh`
    /// rows and the cursor. The result returned here lists `P2pkh` addresses only. Its cursor is
    /// the one cursor of the pass, so `new_sync_timestamp` can be zero (the next pass has to scan
    /// again) while `unresolved` is empty: the address the scan could not resolve was a `P2pqkh`
    /// one.
    ///
    /// A pass follows balance changes only when the states of the `P2pqkh` addresses are current up
    /// to the cursor it starts at, and only a pass of this session that ended well and resolved
    /// every address it was asked for makes them so. Otherwise the pass scans the tree, whatever
    /// the configuration says: the first pass after every start, and the pass after an address was
    /// derived, the wallet took a stored or replayed state (one later than what it held), a proof
    /// older than the cursor gave an address its first state, a pass could not resolve an address,
    /// the cursor was replaced, or a reset. Loading or replaying what the wallet already holds
    /// changes nothing; a host that wants a scan whatever the wallet holds sets `force_full_scan`.
    /// A wallet without `P2pqkh` addresses syncs as it did. A pass cannot derive further `P2pqkh`
    /// addresses, which takes the seed: after a pass that found one used,
    /// [`p2pqkh_addresses_to_derive`](Self::p2pqkh_addresses_to_derive) says how many the wallet
    /// lacks, and `PlatformAddressSyncManager::discover_p2pqkh_addresses` derives them and runs
    /// further passes until none is lacking.
    ///
    /// The unified provider presents pending addresses from every account at once, so the SDK
    /// performs one combined sync instead of N per-account syncs. This is the "BLAST sync" path:
    /// fewer network round trips, one GroveDB proof covering all addresses.
    ///
    /// The change-set is computed as a diff around the SDK call — snapshot the provider's known
    /// balances before, iterate `result.found` after, emit entries whose funds differ (or are new).
    /// `result.found` carries the full `(tag, p2pkh)` identity the SDK used, so we don't need a
    /// second snapshot.
    ///
    /// # Errors
    ///
    /// Besides the SDK's errors: [`PlatformWalletError::WalletNotFound`] when the wallet was
    /// removed while the pass ran. A pass keeps its wallet's handle across its network requests,
    /// and a wallet can be registered again under the same id meanwhile; nothing of such a pass is
    /// written to a managed account or stored.
    pub async fn sync_balances(
        &self,
        config: Option<AddressSyncConfig>,
    ) -> WalletResult<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>> {
        self.run_pass(config, async |provider, config, last_sync_timestamp| {
            self.sdk
                .sync_address_balances(provider, config, last_sync_timestamp)
                .await
        })
        .await
    }

    pub(crate) async fn run_pass(
        &self,
        config: Option<AddressSyncConfig>,
        pass: impl AsyncFnOnce(
            &mut ScanProvider<'_>,
            Option<AddressSyncConfig>,
            Option<u64>,
        )
            -> Result<AddressSyncResult<ScanTag, PlatformAddress>, dash_sdk::Error>,
    ) -> WalletResult<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>> {
        // The wallet's `P2pqkh` addresses join the pass only on a network that
        // has the address type (`p2pqkh_addresses_on_network`). Until then
        // they are dormant, and the pass is the one a wallet without them
        // makes: a node of such a network refuses a query that names one.
        // It is the network's version that decides, not what this SDK can
        // build: an SDK pinned below the version still reads what the
        // network holds at its addresses. Asked before the provider lock is
        // taken, as it may ask the network, and only of a wallet that holds
        // such an address, so a wallet without any asks nothing more than it
        // did. A question that fails fails the pass: it is not taken as a
        // network without the type.
        //
        // A book that was empty here stays out of the pass as well: an
        // address derived between this and the copy below was not asked
        // about, and the next pass asks.
        let holds_p2pqkh_addresses = !self.p2pqkh_book().is_empty();
        let p2pqkh_joins = holds_p2pqkh_addresses && self.p2pqkh_addresses_on_network().await?;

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

        // The generation is read under the guard the copy is made under, so a state that comes
        // into the book after the copy is one the pass is known not to have covered.
        let (p2pqkh, began_at) = {
            let book = self.p2pqkh_book();
            let began_at = book.brought_in();
            let joining = if p2pqkh_joins {
                book.for_a_pass()
            } else {
                P2pqkhAddressBook::default()
            };
            (joining, began_at)
        };
        let config = config_for(config, &p2pqkh, provider.last_sync_height());
        let mut both = ScanProvider::new(provider, p2pqkh);
        let result = pass(&mut both, config, last_sync_timestamp).await?;
        let (result, mut p2pqkh) = split(result);
        p2pqkh.began_at = began_at;
        // A pass that left the wallet's `P2pqkh` addresses out learned nothing
        // of them, so it does not leave their states current up to its
        // cursor (`P2pqkhAddressBook::is_current_up_to`): the first pass
        // they join scans the tree for them.
        if !p2pqkh_joins {
            p2pqkh.complete = false;
        }

        self.finish_pass(provider, &before, &result, &p2pqkh)
            .await?;
        drop(guard);

        Ok(result)
    }

    /// What `sync_balances` does once the SDK has returned `result` for a pass that succeeded:
    /// checks that the wallet is still the one the pass was started for, takes the pass's cursor,
    /// and stores the rows that changed against `before`, the balances `provider` held before the
    /// pass.
    ///
    /// The caller holds the provider write lock from before `before` was
    /// read until this returns.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] when the wallet was removed
    /// while the pass ran, whether or not a wallet is registered under its
    /// id again. Nothing of the pass is stored then.
    pub(crate) async fn finish_pass(
        &self,
        provider: &mut PlatformPaymentAddressProvider,
        before: &BTreeMap<PlatformAddressTag, AddressFunds>,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
        p2pqkh: &P2pqkhPass,
    ) -> WalletResult<()> {
        let state = self.ledger.read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(format!(
                "{}: removed while its platform address sync ran; nothing was stored",
                hex::encode(self.wallet_id)
            ))
        })?;

        let mut cs = PlatformAddressChangeSet {
            addresses: compute_address_balance_diff(
                before,
                &result.found,
                &result.absent,
                result.checkpoint_height,
            ),
            ..Default::default()
        };
        if result.new_sync_height > 0 {
            cs.sync_height = Some(result.new_sync_height);
            cs.sync_timestamp = Some(result.new_sync_timestamp);
            cs.last_known_recent_block = Some(result.last_known_recent_block);
            provider.update_sync_state(result);
        }

        let (recorded, newly_held) = {
            let mut book = self.p2pqkh_book_mut();
            let newly_held = book.settle_looks(p2pqkh);
            let mut recorded = book.apply_pass(self.wallet_id, p2pqkh);
            // No row of theirs is stored yet, so one is written for each address, also for one
            // the pass left without an answer.
            recorded.retain(|entry| !newly_held.contains(&entry.slot.branch));
            let rows = book.entries(self.wallet_id).into_iter();
            recorded.extend(rows.filter(|row| newly_held.contains(&row.slot.branch)));
            (recorded, newly_held)
        };
        cs.p2pqkh_addresses = self.with_rows_awaiting_storage(recorded);

        if !cs.is_empty() {
            let rows: Vec<_> = cs.p2pqkh_addresses.iter().map(|entry| entry.hash).collect();
            match self.store_registered(&state, |persister| persister.store_or_owe(cs.into())) {
                Ok(Ok(())) => {
                    let mut awaiting = self.p2pqkh_unstored();
                    for hash in &rows {
                        awaiting.remove(hash);
                    }
                }
                Ok(Err(e)) => {
                    tracing::error!("Failed to persist address sync changeset: {}", e);
                    self.p2pqkh_book_mut().look_again(&newly_held);
                    let book = self.p2pqkh_book();
                    let held = rows.into_iter().filter(|hash| book.slot_of(hash).is_some());
                    self.await_storage_of(held);
                }
                Err(_) => {}
            }
        }
        drop(state);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
