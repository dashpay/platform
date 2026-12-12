//! DashPay payment recording and send-to-contact flows.

use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::RwLock;

use key_wallet_manager::WalletManager;

use super::contacts::receiving_scan_checkpoint;
use super::prepared_payment::{
    contact_key, pool_changeset, release_address_reservation, reserve_address, AddressOutcome,
    CONTACT_ACCOUNT_INDEX,
};
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{DurableCursor, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::core::{funds_awaiting_finality, WalletGeneration};
use crate::wallet::persister::NotDurable;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::reservations::release_reservation_after_rejected_broadcast;

// ---------------------------------------------------------------------------
// Incoming payment recording + reconcile
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Derive missing `Received` [`PaymentEntry`]s from the wallet's
    /// `DashpayReceivingFunds` accounts' UTXO sets.
    ///
    /// Recovery path for incoming-payment history: live detection
    /// ([`record_incoming_dashpay_payments`]) only fires while the app
    /// is running, so payments received before a relaunch (whose UTXOs
    /// are restored from persistence) or during a missed event window
    /// would otherwise never appear in the payment history. Runs as a
    /// local-only step of `dashpay_sync()` — no network round-trips.
    ///
    /// Idempotent: entries are keyed by txid and an existing entry for
    /// a txid (including the owner's own `Sent` record when both
    /// identities live in one wallet) is never overwritten.
    ///
    /// Returns the number of newly recorded entries.
    pub async fn reconcile_incoming_payments(&self) -> Result<usize, PlatformWalletError> {
        use std::collections::BTreeMap;

        let mut wm = self.core.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) else {
            return Ok(0);
        };

        // Sum per (owner, contact, txid) first so the immutable borrow
        // of the account collection ends before the identity-manager
        // mutations below. Multiple outputs of one tx to the same
        // receival account collapse into a single entry.
        let mut totals: BTreeMap<(Identifier, Identifier, String), u64> = BTreeMap::new();
        for (key, account) in &info.core_wallet.accounts.dashpay_receival_accounts {
            for utxo in account.utxos.values() {
                let txid = utxo.outpoint.txid.to_string();
                *totals
                    .entry((
                        Identifier::from(key.user_identity_id),
                        Identifier::from(key.friend_identity_id),
                        txid,
                    ))
                    .or_default() += utxo.txout.value;
            }
        }

        let recorded = record_received_payment_totals(
            info,
            &self.persister,
            totals
                .into_iter()
                .map(|((owner, contact, txid), amount_duffs)| (owner, contact, txid, amount_duffs)),
            "reconcile",
        );
        Ok(recorded)
    }

    /// Re-scan L1 for incoming DashPay payments that landed on a contact's
    /// receival address **before** that address was being watched (DIP-15 §8.7
    /// + §12.6).
    ///
    /// A receival account can be registered after SPV has already scanned past
    /// the height at which our outgoing request published its xpub — after
    /// restore-from-seed, on a second device, or when the account was missing
    /// from memory at the last scan. Its addresses then enter the compact
    /// filter match set **forward-only**, so a payment in an already-scanned
    /// block is silently missed. Accounts exist as soon as our outgoing request
    /// is known, whether or not the contact has reciprocated.
    ///
    /// This lowers the wallet's SPV `synced_height` to the earliest
    /// Platform-assigned height of our outgoing requests across uncovered
    /// receiving accounts, including sent-only relationships. The filter
    /// manager reuses downloaded filters, re-matches the expanded script set,
    /// and re-requests matching blocks.
    ///
    /// # The guard, in memory and on disk
    ///
    /// Each contact the pass handles is recorded twice. Durably, in the
    /// wallet's [`DashPayBackfillRecord`], keyed per contact on the checkpoint
    /// it was covered from and written on the same persistence round as the
    /// lowered cursor — that record is what decides whether a contact is
    /// covered. And in memory, in
    /// [`DashPayState::rescan_triggered`](crate::wallet::identity::DashPayState),
    /// which only tracks which contacts this process has handled; a mark on
    /// its own never counts as coverage, so a contact whose record write
    /// failed, or whose checkpoint dropped below the height it was recorded
    /// at, is re-armed through the candidate path.
    ///
    /// The durable half exists because the cursor this pass lowers is itself
    /// durable: the host persists every `SyncHeightAdvanced` the engine emits
    /// as the rescan climbs, so a relaunch restores `synced_height` *inside*
    /// the climb, not at its high-water. With only the in-memory guard, every
    /// fresh process rewound again — on a contact-heavy mainnet wallet a
    /// re-walk of hundreds of thousands of filters per launch, never finishing
    /// (dashpay/platform#4302). Now a contact the record covers at a
    /// checkpoint no lower than the one it was covered from is treated as
    /// covered: the scan resumes from the restored cursor with the contact's
    /// addresses watched, which is exactly where the previous process left it.
    /// A contact whose checkpoint has dropped below its recorded height, or
    /// one the record never listed (registered since, or by a path that did
    /// not record it), is re-armed as before — the record only ever suppresses
    /// a rewind it can vouch for.
    ///
    /// Accounts wait for the first successful sent sweep unless their earliest
    /// height is known or the scan is still at its initial floor. At that floor
    /// the coming scan covers every possible publication. Registration
    /// invalidates in-flight batches; this pass records coverage and the cursor.
    ///
    /// Nothing is marked "complete" at trigger time: the record's extent
    /// (`floor`, `rewound_from`) is descriptive, and completion is read off the
    /// cursor ([`DashPayBackfillRecord::is_complete`]). An interrupted
    /// backfill therefore resumes rather than restarts, and never reads as
    /// finished while the cursor still sits below `rewound_from`.
    ///
    /// `synced_height` may regress here: that is safe because it is the
    /// filter-scan checkpoint, decoupled from the monotonic
    /// `last_processed_height`. The engine's contiguity check rejects batches
    /// separated from the lowered cursor by a gap; rewinds within an in-flight
    /// batch still have the limitation documented below. Only the **receival** account
    /// matters — `DashpayExternalAccount` is outbound and never receives.
    /// Returns the floor the height was lowered to, or `None`.
    ///
    /// [`DashPayBackfillRecord`]: crate::changeset::DashPayBackfillRecord
    /// [`DashPayBackfillRecord::is_complete`]: crate::changeset::DashPayBackfillRecord::is_complete
    pub async fn reconcile_dashpay_rescan(&self) -> Result<Option<u32>, PlatformWalletError> {
        use crate::changeset::{CoreChangeSet, PlatformWalletChangeSet};
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        // The durable-cursor lock first, then the manager (see
        // `DurableCursors`): held until this pass's store returns, so no
        // adapter commit can interleave between deciding a cursor and storing
        // it.
        let mut durable_cursors = self.operations.durable_cursors.lock().await;
        let mut wm = self.core.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) else {
            return Ok(None);
        };
        let durable = durable_cursors.get(&self.core.wallet_id).copied();
        // A cursor owed since an in-memory lowering is paid once the host
        // has accepted a scan advance from the lowering's epoch or later: the
        // host then tracks the scan that restarted from the lowered cursor.
        // Writing the old height after that would only drag the host back
        // below the scan (dashpay/platform#4302 device check).
        if info
            .dashpay_backfill
            .settle_owed_cursor(durable.and_then(|durable| durable.advance_epoch))
        {
            tracing::debug!(
                wallet_id = %hex::encode(self.core.wallet_id),
                "DashPay rescan: the host has caught up past the owed cursor; dropping the debt"
            );
        }

        // 0 means "scan from genesis / not yet started": a full historical
        // scan is coming, so nothing is backfilled toward it — but every
        // candidate is still handled, as forward-covered. Returning early
        // instead left contacts the startup drain had just registered
        // unrecorded, and the first sweep after the scan had climbed past
        // their funding heights rewound mid-session for a range that scan had
        // watched them through. No checkpoint is below 0, so the path below
        // rewinds nothing here.
        let synced_height = info.core_wallet.synced_height();

        // (owner, contact, account_index) of every receival account — we can
        // only watch a contact's incoming addresses once its receival account
        // exists. Coverage is per account, not per pair: a second receiving
        // account for a relationship derives its own xpub, and a scan that
        // watched the first never tested the second's scripts. A set, because
        // every coverage entry is checked against it under both locks.
        let receival_accounts: std::collections::BTreeSet<(Identifier, Identifier, u32)> = info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .keys()
            .map(|k| {
                (
                    Identifier::from(k.user_identity_id),
                    Identifier::from(k.friend_identity_id),
                    k.index.get(),
                )
            })
            .collect();

        // One rewind covers every uncovered receiving account. Only our
        // outgoing requests bound its history; an incoming request cannot
        // force a rescan. Durable coverage, not the process-local mark, decides
        // whether the account has already been handled.
        let mut floor: Option<u32> = None;
        // Receival accounts this pass handles, with the checkpoint each is
        // covered from.
        let mut to_mark: Vec<(Identifier, Identifier, u32, u32)> = Vec::new();
        // Contacts the durable record vouched for that are not yet marked in
        // this process.
        let mut restored: Vec<(Identifier, Identifier)> = Vec::new();
        for (owner, contact, account_index) in receival_accounts.iter().copied() {
            let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                continue;
            };
            let dashpay = managed.dashpay();
            let checkpoint = if !dashpay.sent_sweep_completed()
                && dashpay.earliest_sent_core_height(&contact).is_none()
            {
                // At the initial scan floor every possible publication is
                // covered by the coming scan, even before the sent fetch.
                if synced_height <= info.core_wallet.birth_height().saturating_sub(1) {
                    synced_height
                } else {
                    continue;
                }
            } else {
                receiving_scan_checkpoint(info, &owner, &contact)
            };
            // The previous round already rewound for this contact from a
            // checkpoint no higher than today's, and the persisted cursor
            // tracked that scan with its addresses watched, so nothing below
            // the cursor is missing: resume, don't restart.
            if info
                .dashpay_backfill
                .covers(&owner, &contact, account_index, checkpoint)
            {
                if !dashpay.rescan_triggered.contains(&contact)
                    && !restored.contains(&(owner, contact))
                {
                    restored.push((owner, contact));
                }
                continue;
            }
            // Contacts funded below the tip need a backfill — their addresses
            // weren't watched when those blocks were first scanned. Contacts
            // funded at or after the tip are already covered by the ongoing
            // forward scan (their addresses are watched from establishment).
            // EITHER way the contact is now handled, so record it: once the
            // forward pointer later climbs past a still-forward-covered
            // contact's funding height, the recurring sweep must NOT then
            // rewind to it and redundantly re-scan an already-scanned range.
            if checkpoint < synced_height {
                floor = Some(floor.map_or(checkpoint, |cur| cur.min(checkpoint)));
            }
            to_mark.push((owner, contact, account_index, checkpoint));
        }

        let restored_count = restored.len();
        for (owner, contact) in restored {
            if let Some(managed) = info.identity_manager.managed_identity_mut(&owner) {
                managed.dashpay_rescan_triggered_mut().insert(contact);
            }
        }
        if restored_count > 0 {
            tracing::info!(
                wallet_id = %hex::encode(self.core.wallet_id),
                contacts = restored_count,
                synced_height,
                floor = info.dashpay_backfill.floor,
                rewound_from = info.dashpay_backfill.rewound_from,
                pending = info.dashpay_backfill.is_pending(synced_height),
                "DashPay rescan: persisted backfill record covers these contacts; resuming from the \
                 restored cursor instead of rewinding again"
            );
        }

        // No contact needs handling — but the record may still need a round:
        // coverage for a receival account that no longer exists must go (its
        // scripts stop being watched, so the coverage stops being true), and
        // a cursor or extent owed by an earlier reset or failed round must
        // reach the host before the process can die with it. Either one runs
        // a record-only round below; otherwise there is nothing to store.
        if to_mark.is_empty() {
            let record = &info.dashpay_backfill;
            let prunes = record.covered().iter().any(|entry| {
                !receival_accounts.contains(&(entry.owner, entry.contact, entry.account_index))
            });
            let owes = record.unpersisted_cursor.is_some() || record.unpersisted_extent.is_some();
            // While the fault latch is up, or after the backend refused a
            // round, nothing is stored (see below); the debt waits for the
            // next launch. A prune still runs, in memory: the session's
            // coverage must stop vouching for an account that is gone.
            let unstorable = self
                .operations
                .sync_fault
                .load(std::sync::atomic::Ordering::Relaxed)
                || record.store_refused;
            if !(prunes || owes) || (unstorable && !prunes) {
                return Ok(None);
            }
        }

        // Lower the filter-scan checkpoint only when a contact's checkpoint is
        // below the tip (otherwise every handled contact is forward-covered and we
        // record the guard without rewinding). The engine clamps `floor` to its
        // own header/birth floor, so no double-clamp here.
        //
        // A rewind bumps the account generation, so a batch the engine
        // scanned before it cannot certify the skipped prefix; the engine
        // rescans instead. This closes the gap tracked in
        // https://github.com/dashpay/platform/issues/4955.
        if let Some(floor) = floor {
            info.core_wallet.update_synced_height(floor);
            // Advances the engine emitted before this rewind must not be
            // stored after it — see `RewindBarrier`.
            info.rewind_barrier.arm();
        }
        let triggered = to_mark.len();
        if let Some(floor) = floor {
            tracing::info!(
                wallet_id = %hex::encode(self.core.wallet_id),
                floor,
                rewound_from = synced_height,
                contacts = triggered,
                "DashPay rescan: lowered SPV synced_height to backfill historical contact payments"
            );
        }

        // Durable half of the guard. Every contact handled this pass is covered
        // from its own checkpoint: a rewound one because the scan restarts at
        // `floor <= checkpoint`, a forward-covered one because its addresses
        // are watched from `synced_height <= checkpoint` on. Entries for
        // accounts that no longer exist are dropped so the record tracks the
        // live receival set.
        //
        // The record and the cursor it vouches for ride ONE round, and the
        // record reaches memory only once that round is on disk:
        // - the round carries the floor this pass rewound to, or failing that
        //   a cursor an earlier failed round still owes, so coverage is never
        //   stored beside a durable cursor the in-memory rewind left behind;
        // - the pass's record is staged on a copy and installed, with the
        //   pass's marks, only when the store returns `Ok`. The cursor and
        //   extent the round owes are recorded on the live record BEFORE the
        //   store runs, so a store that fails transiently — or panics, which
        //   unwinds through here and releases the manager and cursor locks —
        //   leaves the previous coverage plus the debt for the next pass to
        //   carry, never coverage that did not reach disk;
        // - a store the backend refuses outright (a non-transient failure)
        //   would be refused again, and retrying it would leave every later
        //   sweep rewinding to the same contacts. The record is marked
        //   `store_refused` and handled like the latched fault below for the
        //   rest of the session;
        // - while the manager's persistence fault is latched the adapter is
        //   holding the durable cursor back at the last fully persisted
        //   height, and a cursor written from here could advance it past rows
        //   that never landed — so nothing is stored at all: the in-memory
        //   rewind still runs the rescan, and the next launch re-runs it,
        //   which is the pre-record behaviour. The latch is never cleared, so
        //   the pass's coverage is still installed in memory for the rest of
        //   the session, or every later sweep would rewind to the same
        //   contacts again. It keeps the debt: should anything store the
        //   record later, the owed cursor rides with it;
        // - a backend that cannot hold the record durably gets none at all
        //   (`persists_backfill_coverage`): one whose `store` only buffers
        //   commits at a later `flush` that can still drop the round, and one
        //   that is not atomic can keep the coverage after rejecting the
        //   cursor it vouches for. The pass then runs in memory only, exactly
        //   the pre-record guard.
        let mut staged = info.dashpay_backfill.clone();
        staged.retain(|owner, contact, account_index| {
            receival_accounts.contains(&(*owner, *contact, account_index))
        });
        // This pass's extent, widened by one a failed earlier round still owes.
        let extent = match (
            floor.map(|floor| (floor, synced_height)),
            staged.unpersisted_extent.take(),
        ) {
            (Some((f1, r1)), Some((f2, r2))) => Some((f1.min(f2), r1.max(r2))),
            (this_pass, owed) => this_pass.or(owed),
        };
        match extent {
            Some((extent_floor, rewound_from)) => {
                staged.record_pass(rewound_from, Some(extent_floor), to_mark.iter().copied())
            }
            None => staged.record_pass(synced_height, None, to_mark.iter().copied()),
        };
        let owed = staged.unpersisted_cursor.take();
        staged.unpersisted_cursor_epoch = None;
        let needed_cursor = match (floor, owed) {
            (Some(floor), Some(owed)) => Some(floor.min(owed)),
            (Some(floor), None) => Some(floor),
            (None, owed) => owed,
        };
        // Never write a cursor at or above the one the host already holds:
        // coverage is safe beside any lower durable cursor, and writing a
        // higher one would claim rows the adapter has not persisted yet.
        let cursor_to_write =
            needed_cursor.filter(|cursor| durable.is_none_or(|durable| *cursor < durable.height));
        let cursor_now = floor.unwrap_or(synced_height);
        // The debt, recorded before the store so no way out of it loses it.
        info.dashpay_backfill.unpersisted_cursor =
            Some(needed_cursor.map_or(cursor_now, |cursor| cursor.min(cursor_now)));
        info.dashpay_backfill.unpersisted_cursor_epoch = Some(info.rewind_barrier.epoch());
        info.dashpay_backfill.unpersisted_extent = extent;
        /// What this pass's staged record becomes.
        enum Settled {
            /// Installed: stored durably, or a backend that keeps it in
            /// memory only (and so carries no debt).
            Installed { durable: bool },
            /// Not installed: a retryable failure; the next pass retries.
            Retry,
            /// Installed for the session only, beside the debt.
            SessionOnly,
        }
        let faulted = self
            .operations
            .sync_fault
            .load(std::sync::atomic::Ordering::Relaxed);
        let settled = if !self.persister.persists_backfill_coverage() {
            Settled::Installed { durable: false }
        } else if faulted {
            tracing::warn!(
                wallet_id = %hex::encode(self.core.wallet_id),
                "DashPay rescan: persistence fault latched; keeping this backfill's coverage \
                 for the session only — the next launch re-runs it"
            );
            Settled::SessionOnly
        } else if staged.store_refused {
            Settled::SessionOnly
        } else {
            let changeset = PlatformWalletChangeSet {
                core: cursor_to_write.map(|cursor| CoreChangeSet {
                    synced_height: Some(cursor),
                    synced_height_is_rewind: true,
                    ..CoreChangeSet::default()
                }),
                dashpay_backfill: Some(staged.clone()),
                ..PlatformWalletChangeSet::default()
            };
            match self.persister.store(changeset) {
                Ok(()) => Settled::Installed { durable: true },
                Err(error) if error.is_transient() => {
                    tracing::warn!(
                        wallet_id = %hex::encode(self.core.wallet_id),
                        error = %error,
                        "DashPay rescan: failed to persist the backfill record; the next pass \
                         retries and the next launch re-runs this backfill"
                    );
                    Settled::Retry
                }
                Err(error) => {
                    // Retrying a rejection that will keep failing would leave
                    // every later sweep rewinding to these contacts again.
                    // Stop storing for the session instead.
                    tracing::error!(
                        wallet_id = %hex::encode(self.core.wallet_id),
                        error = %error,
                        "DashPay rescan: the backend refused the backfill record; keeping its \
                         coverage for the session only and storing no further record round — \
                         the next launch re-runs this backfill"
                    );
                    staged.store_refused = true;
                    Settled::SessionOnly
                }
            }
        };
        match settled {
            Settled::Installed { durable } => {
                // In memory only (`durable` false), the staged record carries
                // no debt: nothing will ever be stored for it to settle.
                info.dashpay_backfill = staged;
                if let Some(cursor) = cursor_to_write.filter(|_| durable) {
                    durable_cursors.insert(self.core.wallet_id, DurableCursor::at(cursor));
                }
            }
            Settled::Retry => return Ok(floor),
            Settled::SessionOnly => {
                // Coverage for the session, the debt kept beside it: should
                // anything store the record later, the owed cursor rides
                // with it.
                let live = &info.dashpay_backfill;
                staged.unpersisted_cursor = live.unpersisted_cursor;
                staged.unpersisted_cursor_epoch = live.unpersisted_cursor_epoch;
                staged.unpersisted_extent = live.unpersisted_extent;
                info.dashpay_backfill = staged;
            }
        }
        for (owner, contact, _, _) in &to_mark {
            if let Some(managed) = info.identity_manager.managed_identity_mut(owner) {
                managed.dashpay_rescan_triggered_mut().insert(*contact);
            }
        }
        Ok(floor)
    }

    /// Rebuild missing `Sent` [`PaymentEntry`]s by matching persisted
    /// wallet transaction outputs against the wallet's registered
    /// `DashpayExternalAccount` address pools.
    ///
    /// Recovery path for sent-payment history after restore-from-seed:
    /// the wallet's transaction records survive in persistence but the
    /// local DashPay payment cache may be empty. Unlike the
    /// receival-side UTXO walk this scans persisted tx records, sums
    /// every output that pays a contact's external-account address, and
    /// records a `Sent` entry per `(owner, contact, txid)`.
    ///
    /// Each contact is swept once per distinct state of the persisted
    /// transaction table (see
    /// [`DashPayState::sent_payment_reconcile_swept_table`](crate::wallet::identity::state::managed_identity::dashpay::DashPayState::sent_payment_reconcile_swept_table)):
    /// a full scan certifies the exact enumeration it inspected, and
    /// re-runs only when the table's digest changes. That keeps the
    /// recovery path cheap in steady state — one txid enumeration per
    /// recurring `dashpay_sync()` pass, no record reads — while any new
    /// row (rescan backfill, asynchronous persistence, mempool) makes
    /// the affected wallet's contacts eligible again. Eligibility
    /// deliberately does NOT consult the existing payment map: "the
    /// contact already has a `Sent` entry" proves one write landed, not
    /// that the contact's history is complete — using it as a
    /// completion marker permanently stranded any sibling entry whose
    /// write failed after the first one succeeded. The per-txid dedup
    /// guard below already makes re-sweeping recorded entries a no-op.
    ///
    /// Local-only and idempotent: an existing payment entry under the
    /// txid is never overwritten.
    ///
    /// # Errors
    ///
    /// Every persister read here — the txid enumeration and each record —
    /// reports as [`PlatformWalletError::PersisterLoad`], carrying the
    /// backend's own retry classification.
    ///
    /// Transient tx-record read failures leave the scan incomplete, so the
    /// guard stays unstamped and the next sweep retries. A permanent one is
    /// reported rather than deferred — retrying it every sweep would never
    /// succeed and never be reported — but only after the pass finishes: the
    /// records that ARE readable are still reconstructed, and the first
    /// permanent failure surfaces on the way out. A failed enumeration has no
    /// pass to finish and returns immediately.
    pub async fn reconcile_sent_payments_from_tx_history(
        &self,
    ) -> Result<usize, PlatformWalletError> {
        use crate::wallet::identity::types::dashpay::payment::PaymentStatus;
        use dashcore::ScriptBuf;
        use key_wallet::managed_account::address_pool::{AddressPool, KeySource};
        use std::collections::{BTreeMap, BTreeSet};

        /// How many gap limits wide to derive before the match-driven walk
        /// starts, so a stretch of unused indices cannot stop it.
        ///
        /// Unused stretches come from sends that consumed an address and then
        /// failed to build; five gap limits (100 addresses at key-wallet's gap
        /// of 20; DIP-15 recommends 10) covers far more consecutive failures
        /// than a contact realistically accumulates, and the walk still
        /// extends past it whenever a match lands near the frontier.
        const HISTORICAL_SEED_GAP_MULTIPLE: u32 = 5;

        /// The `(owner identity, contact identity)` pair every reconstructed
        /// entry is attributed to.
        type OwnerContact = (Identifier, Identifier);
        /// Script pubkeys derived from the eligible contacts' external
        /// accounts, mapped back to the pair that owns each one.
        ///
        /// Keyed by script pubkey, not by rendered address: the outputs this
        /// matches against come from a consensus-decoded `Transaction`, which
        /// carries scripts. Comparing scripts also sidesteps address-encoding
        /// pitfalls (network prefix, P2PKH vs P2SH rendering).
        type ContactScriptIndex = BTreeMap<ScriptBuf, OwnerContact>;

        /// Per-contact derivation context: a private clone of the contact's
        /// external address pool plus the key source to extend it with, so
        /// the historical range walk below never mutates resident wallet
        /// state and runs outside the wallet-manager lock.
        struct ContactWindow {
            owner: Identifier,
            contact: Identifier,
            pool: AddressPool,
            key_source: KeySource,
        }

        // Pass 1 (cheap, read lock): every external-account contact and the
        // table digest it was last certified against. No pool clones yet —
        // in steady state this pass plus one txid enumeration is the whole
        // sweep.
        let contact_digests: Vec<(Identifier, Identifier, Option<[u8; 32]>)> = {
            let wm = self.core.wallet_manager.read().await;
            let info = match wm.get_wallet_info(&self.core.wallet_id) {
                Some(info) => info,
                None => return Ok(0),
            };
            let mut out = Vec::new();
            for key in info.core_wallet.accounts.dashpay_external_accounts.keys() {
                let owner = Identifier::from(key.user_identity_id);
                let contact = Identifier::from(key.friend_identity_id);
                let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                    continue;
                };
                let stored = managed
                    .dashpay()
                    .sent_payment_reconcile_swept_table
                    .get(&contact)
                    .copied();
                out.push((owner, contact, stored));
            }
            out
        };
        if contact_digests.is_empty() {
            return Ok(0);
        }

        let Some(listed) = self
            .persister
            .list_wallet_core_txids()
            .map_err(PlatformWalletError::from_load_failure)?
        else {
            // The backend does not index wallet-scoped transaction history
            // (e.g. the Android vtable leaves the enumeration callbacks
            // unset). Reconstruction has nothing it could ever read — skip,
            // instead of treating the backend as a perpetually incomplete
            // empty table and re-deriving candidate windows every sweep.
            return Ok(0);
        };
        // The digest this pass will certify. Computed from exactly the rows
        // enumerated here, so the stamp below can never claim more than this
        // pass inspected: rows that land after this enumeration — a rescan
        // backfill filling the table back in, the wallet-event adapter
        // committing asynchronously behind the in-memory chain height, a
        // mempool transaction with no height advance at all — change the next
        // enumeration's digest and make every stamped contact eligible again.
        let table_digest = wallet_tx_table_digest(&listed);

        let stale: BTreeSet<(Identifier, Identifier)> = contact_digests
            .iter()
            .filter(|(_, _, stored)| *stored != Some(table_digest))
            .map(|(owner, contact, _)| (*owner, *contact))
            .collect();
        if stale.is_empty() {
            // Steady state — every contact was certified against exactly this
            // table. Silent on purpose: this runs on every `dashpay_sync`
            // pass, and logging it would emit a line every 15 seconds for the
            // life of the process.
            return Ok(0);
        }

        // Pass 2 (read lock): derivation context for the stale contacts only —
        // a private clone of each contact's external address pool plus its
        // xpub, so the historical range walk below never mutates resident
        // wallet state and runs outside the wallet-manager lock.
        let mut windows: Vec<ContactWindow> = {
            let wm = self.core.wallet_manager.read().await;
            let info = match wm.get_wallet_info(&self.core.wallet_id) {
                Some(info) => info,
                None => return Ok(0),
            };
            // The contact xpubs live on the immutable `Account`s in
            // `wallet.accounts`; the managed collection only holds pool
            // state. Both reads sit under the same read guard.
            let wallet = match wm.get_wallet(&self.core.wallet_id) {
                Some(wallet) => wallet,
                None => return Ok(0),
            };
            let mut out = Vec::new();
            for (key, account) in &info.core_wallet.accounts.dashpay_external_accounts {
                let owner = Identifier::from(key.user_identity_id);
                let contact = Identifier::from(key.friend_identity_id);
                if !stale.contains(&(owner, contact)) {
                    continue;
                }
                let pools = account.managed_account_type().address_pools();
                let Some(pool) = pools.first() else {
                    continue;
                };
                let key_source = wallet
                    .accounts
                    .dashpay_external_accounts
                    .get(key)
                    .map(|a| KeySource::Public(a.account_xpub))
                    .unwrap_or(KeySource::NoKeySource);
                out.push(ContactWindow {
                    owner,
                    contact,
                    pool: (*pool).clone(),
                    key_source,
                });
            }
            out
        };
        if windows.is_empty() {
            return Ok(0);
        }
        tracing::info!(
            eligible_contacts = windows.len(),
            "reconcile_sent_payments_from_tx_history: candidate contacts selected"
        );

        // Read every wallet-funded record up front. Transactions the wallet
        // did not fund (`spends_wallet_input == false`) can never be sent
        // payments — the host persists them for incoming detection and for
        // third-party transactions that pay a watched contact address, and
        // treating those as ours would fabricate `Sent` history.
        //
        // `incomplete_scan` tracks whether this pass saw the wallet's full
        // funded history. A listed txid that resolves to `Ok(None)` counts as
        // NOT seen: the FFI record path collapses backend failures, missing
        // or undecodable tx bytes, and not-yet-minable InstantSend rows into
        // `None`, so a miss on a txid the host itself enumerated means "not
        // available yet", never "does not exist". Stamping the per-contact
        // completion guard on such a pass would end recovery with records
        // still unread, so the guard stays unstamped and the next sweep
        // retries.
        struct FundedTx {
            txid: String,
            status: PaymentStatus,
            outputs: Vec<(ScriptBuf, u64)>,
        }
        let mut incomplete_scan = false;
        let txid_count = listed.len();
        let mut funded: Vec<FundedTx> = Vec::new();
        // Reported once when this sweep ends, however it ends.
        let mut transient_misses = crate::wallet::persister::TransientMissTally::default();
        // The first permanent read failure, surfaced only once the pass has
        // finished. Aborting here would throw away every record already read.
        let mut permanent_read_failure: Option<crate::changeset::PersistenceError> = None;
        for entry in listed {
            if !entry.spends_wallet_input {
                continue;
            }
            let txid = entry.txid;
            // TODO(host-transient-read-classification): preserve host record-read errors;
            // FFI currently maps every nonzero callback status to Ok(None).
            match self
                .persister
                .get_core_tx_record_or_transient_miss(&txid, &mut transient_misses)
            {
                Ok(Some(record)) => {
                    // Walk the decoded transaction's outputs, NOT
                    // `record.output_details`. Records handed back by
                    // `get_core_tx_record` are rebuilt from the host's raw
                    // transaction bytes: `transaction`, `txid` and `context`
                    // are real, every other field is a placeholder —
                    // `output_details` is always an empty vec. Matching on it
                    // silently found nothing.
                    funded.push(FundedTx {
                        txid: txid.to_string(),
                        status: sent_payment_status_for_record(&record),
                        outputs: record
                            .transaction
                            .output
                            .iter()
                            .map(|out| (out.script_pubkey.clone(), out.value))
                            .collect(),
                    });
                }
                // Not readable yet, or a transient failure read as a miss.
                // Both mean: retry on the next sweep.
                Ok(None) => {
                    incomplete_scan = true;
                    tracing::debug!(
                        %txid,
                        "reconcile_sent_payments_from_tx_history: listed tx record unavailable; will retry next sweep"
                    );
                }
                // A permanent failure will not fix itself, so deferring it
                // re-runs the whole sweep on every sync forever. Keep the first
                // one and report it after the pass: one unreadable row must not
                // void the reconstruction of every readable one.
                Err(e) => {
                    incomplete_scan = true;
                    permanent_read_failure.get_or_insert(e);
                }
            }
        }

        // Extend each contact's pool clone over the historical range before
        // matching. After a restore-from-seed the resident pool holds only
        // the initial gap window (20 addresses at index 0..), while the
        // persisted history can pay indices past it — live sends only derive
        // index N once earlier addresses were marked used, so historical
        // usage always chains within the gap limit. Standard BIP44 recovery:
        // whenever an observed output matches a derived script, keep the
        // window generated through `matched index + gap limit` and rescan
        // until no match lands near the frontier.
        let observed_scripts: BTreeSet<&ScriptBuf> = funded
            .iter()
            .flat_map(|tx| tx.outputs.iter().map(|(script, _)| script))
            .collect();
        let mut address_matches: ContactScriptIndex = BTreeMap::new();
        for window in &mut windows {
            // Seed the walk with a window WIDER than one gap limit, and do it
            // whether or not the pool already materialized addresses.
            //
            // The match-driven loop below only extends past an address it has
            // already seen paid, so it cannot cross a stretch of unused
            // indices. Those stretches are reachable in practice: `send_payment`
            // marks the chosen contact address used before `build_signed`, and a
            // failed build never rolls that back. After enough failures a later
            // successful payment lands past a hole no on-chain output bridges,
            // and on restore the recreated pool stops short of it — the sweep
            // then finds nothing and stamps the contact as swept.
            //
            // Deriving a fixed bounded window first removes the dependency on an
            // earlier match. Cost is one derivation per contact per launch.
            if window.key_source.can_derive() {
                let want = window
                    .pool
                    .gap_limit()
                    .saturating_mul(HISTORICAL_SEED_GAP_MULTIPLE);
                let have = window.pool.highest_generated().map_or(0, |i| i + 1);
                if have < want {
                    if let Err(e) = window
                        .pool
                        .generate_addresses(want - have, &window.key_source)
                    {
                        incomplete_scan = true;
                        tracing::warn!(
                            error = %e,
                            owner = %window.owner,
                            contact = %window.contact,
                            "reconcile_sent_payments_from_tx_history: seed address derivation failed; will retry next sweep"
                        );
                    }
                }
            }
            loop {
                let highest_matched = window
                    .pool
                    .addresses()
                    .values()
                    .filter(|info| observed_scripts.contains(&info.address.script_pubkey()))
                    .map(|info| info.index)
                    .max();
                let Some(highest_matched) = highest_matched else {
                    break;
                };
                let target = highest_matched.saturating_add(window.pool.gap_limit());
                let generated_through = match window.pool.highest_generated() {
                    Some(index) if index >= target => break,
                    Some(index) => index,
                    None => break,
                };
                if !window.key_source.can_derive() {
                    // No xpub to extend with — match what the resident pool
                    // already materialized, but do NOT certify completion:
                    // history past the materialized window is unreachable
                    // this pass.
                    incomplete_scan = true;
                    tracing::warn!(
                        owner = %window.owner,
                        contact = %window.contact,
                        "reconcile_sent_payments_from_tx_history: external account has no xpub; historical range walk skipped"
                    );
                    break;
                }
                if let Err(e) = window
                    .pool
                    .generate_addresses(target - generated_through, &window.key_source)
                {
                    incomplete_scan = true;
                    tracing::warn!(
                        error = %e,
                        owner = %window.owner,
                        contact = %window.contact,
                        "reconcile_sent_payments_from_tx_history: address derivation failed; will retry next sweep"
                    );
                    break;
                }
            }
            for address_info in window.pool.addresses().values() {
                address_matches
                    .entry(address_info.address.script_pubkey())
                    .or_insert((window.owner, window.contact));
            }
        }

        let mut totals: BTreeMap<(Identifier, Identifier, String), (u64, PaymentStatus)> =
            BTreeMap::new();
        let mut outputs_scanned = 0usize;
        for tx in &funded {
            for (script, value) in &tx.outputs {
                outputs_scanned += 1;
                let Some(&(owner, contact)) = address_matches.get(script) else {
                    continue;
                };
                let entry = totals
                    .entry((owner, contact, tx.txid.clone()))
                    .or_insert((0u64, tx.status));
                entry.0 += value;
                entry.1 = tx.status;
            }
        }

        tracing::info!(
            txids = txid_count,
            funded_records_read = funded.len(),
            candidate_addresses = address_matches.len(),
            outputs_scanned,
            matched_txids = totals.len(),
            "reconcile_sent_payments_from_tx_history: scan complete"
        );

        let mut wm = self.core.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) else {
            return Ok(0);
        };

        let mut recorded = 0usize;
        let mut write_failed_for: BTreeSet<(Identifier, Identifier)> = BTreeSet::new();
        for ((owner, contact, txid), (amount_duffs, status)) in totals {
            let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
                continue;
            };
            if managed.dashpay().payments.contains_key(&txid) {
                continue;
            }
            let mut entry =
                crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_sent(
                    contact,
                    amount_duffs,
                    None,
                );
            entry.status = status;
            tracing::info!(
                owner = %owner,
                contact = %contact,
                %txid,
                amount_duffs,
                ?status,
                "Recording reconstructed sent DashPay payment"
            );
            if let Err(e) = managed.record_dashpay_payment(txid, entry, &self.persister) {
                tracing::warn!(
                    error = %e,
                    "Failed to persist reconstructed sent payment; will retry next sweep"
                );
                write_failed_for.insert((owner, contact));
                continue;
            }
            recorded += 1;
        }

        // Stamp the digest of exactly the enumeration this pass scanned —
        // never a bare "done". A pass is conclusive only for that snapshot of
        // the table; any row that lands afterwards (rescan backfill,
        // asynchronous wallet-event persistence at an unchanged height, a
        // mempool transaction) changes the next enumeration's digest, so the
        // contact is swept again whichever order this sweep and
        // `reconcile_dashpay_rescan` ran in. A table that has not changed
        // costs later passes one enumeration and no record reads.
        //
        // An enumeration that came back empty still proves nothing: after a
        // restore the recurring `dashpay_sync()` can fire before the host has
        // repopulated any of its transaction table, and a zero-txid sweep is
        // indistinguishable from a wallet that genuinely has nothing to
        // reconstruct. Stamping there would end recovery until the digest
        // next changes, so leave the guard unstamped until at least one row
        // exists. The same logic gates on `incomplete_scan`: a pass that
        // could not read every wallet-funded record (or could not derive a
        // contact's historical address range) has not proven anything about
        // the records it missed.
        if !incomplete_scan && txid_count > 0 {
            for window in &windows {
                if write_failed_for.contains(&(window.owner, window.contact)) {
                    continue;
                }
                let Some(managed) = info.identity_manager.managed_identity_mut(&window.owner)
                else {
                    continue;
                };
                managed
                    .dashpay_sent_payment_reconcile_swept_table_mut()
                    .insert(window.contact, table_digest);
            }
        }
        if let Some(e) = permanent_read_failure {
            return Err(PlatformWalletError::from_load_failure(e));
        }
        Ok(recorded)
    }

    /// Flip `Pending` `Sent` [`PaymentEntry`]s to `Confirmed` when the
    /// persisted core transaction record reports the transaction final.
    ///
    /// Recovery path for sent-payment confirmation. The live verdict path
    /// (`sent_payment_verdicts` in the wallet-event adapter) flips a sent
    /// payment the moment its block / InstantSend-lock event arrives, but
    /// that is a single live event: if its store round was rejected, or a
    /// relaunch landed after the transaction confirmed but before the flip
    /// was captured, the entry would otherwise stay `Pending` forever
    /// (received payments self-heal from receival-account UTXOs; sent
    /// payments have no such ground truth). This sweep consults the
    /// persisted core tx record (txid + context) and flips any `Pending`
    /// `Sent` entry whose transaction is mined or InstantSend-locked.
    ///
    /// Its evidence class is deliberately only `Pending`: a durable `Failed`
    /// is a verdict the adapter reached with evidence this sweep cannot see
    /// (the loser's record is gone, so a read here returns nothing anyway),
    /// and confirming out of `Failed` is reserved for the adapter's own
    /// reinstatement edge.
    ///
    /// Runs as a local-only step of `dashpay_sync()` — one persister read
    /// per pending sent payment, no network round-trips. Idempotent: a
    /// `Confirmed` entry is left alone, and a transaction not yet final is
    /// retried on the next sweep.
    ///
    /// Returns the number of entries confirmed this pass.
    ///
    /// # Errors
    ///
    /// Transient persistence read failures are deferred to the next sweep;
    /// permanent ones return [`PlatformWalletError::PersisterLoad`] once the
    /// sweep has finished, so an unreadable record costs only its own
    /// confirmation and not every other pending payment's.
    pub async fn reconcile_sent_payments(&self) -> Result<usize, PlatformWalletError> {
        use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentStatus};

        // Snapshot the pending sent (owner, txid) pairs under a read lock so
        // the persister reads below don't hold the wallet lock across I/O.
        let pending: Vec<(Identifier, String)> = {
            let wm = self.core.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.core.wallet_id) else {
                return Ok(0);
            };
            let mut out = Vec::new();
            for owner in info.identity_manager.identity_ids() {
                let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                    continue;
                };
                for (txid, entry) in &managed.dashpay().payments {
                    if entry.direction == PaymentDirection::Sent
                        && entry.status == PaymentStatus::Pending
                    {
                        out.push((owner, txid.clone()));
                    }
                }
            }
            out
        };

        let mut confirmed = 0usize;
        // Reported once when this sweep ends, however it ends.
        let mut transient_misses = crate::wallet::persister::TransientMissTally::default();
        // The first permanent read failure, surfaced after the sweep so the
        // other pending payments still get their chance to confirm.
        let mut permanent_read_failure: Option<crate::changeset::PersistenceError> = None;
        for (_owner, txid_str) in pending {
            let Ok(txid) = txid_str.parse::<dashcore::Txid>() else {
                continue;
            };
            // A transient failure reads as a miss, so both are the same
            // "not final yet, look again next sweep" outcome.
            // TODO(host-transient-read-classification): preserve host record-read errors;
            // FFI currently maps every nonzero callback status to Ok(None).
            let record = match self
                .persister
                .get_core_tx_record_or_transient_miss(&txid, &mut transient_misses)
            {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(e) => {
                    permanent_read_failure.get_or_insert(e);
                    continue;
                }
            };
            // An InstantSend lock is final for DashPay display, same as a
            // mined block — one definition of "final", shared with the
            // reconstruction sweep.
            if sent_payment_status_for_record(&record) != PaymentStatus::Confirmed {
                continue;
            }
            // Flip in place via the shared confirm path (re-checks the
            // entry is still a `Pending` `Sent` under its own write lock,
            // so it stays correct if a live event raced this sweep).
            confirm_sent_payment_by_txid(
                &self.core.wallet_manager,
                &self.core.wallet_id,
                &self.persister,
                &txid_str,
            )
            .await;
            confirmed += 1;
        }
        if let Some(e) = permanent_read_failure {
            return Err(PlatformWalletError::from_load_failure(e));
        }
        Ok(confirmed)
    }
}

