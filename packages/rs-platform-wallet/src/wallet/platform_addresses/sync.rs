use crate::changeset::Merge;
use crate::wallet::{PlatformAddressTag, PlatformAddressWallet};

use super::provider::PlatformPaymentAddressProvider;
use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use key_wallet::PlatformP2PKHAddress;
use std::collections::{BTreeMap, BTreeSet};

/// What one sync pass says of one address, kept because the wallet holds
/// nothing attested at a later block for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AcceptedPassBalance {
    /// The address and the funds the pass attests for it. For an address
    /// proven absent: no balance and no nonce, pinned at the scan's
    /// checkpoint.
    pub(crate) entry: PlatformAddressBalanceEntry,
    /// Whether the pass proved the address absent from Platform's state,
    /// as opposed to finding it there.
    pub(crate) proven_absent: bool,
    /// Whether it differs from what the wallet held before the pass. Only
    /// then is it written to the store.
    pub(crate) changed: bool,
}

/// Decides, for every address a sync pass speaks for, whether the wallet
/// takes what the pass says. This is the one place that decision is made:
/// the provider's seed
/// ([`PlatformPaymentAddressProvider::commit_pass`](super::provider::PlatformPaymentAddressProvider::commit_pass))
/// and the stored rows are both written from what it returns, so the two
/// cannot come to disagree over one pass. The managed accounts' balances
/// are not: the SDK's callbacks write them while the pass runs.
///
/// Pure function over the inputs that drive a pass, so it can be
/// unit-tested without an `Sdk` or network:
///
/// * `before` — the provider's known balances keyed by the SDK `Tag`,
///   snapshotted *before* the sync call.
/// * `found` — `result.found`: addresses proven present this pass, with
///   their fresh funds.
/// * `absent` — `result.absent`: addresses proven absent this pass.
/// * `absent_as_of_height` — the scan's checkpoint, the height the
///   absence proofs are attested at.
///
/// The rule is the height pin (`AddressFunds::as_of_height`). A pass that
/// ran against a lagging node attests states at blocks before one the
/// wallet already holds a state from (a transition's proof, an earlier
/// pass). Such a statement is valid and older, and is dropped:
///
/// 1. **Found.** Taken unless `before` holds the address at a later pin.
///    At the same pin the higher of the two nonces is kept: a pass can
///    carry a nonce from its scan's checkpoint under the pin of a later
///    balance change, so its nonce may be older than one a transition's
///    proof showed at that block, and a nonce never goes back. `changed`
///    when the funds taken differ from `before`'s.
/// 2. **Absent.** Taken, as zero funds pinned at the checkpoint, unless
///    `before` holds the address at a pin later than the checkpoint (an
///    address funded seconds ago legitimately does not exist yet at an
///    older checkpoint). At the same pin the absence stands, nonce
///    included: an address that is not in Platform's state has no nonce
///    there, so there is none to keep, unlike for a find. `changed` only when `before` held a balance or a
///    nonce for it: an address that was already empty, or never cached,
///    needs no zeroing write. A proven-absent address has no balance and
///    no nonce in state, so both are reset — without this the store never
///    learns that a cached balance went away after a chain reset.
///
/// `found` and `absent` are NOT guaranteed disjoint: the SDK's full scan
/// can prove an address absent at the trunk/branch checkpoint and then
/// re-find it during incremental catch-up (a credit op between checkpoint
/// and tip inserts into `found` without removing the earlier absent
/// proof). The catch-up find reflects the chain tip, so it wins.
///
/// An address the pass speaks for in neither set (one a scan left
/// unresolved, `AddressSyncResult::unresolved`) is not in the answer: the
/// wallet keeps what it had.
pub(crate) fn accept_pass_balances(
    before: &BTreeMap<PlatformAddressTag, AddressFunds>,
    found: &BTreeMap<(PlatformAddressTag, PlatformP2PKHAddress), AddressFunds>,
    absent: &BTreeSet<(PlatformAddressTag, PlatformP2PKHAddress)>,
    absent_as_of_height: u64,
) -> Vec<AcceptedPassBalance> {
    let mut accepted = Vec::new();
    let entry = |tag: PlatformAddressTag, address, funds| {
        let (wallet_id, account_index, address_index) = tag;
        PlatformAddressBalanceEntry {
            wallet_id,
            account_index,
            address_index,
            address,
            funds,
        }
    };

    for (&(tag, p2pkh), &funds) in found {
        let existing = before.get(&tag);
        if existing.is_some_and(|existing| existing.as_of_height > funds.as_of_height) {
            continue;
        }
        let funds = match existing {
            Some(existing) if existing.as_of_height == funds.as_of_height => AddressFunds {
                nonce: funds.nonce.max(existing.nonce),
                ..funds
            },
            _ => funds,
        };
        accepted.push(AcceptedPassBalance {
            entry: entry(tag, p2pkh, funds),
            proven_absent: false,
            changed: existing != Some(&funds),
        });
    }

    for &(tag, p2pkh) in absent {
        // Absent at the checkpoint but re-found during incremental
        // catch-up — the find is newer (tip), so never zero it.
        if found.contains_key(&(tag, p2pkh)) {
            continue;
        }
        let existing = before.get(&tag);
        if existing.is_some_and(|existing| existing.as_of_height > absent_as_of_height) {
            continue;
        }
        accepted.push(AcceptedPassBalance {
            entry: entry(
                tag,
                p2pkh,
                AddressFunds {
                    balance: 0,
                    nonce: 0,
                    as_of_height: absent_as_of_height,
                },
            ),
            proven_absent: true,
            changed: existing.is_some_and(|existing| existing.balance != 0 || existing.nonce != 0),
        });
    }

    accepted
}