/// Record `Received` [`PaymentEntry`]s for a freshly detected Core
/// transaction whose outputs pay DashPay receival-account addresses.
///
/// Live-detection half of incoming-payment recording: called by the
/// wallet-event adapter
/// ([`spawn_wallet_event_adapter`](crate::changeset::core_bridge::spawn_wallet_event_adapter))
/// on every `TransactionDetected` event, so a payment from a contact
/// lands in the receiver's payment history the moment SPV sees the
/// transaction. The recurring [`IdentityWallet::reconcile_incoming_payments`]
/// sweep covers anything this misses (relaunch restore, dropped events).
///
/// Idempotent per txid — re-detections of the same transaction
/// (mempool → in-block → chain-locked) hit the existing-entry guard.
pub(crate) async fn record_incoming_dashpay_payments(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &crate::wallet::persister::WalletPersister,
    record: &key_wallet::managed_account::transaction_record::TransactionRecord,
) {
    use key_wallet::managed_account::transaction_record::OutputRole;
    use std::collections::BTreeMap;

    // Candidate outputs: received by us, with a decodable address.
    // Change outputs can't be DashPay-incoming (they pay back to our
    // standard accounts), so only `Received` is considered.
    let candidates: Vec<(dashcore::Address, u64)> = record
        .output_details
        .iter()
        .filter(|d| matches!(d.role, OutputRole::Received))
        .filter_map(|d| Some((d.address.clone()?, d.value)))
        .collect();
    if candidates.is_empty() {
        return;
    }
    let txid = record.txid.to_string();

    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return;
    };

    let mut totals: BTreeMap<(Identifier, Identifier), u64> = BTreeMap::new();
    for (address, value) in candidates {
        if let Some(m) =
            DashPayView::<crate::broadcaster::SpvBroadcaster>::match_in_collection(info, &address)
        {
            *totals
                .entry((m.user_identity_id, m.friend_identity_id))
                .or_default() += value;
        }
    }

    record_received_payment_totals(
        info,
        persister,
        totals
            .into_iter()
            .map(|((owner, contact), amount_duffs)| (owner, contact, txid.clone(), amount_duffs)),
        "live",
    );
}

/// Record a `Received` [`PaymentEntry`] for each `(owner, contact, txid,
/// amount_duffs)` total, applying the shared txid-dedup guard so an existing
/// entry for a txid (including the owner's own `Sent` record when both
/// identities live in one wallet) is never overwritten.
///
/// Shared by the live-detection path ([`record_incoming_dashpay_payments`],
/// per-tx totals) and the reconcile sweep
/// ([`IdentityWallet::reconcile_incoming_payments`], per-account totals), so
/// the dedup guard and `PaymentEntry` construction cannot drift between them.
/// A failed persist is logged and skipped — the reconcile sweep re-derives it
/// from UTXOs next pass. `context` labels the log line for the calling path.
/// Returns the number of newly recorded entries.
fn record_received_payment_totals(
    info: &mut PlatformWalletInfo,
    persister: &crate::wallet::persister::WalletPersister,
    totals: impl IntoIterator<Item = (Identifier, Identifier, String, u64)>,
    context: &'static str,
) -> usize {
    let mut recorded = 0usize;
    for (owner, contact, txid, amount_duffs) in totals {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        if managed.dashpay().payments.contains_key(&txid) {
            continue;
        }
        tracing::info!(
            owner = %owner,
            contact = %contact,
            %txid,
            amount_duffs,
            context,
            "Recording incoming DashPay payment"
        );
        // Self-healing path: a failed persist is re-derived from UTXOs
        // on the next reconcile sweep, so log and continue.
        if let Err(e) = managed.record_dashpay_payment(
            txid,
            crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_received(
                contact,
                amount_duffs,
                None,
            ),
            persister,
        ) {
            tracing::warn!(error = %e, context, "Failed to persist incoming payment; will retry next sweep");
        }
        recorded += 1;
    }
    recorded
}