/// The entries among `accepted` that differ from what the wallet held.
fn changed_entries(accepted: &[AcceptedPassBalance]) -> Vec<PlatformAddressBalanceEntry> {
    accepted
        .iter()
        .filter(|accepted| accepted.changed)
        .map(|accepted| accepted.entry)
        .collect()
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
    /// While a pass runs, the SDK's callbacks write each balance it
    /// finds, and a zero for each address it proves absent, to the managed
    /// accounts. When the pass has succeeded, what it says is compared
    /// once with what the wallet held before it ([`accept_pass_balances`]:
    /// a state attested at a later block stands), and what is taken goes
    /// to the provider's seed, with the sync cursor, and then to the
    /// store. A pass that fails changes neither the seed nor the store.
    ///
    /// A store that does not take the pass does not fail it: the wallet
    /// has learned what it learned. The rows are kept and sent again with
    /// the next write, and no cursor is stored without them
    /// ([`PlatformPaymentAddressProvider::rows_to_store`]).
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
            .sdk
            .sync_address_balances(&mut *provider, config, last_sync_timestamp)
            .await?;

        // The provider lock has been held since `before` was read, so
        // `before` is still what the wallet holds.
        self.take_pass(provider, &before, &result);
        drop(guard);

        Ok(result)
    }

    /// Takes a pass that has succeeded: decides once what the wallet takes
    /// of `result` against `before`, the balances `provider` held before
    /// the pass ([`accept_pass_balances`]), writes it to the provider's
    /// seed, moves the sync cursor, and hands the store the rows that
    /// changed together with the cursor.
    ///
    /// The wallet does not wait for the store. A store can fail and keep
    /// nothing, or fail and still hold the changeset in a buffer it
    /// flushes later, and the wallet cannot tell which; were the seed to
    /// wait, a later pass against a lagging node would be compared with a
    /// seed older than a row the store may still write, and could put a
    /// balance from before it after it. So the pass is committed in
    /// memory, and a row the store did not take is sent again with the
    /// next write, in the same changeset as any cursor
    /// ([`PlatformPaymentAddressProvider::rows_to_store`]). Whether an
    /// earlier changeset was dropped or is written late, the rows that
    /// reach the store last are the wallet's latest, and no stored cursor
    /// is ahead of them.
    ///
    /// This waits at no point, so a caller that drops the future of a
    /// sync (a deadline on it) leaves either nothing of this done or all
    /// of it.
    ///
    /// The caller holds the provider write lock from before `before` was
    /// read until this returns. The reconciliation seam
    /// (`reconcile_address_infos`) serializes on that lock and persists
    /// its proof-attested entries while holding it too, so both writers'
    /// stores are totally ordered by the lock: whichever commits its seed
    /// later also lands on disk later, and an older diff can never
    /// overwrite a fresher row.
    pub(crate) fn take_pass(
        &self,
        provider: &mut PlatformPaymentAddressProvider,
        before: &BTreeMap<PlatformAddressTag, AddressFunds>,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    ) {
        let accepted = accept_pass_balances(
            before,
            &result.found,
            &result.absent,
            // Absence is only ever proven by the trunk/branch scan, so its
            // checkpoint height pins the zeroing entries.
            result.checkpoint_height,
        );
        provider.commit_pass(&accepted);
        provider.update_sync_state(result);

        // Found-and-changed entries plus zeroing entries for addresses
        // proven absent this pass that previously carried cached funds.
        // The latter is what zeroes a stale balance after a chain reset.
        // With them go the rows an earlier store did not take, of both
        // kinds of addresses. A pass says nothing of a `P2pqkh` address,
        // but a transfer between the two kinds is one proof with both
        // sides in it: were its `P2pkh` row sent again here and its
        // `P2pqkh` row left for the next proof, the store would hold one
        // side of the transfer without the other.
        let rows = provider.rows_to_store(&changed_entries(&accepted));
        let p2pqkh_rows = self.p2pqkh_rows_awaiting_storage();
        let mut cs = PlatformAddressChangeSet {
            addresses: rows.clone(),
            p2pqkh_addresses: p2pqkh_rows.clone(),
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
        if cs.is_empty() {
            return;
        }
        match self.persister.store(cs.into()) {
            Ok(()) => {
                provider.rows_stored();
                self.p2pqkh_rows_stored(&p2pqkh_rows);
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    "Failed to persist address sync changeset; its rows go with the next write"
                );
                // The `P2pqkh` rows stay awaiting storage as they were.
                provider.rows_not_stored(&rows);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALLET: crate::wallet::platform_wallet::WalletId = [7u8; 32];

    /// The entries of one sync pass that are written to the store: what
    /// the wallet takes of the pass and did not hold already.
    fn compute_address_balance_diff(
        before: &BTreeMap<PlatformAddressTag, AddressFunds>,
        found: &BTreeMap<(PlatformAddressTag, PlatformP2PKHAddress), AddressFunds>,
        absent: &BTreeSet<(PlatformAddressTag, PlatformP2PKHAddress)>,
        absent_as_of_height: u64,
    ) -> Vec<PlatformAddressBalanceEntry> {
        changed_entries(&accept_pass_balances(
            before,
            found,
            absent,
            absent_as_of_height,
        ))
    }

    fn tag(address_index: u32) -> PlatformAddressTag {
        (WALLET, 0, address_index)
    }

    fn p2pkh(byte: u8) -> PlatformP2PKHAddress {
        PlatformP2PKHAddress::new([byte; 20])
    }

    fn funds(balance: u64, nonce: u32) -> AddressFunds {
        AddressFunds {
            balance,
            nonce,
            as_of_height: 0,
        }
    }

    /// What a pass says is taken wherever the wallet holds nothing later,
    /// also when it changes nothing: the seed is written from every
    /// statement taken, and only the ones that changed are stored.
    /// A statement older than what the wallet holds is not taken at all.
    #[test]
    fn should_take_what_is_not_older_and_mark_only_what_changed() {
        let pinned = |balance, nonce, as_of_height| AddressFunds {
            balance,
            nonce,
            as_of_height,
        };
        let before = BTreeMap::from([
            (tag(0), pinned(100, 1, 50)),
            (tag(1), pinned(200, 2, 50)),
            (tag(2), pinned(300, 3, 90)),
            (tag(3), pinned(400, 4, 90)),
            (tag(4), pinned(0, 0, 50)),
        ]);
        let found = BTreeMap::from([
            // Unchanged.
            ((tag(0), p2pkh(10)), pinned(100, 1, 50)),
            // Changed, at a later block.
            ((tag(1), p2pkh(11)), pinned(250, 3, 60)),
            // From before what the wallet holds.
            ((tag(2), p2pkh(12)), pinned(1, 0, 60)),
            // Never held.
            ((tag(5), p2pkh(15)), pinned(7, 0, 60)),
        ]);
        let absent = BTreeSet::from([
            // Proven absent at a checkpoint before what the wallet holds.
            (tag(3), p2pkh(13)),
            // Held as empty already.
            (tag(4), p2pkh(14)),
            // Never held.
            (tag(6), p2pkh(16)),
        ]);

        let accepted = accept_pass_balances(&before, &found, &absent, 60);

        let taken: Vec<(u32, u64, bool, bool)> = accepted
            .iter()
            .map(|accepted| {
                (
                    accepted.entry.address_index,
                    accepted.entry.funds.balance,
                    accepted.proven_absent,
                    accepted.changed,
                )
            })
            .collect();
        assert_eq!(
            taken,
            vec![
                (0, 100, false, false),
                (1, 250, false, true),
                (5, 7, false, true),
                (4, 0, true, false),
                (6, 0, true, false),
            ]
        );
        assert!(accepted
            .iter()
            .filter(|accepted| accepted.proven_absent)
            .all(|accepted| accepted.entry.funds == pinned(0, 0, 60)));
        assert_eq!(
            changed_entries(&accepted)
                .iter()
                .map(|entry| entry.address_index)
                .collect::<Vec<_>>(),
            vec![1, 5]
        );
    }

    /// A pass can attest a balance at a block with a nonce from before it:
    /// the SDK takes the balance and its height from a recent change and
    /// carries the nonce from the scan's checkpoint. When the wallet holds
    /// the address at that same block with a higher nonce (a transition's
    /// proof showed it), the pass's balance is taken and the higher nonce
    /// kept, so a pass that says nothing new changes nothing and a stored
    /// nonce never goes back.
    #[test]
    fn should_keep_the_higher_nonce_at_the_same_height() {
        let pinned = |balance, nonce| AddressFunds {
            balance,
            nonce,
            as_of_height: 90,
        };
        let before = BTreeMap::from([(tag(0), pinned(40, 4)), (tag(1), pinned(40, 4))]);
        let found = BTreeMap::from([
            // The same balance under the checkpoint's older nonce.
            ((tag(0), p2pkh(10)), pinned(40, 3)),
            // Another balance at that block, under the older nonce.
            ((tag(1), p2pkh(11)), pinned(70, 3)),
        ]);

        let accepted = accept_pass_balances(&before, &found, &BTreeSet::new(), 80);

        assert_eq!(accepted.len(), 2);
        assert_eq!(accepted[0].entry.funds, pinned(40, 4));
        assert!(!accepted[0].changed);
        assert_eq!(accepted[1].entry.funds, pinned(70, 4));
        assert!(accepted[1].changed);
    }

    /// An address that previously carried a cached balance and is proven
    /// absent this pass must produce a single zeroed entry (balance 0,
    /// nonce 0). Without it a stale balance is never written back to 0
    /// after a chain reset.
    #[test]
    fn absent_previously_funded_address_emits_zero_entry() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(294_627_247_940, 5));

        let found = BTreeMap::new();
        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(1)));

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);

        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.wallet_id, WALLET);
        assert_eq!(entry.account_index, 0);
        assert_eq!(entry.address_index, 0);
        assert_eq!(entry.address, p2pkh(1));
        assert_eq!(entry.funds.balance, 0);
        assert_eq!(entry.funds.nonce, 0);
    }

    /// An address proven absent that we never had cached funds for
    /// produces no entry — there's nothing to zero, and emitting a
    /// spurious zero would churn the persister.
    #[test]
    fn absent_never_funded_address_emits_nothing() {
        let before = BTreeMap::new();
        let found = BTreeMap::new();
        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(1)));

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);
        assert!(entries.is_empty());
    }

    /// An address whose cached funds were already zero balance but still
    /// carries a non-zero nonce is treated as "had funds" and gets a
    /// zeroing entry — the absent address has no nonce in state either,
    /// so the nonce must be reset too.
    #[test]
    fn absent_zero_balance_nonzero_nonce_emits_zero_entry() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(0, 9));

        let found = BTreeMap::new();
        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(1)));

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].funds.balance, 0);
        assert_eq!(entries[0].funds.nonce, 0);
    }

    /// A genuinely empty cached entry (balance 0, nonce 0) that goes
    /// absent emits nothing — it's already in the zeroed state.
    #[test]
    fn absent_default_funds_emits_nothing() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(0, 0));

        let found = BTreeMap::new();
        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(1)));

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);
        assert!(entries.is_empty());
    }

    /// Found-and-changed entries still flow through unchanged, and a
    /// found entry whose funds match the snapshot is skipped.
    #[test]
    fn found_changed_emitted_unchanged_skipped() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(100, 1)); // will change
        before.insert(tag(1), funds(200, 2)); // unchanged

        let mut found = BTreeMap::new();
        found.insert((tag(0), p2pkh(10)), funds(150, 2));
        found.insert((tag(1), p2pkh(20)), funds(200, 2));

        let absent = BTreeSet::new();

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].address_index, 0);
        assert_eq!(entries[0].address, p2pkh(10));
        assert_eq!(entries[0].funds, funds(150, 2));
    }

    /// An address can be proven absent at the full-scan checkpoint and
    /// then re-found during incremental catch-up, landing in BOTH
    /// `found` and `absent`. The find reflects the chain tip, so the
    /// fresh funds must be emitted and no zeroing entry may follow it —
    /// downstream changeset application is order-sensitive and a
    /// trailing zero would clobber the real balance.
    #[test]
    fn address_in_both_found_and_absent_keeps_found_entry() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(100, 1));

        let mut found = BTreeMap::new();
        found.insert((tag(0), p2pkh(1)), funds(250, 2));

        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(1)));

        let entries = compute_address_balance_diff(&before, &found, &absent, 0);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].address, p2pkh(1));
        assert_eq!(entries[0].funds, funds(250, 2));
    }

    /// Combined pass: one address found with a new balance and a
    /// different address proven absent after being funded. Both kinds of
    /// entries appear together, disjoint addresses.
    #[test]
    fn found_and_absent_combine() {
        let mut before = BTreeMap::new();
        before.insert(tag(0), funds(50, 1)); // found, changes
        before.insert(tag(1), funds(999, 3)); // absent, was funded

        let mut found = BTreeMap::new();
        found.insert((tag(0), p2pkh(10)), funds(75, 2));

        let mut absent = BTreeSet::new();
        absent.insert((tag(1), p2pkh(20)));

        let mut entries = compute_address_balance_diff(&before, &found, &absent, 0);
        entries.sort_by_key(|e| e.address_index);

        assert_eq!(entries.len(), 2);

        // Found-and-changed entry.
        assert_eq!(entries[0].address_index, 0);
        assert_eq!(entries[0].funds, funds(75, 2));

        // Absent-zeroed entry.
        assert_eq!(entries[1].address_index, 1);
        assert_eq!(entries[1].address, p2pkh(20));
        assert_eq!(entries[1].funds, funds(0, 0));
    }

    /// A stale-but-valid scan result (older pin) must not be emitted over
    /// a row a fresher reconcile committed: on a lagging node the scanned
    /// absolute predates the ST-attested balance, and persisting it would
    /// regress the durable row until the next pass self-heals.
    #[test]
    fn found_with_older_pin_is_not_emitted() {
        let mut before = BTreeMap::new();
        // Committed by the reconcile seam at the funding proof height.
        before.insert(
            tag(0),
            AddressFunds {
                balance: 9_985_071_720,
                nonce: 0,
                as_of_height: 379_731,
            },
        );
        let mut found = BTreeMap::new();
        // Scan against a lagging node: pre-funding value at an older pin.
        found.insert(
            (tag(0), p2pkh(0)),
            AddressFunds {
                balance: 0,
                nonce: 0,
                as_of_height: 379_728,
            },
        );
        let entries = compute_address_balance_diff(&before, &found, &BTreeSet::new(), 379_728);
        assert!(
            entries.is_empty(),
            "a stale-pinned scan absolute must not clobber a fresher row"
        );

        // A genuinely newer scan (same or later pin) still emits.
        found.insert(
            (tag(0), p2pkh(0)),
            AddressFunds {
                balance: 5,
                nonce: 1,
                as_of_height: 379_740,
            },
        );
        let entries = compute_address_balance_diff(&before, &found, &BTreeSet::new(), 379_740);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].funds.balance, 5);
    }

    /// A stale absence proof (scan checkpoint below the committed pin)
    /// must not zero a row a fresher reconcile committed — on a lagging
    /// node an address funded seconds ago legitimately does not exist at
    /// the scan checkpoint.
    #[test]
    fn absent_with_older_checkpoint_is_not_emitted() {
        let mut before = BTreeMap::new();
        before.insert(
            tag(0),
            AddressFunds {
                balance: 9_985_071_720,
                nonce: 0,
                as_of_height: 379_731,
            },
        );
        let mut absent = BTreeSet::new();
        absent.insert((tag(0), p2pkh(0)));

        // Lagging checkpoint: no zeroing entry.
        let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_728);
        assert!(
            entries.is_empty(),
            "a stale absence proof must not zero a fresher-pinned row"
        );

        // A checkpoint at/after the pin still zeroes (a real drain).
        let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_731);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].funds.balance, 0);
        assert_eq!(entries[0].funds.as_of_height, 379_731);
    }
}