/// Release the reservation on a contact payment address whose transaction
/// never left this process. Caller holds the manager write lock the
/// reservation was taken under, so nothing has observed or persisted it since.
fn release_unsent_contact_address(
    info: &mut PlatformWalletInfo,
    key: &DashpayAccountKey,
    payment_address: &dashcore::Address,
) {
    if let Some(external_account) = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(key)
    {
        release_address_reservation(external_account, payment_address);
    }
}

/// Whether a resident transaction record of this contact account pays
/// `script`. Records can be evicted once final, so this is a second check
/// next to the address's used flag, never the only one.
pub(super) fn contact_address_paid_on_chain(
    account: &key_wallet::managed_account::ManagedCoreFundsAccount,
    script: &dashcore::ScriptBuf,
) -> bool {
    account.transactions().values().any(|record| {
        record
            .transaction
            .output
            .iter()
            .any(|output| &output.script_pubkey == script)
    })
}

/// Order-independent digest of an enumerated wallet transaction table:
/// SHA-256 over the sorted `(txid, spends_wallet_input)` rows.
///
/// This is what the sent-payment reconstruction sweep stamps per contact —
/// the pass certifies exactly the rows it enumerated, nothing beyond them.
/// The funded flag is part of the digest on purpose: a host correcting a
/// row's wallet-funded attribution changes the table's meaning for the
/// sweep without adding or removing a txid, and must re-trigger it.
/// In-memory only, never persisted — no cross-version stability required.
fn wallet_tx_table_digest(listed: &[crate::changeset::traits::ListedCoreTxid]) -> [u8; 32] {
    use dashcore::hashes::{sha256, HashEngine};

    let mut rows: Vec<([u8; 32], bool)> = listed
        .iter()
        .map(|entry| (*entry.txid.as_byte_array(), entry.spends_wallet_input))
        .collect();
    rows.sort_unstable();
    let mut engine = sha256::Hash::engine();
    for (txid, funded) in rows {
        engine.input(&txid);
        engine.input(&[funded as u8]);
    }
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// Whether a transaction record is final enough for a `Sent`
/// [`PaymentEntry`] — the ONE definition of "final for DashPay display",
/// shared by the wallet-event adapter's live verdict path
/// (`sent_payment_verdicts`), the reconcile sweep, and the tx-history
/// reconstruction sweep, so the three can never disagree.
///
/// An **InstantSend lock counts as final**: it is effectively irreversible,
/// so the user sees `Confirmed` without waiting for the surrounding block. A
/// bare mempool sighting does not — the payment genuinely is still pending.
pub(crate) fn sent_payment_status_for_record(
    record: &key_wallet::managed_account::transaction_record::TransactionRecord,
) -> crate::wallet::identity::types::dashpay::payment::PaymentStatus {
    use crate::wallet::identity::types::dashpay::payment::PaymentStatus;
    use key_wallet::transaction_checking::TransactionContext;

    if record.is_confirmed() || matches!(record.context, TransactionContext::InstantSend(_)) {
        PaymentStatus::Confirmed
    } else {
        PaymentStatus::Pending
    }
}

/// Flip the `Pending` `Sent` [`PaymentEntry`] under `txid` (if any) to
/// `Confirmed`, in place, preserving amount/memo/counterparty.
///
/// No-op when no entry exists for `txid`, it is not a `Sent` entry, or it
/// is already past `Pending` (so repeated confirmed re-detections are
/// idempotent and skip the persistence round). Separated from the event
/// glue above so the state transition is unit-testable without
/// constructing a full `TransactionRecord`.
async fn confirm_sent_payment_by_txid(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &crate::wallet::persister::WalletPersister,
    txid: &str,
) {
    use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentStatus};

    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return;
    };

    // The sent transaction belongs to one managed identity; find the
    // `Pending` `Sent` entry under this txid and confirm it in place.
    for owner in info.identity_manager.identity_ids() {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        let confirmed = match managed.dashpay().payments.get(txid) {
            Some(entry)
                if entry.direction == PaymentDirection::Sent
                    && entry.status == PaymentStatus::Pending =>
            {
                let mut updated = entry.clone();
                updated.status = PaymentStatus::Confirmed;
                updated
            }
            _ => continue,
        };
        tracing::info!(owner = %owner, %txid, "Confirming sent DashPay payment");
        if let Err(e) = managed.record_dashpay_payment(txid.to_string(), confirmed, persister) {
            tracing::warn!(
                error = %e,
                "Failed to persist sent-payment confirmation; will retry on next detection"
            );
        }
        // txid is unique — only one identity can hold this entry.
        break;
    }
}

/// How [`reserve_contact_payment_address`] claims the address it selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContactAddressClaim {
    /// Marked used at once — an address handed to a payout this wallet does
    /// not broadcast, which is never released.
    Used,
    /// Marked reserved, to be settled used or released once the broadcast's
    /// outcome is known. A payment key-wallet observes at the address in the
    /// meantime promotes it to used, and the release leaves that alone.
    Reserved,
}

/// The contact's external account and the xpub its addresses derive from.
/// With `generation`, a wallet removed or re-created since that generation
/// was taken is reported as not found.
pub(super) fn contact_external_account<'w>(
    wm: &'w mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    generation: Option<&Arc<WalletGeneration>>,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
) -> Result<
    (
        key_wallet::bip32::ExtendedPubKey,
        &'w mut key_wallet::managed_account::ManagedCoreFundsAccount,
    ),
    PlatformWalletError,
> {
    let key = contact_key(from_identity_id, to_contact_id);
    // Look up the external account in the *immutable* AccountCollection on
    // `Wallet`. The ManagedAccountCollection only stores the managed state;
    // the xpub lives on the immutable Account in `wallet.accounts`.
    // For a watch-only external account we stored the contact's xpub directly
    // as `account_xpub` on the Account struct — look it up via DashpayAccountKey.
    let contact_xpub = wm
        .get_wallet(&wallet_id)
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?
        .accounts
        .dashpay_external_accounts
        .get(&key)
        .map(|a| a.account_xpub)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "No DashpayExternalAccount found for contact {} — call \
                 register_external_contact_account first",
                to_contact_id
            ))
        })?;
    let external_account = wm
        .get_wallet_info_mut(&wallet_id)
        .filter(|info| generation.is_none_or(|g| Arc::ptr_eq(&info.generation, g)))
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&key)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "No managed DashpayExternalAccount found for contact {}",
                to_contact_id
            ))
        })?;
    Ok((contact_xpub, external_account))
}

/// Mark used every next available address a resident record pays — paid by
/// another device on the same seed without the pool marking it — so the next
/// payment does not link to it on-chain. Each pass marks one more address,
/// so the walk ends. Returns whether any address was marked.
fn mark_contact_addresses_paid_on_chain(
    external_account: &mut key_wallet::managed_account::ManagedCoreFundsAccount,
    contact_xpub: &key_wallet::bip32::ExtendedPubKey,
) -> Result<bool, PlatformWalletError> {
    // Collected only once a first candidate is found paid, the rare case:
    // the walk then checks every further candidate against them.
    let mut paid_scripts: Option<HashSet<dashcore::ScriptBuf>> = None;
    let mut marked = false;
    loop {
        let candidate = external_account
            .next_address(Some(contact_xpub))
            .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
        let script = candidate.script_pubkey();
        let paid = match &paid_scripts {
            Some(scripts) => scripts.contains(&script),
            None => contact_address_paid_on_chain(external_account, &script),
        };
        if !paid {
            return Ok(marked);
        }
        if paid_scripts.is_none() {
            paid_scripts = Some(
                external_account
                    .transactions()
                    .values()
                    .flat_map(|record| record.transaction.output.iter())
                    .map(|output| output.script_pubkey.clone())
                    .collect(),
            );
        }
        if !external_account.mark_address_used(&candidate) {
            return Err(PlatformWalletError::TransactionBuild(format!(
                "derived payment address {candidate} is not in the external account pool"
            )));
        }
        marked = true;
    }
}

/// Run [`mark_contact_addresses_paid_on_chain`] for one contact and, when it
/// marked anything, snapshot the pool to store after the guard drops. Caller
/// holds the manager write lock.
pub(super) fn record_contact_addresses_paid_on_chain(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    generation: Option<&Arc<WalletGeneration>>,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
) -> Result<Option<PlatformWalletChangeSet>, PlatformWalletError> {
    let (contact_xpub, external_account) =
        contact_external_account(wm, wallet_id, generation, from_identity_id, to_contact_id)?;
    Ok(
        mark_contact_addresses_paid_on_chain(external_account, &contact_xpub)?
            .then(|| pool_changeset(from_identity_id, to_contact_id, external_account)),
    )
}

/// Select and claim from the one authoritative pool shared by Core sends
/// and externally funded contact payouts. Run
/// [`record_contact_addresses_paid_on_chain`] first, so the selection skips
/// an address a resident record already pays. Caller holds the manager
/// write lock.
fn reserve_contact_payment_address(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: WalletId,
    from_identity_id: &Identifier,
    to_contact_id: &Identifier,
    claim: ContactAddressClaim,
) -> Result<(dashcore::Address, PlatformWalletChangeSet), PlatformWalletError> {
    let (contact_xpub, external_account) =
        contact_external_account(wm, wallet_id, None, from_identity_id, to_contact_id)?;
    let payment_address = external_account
        .next_address(Some(&contact_xpub))
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;

    // `next_address`/`next_unused` only *selects* (and, when the
    // gap-window is exhausted, generates) the next available address —
    // it does NOT change its state. DIP-15 per-payment rotation requires
    // that once we commit this address to a payment it never be handed
    // out again, so claim it now, on the resident external account,
    // before the snapshot below captures the pool. A miss would mean the
    // address vanished from the pool between derivation and this call —
    // a real invariant break, so fail loud rather than silently ship an
    // un-rotated address.
    let claimed = match claim {
        ContactAddressClaim::Used => external_account.mark_address_used(&payment_address),
        ContactAddressClaim::Reserved => reserve_address(external_account, &payment_address),
    };
    if !claimed {
        return Err(PlatformWalletError::TransactionBuild(format!(
            "derived payment address {payment_address} is not in the external \
             account pool — cannot claim it"
        )));
    }

    // Snapshot the claim (and any gap-window extension)
    // `next_address` + the claim just applied to the
    // external account's pool, as an owned changeset. The snapshot is
    // captured here — while the pool is still borrowed under the
    // guard — so the persisted state is exactly the flip just made,
    // but the `persister.store` call itself is deferred until after
    // this write guard is released (see below, before the broadcast).
    // The host persistence callback must not run while the
    // wallet-manager write lock is held: a slow host write would stall
    // every other wallet accessor for its duration, and a host store
    // that re-entered any manager API would deadlock the non-reentrant
    // lock.
    let claim_changeset = pool_changeset(from_identity_id, to_contact_id, external_account);

    Ok((payment_address, claim_changeset))
}

// ---------------------------------------------------------------------------
// Send payment to contact
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Reserve a fresh DIP-15 Core payout address without selecting Core funds.
    ///
    /// Use this after the user confirms a Platform or shielded withdrawal to
    /// a contact. The address shares the Core send pool and its used flag is
    /// persisted before it is returned. Once exposed, it is never released,
    /// including when the withdrawal is rejected or its outcome is unknown.
    /// Do not call this for previews: every successful call consumes an index.
    /// This does not submit a payment or record payment history.
    pub async fn reserve_payment_address<C>(
        &self,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        provider: &C,
    ) -> Result<dashcore::Address, PlatformWalletError>
    where
        C: crate::wallet::identity::network::contact_requests::ContactCryptoProvider + Sync,
    {
        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;
        let _payment_guard = self.persister.lock_contact_payments().await;
        let (address, changeset) = {
            let mut wm = self.core.wallet_manager.write().await;
            // Stored with the claim's own snapshot below.
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.core.wallet_id,
                None,
                from_identity_id,
                to_contact_id,
            )?;
            reserve_contact_payment_address(
                &mut wm,
                self.core.wallet_id,
                from_identity_id,
                to_contact_id,
                ContactAddressClaim::Used,
            )?
        };
        // Host persistence may re-enter wallet APIs, so never invoke it under
        // the manager guard. Failure must not expose an unpersisted address,
        // and a flush that succeeded is no proof by itself: another flush of
        // the wallet's records may have taken the reservation and failed for
        // good, dropping it, or have written an older state of the contact's
        // addresses after it (`WalletPersister::store_durably`). The address
        // then stays used in memory and is not handed out.
        self.persister
            .store_durably(changeset)
            .map_err(|not_durable| match not_durable {
                NotDurable::Store(e) => self.persister.classify_store_failure(e),
                not_flushed => PlatformWalletError::Persistence(format!(
                    "failed to flush payment-address reservation: {not_flushed}"
                )),
            })?;
        Ok(address)
    }

    /// Send a Core payment to a DashPay contact.
    ///
    /// Derives the next payment address from the contact's `DashpayExternalAccount`
    /// address pool, builds and broadcasts the transaction via the injected
    /// broadcaster, and records the [`PaymentEntry`] on the sender's
    /// [`ManagedIdentity`].
    ///
    /// # Prerequisite
    ///
    /// `register_external_contact_account` must have been called first so the
    /// watch-only account (and hence its address pool) is available in the
    /// wallet manager. Returns [`PlatformWalletError::InvalidIdentityData`] if
    /// no external account exists for this contact pair.
    ///
    /// # Arguments
    ///
    /// * `from_identity_id` - Our identity that is sending the payment.
    /// * `to_contact_id`    - The contact's identity.
    /// * `amount_duffs`     - Amount to send in duffs (1 DASH = 1e8 duffs).
    /// * `memo`             - Optional free-text memo to attach to the entry.
    /// * `signer`           - Keychain-backed [`key_wallet::signer::Signer`]
    ///   that produces each funding input's ECDSA signature on demand. The
    ///   wallet seed is never made resident — every signature is derived and
    ///   wiped inside the signer (mirrors `core_wallet::send_to_addresses`).
    /// * `provider`         - [`ContactCryptoProvider`] used to drain any
    ///   deferred contact-crypto build for this contact before the send. The
    ///   original sender's external-account build is enqueued by the signerless
    ///   sweep and completed only by a later contact-crypto drain;
    ///   draining here (with a signer present) builds the account on demand so
    ///   the very first send after establishing a contact succeeds instead of
    ///   failing the external-account lookup below. The drain runs behind the
    ///   seed-binding gate
    ///   ([`DashPayView::drain_pending_contact_crypto_verified`]), so a
    ///   provider that does not resolve this wallet's seed fails the payment
    ///   with [`PlatformWalletError::SeedMismatch`] before anything is
    ///   registered.
    ///
    /// # Returns
    ///
    /// The `Txid` of the broadcast transaction, the newly created
    /// [`PaymentEntry`] recording the outgoing payment, and the exact
    /// network fee in duffs (inputs − outputs) of the broadcast
    /// transaction.
    pub async fn send_payment<S, C>(
        &self,
        from_identity_id: &Identifier,
        to_contact_id: &Identifier,
        amount_duffs: u64,
        memo: Option<String>,
        signer: &S,
        provider: &C,
    ) -> Result<
        (
            dashcore::Txid,
            crate::wallet::identity::types::dashpay::payment::PaymentEntry,
            u64, // network fee in duffs, from the broadcast transaction
        ),
        PlatformWalletError,
    >
    where
        S: key_wallet::signer::Signer,
        C: crate::wallet::identity::network::contact_requests::ContactCryptoProvider + Sync,
    {
        use crate::wallet::core::core_transaction_builder;
        use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;

        let account_index = CONTACT_ACCOUNT_INDEX.get();

        // Complete any deferred contact-crypto build before resolving the
        // external account. The signerless sweep enqueues the original
        // sender's `RegisterExternal` op and never builds it inline; with a
        // signer present here we drain first so the account exists for the
        // lookup below. Idempotent and a cheap no-op when the queue is empty.
        // Run BEFORE acquiring the wallet-manager write guard — the drain
        // re-acquires that (non-reentrant) lock internally.
        //
        // Through the SEED-VERIFIED primitive, not the raw drain. This runs
        // the same `RegisterReceiving` / `RegisterExternal` ops the unlock and
        // FFI drains run, and it runs them before any funding input is signed
        // — so a `provider` resolving the wrong seed (a mis-mapped
        // Keychain/Keystore slot) would register a contact account derived
        // from the wrong seed and only THEN fail the send on bad signatures.
        // `register_contact_account` keys its existence check on `(index, us,
        // them)` rather than on the xpub, so the wrong account is never
        // revisited and the wallet permanently watches addresses nobody pays
        // to. A payment through a wrong-seed provider cannot succeed anyway,
        // so the refusal fails the send with the typed `SeedMismatch` instead
        // of being allowed to write first and fail second.
        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;

        // The generation's lifecycle gate, held through the broadcast and the
        // record, as `send_prepared_payment` holds it: a teardown cannot
        // complete while this payment is on its way to the network, and a
        // wallet removed or re-created before it was taken sends nothing.
        // Taken before the contact-payment gate, in the same order.
        let lifecycle_generation = self
            .core
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.core.wallet_id)
            .map(|info| Arc::clone(&info.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id)))?;
        let _lifecycle = lifecycle_generation.payment_guard().await;
        let still_current = self
            .core
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.core.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &lifecycle_generation));
        if !still_current {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.core.wallet_id,
            )));
        }
        let _payment_guard = self.persister.lock_contact_payments().await;

        // Addresses a resident record pays but the pool still shows
        // available are marked used and stored first, on their own: the
        // send below can still fail before it stores anything, and that
        // evidence must not depend on it. A failed store fails the send
        // before anything is reserved, and the host sees the store's error:
        // carried on, a send that then failed to build would report only the
        // build failure while the mark sat in memory alone. The mark stays in
        // memory and rides the contact's next stored pool snapshot. (The
        // prepared path likewise returns this store's failure, on refusal.)
        let found_paid = {
            let mut wm = self.core.wallet_manager.write().await;
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.core.wallet_id,
                None,
                from_identity_id,
                to_contact_id,
            )?
        };
        if let Some(changeset) = found_paid {
            self.store_durably(changeset)?;
        }

        let (
            payment_address,
            reservation_changeset,
            tx,
            fee,
            funding_accounts,
            in_broadcast_pin,
            generation,
        ) = {
            let mut wm = self.core.wallet_manager.write().await;

            let (payment_address, reservation_changeset) = reserve_contact_payment_address(
                &mut wm,
                self.core.wallet_id,
                from_identity_id,
                to_contact_id,
                ContactAddressClaim::Reserved,
            )?;
            let key = contact_key(from_identity_id, to_contact_id);
            let (wallet, info) = wm
                .get_wallet_and_info_mut(&self.core.wallet_id)
                .ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
                })?;

            let current_height = info.core_wallet.synced_height();

            // Pool the same funding set as a plain send: BIP44 + BIP32 +
            // every DashPay receiving account. Pinning this path to BIP44
            // alone would make a wallet whose balance has moved into
            // contact-receiving accounts hit "Insufficient funds" on a screen
            // showing plenty.
            //
            // Order is load-bearing: BIP44 is offered first, and the builder
            // takes the change address from the first funding source, so
            // change keeps returning to BIP44. CoinJoin stays out by
            // construction — spending mixed outputs alongside transparent ones
            // links them and undoes the mixing — and so do the contact
            // *external* accounts, which hold the counterparty's xpub and no
            // key this wallet can sign with.
            let mut builder = core_transaction_builder()
                .set_current_height(current_height)
                .set_selection_strategy(SelectionStrategy::LargestFirst)
                .add_output(&payment_address, amount_duffs);

            // Derivation paths for every offered UTXO, since the signer closure
            // below cannot resolve them from one account.
            let mut funding_paths: std::collections::HashMap<
                dashcore::Address,
                key_wallet::bip32::DerivationPath,
            > = std::collections::HashMap::new();
            // Accounts whose UTXOs were OFFERED to selection. A superset of the
            // contributors — releasing a reservation on an account that
            // supplied nothing is a no-op, and the superset is what keeps the
            // rejection path from stranding inputs in an account we forgot.
            let mut offered_accounts: Vec<key_wallet::account::AccountType> = Vec::new();

            for &preference in crate::SEND_FUNDING_SOURCES.iter() {
                for at in crate::wallet::core::resolve_source_accounts(
                    &info.core_wallet.accounts,
                    preference,
                    account_index,
                ) {
                    if offered_accounts.contains(&at) {
                        continue;
                    }
                    // A source the wallet simply does not have contributes
                    // nothing rather than failing the send — a wallet with no
                    // BIP32 account, or no contacts, still pays from BIP44.
                    let (Some(account), Some(managed)) = (
                        wallet.accounts.account_of_type(at),
                        info.core_wallet.accounts.funds_account_mut(&at),
                    ) else {
                        continue;
                    };
                    for utxo in managed.utxos.values() {
                        if let Some(path) = managed.address_derivation_path(&utxo.address) {
                            funding_paths.insert(utxo.address.clone(), path);
                        }
                    }
                    builder = builder.add_funding(managed, account);
                    offered_accounts.push(at);
                }
            }
            if offered_accounts.is_empty() {
                release_unsent_contact_address(info, &key, &payment_address);
                return Err(PlatformWalletError::TransactionBuild(
                    "no spendable funding account (BIP44/BIP32/DashPay receiving) found"
                        .to_string(),
                ));
            }

            // Sign through the injected signer (blanket
            // `impl<S: Signer> TransactionSigner for S`) rather than the
            // resident `wallet`, so funding-input signatures are produced
            // from Keychain-derived keys without a resident seed.
            // `build_signed` returns the fee the transaction actually
            // pays — Σ(selected input values) − Σ(output values), a
            // dropped sub-dust change remainder included — since
            // rust-dashcore#872 (pinned above). No caller-side
            // recomputation needed.
            let (tx, fee) = match builder
                .build_signed(signer, |addr| funding_paths.get(&addr).cloned())
                .await
            {
                Ok(built) => built,
                Err(e) => {
                    // Nothing was signed to completion, persisted (the
                    // reservation store below is unreachable from here) or
                    // broadcast: release the reservation. Leaving it would let
                    // every failed build (insufficient funds retried by the
                    // user, a signer refusing) skip one more index with no
                    // bound; enough of them before one successful payment
                    // would put that payment beyond any gap-limit walk a
                    // restore-from-seed can perform, hiding it from
                    // sent-payment reconstruction.
                    release_unsent_contact_address(info, &key, &payment_address);
                    // Coins that are not final yet would have funded it: say
                    // so, as `finalize_transaction` does, so the host shows
                    // "wait" and not a build failure.
                    return Err(funds_awaiting_finality(&e)
                        .unwrap_or_else(|| PlatformWalletError::TransactionBuild(e.to_string())));
                }
            };

            // Refuse a selection that picked an input pinned by an IN-FLIGHT
            // BROADCAST dispatch (`WalletGeneration::pin_in_broadcast`): our
            // own selection swept that dispatch's aged reservation (catch-up
            // advanced past key-wallet's TTL while it was suspended
            // pre-submission) and re-reserved the input, so completing this
            // payment would race the pinned, already-signed transaction on
            // the wire. Same backstop as `finalize_transaction` and the
            // asset-lock build. The `build_signed` reservation is token-less;
            // the by-outpoint release is exact because the write guard has
            // been held since selection — and it must sweep EVERY account
            // that offered funding (pooled selection), the same superset the
            // rejected-broadcast release below uses; accounts that supplied
            // nothing no-op. Release the address reservation exactly like the
            // build-failure arm above — nothing was persisted or broadcast.
            if let Some(outpoint) = info.generation.in_broadcast_conflict(&tx) {
                for at in &offered_accounts {
                    if let Some(managed) = info.core_wallet.accounts.funds_account_mut(at) {
                        managed.release_reservation(&tx);
                    }
                }
                release_unsent_contact_address(info, &key, &payment_address);
                // Typed, and the SAME variant the other two choke points
                // return — see `PlatformWalletError::InputMidBroadcast`.
                return Err(PlatformWalletError::InputMidBroadcast { outpoint });
            }

            // …and FENCE THIS SELECTION IN TURN, before the write guard drops.
            //
            // The check above is only half of the contract. It stops this build
            // from consuming an input another dispatch has fenced; without the
            // pin, the transaction this build just signed carries no fence of
            // its own, and everything below — the durability store, and the
            // `broadcaster.broadcast(&tx)` await — runs unfenced. The
            // broadcaster can suspend before submission; catch-up can advance
            // `last_processed_height` past key-wallet's 24-block reservation
            // TTL in that gap; a competing build then sweeps and re-reserves
            // this very input, finds no fence on it, passes its own copy of the
            // check above, and completes — after which THIS future resumes and
            // puts its already-signed transaction on the wire against an input
            // reassigned to another payment.
            //
            // So the pin is installed under the guard that just proved the
            // reservation is ours, making check-and-pin one atomic step, and it
            // outlives the guard exactly the way the finalized-handle dispatch's
            // does (`CoreWallet::dispatch_unexpired`). It is settled on every
            // exit below: released on a definitive pre-send failure (the
            // durability abort, a rejected broadcast), and left as a
            // pending-spend fence on every other outcome — accepted, ambiguous,
            // or this future being cancelled/unwound mid-broadcast, which
            // `InBroadcastPin::drop` covers without any code here.
            let in_broadcast_pin = info.generation.pin_in_broadcast(&tx);

            (
                payment_address,
                reservation_changeset,
                tx,
                fee,
                offered_accounts,
                in_broadcast_pin,
                info.generation.clone(),
            )
        };

        // Persist the address reservation now that the wallet-manager write
        // guard is released, but BEFORE the broadcast below, and flushed on a
        // buffering backend. Durability must precede broadcast: once the
        // transaction is on the network the address is publicly spent-to,
        // and a relaunch that rehydrated the pool from a stale snapshot would
        // re-hand the SAME address to the next payment — breaking DIP-15
        // per-payment rotation and linking the payments on-chain. The FFI
        // host reloads a stored reservation as used; SQLite does not yet
        // rehydrate a contact's pool at all (dashpay/platform#5548).
        if let Err(e) = self.store_durably(reservation_changeset) {
            // A definitive PRE-SEND failure: the broadcaster below was never
            // reached, so the transaction provably is not on the wire. Its
            // address, its inputs and the fence are all released. The verdict
            // goes on the pin first, synchronously, so a cancellation from
            // here on settles the fence as released. The address goes back
            // before the inputs, as in `send_prepared_payment`'s store-failure
            // arm: the contact-payment gate is still held here, so no other
            // build is between them. Then the inputs, under the still-live fence,
            // and the fence last. Carrying the fence or the inputs past this
            // point would hold them against every later build with no
            // transaction to protect, and the user's immediate retry would
            // fail on a spurious insufficient-funds.
            let mut in_broadcast_pin = in_broadcast_pin;
            in_broadcast_pin.settle_released_on_drop();
            self.settle_payment_address_gated(
                &generation,
                from_identity_id,
                to_contact_id,
                &payment_address,
                AddressOutcome::NotSent,
            )
            .await;
            release_reservation_after_rejected_broadcast(
                &self.core.wallet_manager,
                &self.core.wallet_id,
                &funding_accounts,
                &tx,
                None,
            )
            .await;
            in_broadcast_pin.settle_released();
            return Err(e);
        }

        // Durability is complete. Other contact payments can reserve while
        // this broadcast awaits the network; settling the reservation takes
        // the gate again.
        drop(_payment_guard);

        // --- 3. Broadcast the transaction, releasing the build's UTXO
        // reservation if the broadcast is definitively rejected pre-send. ---
        // Release across EVERY account that offered inputs, not just BIP44:
        // now that the build pools funding, a rejected broadcast whose inputs
        // came from a BIP32 or contact-receiving account would otherwise leave
        // those reserved until the TTL backstop, and an immediate retry would
        // fail with a spurious insufficient-funds.
        // The pin installed under the build guard is held across this await —
        // that is the whole point of it — and settled on the way out. Only a
        // definitive rejection releases the inputs; every other outcome leaves
        // the pending-spend fence standing until the wallet observes the spend.
        // A cancellation or unwind inside `broadcast`
        // reaches neither arm and settles as pending through
        // `InBroadcastPin::drop`, which is the conservative direction.
        let broadcast_result = match self.core.broadcaster.broadcast(&tx).await {
            Err(e) if matches!(e, crate::broadcaster::BroadcastError::Rejected { .. }) => {
                // Provably nothing on the wire: free the fence alongside the
                // reservation, so the instructed immediate retry can reselect.
                //
                // The verdict is recorded on the pin FIRST, synchronously —
                // before the cleanup await below gives cancellation its first
                // opportunity. The pin itself stays live across that cleanup
                // (its dispatching hold is what keeps the fence up), but a
                // drop anywhere after this line settles the fence as
                // RELEASED. The pin's pending-on-drop default is correct only
                // while the outcome is unknown; here rejection is ESTABLISHED,
                // and settling a cancelled cleanup as a pending spend would
                // fence inputs of a transaction proven never sent — a fence no
                // observed spend could ever clear, held for the manager's
                // lifetime since the pending phase carries no deadline by
                // design.
                let mut in_broadcast_pin = in_broadcast_pin;
                in_broadcast_pin.settle_released_on_drop();
                //
                // ORDER MATTERS — the input cleanup runs under the still-live
                // fence, and only then does the pin come down. The cleanup is an
                // `.await`: it must re-acquire the wallet-manager read lock, and
                // on this path it carries NO reservation token, so it performs an
                // unconditional `release_reservation`. Releasing the fence first
                // would open a window in which this input is neither fenced nor
                // — once catch-up has swept the build's reservation — reserved.
                // A build already queued on the manager write lock could take it
                // in that window, pass the now-absent conflict check, and drop
                // the lock with its external signer still pending (finalized
                // builds install no pin until broadcast); the unconditional
                // cleanup would then delete THAT build's newer reservation, and
                // a second finalization could reserve and sign the same input —
                // two live conflicting handles.
                //
                // With the fence held across the cleanup there is no such window:
                // a queued build that runs first meets the fence and rolls back
                // its own selection, so there is never a newer reservation for
                // the unconditional release to clobber. `release_reservation_
                // after_rejected_broadcast` documents this ordering requirement
                // for exactly this reason.
                release_reservation_after_rejected_broadcast(
                    &self.core.wallet_manager,
                    &self.core.wallet_id,
                    &funding_accounts,
                    &tx,
                    // This path does not thread the build's reservation token
                    // either; keep the historical unconditional release.
                    None,
                )
                .await;
                in_broadcast_pin.settle_released();
                // Then the address. The inputs go first, as in
                // `send_prepared_payment`, whose finalized-broadcast path
                // releases them itself: the address release waits on the
                // contact-payment gate, and a send cancelled there must not
                // keep its inputs reserved until the TTL. A build that takes
                // the freed inputs before the address returns pays the next
                // index; this one is available again, inside the gap window.
                // Leaving it claimed would let every rejected send widen the
                // off-chain gap in the used range by one, with no bound. Only
                // the reservation is released: a payment the wallet observed
                // at this address meanwhile — another device on the same
                // seed — has already promoted it to used and keeps it so, even
                // after a ChainLock evicted its record.
                self.settle_payment_address(
                    &generation,
                    from_identity_id,
                    to_contact_id,
                    &payment_address,
                    AddressOutcome::NotSent,
                )
                .await;
                Err(e)
            }
            other => {
                // Accepted, or an ambiguous `MaybeSent`. The transaction may be
                // on the network, and this manager may be running the DAPI
                // broadcaster, which injects nothing locally — so the inputs are
                // still selectable here and must stay fenced until an observed
                // spend says otherwise.
                in_broadcast_pin.settle_pending_spend();
                // Went out or may have: the address becomes used.
                self.settle_payment_address(
                    &generation,
                    from_identity_id,
                    to_contact_id,
                    &payment_address,
                    AddressOutcome::Sent,
                )
                .await;
                other
            }
        };
        let txid = broadcast_result?;

        tracing::info!(
            from_identity = %from_identity_id,
            to_contact = %to_contact_id,
            amount_duffs,
            %txid,
            payment_address = %payment_address,
            "DashPay payment broadcast"
        );

        // --- 4. Record the outgoing payment on the sender's ManagedIdentity. ---
        // The payment is on the wire from here on, so nothing below may fail
        // the call: an error would read as "not sent" and invite the user to
        // pay again. A record that cannot be written is logged instead, as in
        // `send_prepared_payment`; the sent-payment reconstruction from the
        // wallet's transaction history (`reconcile_sent_payments_from_tx_history`)
        // rebuilds it, without the memo.
        let entry = crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_sent(
            *to_contact_id,
            amount_duffs,
            memo,
        );
        {
            let mut wm = self.core.wallet_manager.write().await;
            // Bound to the funding generation: a wallet re-created meanwhile
            // must not receive this payment.
            let recorded = match wm
                .get_wallet_info_mut(&self.core.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &generation))
                .and_then(|info| info.identity_manager.managed_identity_mut(from_identity_id))
            {
                Some(managed) => managed
                    .record_dashpay_payment(txid.to_string(), entry.clone(), &self.persister)
                    .map_err(|e| e.to_string()),
                None => Err(
                    "sender identity not found, or the wallet was removed or re-created"
                        .to_string(),
                ),
            };
            if let Err(e) = recorded {
                tracing::error!(
                    %txid,
                    error = %e,
                    "DashPay payment broadcast but not recorded locally"
                );
            }
        }

        Ok((txid, entry, fee))
    }
}

#[cfg(test)]
mod tests;
