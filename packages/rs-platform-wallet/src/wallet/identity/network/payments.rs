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
use crate::changeset::PlatformWalletChangeSet;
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

        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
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
        let mut durable_cursors = self.durable_cursors.lock().await;
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(None);
        };
        let durable = durable_cursors.get(&self.wallet_id).copied();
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
                wallet_id = %hex::encode(self.wallet_id),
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
                wallet_id = %hex::encode(self.wallet_id),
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
            let unstorable =
                self.sync_fault.load(std::sync::atomic::Ordering::Relaxed) || record.store_refused;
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
                wallet_id = %hex::encode(self.wallet_id),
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
        let faulted = self.sync_fault.load(std::sync::atomic::Ordering::Relaxed);
        let settled = if !self.persister.persists_backfill_coverage() {
            Settled::Installed { durable: false }
        } else if faulted {
            tracing::warn!(
                wallet_id = %hex::encode(self.wallet_id),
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
                        wallet_id = %hex::encode(self.wallet_id),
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
                        wallet_id = %hex::encode(self.wallet_id),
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
                    durable_cursors
                        .insert(self.wallet_id, crate::changeset::DurableCursor::at(cursor));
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
            let wm = self.wallet_manager.read().await;
            let info = match wm.get_wallet_info(&self.wallet_id) {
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
            let wm = self.wallet_manager.read().await;
            let info = match wm.get_wallet_info(&self.wallet_id) {
                Some(info) => info,
                None => return Ok(0),
            };
            // The contact xpubs live on the immutable `Account`s in
            // `wallet.accounts`; the managed collection only holds pool
            // state. Both reads sit under the same read guard.
            let wallet = match wm.get_wallet(&self.wallet_id) {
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

        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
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
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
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
                &self.wallet_manager,
                &self.wallet_id,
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
            let mut wm = self.wallet_manager.write().await;
            // Stored with the claim's own snapshot below.
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.wallet_id,
                None,
                from_identity_id,
                to_contact_id,
            )?;
            reserve_contact_payment_address(
                &mut wm,
                self.wallet_id,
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
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .map(|info| Arc::clone(&info.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let _lifecycle = lifecycle_generation.payment_guard().await;
        let still_current = self
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &lifecycle_generation));
        if !still_current {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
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
            let mut wm = self.wallet_manager.write().await;
            record_contact_addresses_paid_on_chain(
                &mut wm,
                self.wallet_id,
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
            let mut wm = self.wallet_manager.write().await;

            let (payment_address, reservation_changeset) = reserve_contact_payment_address(
                &mut wm,
                self.wallet_id,
                from_identity_id,
                to_contact_id,
                ContactAddressClaim::Reserved,
            )?;
            let key = contact_key(from_identity_id, to_contact_id);
            let (wallet, info) = wm
                .get_wallet_and_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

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
                &self.wallet_manager,
                &self.wallet_id,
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
        let broadcast_result = match self.broadcaster.broadcast(&tx).await {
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
                    &self.wallet_manager,
                    &self.wallet_id,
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
            let mut wm = self.wallet_manager.write().await;
            // Bound to the funding generation: a wallet re-created meanwhile
            // must not receive this payment.
            let recorded = match wm
                .get_wallet_info_mut(&self.wallet_id)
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
mod tests {
    //! Receiver-side payment persistence tests.
    //!
    //! These pin the three pieces that make incoming DashPay payments
    //! survive across app relaunches (without them, a recipient's received
    //! payments show "Payments (0)"):
    //!
    //! 1. `register_contact_account` must PERSIST the account
    //!    registration, so the `DashpayReceivingFunds` account is
    //!    rebuilt at next load and its persisted UTXOs route instead
    //!    of being dropped (`dropped_no_account`).
    //! 2. `reconcile_incoming_payments` must derive missing
    //!    `Received` PaymentEntries from the receival accounts' UTXO
    //!    sets (recovers history after restore and any missed live
    //!    events).
    //! 3. Reconcile must be idempotent and never clobber an existing
    //!    entry for the same txid.

    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::prelude::Identifier;
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use super::super::contact_requests::{ingest_sent_sweep, tear_down_stale_external_accounts};
    use crate::changeset::{
        ClientStartState, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
        PlatformWalletPersistence,
    };
    use crate::error::PlatformWalletError;
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWalletManager;
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    /// Persister that records every store round so tests can assert on
    /// exactly what would reach the host (SwiftData) for a given flow.
    #[derive(Default)]
    struct RecordingPersister {
        stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
        /// When set, every `store` fails transiently (and is not recorded).
        fail_stores: Mutex<bool>,
        /// When set, every `store` is refused permanently (a `Fatal`
        /// failure, not recorded); each refused attempt is counted.
        refuse_stores: Mutex<bool>,
        refused_attempts: std::sync::atomic::AtomicUsize,
        /// When set, the next `store` panics — a backend that dies mid-write.
        panic_next_store: Mutex<bool>,
        /// When set, `store` only buffers and the backend commits at `flush`
        /// (`store_commits_inline()` false).
        buffered: Mutex<bool>,
        /// When set, every `flush` fails.
        fail_flushes: Mutex<bool>,
        /// When set, the backend does not attest `ATOMIC_CHANGESETS`.
        non_atomic: Mutex<bool>,
        /// When set, the backend does not attest `ACCOUNT_ADDRESS_POOLS`: it
        /// has no account writer (or only a no-op one).
        no_account_writer: Mutex<bool>,
        /// When set, a round carrying both a cursor and a backfill record
        /// keeps the record and then fails on the cursor — the partial write
        /// a non-atomic backend is allowed to leave.
        partial_rounds: Mutex<bool>,
        /// When set, a round carrying an account registration rejects the
        /// account and pool but keeps the round's contact rows, then fails —
        /// what `FFIPersister` does on a host without atomic rounds, which
        /// carries on to later callbacks after one fails.
        reject_account_rounds: Mutex<bool>,
        /// When set, the next round carrying an account registration raises
        /// `gate_entered` and then blocks until the sender side is used or
        /// dropped — a slow backend held mid-write.
        account_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        gate_entered: std::sync::atomic::AtomicBool,
        /// How many flushes the wallet asked for.
        flushes: std::sync::atomic::AtomicUsize,
        /// When set, every round recording a DashPay payment fails
        /// transiently (and is not recorded).
        fail_payment_records: Mutex<bool>,
        /// Once set, the next flush is overtaken: a flush through this
        /// persister, as one from another thread would, takes what was
        /// buffered before it writes, and fails; the overtaken flush then
        /// succeeds over nothing.
        overtaken_by: Mutex<Option<WalletPersister>>,
        /// Whether the overtaking flush fails transiently, putting back what
        /// it took, or for good, dropping it.
        overtaking_puts_back: std::sync::atomic::AtomicBool,
        /// While set, a flush is the overtaking one, and fails.
        overtaking: std::sync::atomic::AtomicBool,
    }

    impl PlatformWalletPersistence for RecordingPersister {
        fn store_commits_inline(&self) -> bool {
            !*self.buffered.lock().unwrap()
        }

        fn stores_dashpay_backfill(&self) -> bool {
            true
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            use crate::changeset::PersistenceCapabilities as C;
            let atomic = if *self.non_atomic.lock().unwrap() {
                C::NONE
            } else {
                C::ATOMIC_CHANGESETS
            };
            let accounts = if *self.no_account_writer.lock().unwrap() {
                C::NONE
            } else {
                C::ACCOUNT_ADDRESS_POOLS
            };
            atomic.union(accounts)
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if *self.fail_stores.lock().unwrap()
                || (*self.fail_payment_records.lock().unwrap()
                    && changeset.dashpay_payments_overlay.is_some())
            {
                return Err(PersistenceError::backend_with_kind(
                    crate::changeset::PersistenceErrorKind::Transient,
                    "injected store failure",
                ));
            }
            if *self.refuse_stores.lock().unwrap() {
                self.refused_attempts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err(PersistenceError::backend("injected store refusal"));
            }
            if std::mem::take(&mut *self.panic_next_store.lock().unwrap()) {
                panic!("recording persister: injected store panic");
            }
            if !changeset.account_registrations.is_empty() {
                let gate = self.account_gate.lock().unwrap().take();
                if let Some(gate) = gate {
                    self.gate_entered
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = gate.recv();
                }
            }
            if *self.reject_account_rounds.lock().unwrap()
                && !changeset.account_registrations.is_empty()
            {
                let kept = PlatformWalletChangeSet {
                    contacts: changeset.contacts,
                    ..PlatformWalletChangeSet::default()
                };
                self.stores.lock().unwrap().push((wallet_id, kept));
                return Err(PersistenceError::backend("injected account write failure"));
            }
            if *self.partial_rounds.lock().unwrap()
                && changeset.dashpay_backfill.is_some()
                && changeset
                    .core
                    .as_ref()
                    .is_some_and(|core| core.synced_height.is_some())
            {
                let kept = PlatformWalletChangeSet {
                    dashpay_backfill: changeset.dashpay_backfill,
                    ..PlatformWalletChangeSet::default()
                };
                self.stores.lock().unwrap().push((wallet_id, kept));
                return Err(PersistenceError::backend("injected cursor write failure"));
            }
            self.stores.lock().unwrap().push((wallet_id, changeset));
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.flushes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // Taken in its own statement: the flush below comes back here.
            let overtaking = self.overtaken_by.lock().unwrap().take();
            let puts_back = self
                .overtaking_puts_back
                .load(std::sync::atomic::Ordering::SeqCst);
            if let Some(persister) = overtaking {
                self.overtaking
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let overtook = persister.flush();
                self.overtaking
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| error.is_transient() == puts_back));
                return Ok(());
            }
            if self.overtaking.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(if puts_back {
                    PersistenceError::backend_with_kind(
                        PersistenceErrorKind::Transient,
                        "the disk is busy",
                    )
                } else {
                    PersistenceError::backend("the database is corrupt")
                });
            }
            if *self.fail_flushes.lock().unwrap() {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "injected flush failure",
                ));
            }
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// Persister that answers `get_core_tx_record` from a configurable
    /// in-memory map, so a test can stage the persisted core transaction
    /// state the sent-payment reconcile reads. `store`/`flush` are no-ops
    /// (unless a store-failure budget is armed); `load` returns the
    /// default state.
    #[derive(Default)]
    struct RecordStorePersister {
        records: Mutex<
            std::collections::BTreeMap<
                dashcore::Txid,
                key_wallet::managed_account::transaction_record::TransactionRecord,
            >,
        >,
        /// `Some(kind)` fails every `get_core_tx_record` with that class.
        read_error_kind: Mutex<Option<PersistenceErrorKind>>,
        /// Txids whose `get_core_tx_record` fails permanently while the rest
        /// of the table stays readable — a single corrupt row.
        permanently_unreadable: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
        /// Txids the enumeration lists but `get_core_tx_record` answers
        /// `Ok(None)` for — the FFI shape for "row exists, record not
        /// available yet" (missing bytes, undecodable, pending InstantSend).
        listed_but_unavailable: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
        /// Txids the enumeration reports as NOT wallet-funded
        /// (`spends_wallet_input == false`).
        not_wallet_funded: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
        /// `Some(n)` lets the next `n` `store` calls succeed and fails every
        /// later one until the budget is disarmed (`None` = always succeed).
        allow_stores_then_fail: Mutex<Option<usize>>,
        fail_flush: Mutex<bool>,
        /// `true` makes the enumeration answer `Ok(None)` — the shape of a
        /// backend that never wired wallet-scoped tx enumeration (Android).
        enumeration_unsupported: Mutex<bool>,
        list_wallet_core_txids_calls: Mutex<usize>,
        get_core_tx_record_calls: Mutex<usize>,
    }

    impl PlatformWalletPersistence for RecordStorePersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            let mut budget = self.allow_stores_then_fail.lock().unwrap();
            match budget.as_mut() {
                Some(0) => Err(PersistenceError::backend("injected store failure")),
                Some(remaining) => {
                    *remaining -= 1;
                    Ok(())
                }
                None => Ok(()),
            }
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if *self.fail_flush.lock().unwrap() {
                Err(PersistenceError::backend("injected flush failure"))
            } else {
                Ok(())
            }
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            txid: &dashcore::Txid,
        ) -> Result<
            Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
            PersistenceError,
        > {
            *self.get_core_tx_record_calls.lock().unwrap() += 1;
            if let Some(kind) = *self.read_error_kind.lock().unwrap() {
                return Err(PersistenceError::backend_with_kind(
                    kind,
                    "simulated tx-record read failure",
                ));
            }
            if self.permanently_unreadable.lock().unwrap().contains(txid) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    "simulated permanently unreadable tx record",
                ));
            }
            if self.listed_but_unavailable.lock().unwrap().contains(txid) {
                return Ok(None);
            }
            Ok(self.records.lock().unwrap().get(txid).cloned())
        }

        fn list_wallet_core_txids(
            &self,
            _wallet_id: WalletId,
        ) -> Result<Option<Vec<crate::changeset::traits::ListedCoreTxid>>, PersistenceError>
        {
            *self.list_wallet_core_txids_calls.lock().unwrap() += 1;
            if *self.enumeration_unsupported.lock().unwrap() {
                return Ok(None);
            }
            let not_funded = self.not_wallet_funded.lock().unwrap();
            let unavailable = self.listed_but_unavailable.lock().unwrap();
            let listed: std::collections::BTreeSet<dashcore::Txid> = self
                .records
                .lock()
                .unwrap()
                .keys()
                .copied()
                .chain(unavailable.iter().copied())
                .collect();
            Ok(Some(
                listed
                    .into_iter()
                    .map(|txid| crate::changeset::traits::ListedCoreTxid {
                        txid,
                        spends_wallet_input: !not_funded.contains(&txid),
                    })
                    .collect(),
            ))
        }
    }

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    /// Seed-backed [`key_wallet::signer::Signer`] for the send-path tests.
    /// Derives every key from the test seed, so it is a faithful stand-in for
    /// the Keychain signer — but the send-payment tests fail before any input
    /// is signed (no external account / no spendable UTXOs), so in practice
    /// only the type bound matters here.
    struct SeedSigner {
        wallet: key_wallet::wallet::Wallet,
    }

    impl SeedSigner {
        fn new(seed: [u8; 64], network: Network) -> Self {
            Self {
                wallet: key_wallet::wallet::Wallet::from_seed_bytes(
                    seed,
                    network,
                    WalletAccountCreationOptions::None,
                )
                .expect("seed wallet"),
            }
        }
    }

    #[async_trait::async_trait]
    impl key_wallet::signer::Signer for SeedSigner {
        type Error = String;

        fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
            &[key_wallet::signer::SignerMethod::Digest]
        }

        async fn sign_ecdsa(
            &self,
            path: &key_wallet::bip32::DerivationPath,
            sighash: [u8; 32],
        ) -> Result<
            (
                dashcore::crypto::ecdsa::EcdsaSignature,
                dashcore::crypto::ecdsa::EcdsaPublicKey,
            ),
            String,
        > {
            let xprv = self
                .wallet
                .derive_extended_private_key(path)
                .map_err(|e| e.to_string())?;
            let sig = xprv
                .private_key
                .sign_recoverable(&sighash)
                .signature()
                .map_err(|e| e.to_string())?;
            let pk = xprv.private_key.public_key();
            Ok((sig, pk))
        }

        async fn public_key(
            &self,
            path: &key_wallet::bip32::DerivationPath,
        ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, String> {
            let xprv = self
                .wallet
                .derive_extended_private_key(path)
                .map_err(|e| e.to_string())?;
            Ok(xprv.private_key.public_key())
        }
    }

    #[async_trait::async_trait]
    impl key_wallet::signer::ExtendedPubKeySigner for SeedSigner {
        async fn extended_public_key(
            &self,
            path: &key_wallet::bip32::DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, String> {
            self.wallet
                .derive_extended_public_key(path)
                .map_err(|e| e.to_string())
        }
    }

    /// Build a testnet wallet backed by an arbitrary persister `P`, for
    /// flows that need a persister beyond [`RecordingPersister`] (e.g. the
    /// sent-payment reconcile, which reads `get_core_tx_record`).
    async fn make_wallet_with<P: PlatformWalletPersistence + 'static>(
        persister: Arc<P>,
    ) -> (Arc<PlatformWalletManager<P>>, WalletId) {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation");
        let wallet_id = wallet.wallet_id();
        // Wallet stays external-signable (no resident seed) — the production
        // posture: signing runs through the host signer, never a grafted seed.
        // Tests that need private-key ops derive via a Wallet-from-seed helper
        // (test_receiving_xpub) or a SeedCryptoProvider from the same mnemonic.
        (manager, wallet_id)
    }

    async fn make_wallet() -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        Arc<RecordingPersister>,
        WalletId,
    ) {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(RecordingPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation");
        let wallet_id = wallet.wallet_id();
        // Wallet stays external-signable (no resident seed) — the production
        // posture: signing runs through the host signer, never a grafted seed.
        // Tests that need private-key ops derive via a Wallet-from-seed helper
        // (test_receiving_xpub) or a SeedCryptoProvider from the same mnemonic.
        (manager, persister, wallet_id)
    }

    /// Like [`make_wallet`], leaving the wallet external-signable
    /// (`has_seed() == false`) — the watch-only / seedless state the
    /// unattended sync sweep can hit before a Keychain unlock.
    async fn make_watch_only_wallet() -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        Arc<RecordingPersister>,
        WalletId,
    ) {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(RecordingPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation");
        let wallet_id = wallet.wallet_id();
        // Intentionally seedless: creation downgrades to external-signable, so
        // the wallet has no resident key material.
        (manager, persister, wallet_id)
    }

    /// The DashPay receiving (friendship) xpub for `(owner, contact)` at account
    /// 0, derived from `TEST_MNEMONIC` via a standalone `Wallet` — the same xpub
    /// the Keychain signer produces in production. Lets seedless-wallet tests
    /// supply `register_contact_account`'s now-mandatory xpub without a resident
    /// wallet.
    fn test_receiving_xpub(
        owner: &Identifier,
        contact: &Identifier,
    ) -> key_wallet::bip32::ExtendedPubKey {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .expect("seed wallet");
        crate::wallet::identity::crypto::dip14::derive_contact_xpub(
            &wallet,
            Network::Testnet,
            0,
            owner,
            contact,
        )
        .expect("derive receiving xpub")
        .xpub
    }

    /// An identity carrying exactly one key, for the validation paths that
    /// turn on a key's type or purpose rather than its presence.
    fn identity_with_key(
        id_bytes: [u8; 32],
        key_id: u32,
        key_type: dpp::identity::KeyType,
        purpose: dpp::identity::Purpose,
    ) -> Identity {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{IdentityPublicKey, SecurityLevel};
        let data = EcdsaSecretKey::from_bytes(&[0x37u8; 32])
            .expect("secret")
            .public_key()
            .to_compressed()
            .to_vec();
        Identity::V0(IdentityV0 {
            id: Identifier::from(id_bytes),
            public_keys: [(
                key_id,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: key_id,
                    purpose,
                    security_level: SecurityLevel::HIGH,
                    contract_bounds: None,
                    key_type,
                    read_only: false,
                    data: data.into(),
                    disabled_at: None,
                }),
            )]
            .into_iter()
            .collect(),
            balance: 0,
            revision: 0,
        })
    }

    fn bare_identity(id_bytes: [u8; 32]) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from(id_bytes),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    /// Insert a fake UTXO into the (owner, contact) receival account,
    /// paying `value_duffs` to the account's first pool address, and
    /// return the txid hex string used.
    async fn plant_receival_utxo(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        owner: Identifier,
        contact: Identifier,
        txid_byte: u8,
        value_duffs: u64,
    ) -> String {
        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet registered");
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let account = info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .get_mut(&key)
            .expect("receival account registered");
        let address_info = {
            use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
            account
                .managed_account_type()
                .address_pools()
                .first()
                .expect("receival account has a pool")
                .addresses()
                .values()
                .next()
                .expect("pool has at least one derived address")
                .clone()
        };
        let txid = dashcore::Txid::from_slice(&[txid_byte; 32]).expect("txid");
        let outpoint = dashcore::OutPoint { txid, vout: 0 };
        account.utxos.insert(
            outpoint,
            key_wallet::Utxo {
                outpoint,
                txout: dashcore::TxOut {
                    value: value_duffs,
                    script_pubkey: address_info.address.script_pubkey(),
                },
                address: address_info.address.clone(),
                height: 100,
                is_coinbase: false,
                is_confirmed: true,
                is_instantlocked: false,
                is_locked: false,
                is_trusted: false,
            },
        );
        txid.to_string()
    }

    async fn install_external_account<P: PlatformWalletPersistence + 'static>(
        manager: &Arc<PlatformWalletManager<P>>,
        wallet_id: WalletId,
        owner: Identifier,
        contact: Identifier,
    ) -> Vec<dashcore::Address> {
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::ManagedCoreFundsAccount;

        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet registered");
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let (wallet, info) = wm
            .get_wallet_mut_and_info_mut(&wallet_id)
            .expect("wallet and info");

        let account_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let account_xpub = test_receiving_xpub(&owner, &contact);
        let account = key_wallet::Account {
            parent_wallet_id: Some(wallet_id),
            account_type,
            network: Network::Testnet,
            account_xpub,
            is_watch_only: true,
        };
        let managed =
            ManagedCoreFundsAccount::from_account(&account).expect("managed external account");

        wallet
            .add_account(account_type, Some(account_xpub))
            .expect("add immutable external account");
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .expect("add managed external account");

        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .expect("external account present");
        account
            .managed_account_type()
            .address_pools()
            .first()
            .expect("external account has a pool")
            .addresses()
            .values()
            .take(2)
            .map(|info| info.address.clone())
            .collect()
    }

    async fn first_standard_wallet_address(
        manager: &Arc<PlatformWalletManager<RecordStorePersister>>,
        wallet_id: WalletId,
    ) -> dashcore::Address {
        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet registered");
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 account 0")
            .managed_account_type()
            .address_pools()
            .first()
            .expect("standard external pool")
            .addresses()
            .values()
            .next()
            .expect("at least one standard address")
            .address
            .clone()
    }

    fn tx_record_with_outputs(
        context: key_wallet::transaction_checking::TransactionContext,
        outputs: Vec<(
            dashcore::Address,
            u64,
            key_wallet::managed_account::transaction_record::OutputRole,
        )>,
    ) -> key_wallet::managed_account::transaction_record::TransactionRecord {
        use dashcore::{OutPoint, Transaction, TxIn, TxOut, Txid};
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::managed_account::transaction_record::{
            OutputDetail, TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::TransactionType;

        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from([0x91; 32]), 0),
                ..Default::default()
            }],
            output: outputs
                .iter()
                .map(|(address, value, _)| TxOut {
                    value: *value,
                    script_pubkey: address.script_pubkey(),
                })
                .collect(),
            special_transaction_payload: None,
        };
        let output_details = outputs
            .into_iter()
            .enumerate()
            .map(|(index, (address, value, role))| OutputDetail {
                index: index as u32,
                role,
                address: Some(address),
                value,
            })
            .collect();
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            output_details,
            0,
        )
    }

    #[tokio::test]
    async fn should_backfill_sent_only_contact_after_historical_scan() {
        use crate::wallet::identity::ContactRequest;
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .add_sent_contact_request(
                    ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 200, 0),
                    &p,
                )
                .expect("sent request");
            info.core_wallet.update_synced_height(1000);
        }
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register receiving account after historical scan");
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile");
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .expect("owner")
            .dashpay()
            .established_contacts()
            .is_empty());
        assert!(
            info.core_wallet.synced_height() <= 200,
            "must scan historical payments after our sent request at 200; cursor stayed at {}",
            info.core_wallet.synced_height()
        );
    }

    /// 1. Registering a contact receival account must persist an
    /// `AccountRegistrationEntry` — otherwise the account (and every
    /// UTXO routed to it) silently vanishes on the next app launch
    /// (`load: ... dropped_no_account`).
    #[tokio::test]
    async fn register_contact_account_persists_account_registration() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity(owner.to_buffer()),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed owner")
                .apply_sent_contact_request(ContactRequest::new(
                    owner,
                    contact,
                    0,
                    0,
                    0,
                    vec![0u8; 96],
                    100,
                    0,
                ));
            info.core_wallet.update_synced_height(1_000);
        }

        persister.stores.lock().unwrap().clear();

        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .identity()
                .dashpay()
                .register_contact_account(
                    &owner,
                    &contact,
                    0,
                    test_receiving_xpub(&owner, &contact),
                )
                .await
                .expect("register_contact_account");
        }

        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let wm = wallet.identity().wallet_manager.read().await;
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .account_generation(),
                2,
                "registering a contact account and the backfill's rewind must each \
                 invalidate the prior filter-scan generation"
            );
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .synced_height(),
                100,
                "the sent request's Platform-assigned $createdAtCoreBlockHeight is the \
                 checkpoint; scanning resumes at H + 1"
            );
        }

        {
            let stores = persister.stores.lock().unwrap();
            let registered = stores.iter().any(|(_, cs)| {
                cs.account_registrations.iter().any(|entry| {
                    matches!(
                        entry.account_type,
                        key_wallet::account::AccountType::DashpayReceivingFunds {
                            user_identity_id,
                            friend_identity_id,
                            ..
                        } if user_identity_id == owner.to_buffer()
                            && friend_identity_id == contact.to_buffer()
                    )
                })
            });
            assert!(
                registered,
                "register_contact_account must emit an AccountRegistrationEntry \
                 so the DashpayReceivingFunds account survives relaunch"
            );
        }

        // Re-registering must be a no-op (no duplicate persistence round).
        persister.stores.lock().unwrap().clear();
        set_synced_height(&manager, wallet_id, 800).await;
        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .identity()
                .dashpay()
                .register_contact_account(
                    &owner,
                    &contact,
                    0,
                    test_receiving_xpub(&owner, &contact),
                )
                .await
                .expect("re-register is a no-op");
        }
        {
            let stores = persister.stores.lock().unwrap();
            assert!(
                stores
                    .iter()
                    .all(|(_, cs)| cs.account_registrations.is_empty()),
                "re-registering an existing contact account must not re-persist"
            );
        }
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let wm = wallet.identity().wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.account_generation(),
            2,
            "a duplicate must not bump generation"
        );
        assert_eq!(
            info.synced_height(),
            800,
            "a duplicate must not rewind scanning"
        );
    }

    #[tokio::test]
    async fn should_preserve_deeper_scan_and_fall_back_when_request_checkpoint_unknown() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let pending = Identifier::from([0xB1; 32]);
        let unknown = Identifier::from([0xB2; 32]);
        let rotated = Identifier::from([0xB3; 32]);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity(owner.to_buffer()),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed owner")
                .apply_sent_contact_request(ContactRequest::new(
                    owner,
                    pending,
                    0,
                    0,
                    0,
                    vec![0; 96],
                    200,
                    0,
                ));
            info.core_wallet.update_synced_height(50);
        }

        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        iw.dashpay()
            .register_contact_account(&owner, &pending, 0, test_receiving_xpub(&owner, &pending))
            .await
            .expect("register during deeper rescan");
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(synced_height(&manager, wallet_id).await, 50);

        set_synced_height(&manager, wallet_id, 1_000).await;
        iw.dashpay()
            .register_contact_account(&owner, &unknown, 0, test_receiving_xpub(&owner, &unknown))
            .await
            .expect("register without request height");
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(synced_height(&manager, wallet_id).await, 0);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed owner")
                .apply_sent_contact_request(ContactRequest::new(
                    owner,
                    rotated,
                    0,
                    0,
                    1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                    vec![0; 96],
                    900,
                    0,
                ));
            info.core_wallet.update_synced_height(1_000);
        }
        iw.dashpay()
            .register_contact_account(&owner, &rotated, 0, test_receiving_xpub(&owner, &rotated))
            .await
            .expect("register rotated relationship");
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(synced_height(&manager, wallet_id).await, 0);
    }

    /// 2. Reconcile derives `Received` entries from receival-account
    /// UTXOs (restores payment history after relaunch / missed events),
    /// and 3. is idempotent across passes.
    #[tokio::test]
    async fn reconcile_records_received_payments_from_receival_utxos() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let iw = wallet.identity();
            iw.dashpay()
                .register_contact_account(
                    &owner,
                    &contact,
                    0,
                    test_receiving_xpub(&owner, &contact),
                )
                .await
                .expect("register_contact_account");
            // The owner identity must be managed for the entry to land.
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0xAA; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add managed identity");
        }

        let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x07, 1_000_000).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();

        let recorded = iw
            .dashpay()
            .reconcile_incoming_payments()
            .await
            .expect("reconcile pass");
        assert_eq!(recorded, 1, "one missing Received entry must be recorded");

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let managed = info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed identity");
            let entry = managed
                .dashpay()
                .payments
                .get(&txid)
                .expect("Received entry recorded under the UTXO's txid");
            assert_eq!(entry.counterparty_id, contact);
            assert_eq!(entry.amount_duffs, 1_000_000);
            assert_eq!(
                entry.direction,
                super::super::super::types::dashpay::payment::PaymentDirection::Received
            );
        }

        // Idempotency: a second pass records nothing new.
        let recorded_again = iw
            .dashpay()
            .reconcile_incoming_payments()
            .await
            .expect("second reconcile pass");
        assert_eq!(recorded_again, 0, "reconcile must be idempotent");
    }

    /// 3b. An existing entry under the same txid (e.g. the sender's
    /// own `Sent` record when both identities share one wallet) must
    /// not be clobbered by reconcile.
    #[tokio::test]
    async fn reconcile_does_not_clobber_existing_entry_for_same_txid() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let iw = wallet.identity();
            iw.dashpay()
                .register_contact_account(
                    &owner,
                    &contact,
                    0,
                    test_receiving_xpub(&owner, &contact),
                )
                .await
                .expect("register_contact_account");
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0xAA; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add managed identity");
        }

        let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x09, 500_000).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();

        // Pre-record an entry under the same txid.
        let preexisting = crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_sent(
            contact, 123, None,
        );
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed identity");
            managed
                .record_dashpay_payment(
                    txid.clone(),
                    preexisting.clone(),
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("record");
        }

        let recorded = iw
            .dashpay()
            .reconcile_incoming_payments()
            .await
            .expect("reconcile pass");
        assert_eq!(recorded, 0, "existing txid entry must be left alone");

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let managed = info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed identity");
        assert_eq!(
            managed.dashpay().payments.get(&txid),
            Some(&preexisting),
            "reconcile must not overwrite the pre-existing entry"
        );
    }

    /// The shared totals-consume helper both incoming paths route through
    /// (`record_incoming_dashpay_payments` live + `reconcile_incoming_payments`
    /// sweep) must apply the txid-dedup guard and construct `Received` entries:
    /// a total for a txid that already has an entry is skipped (never
    /// clobbered), a total for a fresh txid is recorded, and the returned count
    /// is exactly the number newly recorded.
    #[tokio::test]
    async fn record_received_payment_totals_dedups_by_txid() {
        use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentEntry};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let wp = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let existing_txid = "aa".repeat(32);
        let fresh_txid = "bb".repeat(32);

        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &wp)
            .expect("add managed identity");

        // Pre-record a Sent entry under existing_txid (the both-identities-in-
        // one-wallet case that must survive an incoming total for the same tx).
        let preexisting = PaymentEntry::new_sent(contact, 123, None);
        info.identity_manager
            .managed_identity_mut(&owner)
            .expect("managed identity")
            .record_dashpay_payment(existing_txid.clone(), preexisting.clone(), &wp)
            .expect("record preexisting");

        let recorded = super::record_received_payment_totals(
            info,
            &wp,
            vec![
                (owner, contact, existing_txid.clone(), 500_000),
                (owner, contact, fresh_txid.clone(), 700_000),
            ],
            "test",
        );
        assert_eq!(recorded, 1, "only the fresh txid should be newly recorded");

        let managed = info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed identity");
        assert_eq!(
            managed.dashpay().payments.get(&existing_txid),
            Some(&preexisting),
            "the existing txid entry must be left untouched (no clobber)"
        );
        let fresh = managed
            .dashpay()
            .payments
            .get(&fresh_txid)
            .expect("fresh entry recorded");
        assert_eq!(fresh.direction, PaymentDirection::Received);
        assert_eq!(fresh.amount_duffs, 700_000);
    }

    /// Persister that succeeds until `armed`, then fails every store —
    /// lets a test build state normally, then prove a later user-initiated
    /// write propagates a persist failure instead of swallowing it.
    #[derive(Default)]
    struct ToggleFailPersister {
        armed: std::sync::atomic::AtomicBool,
    }

    impl PlatformWalletPersistence for ToggleFailPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
                Err(PersistenceError::backend("store armed to fail"))
            } else {
                Ok(())
            }
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// **C1 (Critical) — ignore must PROPAGATE a persist failure.**
    /// Ignore is local-only (no on-chain artifact), so a swallowed store
    /// error would resurface the ignored sender on the next launch with no
    /// signal. The user-initiated `ignore` path must return the error
    /// instead.
    ///
    /// The hazard: if `ignore_contact_sender` merely logged the store error
    /// and returned `Ok(())`, the ignore would be lost; it must return
    /// `Err(Persistence)`.
    #[tokio::test]
    async fn ignore_propagates_persist_failure() {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(ToggleFailPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation");
        let wallet_id = wallet.wallet_id();

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        // Setup (persister still succeeding): managed owner + an incoming
        // request to ignore.
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            let incoming =
                crate::wallet::identity::types::dashpay::contact_request::ContactRequest::new(
                    contact,
                    owner,
                    1,
                    2,
                    0,
                    vec![7u8; 96],
                    100,
                    0,
                );
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .add_incoming_contact_request(incoming, &p)
                .expect("setup persists");
        }

        // Arm the persister to fail, then ignore: must return Err, NOT Ok.
        persister
            .armed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let iw = wallet.identity();
        let result = iw.dashpay().ignore_contact_sender(&owner, &contact).await;
        assert!(
            matches!(result, Err(PlatformWalletError::Persistence(_))),
            "ignore must propagate a persist failure (got {result:?}), \
             else the ignore is lost and the sender resurfaces"
        );
    }

    /// DIP-15 §12.6: when a contact's receival account is registered after SPV
    /// has already scanned past our outgoing request's height, the rescan
    /// reconcile lowers `synced_height` to that request's
    /// `$createdAtCoreBlockHeight` so the filter manager backfills the missed
    /// range — then a per-contact guard
    /// makes it single-shot per lifetime, so the recurring sweep does NOT
    /// re-lower the height and reset the in-flight backfill (which would keep it
    /// from ever completing).
    #[tokio::test]
    async fn rescan_lowers_synced_height_to_outgoing_request_height_then_is_idempotent() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register receival account");
        // An account on file that the record does not know (see
        // `forget_recorded_coverage`).
        forget_recorded_coverage(&manager, wallet_id, owner, contact).await;

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            // Outgoing at 100 -> floor 100. The older incoming request (50)
            // exposes the contact's xpub, not ours, so it is ignored.
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 50, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            // The DashPay sync's sent sweep has run this process.
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .mark_sent_sweep_completed();
            // Simulate a forward sync to height 1000.
            info.core_wallet.update_synced_height(1000);
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            Some(100),
            "first pass lowers to the outgoing request's height"
        );
        {
            let wm = iw.wallet_manager.read().await;
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .unwrap()
                    .core_wallet
                    .synced_height(),
                100,
                "synced_height lowered to the floor"
            );
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 2"),
            None,
            "already-rescanned contact must not re-trigger (no backfill thrash)"
        );
        {
            let wm = iw.wallet_manager.read().await;
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .unwrap()
                    .core_wallet
                    .synced_height(),
                100,
                "height stays at the floor after the no-op pass"
            );
        }
    }

    /// Add `owner` as a wallet identity and record `requests` for it (sent when
    /// `owner` is the sender, incoming otherwise), via the apply path.
    async fn seed_owner_requests(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        persister: &Arc<RecordingPersister>,
        wallet_id: WalletId,
        owner: Identifier,
        requests: Vec<ContactRequest>,
    ) {
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let mut wm = wallet.identity().wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        if info.identity_manager.managed_identity(&owner).is_none() {
            let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
        }
        let managed = info
            .identity_manager
            .managed_identity_mut(&owner)
            .expect("managed owner");
        for request in requests {
            if request.sender_id == owner {
                managed.apply_sent_contact_request(request);
            } else {
                managed.apply_incoming_contact_request(request);
            }
        }
    }

    /// A one-way outgoing request already publishes our receiving xpub, so a
    /// restored sent-only receival account needs the same historical coverage
    /// as an established one. A host without a saved coverage record needs
    /// one backfill when its account and scan cursor are restored.
    #[tokio::test]
    async fn should_cover_restored_sent_only_account_in_rescan() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        seed_owner_requests(
            &manager,
            &persister,
            wallet_id,
            owner,
            vec![ContactRequest::new(
                owner,
                contact,
                0,
                0,
                0,
                vec![0; 96],
                100,
                0,
            )],
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register sent-only receival account");

        // Model the relaunch: guard gone, scan restored at its high-water, and
        // the first DashPay sync's sent sweep completed.
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            managed.dashpay_rescan_triggered_mut().clear();
            managed.mark_sent_sweep_completed();
            info.core_wallet.update_synced_height(1_000);
        }
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("restored sent-only rescan"),
            Some(100),
            "a restored sent-only account must be backfilled from its sent request"
        );
        set_synced_height(&manager, wallet_id, 1_000).await;
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("sent-only retry"),
            None,
            "the same pending relationship must not restart its backfill"
        );

        // The contact reciprocating with an OLDER request does not change what
        // our receiving account needs: only our outgoing request exposes it.
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .add_incoming_contact_request(
                    ContactRequest::new(contact, owner, 0, 0, 0, vec![0; 96], 50, 0),
                    &p,
                )
                .expect("establish contact");
        }
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("established reconcile"),
            None,
            "the contact's request must not re-arm our receiving account's rescan"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
    }

    /// After a sent-only account has been reconciled, later sweeps must not
    /// restart its backfill as the scan advances.
    #[tokio::test]
    async fn should_not_rewind_again_after_fresh_send_is_reconciled() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        seed_owner_requests(
            &manager,
            &persister,
            wallet_id,
            owner,
            vec![ContactRequest::new(
                owner,
                contact,
                0,
                0,
                0,
                vec![0; 96],
                100,
                0,
            )],
        )
        .await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register after send");
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(synced_height(&manager, wallet_id).await, 100);

        // The completed sweep makes this a coverage check, not a deferral.
        set_synced_height(&manager, wallet_id, 500).await;
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after send"),
            None,
            "the earlier reconcile already covered the sent-only account"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 500);
    }

    /// Before this process has completed a sent-request sweep, the earliest
    /// publication of our receiving xpub is unknown: the tracked request is
    /// only the newest one. Reconcile must defer such a contact (no rewind, no
    /// guard mark) and pick it up after the sweep, rewinding to the earliest
    /// sent doc's height.
    #[tokio::test]
    async fn should_defer_rescan_until_sent_sweep_completes_then_rewind_to_earliest_height() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let older = ContactRequest::new(owner, contact, 0, 0, 100, vec![0; 96], 100, 1);
        let newer = ContactRequest::new(owner, contact, 0, 0, 101, vec![0; 96], 500, 2);
        establish_receival_contact_unswept(
            &manager, &persister, wallet_id, owner, contact, 500, 500,
        )
        .await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let guarded = || async {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .rescan_triggered
                .contains(&contact)
        };

        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile before sweep"),
            None,
            "no completed sent sweep yet -> defer"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
        assert!(!guarded().await, "a deferred contact must not be marked");

        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            assert!(ingest_sent_sweep(
                managed,
                &p,
                owner,
                vec![older, newer],
                true
            ));
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after sweep"),
            Some(100),
            "after the sweep the rescan starts at the earliest sent doc"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 100);
        assert!(guarded().await);
    }

    /// Replaying persisted state (`PlatformWallet::apply`, idempotent by
    /// contract) in the same process must reproduce the established contact
    /// without invalidating coverage that reconciliation already recorded.
    #[tokio::test]
    async fn should_not_rewind_again_when_established_contact_is_replayed_after_reconcile() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0; 96], 100, 0);
        seed_owner_requests(
            &manager,
            &persister,
            wallet_id,
            owner,
            vec![outgoing.clone(), incoming.clone()],
        )
        .await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("bootstrap registration");
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(synced_height(&manager, wallet_id).await, 100);

        let mut contacts = crate::changeset::ContactChangeSet::default();
        contacts.established.insert(
            crate::changeset::SentContactRequestKey {
                owner_id: owner,
                recipient_id: contact,
            },
            EstablishedContact::new(contact, outgoing, incoming),
        );
        wallet
            .apply(PlatformWalletChangeSet {
                contacts: Some(contacts),
                ..Default::default()
            })
            .await
            .expect("replay persisted established contact");

        // The completed sweep makes this a coverage check, not a deferral.
        set_synced_height(&manager, wallet_id, 500).await;
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after replay"),
            None,
            "replay must not re-arm coverage already recorded"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 500);
    }

    /// The receiving account's checkpoint depends only on OUR outgoing request.
    /// A contact-controlled incoming request — rotated or older — must neither
    /// lower it at registration nor re-arm its rescan when it changes later.
    #[tokio::test]
    async fn should_ignore_contact_request_in_receiving_checkpoint() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let rotated = 1 << ACCOUNT_REFERENCE_VERSION_SHIFT;
        seed_owner_requests(
            &manager,
            &persister,
            wallet_id,
            owner,
            vec![
                ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], 200, 0),
                ContactRequest::new(contact, owner, 0, 0, rotated, vec![0; 96], 10, 0),
            ],
        )
        .await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register receiving account");
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill");
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            200,
            "a rotated, older incoming request must not pull the receiving \
             checkpoint down to wallet birth"
        );

        // Establish, let the scan advance, then have the contact re-key.
        set_synced_height(&manager, wallet_id, 1_000).await;
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            let incoming = managed
                .dashpay()
                .incoming_contact_requests()
                .get(&contact)
                .cloned()
                .expect("incoming");
            let sent = managed
                .dashpay()
                .sent_contact_requests()
                .get(&contact)
                .cloned()
                .expect("sent");
            managed.apply_established_contact(EstablishedContact::new(contact, sent, incoming));
            managed.dashpay_rescan_triggered_mut().insert(contact);
            let rekeyed = managed
                .apply_rotated_incoming_request(
                    ContactRequest::new(contact, owner, 0, 0, rotated + 1, vec![0; 96], 5, 0),
                    &p,
                )
                .expect("apply contact rotation");
            assert!(rekeyed, "established contact must be re-keyed");
        }
        // Complete the sent sweep so reconcile cannot defer: only the guard may
        // keep the contact's rotation from forcing a rewind.
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after contact rotation"),
            None,
            "a contact's rotation must not force a rescan of our receiving account"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
    }

    /// Register a receival account for `(owner, contact)` and insert an
    /// established contact whose requests sit at `out_height`/`in_height`. The owner managed
    /// identity is added on first use. The rescan guard is left clear, modelling
    /// an account restored after a relaunch (the guard is in-memory only), so
    /// the reconcile under test decides the rewind.
    async fn establish_receival_contact(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        persister: &Arc<RecordingPersister>,
        wallet_id: WalletId,
        owner: Identifier,
        contact: Identifier,
        out_height: u32,
        in_height: u32,
    ) {
        establish_receival_contact_unswept(
            manager, persister, wallet_id, owner, contact, out_height, in_height,
        )
        .await;
        mark_sent_sweep_completed(manager, wallet_id, owner).await;
    }

    /// Mark `owner`'s sent-request sweep as completed this process, as a
    /// successful DashPay sync would, so reconcile stops deferring its contacts.
    async fn mark_sent_sweep_completed(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        owner: Identifier,
    ) {
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity_mut(&owner)
            .expect("managed")
            .mark_sent_sweep_completed();
    }

    /// [`establish_receival_contact`] without a completed sent sweep.
    async fn establish_receival_contact_unswept(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        persister: &Arc<RecordingPersister>,
        wallet_id: WalletId,
        owner: Identifier,
        contact: Identifier,
        out_height: u32,
        in_height: u32,
    ) {
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register receival account");
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        if info.identity_manager.managed_identity(&owner).is_none() {
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
        }
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], out_height, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], in_height, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .expect("managed")
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        // Registration records its own coverage now. These fixtures exercise
        // the reconcile's rewind path, which serves accounts persisted before
        // the record existed (and hosts that do not store it), so model that:
        // the account is on file, the record does not know it.
        info.dashpay_backfill
            .retain(|o, c, _| (o, c) != (&owner, &contact));
    }

    /// Drop `(owner, contact)` from the wallet's backfill record — the shape
    /// of an account registered before the record existed, or by a host
    /// that does not persist it — so the reconcile's own rewind path is what
    /// a test exercises.
    async fn forget_recorded_coverage(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        owner: Identifier,
        contact: Identifier,
    ) {
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .retain(|o, c, _| (o, c) != (&owner, &contact));
    }

    /// Move the wallet's cursor to `height` the way a scan does: in memory,
    /// and — as the event adapter would once it commits the advance — on the
    /// host, recorded in the manager's durable-cursor map.
    async fn set_synced_height(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        height: u32,
    ) {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        let mut durable = manager.durable_cursors.lock().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("info")
            .core_wallet
            .update_synced_height(height);
        durable.insert(wallet_id, crate::changeset::DurableCursor::at(height));
    }

    /// The wallet's [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier)
    /// epoch: how many times its cursor was lowered in memory.
    async fn rewind_epoch(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
    ) -> u64 {
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("info")
            .rewind_barrier
            .epoch()
    }

    async fn synced_height(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
    ) -> u32 {
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .core_wallet
            .synced_height()
    }

    /// A contact established while the wallet was still catching up (checkpoint at or
    /// after the current tip) is covered by the ongoing forward scan, so the
    /// rescan leaves `synced_height` alone — but it must MARK the contact so
    /// that, once the forward pointer later climbs past the contact's request
    /// checkpoint, the recurring sweep does NOT redundantly rewind to an
    /// already-scanned range.
    #[tokio::test]
    async fn rescan_does_not_redundantly_rewind_a_forward_covered_contact() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        // Request checkpoint at 500, but we have only synced to 450 — below the
        // checkpoint, so a forward scan will cover it.
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
        set_synced_height(&manager, wallet_id, 450).await;

        let iw_wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            None,
            "request checkpoint above the tip -> no backfill"
        );
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            450,
            "height unchanged"
        );

        // Forward sync climbs past the request checkpoint. The contact was marked,
        // so the next sweep must not re-lower to 500.
        set_synced_height(&manager, wallet_id, 600).await;
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 2"),
            None,
            "forward-covered contact must not be redundantly rewound"
        );
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            600,
            "no redundant rewind"
        );
    }

    /// Multiple contacts: the floor is the MINIMUM request checkpoint across all
    /// not-yet-rescanned receival contacts (one rewind covers them all). A
    /// later-discovered contact extends the covered range only when its
    /// outgoing request predates the current floor; subsequent sweeps settle.
    #[tokio::test]
    async fn should_rewind_to_min_checkpoint_across_contacts_and_settle_drip_feed() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let c_a = Identifier::from([0xA1; 32]);
        let c_b = Identifier::from([0xB2; 32]);
        let c_c = Identifier::from([0xC3; 32]);

        // Two contacts present at once (request checkpoints 300 and 100); tip at 1000.
        establish_receival_contact(&manager, &persister, wallet_id, owner, c_a, 300, 300).await;
        establish_receival_contact(&manager, &persister, wallet_id, owner, c_b, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1000).await;

        let iw_wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            Some(100),
            "floor is the minimum request checkpoint across all candidates"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 100);

        // Both are marked -> a second pass is a no-op.
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 2"),
            None,
            "all candidates marked -> no re-trigger"
        );

        // A later-discovered account needs only the additional range below
        // the current scan checkpoint. Registration leaves the cursor alone.
        establish_receival_contact(&manager, &persister, wallet_id, owner, c_c, 50, 50).await;
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            100,
            "registration leaves the cursor for the durable reconcile"
        );
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 3"),
            Some(50),
            "reconcile extends coverage to the newly discovered request"
        );
        // The extended coverage settles after this one additional rewind.
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 4"),
            None,
            "drip-feed settles -> no further rewind"
        );
    }

    /// Several Platform identities can share one HD wallet, and so its single
    /// `synced_height`. One reconcile pass must take the floor across every
    /// owner's candidates and mark each contact under its own owner: one
    /// owner's contact needs a backfill while the other's is forward-covered.
    #[tokio::test]
    async fn should_rewind_to_min_checkpoint_across_owner_identities_sharing_a_wallet() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner_a = Identifier::from([0xAA; 32]);
        let owner_b = Identifier::from([0xAB; 32]);
        let contact_a = Identifier::from([0xA1; 32]);
        let contact_b = Identifier::from([0xB1; 32]);

        // Distinct registration slots: the fixture adds a missing owner at
        // index 0, which would replace owner A in the wallet's bucket.
        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let mut wm = wallet.identity().wallet_manager.write().await;
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            for (index, owner) in [(0, owner_a), (1, owner_b)] {
                info.identity_manager
                    .add_identity(bare_identity(owner.to_buffer()), index, wallet_id, &p)
                    .expect("add owner");
            }
        }
        establish_receival_contact(
            &manager, &persister, wallet_id, owner_a, contact_a, 300, 300,
        )
        .await;
        establish_receival_contact(
            &manager, &persister, wallet_id, owner_b, contact_b, 2_000, 2_000,
        )
        .await;
        set_synced_height(&manager, wallet_id, 1_000).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            Some(300),
            "owner A's contact below the tip sets the wallet-wide floor"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 300);
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let guarded = |owner: &Identifier, contact: &Identifier| {
                info.identity_manager
                    .managed_identity(owner)
                    .expect("managed")
                    .dashpay()
                    .rescan_triggered
                    .contains(contact)
            };
            assert!(guarded(&owner_a, &contact_a), "backfilled contact marked");
            assert!(
                guarded(&owner_b, &contact_b),
                "forward-covered contact marked under its own owner"
            );
            assert!(
                !guarded(&owner_a, &contact_b) && !guarded(&owner_b, &contact_a),
                "marks never leak across owners"
            );
        }

        // The forward scan climbs past owner B's checkpoint; neither owner's
        // contact may pull the wallet back again.
        set_synced_height(&manager, wallet_id, 2_500).await;
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan 2"),
            None
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 2_500);
    }

    /// `synced_height == 0` means "scan from genesis / not started" — already a
    /// full historical scan, so the rescan rewinds nothing (the masking path the
    /// spec warns about). The contact is still recorded as forward-covered, so
    /// the sweep does not rewind for it once that scan has climbed past its
    /// funding height.
    #[tokio::test]
    async fn rescan_is_a_noop_when_synced_height_is_zero() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 0).await;

        let iw_wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            iw_wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            None,
            "synced_height 0 -> no rescan"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 0);
        let wm = manager.wallet_manager.read().await;
        assert!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .covers(&owner, &contact, 0, 100),
            "recorded as forward-covered by the coming scan"
        );
    }

    /// The persisted half of the rescan guard, captured from a live manager
    /// the way a host stores it: the wallet, its managed info (accounts and
    /// cursor), its identities with the in-memory marks cleared, and the
    /// backfill record from the last round the manager stored.
    struct ReloadPersister {
        wallet: key_wallet::Wallet,
        managed: key_wallet::wallet::ManagedWalletInfo,
        identities: std::collections::BTreeMap<
            crate::wallet::identity::RegistrationIndex,
            crate::wallet::identity::ManagedIdentity,
        >,
        backfill: crate::changeset::DashPayBackfillRecord,
        stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    }

    impl PlatformWalletPersistence for ReloadPersister {
        fn store_commits_inline(&self) -> bool {
            true
        }

        fn stores_dashpay_backfill(&self) -> bool {
            true
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            crate::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(crate::changeset::PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.stores.lock().unwrap().push((wallet_id, changeset));
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let wallet_id = self.wallet.compute_wallet_id();
            let mut wallet_identities = std::collections::BTreeMap::new();
            wallet_identities.insert(wallet_id, self.identities.clone());
            let mut wallets = std::collections::BTreeMap::new();
            wallets.insert(
                wallet_id,
                crate::changeset::ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: crate::changeset::IdentityManagerStartState {
                        wallet_identities,
                        ..Default::default()
                    },
                    unused_asset_locks: std::collections::BTreeMap::new(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: self.backfill.clone(),
                    funding_issuance_floors: Default::default(),
                },
            );
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }
    }

    /// Snapshot `manager`'s wallet the way a relaunch would restore it: the
    /// persisted cursor at `persisted_synced_height`, every in-memory
    /// rescan mark gone, and the backfill record as the host last stored it
    /// (`backfill`, or the record the manager holds when `None`).
    async fn reload_snapshot(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        owner: Identifier,
        persisted_synced_height: u32,
        backfill: Option<crate::changeset::DashPayBackfillRecord>,
    ) -> ReloadPersister {
        let wm = manager.wallet_manager.read().await;
        let wallet = wm.get_wallet(&wallet_id).expect("wallet").clone();
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let mut managed = info.core_wallet.clone();
        managed.metadata.synced_height = persisted_synced_height;
        let mut identity = info
            .identity_manager
            .managed_identity(&owner)
            .expect("owner identity")
            .clone();
        identity.dashpay_rescan_triggered_mut().clear();
        let mut identities = std::collections::BTreeMap::new();
        identities.insert(0, identity);
        ReloadPersister {
            wallet,
            managed,
            identities,
            backfill: backfill.unwrap_or_else(|| info.dashpay_backfill.clone()),
            stores: Mutex::default(),
        }
    }

    /// Bring a manager up from `persister` and hand back the restored wallet.
    async fn reload(
        persister: ReloadPersister,
    ) -> (
        Arc<PlatformWalletManager<ReloadPersister>>,
        Arc<ReloadPersister>,
        WalletId,
    ) {
        let wallet_id = persister.wallet.compute_wallet_id();
        let persister = Arc::new(persister);
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");
        (manager, persister, wallet_id)
    }

    /// The backfill record the manager last stored, from the newest round
    /// that carried one.
    fn last_stored_record(
        stores: &[(WalletId, PlatformWalletChangeSet)],
    ) -> Option<&PlatformWalletChangeSet> {
        stores
            .iter()
            .rev()
            .map(|(_, cs)| cs)
            .find(|cs| cs.dashpay_backfill.is_some())
    }

    #[tokio::test]
    async fn should_cover_unswept_contact_from_initial_scan_floor() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact_unswept(
            &manager, &persister, wallet_id, owner, contact, 500, 500,
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("initial coverage"),
            None
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(
                info.dashpay_backfill.covered_from(&owner, &contact, 0),
                Some(0)
            );
        }
        set_synced_height(&manager, wallet_id, 1_000).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("owner");
            managed.note_sent_request_core_height(contact, 100);
            managed.mark_sent_sweep_completed();
        }
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("older publication"),
            None
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
    }

    #[tokio::test]
    async fn should_resume_sent_only_backfill_after_restart() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        seed_owner_requests(
            &manager,
            &persister,
            wallet_id,
            owner,
            vec![ContactRequest::new(
                owner,
                contact,
                0,
                0,
                0,
                vec![0; 96],
                100,
                0,
            )],
        )
        .await;
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register");
        set_synced_height(&manager, wallet_id, 1_000).await;
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("backfill"),
            Some(100)
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("coverage round");
            assert_eq!(
                round.core.as_ref().and_then(|core| core.synced_height),
                Some(100)
            );
            assert_eq!(
                round
                    .dashpay_backfill
                    .as_ref()
                    .unwrap()
                    .covered_from(&owner, &contact, 0),
                Some(100)
            );
        }
        let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
        let (restarted, _, _) = reload(snapshot).await;
        let restored = restarted.get_wallet(&wallet_id).await.expect("restored");
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("resume"),
            None
        );
        assert_eq!(synced_height_of(&restarted, wallet_id).await, 400);
    }

    /// dashpay/platform#4302. The cursor a rewind lowers is durable — the
    /// host persists every height the rescan climbs through — so a relaunch
    /// restores it *inside* the climb. With only the in-memory guard every
    /// fresh process rewound again, forever. The record the rewind stored
    /// on its own round must make the next process resume from the restored
    /// cursor instead; and it is the record doing that, not anything the
    /// reload happens to carry: the same snapshot without it rewinds again.
    #[tokio::test]
    async fn rescan_resumes_from_the_persisted_cursor_after_a_reload_instead_of_rewinding_again() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        persister.stores.lock().unwrap().clear();

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("first pass"),
            Some(100)
        );

        // The record and the lowered cursor ride ONE round: a host that
        // stores the record has stored the cursor it vouches for.
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the rewind must persist its record");
            assert_eq!(
                round.core.as_ref().and_then(|core| core.synced_height),
                Some(100),
                "the lowered cursor must be on the same round as the record"
            );
            let record = round.dashpay_backfill.as_ref().unwrap();
            assert_eq!((record.floor, record.rewound_from), (100, 1_000));
            assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
            assert!(record.is_pending(100));
            assert!(
                !record.is_complete(999),
                "not complete until the scan climbs past 1000"
            );
            assert!(record.is_complete(1_000));
        }

        // The process dies while the rescan is climbing: the host persisted
        // the cursor at 400.
        let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
        let (restarted, restarted_persister, _) = reload(snapshot).await;
        let restored = restarted
            .get_wallet(&wallet_id)
            .await
            .expect("restored wallet");
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass after reload"),
            None,
            "a contact the persisted record covers must not be rewound for again"
        );
        {
            let wm = restarted.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(
                info.core_wallet.synced_height(),
                400,
                "the scan resumes from the restored cursor, mid-climb"
            );
            assert!(
                info.identity_manager
                    .managed_identity(&owner)
                    .unwrap()
                    .dashpay()
                    .rescan_triggered
                    .contains(&contact),
                "the record re-seeds the in-memory guard for this process"
            );
            assert!(info.dashpay_backfill.is_pending(400));
        }
        assert!(
            restarted_persister
                .stores
                .lock()
                .unwrap()
                .iter()
                .all(|(_, cs)| cs.dashpay_backfill.is_none()),
            "nothing changed, so nothing is re-stored"
        );

        // The climb completes: still no rewind, and the record reads complete.
        {
            let mut wm = restarted.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.core_wallet.update_synced_height(1_000);
        }
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass at completion"),
            None
        );
        {
            let wm = restarted.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(info.dashpay_backfill.is_complete(1_000));
            assert_eq!(info.core_wallet.synced_height(), 1_000);
        }

        // Mutation check: the identical snapshot with the record withheld —
        // the in-memory-only behaviour — rewinds again. Restoring that
        // behaviour in the reconcile fails the assertions above, not this one.
        let without = reload_snapshot(
            &manager,
            wallet_id,
            owner,
            400,
            Some(crate::changeset::DashPayBackfillRecord::default()),
        )
        .await;
        let (bare, _, _) = reload(without).await;
        assert_eq!(
            bare.get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass without a record"),
            Some(100),
            "without the persisted record the reload rewinds again — the defect"
        );
    }

    /// A contact's checkpoint can drop after it was covered: an older outgoing
    /// publication becomes known. The record covers it only
    /// from the height it was recorded at, so the reload must still rewind
    /// to the new, lower checkpoint — and the record's floor follows it
    /// while its climb target stays.
    #[tokio::test]
    async fn rescan_reload_rewinds_for_a_contact_whose_checkpoint_dropped_below_its_covered_height()
    {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("first pass"),
            Some(100)
        );

        // Before the relaunch the persisted contact state learned an older
        // outgoing request (50), while the record still says "covered from
        // 100".
        let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 50, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
        snapshot
            .identities
            .get_mut(&0)
            .unwrap()
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        assert_eq!(
            snapshot.backfill.covered_from(&owner, &contact, 0),
            Some(100)
        );

        let (restarted, restarted_persister, _) = reload(snapshot).await;
        assert_eq!(
            restarted
                .get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass after reload"),
            Some(50),
            "a checkpoint below the recorded height re-arms the contact"
        );
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(info.core_wallet.synced_height(), 50);
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &contact, 0),
            Some(50)
        );
        assert_eq!(
            (
                info.dashpay_backfill.floor,
                info.dashpay_backfill.rewound_from
            ),
            (50, 1_000),
            "the floor lowers, the climb target stays"
        );
        let stores = restarted_persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the deeper rewind persists its record");
        assert_eq!(
            round.core.as_ref().and_then(|core| core.synced_height),
            Some(50)
        );
    }

    /// The record covers exactly the contacts whose rewind it was written
    /// for. A receival account it never listed — registered after the record
    /// was stored, or established on another device and only now built here
    /// — is re-armed on reload regardless of how far the scan has climbed:
    /// the scan the record vouches for never watched that contact.
    #[tokio::test]
    async fn rescan_reload_rearms_a_receival_contact_the_record_never_listed() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let covered = Identifier::from([0xBB; 32]);
        let newcomer = Identifier::from([0xCC; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, covered, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("first pass"),
            Some(100)
        );
        let record = {
            let wm = manager.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .dashpay_backfill
                .clone()
        };
        assert_eq!(record.covered().len(), 1);

        // The newcomer's account exists on this device by the time of the
        // relaunch, but the record on disk predates it.
        establish_receival_contact(&manager, &persister, wallet_id, owner, newcomer, 300, 300)
            .await;
        let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, Some(record)).await;
        let (restarted, _, _) = reload(snapshot).await;
        assert_eq!(
            restarted
                .get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass after reload"),
            Some(300),
            "an unlisted receival contact is never treated as covered"
        );
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(info.core_wallet.synced_height(), 300);
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &covered, 0),
            Some(100)
        );
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &newcomer, 0),
            Some(300)
        );
        assert_eq!(
            (
                info.dashpay_backfill.floor,
                info.dashpay_backfill.rewound_from
            ),
            (100, 1_000)
        );
    }

    /// Coverage is per receival account, not per relationship: a second
    /// receiving account for an already-covered pair derives its own xpub,
    /// and the scan that covered the first never tested its scripts. It is
    /// rewound for, not waved through on the first account's entry.
    #[tokio::test]
    async fn a_second_receival_account_for_a_covered_pair_is_rewound_not_inherited() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();
        assert_eq!(
            dashpay
                .reconcile_dashpay_rescan()
                .await
                .expect("first pass"),
            Some(100)
        );
        assert_eq!(
            rewind_epoch(&manager, wallet_id).await,
            1,
            "the rewind arms the barrier"
        );
        set_synced_height(&manager, wallet_id, 1_000).await;
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("steady"),
            None,
            "account 0 is covered"
        );

        dashpay
            .register_contact_account(
                &owner,
                &contact,
                1,
                test_receiving_xpub(&owner, &Identifier::from([0xDD; 32])),
            )
            .await
            .expect("register account 1");
        assert_eq!(
            dashpay
                .reconcile_dashpay_rescan()
                .await
                .expect("pass after account 1"),
            Some(100),
            "account 1 never inherits account 0's coverage"
        );
        let wm = manager.wallet_manager.read().await;
        let record = &wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill;
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
        assert_eq!(record.covered_from(&owner, &contact, 1), Some(100));
        let stores = persister.stores.lock().unwrap();
        assert_eq!(
            last_stored_record(&stores)
                .and_then(|cs| cs.dashpay_backfill.as_ref())
                .expect("a record round")
                .covered()
                .len(),
            2,
            "both accounts reach the host"
        );
    }

    /// A contact's compact receiving xpub encrypted under `shared_key` — the
    /// wire shape a contact sends us — so `register_external_contact_account`
    /// can be driven without a signer.
    fn encrypted_contact_xpub(
        owner: &Identifier,
        contact: &Identifier,
        shared_key: &[u8; 32],
    ) -> Vec<u8> {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("mnemonic")
            .to_seed("");
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .expect("seed wallet");
        let compact = crate::wallet::identity::crypto::dip14::derive_contact_xpub(
            &w,
            Network::Testnet,
            0,
            owner,
            contact,
        )
        .expect("derive a valid compact xpub")
        .compact
        .to_bytes();
        platform_encryption::encrypt_extended_public_key(shared_key, &[0x11u8; 16], &compact)
    }

    /// The outbound `DashpayExternalAccount` is watch-only and never
    /// receives, so registering (or rebuilding) it must not move the
    /// filter-scan cursor. Every cold start whose host does not persist
    /// `external_account_reference` tears the account down and rebuilds it;
    /// on a tree where that rebuild also rewound the cursor it re-walked
    /// every filter from the earliest contact's request height per launch
    /// (dashpay/platform#4302, the topple relaunch). Pin the invariant so a
    /// registration-time rewind (#4740) cannot pick the outbound account up.
    #[tokio::test]
    async fn external_account_registration_leaves_the_scan_cursor_untouched() {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let shared_key = [0x55u8; 32];
        let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing =
                ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 1_226_329, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, 0, encrypted.clone(), 1_226_329, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            info.core_wallet.update_synced_height(1_560_740);
        }
        let registration = iw
            .dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register the outbound account");
        assert_eq!(
            registration,
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
        );
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            1_560_740,
            "an outbound account never receives: building it must not rewind the scan"
        );
    }

    /// The observed relaunch, end to end (dashpay/platform#4302, topple on
    /// int23): a restore with established contacts, both accounts persisted,
    /// the cursor at the tip and a record covering every contact. With the
    /// outbound-account marker restored, the contact pass finds nothing to
    /// rebuild; without it (a host that does not carry the marker) the
    /// rebuild still leaves the cursor alone; and the reconcile pass after
    /// either leaves the cursor at the tip.
    #[tokio::test]
    async fn a_cold_start_with_persisted_accounts_and_record_leaves_the_cursor_at_the_tip() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contacts: Vec<Identifier> = (1..=8u8).map(|b| Identifier::from([b; 32])).collect();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            for (i, contact) in contacts.iter().enumerate() {
                let height = 1_226_329 + (i as u32) * 5_000;
                let outgoing =
                    ContactRequest::new(owner, *contact, 0, 0, 0, vec![0u8; 96], height, 0);
                // The incoming request carries the ciphertext the outbound
                // account is built from, so the marker stamp accepts it.
                let ciphertext = encrypted_contact_xpub(&owner, contact, &[0x55u8; 32]);
                let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
                managed.apply_established_contact(EstablishedContact::new(
                    *contact, outgoing, incoming,
                ));
            }
        }
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        // First session: the scan is at the tip when the contacts arrive.
        // Registration never moves the cursor here; the reconcile pass then
        // rewinds once to the earliest request height and records every
        // contact, every outbound registration stamps the marker, and the scan
        // climbs back to the tip.
        set_synced_height(&manager, wallet_id, 1_560_740).await;
        let shared_key = [0x55u8; 32];
        for contact in &contacts {
            iw.dashpay()
                .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
                .await
                .expect("register receival");
            let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &encrypted,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .expect("register outbound");
            iw.dashpay()
                .note_external_account_registered(&owner, contact, &encrypted)
                .await;
        }
        assert_eq!(
            synced_height(&manager, wallet_id).await,
            1_560_740,
            "registration alone never moves the cursor"
        );
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("first reconcile"),
            Some(1_226_329)
        );
        set_synced_height(&manager, wallet_id, 1_560_740).await;

        // The host persisted everything: accounts, contacts with the marker,
        // the record, the cursor at the tip. Cold start.
        let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_560_740, None).await;
        let (restarted, _, _) = reload(snapshot).await;
        {
            let wm = restarted.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let managed = info.identity_manager.managed_identity(&owner).unwrap();
            for contact in &contacts {
                let established = managed.dashpay().established_contacts()[contact].clone();
                assert_eq!(established.external_account_reference, Some(7));
                assert!(
                    !external_account_needs_rebuild(&established, true),
                    "a restored marker must not read as a rotation"
                );
            }
            assert!(
                crate::wallet::identity::network::dashpay_view::DashPayView::<
                    crate::broadcaster::SpvBroadcaster,
                >::collect_account_build_candidates(info, &owner)
                .is_empty(),
                "both accounts persisted: the contact pass has nothing to build"
            );
        }
        let restored = restarted.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None
        );
        assert_eq!(synced_height_of(&restarted, wallet_id).await, 1_560_740);

        // A host that did not carry the marker: the pass tears the outbound
        // accounts down and the drain rebuilds them — and even that must not
        // move the cursor any more.
        let mut bare = reload_snapshot(&manager, wallet_id, owner, 1_560_740, None).await;
        for contact in &contacts {
            let established = bare.identities[&0].dashpay().established_contacts()[contact].clone();
            let mut stripped = established.clone();
            stripped.external_account_reference = None;
            bare.identities
                .get_mut(&0)
                .unwrap()
                .apply_established_contact(stripped);
            assert!(external_account_needs_rebuild(
                &bare.identities[&0].dashpay().established_contacts()[contact],
                true
            ));
        }
        let (restarted, _, _) = reload(bare).await;
        let restored = restarted.get_wallet(&wallet_id).await.expect("wallet");
        for contact in &contacts {
            {
                let mut wm = restarted.wallet_manager.write().await;
                let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
                let key = DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner.to_buffer(),
                    friend_identity_id: contact.to_buffer(),
                };
                wallet.accounts.dashpay_external_accounts.remove(&key);
                info.core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .remove(&key);
            }
            let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
            assert_eq!(
                restored
                    .identity()
                    .dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &encrypted,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("rebuild outbound"),
                crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
            );
        }
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None
        );
        assert_eq!(
            synced_height_of(&restarted, wallet_id).await,
            1_560_740,
            "rebuilding every outbound account on a cold start must leave the cursor at the tip"
        );
    }

    /// Contacts discovered only after the scan has passed their request
    /// heights. Registration never moves the cursor on this tree; the
    /// reconcile pass then rewinds exactly once and writes the record with
    /// the real pair — the floor and the cursor it rewound from — on the
    /// round that lowers the cursor. A kill mid-climb then resumes from the
    /// persisted cursor: the drain's re-registrations are no-ops, the pass
    /// has nothing to build, the reconcile does not rewind, and the record
    /// still reads pending with its pair intact.
    #[tokio::test]
    async fn late_discovered_contacts_rewind_once_and_a_mid_climb_kill_resumes_from_the_cursor() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contacts: Vec<Identifier> = (1..=8u8).map(|b| Identifier::from([b; 32])).collect();
        let shared_key = [0x55u8; 32];
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            for (i, contact) in contacts.iter().enumerate() {
                let height = 1_226_329 + (i as u32) * 5_000;
                let outgoing =
                    ContactRequest::new(owner, *contact, 0, 0, 0, vec![0u8; 96], height, 0);
                let ciphertext = encrypted_contact_xpub(&owner, contact, &shared_key);
                let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
                managed.apply_established_contact(EstablishedContact::new(
                    *contact, outgoing, incoming,
                ));
            }
        }
        mark_sent_sweep_completed(&manager, wallet_id, owner).await;
        // The scan is already at the tip when the contacts are discovered.
        set_synced_height(&manager, wallet_id, 1_560_731).await;
        persister.stores.lock().unwrap().clear();

        let mut lowering_rounds = 0usize;
        for contact in &contacts {
            let before = persister.stores.lock().unwrap().len();
            iw.dashpay()
                .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
                .await
                .expect("register receival");
            let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &encrypted,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .expect("register outbound");
            iw.dashpay()
                .note_external_account_registered(&owner, contact, &encrypted)
                .await;
            let stores = persister.stores.lock().unwrap();
            lowering_rounds += stores[before..]
                .iter()
                .filter(|(_, cs)| {
                    cs.core
                        .as_ref()
                        .and_then(|core| core.synced_height)
                        .is_some()
                })
                .count();
        }
        assert_eq!(
            lowering_rounds, 0,
            "registration never moves the cursor on this tree"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_560_731);
        // The reconcile pass is what rewinds: once, to the earliest request
        // height, recording every contact on the round that lowers the cursor.
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            Some(1_226_329)
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 1_226_329);
        {
            let stores = persister.stores.lock().unwrap();
            let lowering = stores
                .iter()
                .find(|(_, cs)| {
                    cs.core
                        .as_ref()
                        .and_then(|core| core.synced_height)
                        .is_some()
                })
                .map(|(_, cs)| cs)
                .expect("the lowering round");
            assert_eq!(
                lowering.core.as_ref().and_then(|core| core.synced_height),
                Some(1_226_329)
            );
            let record = lowering
                .dashpay_backfill
                .as_ref()
                .expect("the lowering round carries the record");
            assert_eq!(
                (record.floor, record.rewound_from),
                (1_226_329, 1_560_731),
                "the real pair: the floor and the cursor it rewound from"
            );
            // The last record written covers every contact, pair unchanged.
            let last = last_stored_record(&stores)
                .unwrap()
                .dashpay_backfill
                .as_ref()
                .unwrap();
            assert_eq!((last.floor, last.rewound_from), (1_226_329, 1_560_731));
            for contact in &contacts {
                assert!(last.covered_from(&owner, contact, 0).is_some());
            }
        }

        // Killed mid-climb: the host persisted the cursor at 1_400_000.
        let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_400_000, None).await;
        let (restarted, restarted_persister, _) = reload(snapshot).await;
        let restored = restarted.get_wallet(&wallet_id).await.expect("wallet");
        {
            let wm = restarted.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let managed = info.identity_manager.managed_identity(&owner).unwrap();
            for contact in &contacts {
                assert!(!external_account_needs_rebuild(
                    &managed.dashpay().established_contacts()[contact],
                    true
                ));
            }
            assert!(
                crate::wallet::identity::network::dashpay_view::DashPayView::<
                    crate::broadcaster::SpvBroadcaster,
                >::collect_account_build_candidates(info, &owner)
                .is_empty()
            );
            assert!(info.dashpay_backfill.is_pending(1_400_000));
        }
        // A drain that re-registers anyway is a no-op on accounts on file.
        for contact in &contacts {
            restored
                .identity()
                .dashpay()
                .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
                .await
                .expect("idempotent re-registration");
        }
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None
        );
        assert_eq!(
            synced_height_of(&restarted, wallet_id).await,
            1_400_000,
            "the climb resumes from the persisted cursor"
        );
        assert!(
            restarted_persister
                .stores
                .lock()
                .unwrap()
                .iter()
                .all(|(_, cs)| cs
                    .core
                    .as_ref()
                    .and_then(|core| core.synced_height)
                    .is_none()),
            "nothing lowers the cursor on the cold start"
        );
        let wm = restarted.wallet_manager.read().await;
        let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
        assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
        assert!(record.is_pending(1_400_000));
        assert!(record.is_complete(1_560_731));
    }

    /// key-wallet's account-add API rewinds the cursor to just below wallet
    /// birth without emitting or persisting anything. That lowering is owed
    /// to the host like any other in-memory rewind: a later record-only
    /// round (a contact forward-covered at the lowered cursor) must carry it,
    /// or the host keeps its high-water beside the new coverage and the next
    /// launch skips the rescan (dashpay/platform#4302 review).
    #[tokio::test]
    async fn an_account_add_rewind_is_owed_to_the_next_record_round() {
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        set_synced_height(&manager, wallet_id, 1_000).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.core_wallet.metadata.birth_height = 101;
            ManagedAccountOperations::add_managed_account_from_xpub(
                info,
                AccountType::Standard {
                    index: ChildIndex::new_const(9),
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                test_receiving_xpub(&owner, &Identifier::from([0xEE; 32])),
            )
            .expect("add account");
            assert_eq!(
                info.core_wallet.metadata.synced_height, 100,
                "rewound to birth - 1"
            );
            assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
            assert_eq!(info.rewind_barrier.epoch(), 1, "and the barrier is armed");
        }

        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
        persister.stores.lock().unwrap().clear();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None,
            "forward-covered at the lowered cursor"
        );
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the record is stored");
        let core = round
            .core
            .as_ref()
            .expect("the owed cursor rides the round");
        assert_eq!(core.synced_height, Some(100));
        assert!(core.synced_height_is_rewind);
    }

    /// A fresh manager recreating, born at 101, the wallet a host holds at
    /// cursor 1000 with `backfill` on its row.
    async fn recreate_on_host(
        backfill: crate::changeset::DashPayBackfillRecord,
    ) -> (
        Arc<PlatformWalletManager<ReloadPersister>>,
        Arc<ReloadPersister>,
        Arc<crate::wallet::PlatformWallet>,
        WalletId,
    ) {
        recreate_on_host_at(backfill, 1_000, None).await
    }

    /// [`recreate_on_host`] with the host row at `host_cursor`, and
    /// optionally a `DurableCursors` entry already under the wallet's id
    /// before the registration — what a same-id predecessor's commit,
    /// accepted after the registration read its snapshot, leaves behind.
    async fn recreate_on_host_at(
        backfill: crate::changeset::DashPayBackfillRecord,
        host_cursor: u32,
        leftover_entry: Option<crate::changeset::DurableCursor>,
    ) -> (
        Arc<PlatformWalletManager<ReloadPersister>>,
        Arc<ReloadPersister>,
        Arc<crate::wallet::PlatformWallet>,
        WalletId,
    ) {
        let (donor, _donor_persister, wallet_id) = make_wallet().await;
        let (wallet, mut managed) = {
            let wm = donor.wallet_manager.read().await;
            (
                wm.get_wallet(&wallet_id).expect("wallet").clone(),
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .core_wallet
                    .clone(),
            )
        };
        managed.metadata.synced_height = host_cursor;
        let host = Arc::new(ReloadPersister {
            wallet,
            managed,
            identities: std::collections::BTreeMap::new(),
            backfill,
            stores: Mutex::default(),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        if let Some(entry) = leftover_entry {
            manager
                .durable_cursors
                .lock()
                .await
                .insert(wallet_id, entry);
        }
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let recreated = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(101),
            )
            .await
            .expect("recreate");
        assert_eq!(recreated.wallet_id(), wallet_id);
        (manager, host, recreated, wallet_id)
    }

    /// Register `(owner, contact)`'s receival account on a recreated wallet
    /// and establish the contact at `checkpoint`.
    async fn establish_on_recreated(
        manager: &Arc<PlatformWalletManager<ReloadPersister>>,
        host: &Arc<ReloadPersister>,
        wallet: &Arc<crate::wallet::PlatformWallet>,
        owner: Identifier,
        contact: Identifier,
        checkpoint: u32,
    ) {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        let wallet_id = wallet.wallet_id();
        wallet
            .identity()
            .dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register receival account");
        let p = WalletPersister::new(wallet_id, Arc::clone(host) as _);
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .expect("add owner");
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], checkpoint, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], checkpoint, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .expect("managed")
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        info.identity_manager
            .managed_identity_mut(&owner)
            .expect("managed")
            .mark_sent_sweep_completed();
    }

    /// A fresh manager recreating a wallet the host already holds (the same
    /// seed added again) builds a cursor below the host's — registration
    /// writes no core cursor and the host keeps its row's `syncedHeight`.
    /// The durable cursor is seeded from what the host holds, and the lower
    /// built cursor is owed like any in-memory reset: the first record round
    /// carries it, so a contact forward-covered at the built cursor is never
    /// stored beside the host's higher one, and a reload rewinds for nothing
    /// it should not (dashpay/platform#4302 review).
    #[tokio::test]
    async fn recreating_a_persisted_wallet_owes_its_lower_cursor_to_the_host() {
        let (manager, host, recreated, wallet_id) = recreate_on_host(Default::default()).await;
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(info.core_wallet.metadata.synced_height, 100);
            assert_eq!(
                info.dashpay_backfill.unpersisted_cursor,
                Some(100),
                "the lower built cursor is owed to the host"
            );
        }
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|cursor| cursor.height),
            Some(1_000),
            "the durable cursor is the host's, not the built one"
        );

        // A contact forward-covered at the built cursor.
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
        host.stores.lock().unwrap().clear();
        assert_eq!(
            recreated
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None,
            "forward-covered at the built cursor"
        );
        let stores = host.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the record is stored");
        let core = round
            .core
            .as_ref()
            .expect("the owed reset rides the record round");
        assert_eq!(core.synced_height, Some(100));
        assert!(core.synced_height_is_rewind);
        assert_eq!(
            round
                .dashpay_backfill
                .as_ref()
                .unwrap()
                .covered_from(&owner, &contact, 0),
            Some(200)
        );
    }

    /// Coverage for a receival account the recreated wallet does not hold is
    /// not coverage: the successor's scan does not watch that account's
    /// scripts, and the account-generation guard only stops batches still in
    /// flight, not an advance already committed. So recreation keeps the
    /// host's record only for the accounts it holds — none, from the seed —
    /// and the account is rewound for when it is registered, even though the
    /// host's record said it was covered (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_recreated_wallet_rearms_coverage_for_receival_accounts_it_does_not_hold() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let mut host_record = crate::changeset::DashPayBackfillRecord::default();
        host_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);
        let (manager, host, recreated, wallet_id) = recreate_on_host(host_record.clone()).await;
        {
            let wm = manager.wallet_manager.read().await;
            let record = &wm
                .get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill;
            assert!(
                record.is_empty(),
                "no receival account is held, so nothing is covered"
            );
            assert!(!record.has_extent());
            assert_eq!(record.unpersisted_cursor, Some(100));
        }
        // The invalidation reached the host before anything else of this
        // registration did: the host would otherwise restore the old
        // coverage (and A's account rows) beside this wallet's advanced
        // cursor after a crash.
        let invalidated = first_store_is_an_empty_record(&host.stores.lock().unwrap());

        // The successor scans 101..1500 before the account exists, and the
        // host accepts that advance (which also pays the owed 100).
        accept_successor_advance(&manager, wallet_id, 1_500).await;
        host.stores.lock().unwrap().clear();
        establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
        assert_eq!(
            recreated
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            Some(200),
            "101..1500 was scanned without the account: the old coverage must not suppress this"
        );
        {
            let stores = host.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the rewind is recorded");
            let core = round.core.as_ref().expect("the rewind rides the round");
            assert_eq!(core.synced_height, Some(200));
            assert!(core.synced_height_is_rewind);
        }

        // The crash case: the host restores A's account rows with the cursor
        // the successor persisted (1500) and whatever record it holds. With
        // the invalidated record the reload rewinds for A; with the old
        // record it would have trusted coverage over a range scanned without
        // A — which is what storing the invalidation first prevents.
        assert_only_the_replaced_record_rearms_after_a_crash(
            &manager,
            wallet_id,
            owner,
            1_500,
            invalidated,
            host_record,
        )
        .await;
    }

    /// Restore `wallet_id` the way a crash would — its accounts, `owner`'s
    /// established contact and the cursor at `persisted_cursor` — once with
    /// the record the publication stored over the host's (`replaced`) and
    /// once with the coverage it replaced (`stale`). Only the stored record
    /// may rewind for the contact; the stale one would have skipped the
    /// range scanned without its account.
    async fn assert_only_the_replaced_record_rearms_after_a_crash(
        manager: &Arc<PlatformWalletManager<ReloadPersister>>,
        wallet_id: WalletId,
        owner: Identifier,
        persisted_cursor: u32,
        replaced: crate::changeset::DashPayBackfillRecord,
        stale: crate::changeset::DashPayBackfillRecord,
    ) {
        let (wallet, managed, identity) = {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let mut managed = info.core_wallet.clone();
            managed.metadata.synced_height = persisted_cursor;
            let mut identity = info
                .identity_manager
                .managed_identity(&owner)
                .expect("owner")
                .clone();
            identity.dashpay_rescan_triggered_mut().clear();
            (
                wm.get_wallet(&wallet_id).expect("wallet").clone(),
                managed,
                identity,
            )
        };
        for (record, expected, why) in [
            (replaced, Some(200), "the stored record re-arms the account"),
            (
                stale,
                None,
                "the replaced coverage would have skipped the unwatched range",
            ),
        ] {
            let mut identities = std::collections::BTreeMap::new();
            identities.insert(0, identity.clone());
            let (restarted, _, _) = reload(ReloadPersister {
                wallet: wallet.clone(),
                managed: managed.clone(),
                identities,
                backfill: record,
                stores: Mutex::default(),
            })
            .await;
            assert_eq!(
                restarted
                    .get_wallet(&wallet_id)
                    .await
                    .expect("wallet")
                    .identity()
                    .dashpay()
                    .reconcile_dashpay_rescan()
                    .await
                    .expect("reconcile after reload"),
                expected,
                "{why}"
            );
        }
    }

    /// The successor scans to `height` and the host accepts that advance in
    /// the successor's own epoch, which also pays any cursor it owed.
    async fn accept_successor_advance(
        manager: &Arc<PlatformWalletManager<ReloadPersister>>,
        wallet_id: WalletId,
        height: u32,
    ) {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("info")
            .core_wallet
            .update_synced_height(height);
        durable.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height,
                advance_epoch: Some(0),
            },
        );
    }

    /// The first thing `stores` received, which must be a record-only round
    /// replacing the host's backfill record with an empty one.
    fn first_store_is_an_empty_record(
        stores: &[(WalletId, PlatformWalletChangeSet)],
    ) -> crate::changeset::DashPayBackfillRecord {
        let (_, first) = stores.first().expect("the publication stored something");
        assert!(first.core.is_none(), "a record-only round");
        let record = first
            .dashpay_backfill
            .clone()
            .expect("the host's record is replaced before the wallet is published");
        assert!(record.is_empty());
        assert!(!record.has_extent());
        record
    }

    /// The snapshot a registration reads is older than its lock. A same-id
    /// registration can be published after it, establish a receival account,
    /// store that account's coverage, advance and be removed, all before this
    /// one publishes — so a snapshot with nothing to prune is no proof the
    /// host holds nothing to re-arm. The entry that predecessor left makes
    /// the publication replace the host's record anyway; otherwise this
    /// wallet scans past the account unwatched and a crash restores the
    /// account beside coverage that claims the range was watched
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_recreated_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        // What the predecessor stored after this registration's snapshot.
        let mut predecessor_record = crate::changeset::DashPayBackfillRecord::default();
        predecessor_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);

        let (manager, host, recreated, wallet_id) = recreate_on_host_at(
            Default::default(),
            1_000,
            Some(crate::changeset::DurableCursor {
                height: 1_000,
                advance_epoch: Some(2),
            }),
        )
        .await;
        let replaced = first_store_is_an_empty_record(&host.stores.lock().unwrap());

        accept_successor_advance(&manager, wallet_id, 1_500).await;
        establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
        assert_only_the_replaced_record_rearms_after_a_crash(
            &manager,
            wallet_id,
            owner,
            1_500,
            replaced,
            predecessor_record,
        )
        .await;
    }

    /// Load trusts restored coverage only for the receival accounts it
    /// actually restored. A host that kept the record but not the account
    /// (its account writer missing or failing) would otherwise hand back
    /// coverage for account A beside cursor 1000 with no A to watch; the scan
    /// can then advance to 1500 before A is registered again, and the old
    /// coverage would accept A over a range scanned without it. The load drops
    /// that coverage, from the host too, before publishing
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn loading_drops_coverage_for_a_receival_account_the_wallet_did_not_restore() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let mut host_record = crate::changeset::DashPayBackfillRecord::default();
        host_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);

        // The host restores the wallet without A's receival account.
        let (donor, _, wallet_id) = make_wallet().await;
        let (wallet, mut managed) = {
            let wm = donor.wallet_manager.read().await;
            (
                wm.get_wallet(&wallet_id).expect("wallet").clone(),
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .core_wallet
                    .clone(),
            )
        };
        drop(donor);
        managed.metadata.synced_height = 1_000;
        let host = Arc::new(ReloadPersister {
            wallet,
            managed,
            identities: std::collections::BTreeMap::new(),
            backfill: host_record,
            stores: Mutex::default(),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");

        first_store_is_an_empty_record(&host.stores.lock().unwrap());
        {
            let wm = manager.wallet_manager.read().await;
            assert!(wm
                .get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .is_empty());
        }

        // The scan advances without A; then A is registered again.
        accept_successor_advance(&manager, wallet_id, 1_500).await;
        let loaded = manager.get_wallet(&wallet_id).await.expect("wallet");
        establish_on_recreated(&manager, &host, &loaded, owner, contact, 200).await;
        assert_eq!(
            loaded
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            Some(200),
            "A is rewound for: 1001..1500 was scanned without it"
        );
    }

    /// The load path's start state is just as old. A predecessor can register
    /// a receival account the snapshot does not hold, store its coverage
    /// beside a rewind to 100 and be removed before the load publishes. The
    /// loaded cursor (1000) is then above the host's, so no reset is owed,
    /// and the snapshot holds no coverage to prune. The entry the predecessor
    /// left makes the load replace the host's record with the one it loaded
    /// before the wallet is published (dashpay/platform#4302 review).
    #[tokio::test]
    async fn loading_a_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let mut predecessor_record = crate::changeset::DashPayBackfillRecord::default();
        predecessor_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);

        let (donor, _, wallet_id) = make_wallet().await;
        let (wallet, mut managed) = {
            let wm = donor.wallet_manager.read().await;
            (
                wm.get_wallet(&wallet_id).expect("wallet").clone(),
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .core_wallet
                    .clone(),
            )
        };
        drop(donor);
        managed.metadata.synced_height = 1_000;
        let host = Arc::new(ReloadPersister {
            wallet,
            managed,
            identities: std::collections::BTreeMap::new(),
            backfill: Default::default(),
            stores: Mutex::default(),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        manager.durable_cursors.lock().await.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: 100,
                advance_epoch: Some(2),
            },
        );
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");
        let replaced = first_store_is_an_empty_record(&host.stores.lock().unwrap());
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(info.core_wallet.metadata.synced_height, 1_000);
            assert_eq!(
                info.dashpay_backfill.unpersisted_cursor, None,
                "the loaded cursor is above the host's, so no reset is owed"
            );
        }

        accept_successor_advance(&manager, wallet_id, 1_500).await;
        let loaded = manager.get_wallet(&wallet_id).await.expect("wallet");
        establish_on_recreated(&manager, &host, &loaded, owner, contact, 200).await;
        assert_only_the_replaced_record_rearms_after_a_crash(
            &manager,
            wallet_id,
            owner,
            1_500,
            replaced,
            predecessor_record,
        )
        .await;
    }

    /// A host whose first `load` returns a stale snapshot and every later
    /// one the current state: what a loader sees when a same-id predecessor
    /// changed the host after the loader read its start state.
    struct SequencedHost {
        stale: ReloadPersister,
        current: ReloadPersister,
        loads: std::sync::atomic::AtomicUsize,
        /// When set, the second `load` (the loader's re-read) reports that
        /// it has started and waits to be released.
        reread_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    }

    impl PlatformWalletPersistence for SequencedHost {
        fn store_commits_inline(&self) -> bool {
            self.current.store_commits_inline()
        }

        fn stores_dashpay_backfill(&self) -> bool {
            self.current.stores_dashpay_backfill()
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            self.current.persistence_capabilities()
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.current.store(wallet_id, changeset)
        }

        fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.current.flush(wallet_id)
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            if self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                self.stale.load()
            } else {
                let gate = self.reread_gate.lock().unwrap().take();
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                self.current.load()
            }
        }
    }

    /// Coverage is keyed by `(owner, contact, index)`, not by xpub. A same-id
    /// predecessor can replace a receival account's xpub under an unchanged
    /// key and be removed before a loader that read the old snapshot
    /// publishes it. Publishing that snapshot would restore the old xpub
    /// with coverage scanned for it, and its scan would then vouch for the
    /// key while the host holds the new xpub. With a predecessor's entry
    /// present, the loader re-reads the host under the cursor lock and
    /// publishes the current account and record instead
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn loading_after_a_predecessor_replaced_an_xpub_publishes_the_current_account() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let (donor, donor_persister, wallet_id) = make_wallet().await;
        establish_receival_contact(
            &donor,
            &donor_persister,
            wallet_id,
            owner,
            contact,
            200,
            200,
        )
        .await;
        // The stale snapshot: xpub A, covered from 200.
        let mut stale_record = crate::changeset::DashPayBackfillRecord::default();
        stale_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);
        let stale = reload_snapshot(&donor, wallet_id, owner, 1_000, Some(stale_record)).await;
        // The host now: the same key under xpub B, and no coverage yet.
        let mut current = reload_snapshot(
            &donor,
            wallet_id,
            owner,
            1_000,
            Some(crate::changeset::DashPayBackfillRecord::default()),
        )
        .await;
        drop(donor);
        let xpub_a = stale
            .wallet
            .accounts
            .dashpay_receival_accounts
            .values()
            .next()
            .expect("the receival account")
            .account_xpub;
        let xpub_b = current
            .wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 account")
            .account_xpub;
        assert_ne!(xpub_a, xpub_b);
        current
            .wallet
            .accounts
            .dashpay_receival_accounts
            .values_mut()
            .next()
            .expect("the receival account")
            .account_xpub = xpub_b;

        let host = Arc::new(SequencedHost {
            stale,
            current,
            loads: std::sync::atomic::AtomicUsize::new(0),
            reread_gate: Mutex::new(None),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        // The entry the removed predecessor left.
        manager
            .durable_cursors
            .lock()
            .await
            .insert(wallet_id, crate::changeset::DurableCursor::at(1_000));
        manager
            .load_from_persistor()
            .await
            .expect("the current state must load");

        let wm = manager.wallet_manager.read().await;
        let published = wm
            .get_wallet(&wallet_id)
            .expect("wallet")
            .accounts
            .dashpay_receival_accounts
            .values()
            .next()
            .expect("the receival account")
            .account_xpub;
        assert_eq!(published, xpub_b, "the host's current xpub is published");
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .covered_from(&owner, &contact, 0),
            None,
            "coverage scanned for the old xpub must not be published"
        );
        assert_eq!(
            host.loads.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the stale snapshot is re-read once, under the lock"
        );
    }

    /// The re-read is only current while nothing can change the host. A
    /// same-id wallet can register, rotate an account's xpub and be removed
    /// without moving the durable cursor entry, so no token can prove the
    /// read is still current once the lock is released. The loader keeps the
    /// cursor lock from the re-read through the wallet's publication instead.
    /// A same-id registration needs that lock, so the first moment one could
    /// run is after the re-read state is published (dashpay/platform#4302
    /// review).
    #[tokio::test]
    async fn the_loader_holds_the_cursor_lock_from_its_re_read_to_publication() {
        use std::future::Future;

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let (donor, donor_persister, wallet_id) = make_wallet().await;
        establish_receival_contact(
            &donor,
            &donor_persister,
            wallet_id,
            owner,
            contact,
            200,
            200,
        )
        .await;
        let stale = reload_snapshot(&donor, wallet_id, owner, 1_000, None).await;
        let current = reload_snapshot(&donor, wallet_id, owner, 1_000, None).await;
        drop(donor);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let host = Arc::new(SequencedHost {
            stale,
            current,
            loads: std::sync::atomic::AtomicUsize::new(0),
            reread_gate: Mutex::new(Some((entered_tx, release_rx))),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        // The entry a removed same-id predecessor left.
        manager
            .durable_cursors
            .lock()
            .await
            .insert(wallet_id, crate::changeset::DurableCursor::at(1_000));

        let loader = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.load_from_persistor().await }
        });
        // Bounded inside the closure: a running blocking task cannot be
        // cancelled, so a loader that skipped the re-read would otherwise
        // hang the test instead of failing it.
        tokio::task::spawn_blocking(move || {
            entered_rx.recv_timeout(std::time::Duration::from_secs(10))
        })
        .await
        .expect("join")
        .expect("the loader re-reads the host within the deadline");

        // A same-id registration queues for the cursor lock while the
        // re-read runs.
        let mut registration = Box::pin(manager.durable_cursors.lock());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            registration.as_mut().poll(&mut cx).is_pending(),
            "the loader holds the cursor lock during its re-read"
        );
        release_tx.send(()).expect("release the re-read");

        let guard = registration.await;
        assert!(
            manager
                .wallet_manager
                .read()
                .await
                .get_wallet(&wallet_id)
                .is_some(),
            "nothing may take the cursor lock between the re-read and the publication"
        );
        drop(guard);
        loader
            .await
            .expect("join")
            .expect("the re-read state must load");
        assert_eq!(host.loads.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A backend whose `store` only buffers commits at a later `flush` that
    /// can still fail and drop the round, so a "stored" record is not proof
    /// of anything on disk. Such a backend gets no record: the pass rewinds
    /// and marks in memory only — the pre-record guard — and no accepted
    /// store moves the durable cursor. A relaunch then finds no record and
    /// rewinds again: slow, never lossy (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_buffering_backend_keeps_the_backfill_record_in_memory_only() {
        let (manager, persister, wallet_id) = make_wallet().await;
        *persister.buffered.lock().unwrap() = true;
        *persister.fail_flushes.lock().unwrap() = true;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let durable_before = manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .copied();
        persister.stores.lock().unwrap().clear();

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
            Some(100),
            "the rewind still runs, in memory"
        );
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
            None,
            "the in-memory guard stops a second rewind this session"
        );
        assert!(
            last_stored_record(&persister.stores.lock().unwrap()).is_none(),
            "no record is handed to a backend whose store is not the commit"
        );
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .copied(),
            durable_before,
            "nothing it accepted is taken as durable"
        );
        {
            let wm = manager.wallet_manager.read().await;
            let record = &wm
                .get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill;
            assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
            assert_eq!(
                record.unpersisted_cursor, None,
                "no debt for a record never stored"
            );
        }

        // A relaunch finds no record on the host and rewinds again.
        let snapshot =
            reload_snapshot(&manager, wallet_id, owner, 1_000, Some(Default::default())).await;
        let (restarted, _, _) = reload(snapshot).await;
        assert_eq!(
            restarted
                .get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after reload"),
            Some(100)
        );
    }

    /// Inline is not enough: a backend that does not attest atomic
    /// changesets may keep the coverage of a round and then reject the cursor
    /// it vouches for, and a crash before the retry would restore coverage
    /// beside the old cursor. Such a backend gets session-only coverage, like
    /// a buffering one, so there is never a partial round to leave behind
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_non_atomic_backend_keeps_the_backfill_record_in_memory_only() {
        let (manager, persister, wallet_id) = make_wallet().await;
        *persister.non_atomic.lock().unwrap() = true;
        *persister.partial_rounds.lock().unwrap() = true;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        persister.stores.lock().unwrap().clear();

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
            Some(100)
        );
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
            None,
            "the in-memory guard still holds for the session"
        );
        assert!(
            last_stored_record(&persister.stores.lock().unwrap()).is_none(),
            "no record reaches a backend that could keep it without its cursor"
        );
        let snapshot =
            reload_snapshot(&manager, wallet_id, owner, 1_000, Some(Default::default())).await;
        let (restarted, _, _) = reload(snapshot).await;
        assert_eq!(
            restarted
                .get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after reload"),
            Some(100),
            "a relaunch rewinds again: slow, never lossy"
        );
    }

    /// [`ReloadPersister`] behind an inline backend that does not attest
    /// atomic changesets.
    struct NonAtomicHost(Arc<ReloadPersister>);

    impl PlatformWalletPersistence for NonAtomicHost {
        fn store_commits_inline(&self) -> bool {
            true
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.store(wallet_id, changeset)
        }

        fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.0.flush(wallet_id)
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.0.load()
        }
    }

    /// A non-atomic backend that still holds a record from an earlier run
    /// must not have it trusted, nor left behind: the load carries no record
    /// and replaces the host's with an empty one before publishing.
    #[tokio::test]
    async fn loading_on_a_non_atomic_backend_invalidates_the_hosts_record() {
        let (donor, donor_persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(
            &donor,
            &donor_persister,
            wallet_id,
            owner,
            contact,
            200,
            200,
        )
        .await;
        let mut record = crate::changeset::DashPayBackfillRecord::default();
        record.record_pass(800, None, [(owner, contact, 0, 200)]);
        let host = Arc::new(reload_snapshot(&donor, wallet_id, owner, 800, Some(record)).await);
        drop(donor);

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(NonAtomicHost(Arc::clone(&host))),
            handler,
        ));
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");
        first_store_is_an_empty_record(&host.stores.lock().unwrap());
        let wm = manager.wallet_manager.read().await;
        assert!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .is_empty(),
            "the restored record is not trusted in memory either"
        );
    }

    /// Two outbound-account registrations of one contact must not interleave:
    /// one that decrypted a payload before a rotation, and lost the race to
    /// the build from the rotated request, must not overwrite the newer
    /// account's durable xpub and pool and leave the newer marker beside them.
    /// The absence check, the live-request check and the durable write run
    /// under one guard, and the account and its marker are written in one
    /// round (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_superseded_outbound_registration_writes_nothing_and_the_marker_stays_bound() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        // A: the payload an older build decrypted. B: the rotated request.
        let payload_a = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
        let payload_b = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload_b.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }
        let register = |payload: Vec<u8>| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            }
        };
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let registrations = |stores: &[(WalletId, PlatformWalletChangeSet)]| {
            stores
                .iter()
                .filter(|(_, cs)| !cs.account_registrations.is_empty())
                .count()
        };

        // A's payload against the live B request, account absent: refused,
        // nothing written, nothing inserted.
        persister.stores.lock().unwrap().clear();
        assert_eq!(
            register(payload_a.clone()).await,
            ExternalAccountRegistration::Superseded
        );
        assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(!info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key));
        }

        // B builds: the account and the marker naming B ride ONE round.
        assert_eq!(
            register(payload_b.clone()).await,
            ExternalAccountRegistration::Built
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = stores
                .iter()
                .map(|(_, cs)| cs)
                .find(|cs| !cs.account_registrations.is_empty())
                .expect("the account was stored");
            let bound = round
                .contacts
                .as_ref()
                .and_then(|contacts| contacts.established.values().next())
                .expect("the marker rides the account's round");
            assert_eq!(bound.external_account_reference, Some(8));
        }
        let b_xpub = {
            let wm = manager.wallet_manager.read().await;
            wm.get_wallet(&wallet_id)
                .expect("wallet")
                .accounts
                .dashpay_external_accounts[&key]
                .account_xpub
        };

        // A, having passed its early check before B was built, resumes: it
        // finds B's account under the guard and writes nothing.
        persister.stores.lock().unwrap().clear();
        assert_eq!(
            register(payload_a).await,
            ExternalAccountRegistration::AlreadyExisted
        );
        assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);

        // What a restart restores: B's account, with B's marker, trusted.
        let (restarted, _, _) =
            reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
        let wm = restarted.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet(&wallet_id)
                .expect("wallet")
                .accounts
                .dashpay_external_accounts[&key]
                .account_xpub,
            b_xpub
        );
        let established = wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity(&owner)
            .expect("owner")
            .dashpay()
            .established_contacts()[&contact]
            .clone();
        assert_eq!(established.external_account_reference, Some(8));
    }

    /// A rebuild of an outbound account from the xpub the torn-down account was
    /// built from takes that account back, pool included: an address already paid
    /// is not the next one handed out. A contact's first `contactRequestV2`
    /// carries the xpub its classical request carried, encrypted under another
    /// key and under a new reference, and the rotation tears the account down.
    #[tokio::test]
    async fn should_keep_the_outbound_pool_when_a_rebuild_finds_the_same_xpub() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let classical_key = [0x55u8; 32];
        let v2_key = [0x66u8; 32];
        // One xpub, under the two keys: two ciphertexts.
        let classical = encrypted_contact_xpub(&owner, &contact, &classical_key);
        let v2 = encrypted_contact_xpub(&owner, &contact, &v2_key);
        assert_ne!(classical, v2);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let established = |account_reference: u32, payload: Vec<u8>| {
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
            EstablishedContact::new(contact, outgoing, incoming)
        };
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(7, classical.clone()));
        }
        let register = |payload: Vec<u8>, shared_key: [u8; 32]| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            }
        };
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        // The address the next payment is sent to.
        let next_address = || {
            let iw = iw.clone();
            async move {
                let mut wm = iw.wallet_manager.write().await;
                let (wallet, info) = wm
                    .get_wallet_mut_and_info_mut(&wallet_id)
                    .expect("wallet and info");
                let xpub = wallet.accounts.dashpay_external_accounts[&key].account_xpub;
                info.core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .get_mut(&key)
                    .expect("the outbound account")
                    .next_address(Some(&xpub))
                    .expect("an address")
            }
        };

        assert_eq!(
            register(classical, classical_key).await,
            ExternalAccountRegistration::Built
        );
        let paid = next_address().await;
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            assert!(info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&key)
                .expect("the outbound account")
                .mark_address_used(&paid));
        }

        // The contact's first contactRequestV2: a new reference, the same xpub.
        {
            let mut wm = iw.wallet_manager.write().await;
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&wallet_id)
                .expect("wallet and info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(8, v2.clone()));
            tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
            assert!(!info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key));
        }
        assert_eq!(
            register(v2, v2_key).await,
            ExternalAccountRegistration::Built
        );
        assert_ne!(
            next_address().await,
            paid,
            "the paid address is not handed out again"
        );
    }

    /// A retired outbound pool that holds no row the contact's xpub derives (all
    /// of it an earlier xpub's, what a restart restores from a host that kept the
    /// previous xpub's rows under the current tag) is dropped, and the rebuild
    /// starts a fresh pool: the next payment goes to an address the contact
    /// watches.
    #[tokio::test]
    async fn should_not_take_back_a_pool_holding_addresses_of_another_xpub() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let key_a = [0x55u8; 32];
        let key_b = [0x66u8; 32];
        // Two requests of one contact, carrying different xpubs.
        let earlier = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &key_a);
        let current = encrypted_contact_xpub(&owner, &contact, &key_b);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let established = |account_reference: u32, payload: Vec<u8>| {
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
            EstablishedContact::new(contact, outgoing, incoming)
        };
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(7, earlier.clone()));
        }
        let register = |payload: Vec<u8>, shared_key: [u8; 32]| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            }
        };
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let next_address = || {
            let iw = iw.clone();
            async move {
                let mut wm = iw.wallet_manager.write().await;
                let (wallet, info) = wm
                    .get_wallet_mut_and_info_mut(&wallet_id)
                    .expect("wallet and info");
                let xpub = wallet.accounts.dashpay_external_accounts[&key].account_xpub;
                info.core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .get_mut(&key)
                    .expect("the outbound account")
                    .next_address(Some(&xpub))
                    .expect("an address")
            }
        };
        let tear_down = |account_reference: u32, payload: Vec<u8>| {
            let iw = iw.clone();
            async move {
                let mut wm = iw.wallet_manager.write().await;
                let (wallet, info) = wm
                    .get_wallet_mut_and_info_mut(&wallet_id)
                    .expect("wallet and info");
                info.identity_manager
                    .managed_identity_mut(&owner)
                    .expect("managed")
                    .apply_established_contact(established(account_reference, payload));
                tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
            }
        };

        // The pool of the earlier xpub, with an address handed out
        assert_eq!(
            register(earlier, key_a).await,
            ExternalAccountRegistration::Built
        );
        let earlier_address = next_address().await;
        let earlier_pool = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("the outbound account")
                .clone()
        };

        // The current xpub's account, built fresh, then torn down
        tear_down(8, current.clone()).await;
        assert_eq!(
            register(current.clone(), key_b).await,
            ExternalAccountRegistration::Built
        );
        let current_first = next_address().await;
        let current_xpub = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet(&wallet_id)
                .expect("wallet")
                .accounts
                .dashpay_external_accounts[&key]
                .account_xpub
        };
        tear_down(9, current.clone()).await;

        // What a restart can restore: the earlier xpub's rows, kept under the
        // current xpub's tag
        {
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .retire_external_account(contact, current_xpub, earlier_pool);
        }
        assert_eq!(
            register(current, key_b).await,
            ExternalAccountRegistration::Built
        );
        let next = next_address().await;
        assert_ne!(next, earlier_address, "no address of the earlier xpub");
        assert_eq!(
            next, current_first,
            "a fresh pool of the current xpub, from its first address"
        );
    }

    /// A retired outbound pool that mixes rows of the contact's current xpub with
    /// a row of an earlier one is taken back row by row: the foreign row is
    /// dropped, the current xpub's reserved address stays reserved and is not
    /// handed out again after the rebuild. Here the foreign row replaced the
    /// current xpub's own row at its index, so that index has no row left and is
    /// skipped as a lost row is on restore; a load keeps the current row there
    /// (`manager::load`'s restore tests).
    #[tokio::test]
    async fn should_keep_the_current_xpub_s_reservations_when_taking_back_a_mixed_pool() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let key_a = [0x55u8; 32];
        let key_b = [0x66u8; 32];
        // Two requests of one contact, carrying different xpubs.
        let earlier = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &key_a);
        let current = encrypted_contact_xpub(&owner, &contact, &key_b);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let established = |account_reference: u32, payload: Vec<u8>| {
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
            EstablishedContact::new(contact, outgoing, incoming)
        };
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(7, earlier.clone()));
        }
        let register = |payload: Vec<u8>, shared_key: [u8; 32]| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            }
        };
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let next_address = || {
            let iw = iw.clone();
            async move {
                let mut wm = iw.wallet_manager.write().await;
                let (wallet, info) = wm
                    .get_wallet_mut_and_info_mut(&wallet_id)
                    .expect("wallet and info");
                let xpub = wallet.accounts.dashpay_external_accounts[&key].account_xpub;
                info.core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .get_mut(&key)
                    .expect("the outbound account")
                    .next_address(Some(&xpub))
                    .expect("an address")
            }
        };
        let tear_down = |account_reference: u32, payload: Vec<u8>| {
            let iw = iw.clone();
            async move {
                let mut wm = iw.wallet_manager.write().await;
                let (wallet, info) = wm
                    .get_wallet_mut_and_info_mut(&wallet_id)
                    .expect("wallet and info");
                info.identity_manager
                    .managed_identity_mut(&owner)
                    .expect("managed")
                    .apply_established_contact(established(account_reference, payload));
                tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
            }
        };

        // The pool of the earlier xpub, with an address handed out
        assert_eq!(
            register(earlier, key_a).await,
            ExternalAccountRegistration::Built
        );
        let earlier_address = next_address().await;
        let earlier_pool = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("the outbound account")
                .clone()
        };

        // The current xpub's account, built fresh, then torn down
        tear_down(8, current.clone()).await;
        assert_eq!(
            register(current.clone(), key_b).await,
            ExternalAccountRegistration::Built
        );
        let current_first = next_address().await;
        // The withdrawal address is reserved and the reservation stored
        {
            let mut wm = iw.wallet_manager.write().await;
            let pools = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("info")
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&key)
                .expect("the outbound account")
                .managed_account_type_mut()
                .address_pools_mut();
            assert!(pools
                .into_iter()
                .any(|pool| pool.reserve(&current_first, 1)));
        }
        let current_pool = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("the outbound account")
                .clone()
        };
        let current_xpub = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet(&wallet_id)
                .expect("wallet")
                .accounts
                .dashpay_external_accounts[&key]
                .account_xpub
        };
        tear_down(9, current.clone()).await;

        // What a restart can restore: the current xpub's rows, with the reservation,
        // and at index 1 a row of the earlier xpub a host without the pool reset kept
        let address_at = |account: &key_wallet::managed_account::ManagedCoreFundsAccount,
                          index: u32| {
            account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .find_map(|pool| pool.address_at_index(index))
                .expect("an address at that index")
        };
        let current_second = address_at(&current_pool, 1);
        let current_third = address_at(&current_pool, 2);
        let mut mixed_pool = current_pool.clone();
        let foreign = earlier_pool
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find_map(|pool| pool.addresses().get(&1).cloned())
            .expect("the earlier xpub's row at index 1");
        assert!(mixed_pool
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .any(|pool| pool.insert(foreign.clone()).is_ok()));
        {
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .retire_external_account(contact, current_xpub, mixed_pool);
        }
        assert_eq!(
            register(current, key_b).await,
            ExternalAccountRegistration::Built
        );
        let next = next_address().await;
        assert_ne!(
            next, current_first,
            "the reserved address is not handed out again"
        );
        assert_ne!(next, earlier_address, "no address of the earlier xpub");
        assert_ne!(
            next, current_second,
            "the index whose own row is lost is skipped"
        );
        assert_eq!(next, current_third, "the next index of the current xpub");
    }

    /// The round that registers an outbound account resets the account's
    /// stored pool before the pool snapshot it carries: a host keeps pool rows
    /// by address, so the rebuild after a rotation would otherwise leave the
    /// previous xpub's addresses under the account, and the next launch would
    /// distrust the marker and rebuild again. The registration cannot tell a
    /// replacement from a first build, so both reset. A receiving account is
    /// never replaced and resets nothing.
    #[tokio::test]
    async fn should_reset_the_stored_pool_in_the_round_that_registers_an_outbound_account() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use key_wallet::account::AccountType;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        // Two requests of one contact, carrying different xpubs.
        let original = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
        let rotated = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let established = |account_reference: u32, payload: Vec<u8>| {
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
            EstablishedContact::new(contact, outgoing, incoming)
        };
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(7, original.clone()));
        }
        let register = |payload: Vec<u8>| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            }
        };
        let account_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        // The one round that registered an account since the stores were
        // last cleared: the accounts it resets, and the addresses of the
        // pool snapshots it carries for the outbound account.
        let registration_round = || {
            let stores = persister.stores.lock().unwrap();
            let mut rounds = stores
                .iter()
                .map(|(_, cs)| cs)
                .filter(|cs| !cs.account_registrations.is_empty());
            let round = rounds.next().expect("the account was stored");
            assert!(rounds.next().is_none(), "one registration round");
            let addresses: Vec<_> = round
                .account_address_pools
                .iter()
                .filter(|pool| pool.account_type == account_type)
                .flat_map(|pool| pool.addresses.iter().map(|info| info.address.clone()))
                .collect();
            (round.account_pool_resets.clone(), addresses)
        };

        // A first build: nothing is stored yet, and the round resets anyway.
        persister.stores.lock().unwrap().clear();
        assert_eq!(register(original).await, ExternalAccountRegistration::Built);
        let (resets, first_pool) = registration_round();
        assert_eq!(resets, vec![account_type]);
        assert!(!first_pool.is_empty(), "the round carries the new pool");

        // The contact rotates; the sweep tears the stale account down and the
        // rebuild registers it again from the rotated request.
        {
            let mut wm = iw.wallet_manager.write().await;
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&wallet_id)
                .expect("wallet and info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(established(8, rotated.clone()));
            tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
        }
        persister.stores.lock().unwrap().clear();
        assert_eq!(register(rotated).await, ExternalAccountRegistration::Built);
        let (resets, rebuilt_pool) = registration_round();
        assert_eq!(
            resets,
            vec![account_type],
            "the rebuild drops the stored pool of the xpub it replaces"
        );
        assert!(
            !rebuilt_pool.is_empty() && rebuilt_pool.iter().all(|a| !first_pool.contains(a)),
            "and the same account now holds the rotated xpub's addresses"
        );

        // A receiving account is built once from our own xpub.
        persister.stores.lock().unwrap().clear();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register the receiving account");
        let (resets, _) = registration_round();
        assert!(resets.is_empty(), "a receiving account resets nothing");
    }

    /// The registration's round resets the account's stored pool, so it
    /// waits for the contact-payment gate before it takes the manager lock:
    /// a payment that reserved an address of the account being replaced
    /// stores its pool snapshot under that gate, and the reset has to come
    /// after that snapshot, not before it.
    #[tokio::test]
    async fn should_register_an_outbound_account_only_once_the_contact_payment_gate_is_free() {
        use crate::wallet::identity::network::contacts::{
            registration_rendezvous, ExternalAccountRegistration,
        };

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        // A contact no other test registers, so the rendezvous holds only
        // this registration.
        let contact = Identifier::from([0x7D; 32]);
        let shared_key = [0x55u8; 32];
        let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
        }
        let registered = || {
            persister
                .stores
                .lock()
                .unwrap()
                .iter()
                .any(|(_, cs)| !cs.account_registrations.is_empty())
        };
        persister.stores.lock().unwrap().clear();

        let contact_identity = bare_identity(contact.to_buffer());
        let dashpay = iw.dashpay();
        let mut registration = std::pin::pin!(dashpay.register_external_contact_account(
            &owner,
            &contact_identity,
            &payload,
            zeroize::Zeroizing::new(shared_key),
        ));

        // A payment holds the gate. The registration is met at the
        // rendezvous right before it asks for the gate, so everything it
        // does ahead of that is done and only the gate can keep it pending:
        // it writes nothing, and it is not holding the manager lock while it
        // waits.
        let payment = iw.persister.lock_contact_payments().await;
        registration_rendezvous::install(contact, 2);
        tokio::select! {
            _ = registration_rendezvous::wait(&contact) => {}
            _ = &mut registration => panic!("the registration finished while the gate was held"),
        }
        registration_rendezvous::remove(&contact);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut registration)
                .await
                .is_err(),
            "the registration waits for the gate"
        );
        assert!(!registered(), "nothing is stored while the gate is held");
        assert!(
            iw.wallet_manager.try_write().is_ok(),
            "the manager lock is not held while waiting for the gate"
        );

        drop(payment);
        assert_eq!(
            registration.await.expect("register"),
            ExternalAccountRegistration::Built
        );
        assert!(registered());
    }

    /// Outbound registrations of one account are serialized: the durable
    /// write runs under the wallet-manager write guard, so nothing else can
    /// take the manager while it is held, and a competing registration that
    /// passed its early read-guard check before the account existed finds it
    /// under the guard and writes nothing (dashpay/platform#4302 review).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn competing_outbound_registrations_are_serialized_under_the_write_guard() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use std::sync::atomic::Ordering;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        // A contact no other test registers, so the rendezvous holds only these.
        let contact = Identifier::from([0x7E; 32]);
        let shared_key = [0x55u8; 32];
        let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 7, payload.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }
        let (release, gate) = std::sync::mpsc::channel::<()>();
        *persister.account_gate.lock().unwrap() = Some(gate);
        persister.stores.lock().unwrap().clear();

        // Both registrations pass the early read-guard check while the
        // account is absent, and meet at the rendezvous before either asks
        // for the write guard — so the loser can only learn that the account
        // exists from the re-check under that guard.
        crate::wallet::identity::network::contacts::registration_rendezvous::install(contact, 2);
        let register = || {
            let iw = iw.clone();
            let payload = payload.clone();
            tokio::spawn(async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register")
            })
        };
        let first = register();
        let second = register();

        // One of them holds the write guard inside its durable write.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !persister.gate_entered.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "no registration reached its store"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            manager.wallet_manager.try_write().is_err()
                && manager.wallet_manager.try_read().is_err(),
            "the manager stays locked while the registration's store is in progress"
        );
        release.send(()).expect("release the store");

        let mut outcomes = vec![first.await.expect("first"), second.await.expect("second")];
        crate::wallet::identity::network::contacts::registration_rendezvous::remove(&contact);
        outcomes.sort_by_key(|outcome| *outcome == ExternalAccountRegistration::Built);
        assert_eq!(
            outcomes,
            vec![
                ExternalAccountRegistration::AlreadyExisted,
                ExternalAccountRegistration::Built
            ]
        );
        let account_rounds = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, cs)| !cs.account_registrations.is_empty())
            .count();
        assert_eq!(account_rounds, 1, "the losing registration wrote nothing");
    }

    /// The marker rides the account's round only where that round is
    /// all-or-nothing. A host without atomic rounds can reject a rotated
    /// account and its pool yet keep the round's contact rows; with the
    /// marker in that round, the live request's marker would sit on disk
    /// beside the previous account the host still holds, and a restart would
    /// trust it. On such a host the round carries no marker, and the old one
    /// stays stale so the sweep rebuilds (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_rejected_rotation_on_a_non_atomic_host_leaves_no_current_marker_on_disk() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        let payload_old = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let payload_new =
            encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let establish = |reference: u32, payload: Vec<u8>| {
            let iw = iw.clone();
            let persister = Arc::clone(&persister);
            async move {
                let p = WalletPersister::new(wallet_id, persister as _);
                let mut wm = iw.wallet_manager.write().await;
                let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
                if info.identity_manager.managed_identity(&owner).is_none() {
                    info.identity_manager
                        .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                        .expect("add owner");
                }
                let managed = info
                    .identity_manager
                    .managed_identity_mut(&owner)
                    .expect("managed");
                let marker = managed
                    .dashpay()
                    .established_contacts()
                    .get(&contact)
                    .and_then(|c| c.external_account_reference);
                let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
                let incoming =
                    ContactRequest::new(contact, owner, 0, 0, reference, payload, 100, 0);
                let mut established = EstablishedContact::new(contact, outgoing, incoming);
                established.external_account_reference = marker;
                managed.apply_established_contact(established);
            }
        };
        let register = |payload: Vec<u8>| {
            let iw = iw.clone();
            async move {
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
            }
        };

        // Built on an atomic host from request 7: account and marker together.
        establish(7, payload_old.clone()).await;
        assert_eq!(
            register(payload_old).await.expect("first build"),
            ExternalAccountRegistration::Built
        );

        // The contact rotates to request 8 and the sweep tears the account
        // down in memory; the host still holds the old one. The host now
        // has no atomic rounds and rejects the rebuilt account and pool.
        establish(8, payload_new.clone()).await;
        {
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let mut wm = manager.wallet_manager.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            wallet.accounts.dashpay_external_accounts.remove(&key);
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .remove(&key);
        }
        *persister.non_atomic.lock().unwrap() = true;
        *persister.reject_account_rounds.lock().unwrap() = true;
        persister.stores.lock().unwrap().clear();
        assert!(
            register(payload_new).await.is_err(),
            "the host rejected the account"
        );

        let reached_disk = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, cs)| cs.contacts.as_ref())
            .flat_map(|contacts| contacts.established.values())
            .any(|established| established.external_account_reference == Some(8));
        assert!(
            !reached_disk,
            "the live request's marker must not reach disk beside the previous account"
        );
        let wm = manager.wallet_manager.read().await;
        let established = wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity(&owner)
            .expect("owner")
            .dashpay()
            .established_contacts()[&contact]
            .clone();
        assert_eq!(established.external_account_reference, Some(7));
        assert!(
            external_account_needs_rebuild(&established, true),
            "the stale marker keeps the repair armed"
        );
    }

    /// Where markers are kept on disk, registration is their only writer. A
    /// completion that arrives late — after the account was torn down for a
    /// rotation whose request reused the same ciphertext under a new
    /// reference — must not stamp the new reference beside the obsolete
    /// durable account; it only heals the broken flag while the bound marker
    /// is still current (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_late_completion_never_stamps_a_durable_marker() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let set_request = |reference: u32| {
            let iw = iw.clone();
            let persister = Arc::clone(&persister);
            let payload = payload.clone();
            async move {
                let p = WalletPersister::new(wallet_id, persister as _);
                let mut wm = iw.wallet_manager.write().await;
                let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
                if info.identity_manager.managed_identity(&owner).is_none() {
                    info.identity_manager
                        .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                        .expect("add owner");
                }
                let managed = info
                    .identity_manager
                    .managed_identity_mut(&owner)
                    .expect("managed");
                let marker = managed
                    .dashpay()
                    .established_contacts()
                    .get(&contact)
                    .and_then(|c| c.external_account_reference);
                let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
                let incoming =
                    ContactRequest::new(contact, owner, 0, 0, reference, payload, 100, 0);
                let mut established = EstablishedContact::new(contact, outgoing, incoming);
                established.external_account_reference = marker;
                managed.apply_established_contact(established);
            }
        };
        let established = || {
            let manager = Arc::clone(&manager);
            async move {
                let wm = manager.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .identity_manager
                    .managed_identity(&owner)
                    .expect("owner")
                    .dashpay()
                    .established_contacts()[&contact]
                    .clone()
            }
        };

        // Built from request 7: registration binds the marker.
        set_request(7).await;
        assert_eq!(
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .expect("register"),
            ExternalAccountRegistration::Built
        );
        assert_eq!(established().await.external_account_reference, Some(7));

        // A rotation to request 8 reuses the ciphertext; the sweep tears the
        // account down in memory while the host still holds the old one.
        set_request(8).await;
        {
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let mut wm = manager.wallet_manager.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            wallet.accounts.dashpay_external_accounts.remove(&key);
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .remove(&key);
        }
        persister.stores.lock().unwrap().clear();

        // The first build's completion arrives now.
        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &payload)
            .await;
        let after = established().await;
        assert_eq!(
            after.external_account_reference,
            Some(7),
            "the late completion must not stamp request 8"
        );
        assert!(external_account_needs_rebuild(&after, true));
        let stamped = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, cs)| cs.contacts.as_ref())
            .flat_map(|contacts| contacts.established.values())
            .any(|row| row.external_account_reference == Some(8));
        assert!(!stamped, "nothing naming request 8 reached disk");

        // Cold restoration keeps the stale marker, so the sweep rebuilds.
        let (restarted, _, _) =
            reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
        let restored = {
            let wm = restarted.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity(&owner)
                .expect("owner")
                .dashpay()
                .established_contacts()[&contact]
                .clone()
        };
        assert_eq!(restored.external_account_reference, Some(7));
        assert!(external_account_needs_rebuild(&restored, true));

        // While the bound marker is current, completion still heals the
        // broken flag.
        set_request(7).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .established_contact_mut(&contact)
                .expect("contact")
                .payment_channel_broken = true;
        }
        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &payload)
            .await;
        let healed = established().await;
        assert!(!healed.payment_channel_broken);
        assert_eq!(healed.external_account_reference, Some(7));
    }

    /// A marker may reach disk only where the account it names is durably
    /// written with it. A buffering backend can accept the account and the
    /// marker and then drop both at a failed `flush`, while a later contact
    /// snapshot re-sends the marker alone; a backend without an account
    /// writer acknowledges the account without keeping it. On either, every
    /// contact row is written without the marker and a restored one is not
    /// trusted, so the sweep rebuilds the account after a restart instead of
    /// pairing the live request's marker with the previous account
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn outbound_markers_stay_in_memory_where_the_account_is_not_durably_written() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        for buffered in [true, false] {
            let (manager, persister, wallet_id) = make_wallet().await;
            if buffered {
                *persister.buffered.lock().unwrap() = true;
                *persister.fail_flushes.lock().unwrap() = true;
            } else {
                *persister.no_account_writer.lock().unwrap() = true;
            }
            let owner = Identifier::from([0xAA; 32]);
            let contact = Identifier::from([0x01; 32]);
            let shared_key = [0x55u8; 32];
            let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let iw = wallet.identity();
            {
                let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
                let mut wm = iw.wallet_manager.write().await;
                let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
                info.identity_manager
                    .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                    .expect("add owner");
                let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
                let incoming =
                    ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
                info.identity_manager
                    .managed_identity_mut(&owner)
                    .expect("managed")
                    .apply_established_contact(EstablishedContact::new(
                        contact, outgoing, incoming,
                    ));
            }
            persister.stores.lock().unwrap().clear();
            assert_eq!(
                iw.dashpay()
                    .register_external_contact_account(
                        &owner,
                        &bare_identity(contact.to_buffer()),
                        &payload,
                        zeroize::Zeroizing::new(shared_key),
                    )
                    .await
                    .expect("register"),
                ExternalAccountRegistration::Built
            );
            iw.dashpay()
                .note_external_account_registered(&owner, &contact, &payload)
                .await;
            // A flush on the buffering backend fails and drops the round.
            if buffered {
                assert!(wallet.flush_persist().is_err());
            }

            // Memory keeps the self-heal marker; no row on disk carries it.
            let established = {
                let wm = manager.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .identity_manager
                    .managed_identity(&owner)
                    .expect("owner")
                    .dashpay()
                    .established_contacts()[&contact]
                    .clone()
            };
            assert_eq!(established.external_account_reference, Some(8));
            let marked_rows = persister
                .stores
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(_, cs)| cs.contacts.as_ref())
                .flat_map(|contacts| contacts.established.values())
                .filter(|row| row.external_account_reference.is_some())
                .count();
            assert_eq!(marked_rows, 0, "buffered: {buffered}");

            // A cold reload from such a backend does not trust a marker it
            // hands back, even one an earlier configuration wrote.
            let snapshot = Arc::new(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await);
            let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
            let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
            let restarted = if buffered {
                let host = Arc::new(BufferedHost {
                    inner: Arc::clone(&snapshot),
                    fail_flushes: std::sync::atomic::AtomicBool::new(false),
                });
                let manager = Arc::new(PlatformWalletManager::new(sdk, host, handler));
                manager.load_from_persistor().await.expect("load");
                let wm = manager.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .identity_manager
                    .managed_identity(&owner)
                    .expect("owner")
                    .dashpay()
                    .established_contacts()[&contact]
                    .clone()
            } else {
                let host = Arc::new(NonAtomicHost(Arc::clone(&snapshot)));
                let manager = Arc::new(PlatformWalletManager::new(sdk, host, handler));
                manager.load_from_persistor().await.expect("load");
                let wm = manager.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .identity_manager
                    .managed_identity(&owner)
                    .expect("owner")
                    .dashpay()
                    .established_contacts()[&contact]
                    .clone()
            };
            assert_eq!(
                restarted.external_account_reference, None,
                "buffered: {buffered}"
            );
            assert!(external_account_needs_rebuild(&restarted, true));
        }
    }

    /// A wallet with one established contact whose outbound account is
    /// registered and whose marker (7) is stamped: the state the restored-
    /// marker validation runs against.
    async fn wallet_with_a_marked_outbound_account() -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        WalletId,
        Identifier,
        Identifier,
        key_wallet::account::account_collection::DashpayAccountKey,
    ) {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 7, encrypted.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }
        iw.dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register outbound");
        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &encrypted)
            .await;
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        (manager, wallet_id, owner, contact, key)
    }

    /// A restored outbound-account marker suppresses the startup rebuild, so
    /// it must not vouch for a pool its account's xpub does not derive. A
    /// host that replaced the xpub on rotation but kept the old pool's rows
    /// would otherwise hand out pre-rotation addresses on the next send.
    /// The load clears the marker for such a pool, and the contact sweep
    /// rebuilds the account from the current xpub (dashpay/platform#4302
    /// review).
    #[tokio::test]
    async fn a_restored_marker_is_not_trusted_over_a_pool_its_current_xpub_does_not_derive() {
        use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;

        let (manager, wallet_id, owner, contact, key) =
            wallet_with_a_marked_outbound_account().await;

        for (rotated, marker) in [(false, Some(7)), (true, None)] {
            let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 1_000, None).await;
            if rotated {
                // The host replaced the account's xpub and kept the old rows.
                snapshot
                    .wallet
                    .accounts
                    .dashpay_external_accounts
                    .get_mut(&key)
                    .expect("outbound account")
                    .account_xpub = test_receiving_xpub(&contact, &owner);
            }
            let (restarted, _, _) = reload(snapshot).await;
            let wm = restarted.wallet_manager.read().await;
            let established = wm
                .get_wallet_info(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity(&owner)
                .expect("owner")
                .dashpay()
                .established_contacts()[&contact]
                .clone();
            assert_eq!(
                established.external_account_reference, marker,
                "rotated: {rotated}"
            );
            assert_eq!(
                external_account_needs_rebuild(&established, true),
                rotated,
                "only a pool the current xpub does not derive is rebuilt"
            );
        }
    }

    /// Validating a restored pool derives every restored address, and only a
    /// marker can be distrusted by it. So the load derives nothing for a
    /// relationship restored without a marker, nor on a backend whose markers
    /// are all cleared anyway because it cannot keep them durably; it still
    /// validates a marker it would otherwise trust (dashpay/platform#4302
    /// review).
    #[tokio::test]
    async fn restored_pools_are_validated_only_where_a_marker_could_be_trusted() {
        use crate::manager::pool_validations_on_this_thread as validations;

        let (manager, wallet_id, owner, contact, key) =
            wallet_with_a_marked_outbound_account().await;
        // Rotated, so a validation would distrust the marker if it ran.
        let snapshot = |marker: bool| {
            let manager = Arc::clone(&manager);
            async move {
                let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 1_000, None).await;
                snapshot
                    .wallet
                    .accounts
                    .dashpay_external_accounts
                    .get_mut(&key)
                    .expect("outbound account")
                    .account_xpub = test_receiving_xpub(&contact, &owner);
                if !marker {
                    snapshot
                        .identities
                        .get_mut(&0)
                        .expect("owner")
                        .established_contact_mut(&contact)
                        .expect("contact")
                        .external_account_reference = None;
                }
                snapshot
            }
        };
        // No marker restored: nothing to validate.
        let before = validations();
        let _ = reload(snapshot(false).await).await;
        assert_eq!(
            validations(),
            before,
            "a markerless relationship costs no derivation"
        );

        // A backend that cannot keep markers: all are cleared, none validated.
        let before = validations();
        let host = Arc::new(NonAtomicHost(Arc::new(snapshot(true).await)));
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let restarted = Arc::new(PlatformWalletManager::new(sdk, host, handler));
        restarted.load_from_persistor().await.expect("load");
        assert_eq!(
            validations(),
            before,
            "an ineligible backend derives nothing"
        );
        {
            let wm = restarted.wallet_manager.read().await;
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .identity_manager
                    .managed_identity(&owner)
                    .expect("owner")
                    .dashpay()
                    .established_contacts()[&contact]
                    .external_account_reference,
                None,
                "and its marker is still cleared"
            );
        }

        // A marker an eligible backend would trust is still validated.
        let before = validations();
        let _ = reload(snapshot(true).await).await;
        assert!(
            validations() > before,
            "a trusted marker's pool is validated"
        );
    }

    /// [`ReloadPersister`] behind a backend whose `store` only buffers, with
    /// a `flush` that can be made to fail transiently.
    struct BufferedHost {
        inner: Arc<ReloadPersister>,
        fail_flushes: std::sync::atomic::AtomicBool,
    }

    impl PlatformWalletPersistence for BufferedHost {
        fn stores_dashpay_backfill(&self) -> bool {
            true
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            crate::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS
        }

        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.inner.store(wallet_id, changeset)
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.fail_flushes.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "injected flush failure",
                ));
            }
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.inner.load()
        }
    }

    /// A buffering backend that hands back a record must have it replaced
    /// with an empty one, committed with a `flush` before the wallet becomes
    /// visible. A failed flush fails the load with the flush's own typed
    /// error rather than publishing over a replacement that never reached
    /// disk (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_buffering_backend_flushes_the_replaced_record_before_publishing() {
        let (donor, donor_persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(
            &donor,
            &donor_persister,
            wallet_id,
            owner,
            contact,
            200,
            200,
        )
        .await;
        let mut record = crate::changeset::DashPayBackfillRecord::default();
        record.record_pass(800, None, [(owner, contact, 0, 200)]);
        let snapshot = Arc::new(reload_snapshot(&donor, wallet_id, owner, 800, Some(record)).await);
        drop(donor);
        let host = Arc::new(BufferedHost {
            inner: Arc::clone(&snapshot),
            fail_flushes: std::sync::atomic::AtomicBool::new(true),
        });
        let manager_over = |host: &Arc<BufferedHost>| {
            let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
            let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
            Arc::new(PlatformWalletManager::new(sdk, Arc::clone(host), handler))
        };

        let manager = manager_over(&host);
        let error = match manager.load_from_persistor().await {
            Ok(_) => panic!("the replacement did not commit, so the wallet is not published"),
            Err(error) => error,
        };
        assert!(
            matches!(
                &error,
                crate::error::PlatformWalletError::PersisterFlush(source)
                    if source.kind() == Some(PersistenceErrorKind::Transient)
            ),
            "the flush failure keeps its own type and kind: {error:?}"
        );
        assert!(manager.get_wallet(&wallet_id).await.is_none());

        host.fail_flushes
            .store(false, std::sync::atomic::Ordering::SeqCst);
        snapshot.stores.lock().unwrap().clear();
        let manager = manager_over(&host);
        manager
            .load_from_persistor()
            .await
            .expect("the replacement commits");
        first_store_is_an_empty_record(&snapshot.stores.lock().unwrap());
    }

    /// The replacement can also put coverage BACK: the loaded record covers
    /// account A while a same-id predecessor scanned the host's cursor to
    /// 1000 without it. Coverage from the snapshot beside cursor 1000 would
    /// claim (800, 1000] was watched for A, and a crash straight after the
    /// replacement would restore exactly that. So the replacement carries the
    /// loaded cursor (800) as a rewind in the same round, and the durable
    /// entry follows it — nothing is left owed in memory only
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn loading_a_covering_record_below_the_hosts_cursor_writes_the_loaded_cursor_with_it() {
        let (donor, donor_persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(
            &donor,
            &donor_persister,
            wallet_id,
            owner,
            contact,
            200,
            200,
        )
        .await;
        let mut record = crate::changeset::DashPayBackfillRecord::default();
        record.record_pass(800, None, [(owner, contact, 0, 200)]);
        let snapshot = reload_snapshot(&donor, wallet_id, owner, 800, Some(record.clone())).await;
        drop(donor);

        let host = Arc::new(snapshot);
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        manager.durable_cursors.lock().await.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: 1_000,
                advance_epoch: Some(2),
            },
        );
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");

        {
            let stores = host.stores.lock().unwrap();
            let (_, first) = stores.first().expect("the replacement was stored");
            assert_eq!(first.dashpay_backfill.as_ref(), Some(&record));
            let core = first
                .core
                .as_ref()
                .expect("the loaded cursor rides the replacement round");
            assert_eq!(core.synced_height, Some(800));
            assert!(core.synced_height_is_rewind);
        }
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .copied(),
            Some(crate::changeset::DurableCursor::at(800)),
            "the entry follows the committed cursor"
        );
        let wm = manager.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .unpersisted_cursor,
            None,
            "nothing is owed: the cursor went to the host with the coverage"
        );
    }

    /// The host snapshot a registration reads comes before it takes the
    /// durable-cursor lock, and a same-id predecessor still registered then
    /// can have a commit accepted in between. Under the lock the entry that
    /// commit left is what the host holds now, so it wins over the snapshot:
    /// the seed is 1000, not the snapshot's 100, and the built cursor is owed
    /// against it (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_recreated_wallet_seeds_from_the_cursor_a_predecessor_left_not_the_snapshot() {
        let (manager, _host, _recreated, wallet_id) = recreate_on_host_at(
            Default::default(),
            100,
            Some(crate::changeset::DurableCursor {
                height: 1_000,
                advance_epoch: Some(2),
            }),
        )
        .await;
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|cursor| cursor.height),
            Some(1_000),
            "the predecessor's accepted commit, not the stale snapshot"
        );
        let wm = manager.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .unpersisted_cursor,
            Some(100),
            "the built cursor is owed against the host's real cursor"
        );
    }

    /// A snapshot with no host row is not proof the host holds nothing: a
    /// same-id registration can have created the row, advanced it and been
    /// removed between the snapshot and this publication. The entry those
    /// writes left wins, and the lower built cursor is owed against it.
    #[tokio::test]
    async fn a_leftover_cursor_entry_wins_without_a_host_row_and_the_lower_built_cursor_is_owed() {
        let (donor, _, wallet_id) = make_wallet().await;
        drop(donor);
        let persister = Arc::new(RecordingPersister::default()); // `load` returns no rows
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let entry = crate::changeset::DurableCursor {
            height: 1_000,
            advance_epoch: Some(2),
        };
        manager
            .durable_cursors
            .lock()
            .await
            .insert(wallet_id, entry);
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(101),
            )
            .await
            .expect("create");
        assert_eq!(wallet.wallet_id(), wallet_id);
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .copied(),
            Some(entry),
            "the accepted entry is what the host holds"
        );
        let wm = manager.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill
                .unpersisted_cursor,
            Some(100),
            "the lower built cursor is owed"
        );
    }

    /// The load path has the same window: the start state is read before
    /// the lock, and a predecessor still registered then can have a commit
    /// accepted since. The entry wins and the lower loaded cursor is owed,
    /// so a contact forward-covered at the loaded cursor is never recorded
    /// beside the host's higher one without a reset.
    #[tokio::test]
    async fn loading_a_wallet_owes_a_loaded_cursor_below_the_one_a_predecessor_left() {
        let (donor, _, wallet_id) = make_wallet().await;
        let (wallet, mut managed) = {
            let wm = donor.wallet_manager.read().await;
            (
                wm.get_wallet(&wallet_id).expect("wallet").clone(),
                wm.get_wallet_info(&wallet_id)
                    .expect("info")
                    .core_wallet
                    .clone(),
            )
        };
        drop(donor);
        managed.metadata.synced_height = 100;
        let host = Arc::new(ReloadPersister {
            wallet,
            managed,
            identities: std::collections::BTreeMap::new(),
            backfill: Default::default(),
            stores: Mutex::default(),
        });
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
        manager.durable_cursors.lock().await.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: 1_000,
                advance_epoch: Some(2),
            },
        );
        manager
            .load_from_persistor()
            .await
            .expect("the snapshot must load");
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|cursor| cursor.height),
            Some(1_000)
        );
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(info.core_wallet.metadata.synced_height, 100);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
    }

    /// Coverage for a receival account that no longer exists stops being
    /// true the moment its scripts stop being watched. A pass with no
    /// contact to handle must still drop it and store the record, not
    /// return early and leave it vouching on disk (dashpay/platform#4302
    /// review).
    #[tokio::test]
    async fn coverage_for_a_removed_receival_account_is_pruned_and_stored() {
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("rewind"),
            Some(100)
        );

        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.core_wallet
                .accounts
                .dashpay_receival_accounts
                .remove(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner.to_buffer(),
                    friend_identity_id: contact.to_buffer(),
                });
        }
        persister.stores.lock().unwrap().clear();
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("prune"),
            None
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the pruned record is stored");
            assert!(round.dashpay_backfill.as_ref().unwrap().is_empty());
        }
        let wm = manager.wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .is_empty());
    }

    /// Registering a receival account bumps the wallet's account generation,
    /// which the filter pipeline compares per batch: a batch scanned before
    /// the registration can no longer certify coverage for the new account
    /// set, so forward coverage recorded for the account is backed by a scan
    /// that actually watched it (dashpay/platform#4302 review).
    #[tokio::test]
    async fn receival_registration_invalidates_in_flight_scans() {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let (manager, _persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let generation = |wm: &key_wallet_manager::WalletManager<
            crate::wallet::platform_wallet::PlatformWalletInfo,
        >| {
            WalletInfoInterface::account_generation(wm.get_wallet_info(&wallet_id).expect("info"))
        };
        let before = generation(&*manager.wallet_manager.read().await);
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .expect("register");
        let wm = manager.wallet_manager.read().await;
        assert_ne!(generation(&wm), before);
        assert_eq!(
            key_wallet_manager::WalletInterface::wallet_account_generation(&*wm, &wallet_id),
            generation(&wm),
            "the engine sees the forwarded generation, not the trait's constant 0"
        );
    }

    /// A backend that panics inside the record round's `store()` unwinds
    /// through the reconcile and releases its locks. The pass's coverage
    /// was only staged, and the cursor it owed was recorded before the
    /// store ran, so the next round — a forward-covered contact with no
    /// cursor of its own — carries that cursor beside both contacts'
    /// coverage instead of storing coverage over the host's high-water
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_panicking_record_store_leaves_no_coverage_and_keeps_the_cursor_it_owed() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let first = Identifier::from([0xBB; 32]);
        let later = Identifier::from([0xCC; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        persister.stores.lock().unwrap().clear();
        *persister.panic_next_store.lock().unwrap() = true;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let panicking = {
            let wallet = Arc::clone(&wallet);
            tokio::spawn(
                async move { wallet.identity().dashpay().reconcile_dashpay_rescan().await },
            )
        };
        assert!(
            panicking.await.expect_err("the store panicked").is_panic(),
            "the injected panic propagates"
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(
                info.dashpay_backfill
                    .covered_from(&owner, &first, 0)
                    .is_none(),
                "staged coverage never reached memory"
            );
            assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
            assert_eq!(
                manager
                    .durable_cursors
                    .lock()
                    .await
                    .get(&wallet_id)
                    .map(|cursor| cursor.height),
                Some(1_000),
                "the host still holds its high-water"
            );
        }

        establish_receival_contact(&manager, &persister, wallet_id, owner, later, 200, 200).await;
        persister.stores.lock().unwrap().clear();
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("next pass");
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the record is stored");
        let core = round
            .core
            .as_ref()
            .expect("the owed cursor rides the round");
        assert_eq!(core.synced_height, Some(100));
        assert!(core.synced_height_is_rewind);
        let record = round.dashpay_backfill.as_ref().unwrap();
        assert_eq!(record.covered_from(&owner, &first, 0), Some(100));
        assert_eq!(record.covered_from(&owner, &later, 0), Some(200));
    }

    /// A record round that fails to store must not leave its coverage
    /// behind in memory: a later round (a forward-covered contact, no
    /// cursor of its own) would then store the whole record — this
    /// contact included — beside a durable cursor still at its high-water,
    /// and the next launch would skip the rescan (dashpay/platform#4302
    /// review). On failure the record is put back, the pass's marks are
    /// dropped, and the cursor the round owed rides the next successful
    /// round.
    #[tokio::test]
    async fn a_failed_record_round_is_retried_with_the_cursor_it_owed() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let first = Identifier::from([0xBB; 32]);
        let later = Identifier::from([0xCC; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        persister.stores.lock().unwrap().clear();
        *persister.fail_stores.lock().unwrap() = true;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass whose store fails"),
            Some(100),
            "the in-memory rewind still runs the rescan"
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(info.core_wallet.synced_height(), 100);
            assert!(
                info.dashpay_backfill
                    .covered_from(&owner, &first, 0)
                    .is_none(),
                "coverage that never reached disk must not stay in memory"
            );
            assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
            assert!(
                !info
                    .identity_manager
                    .managed_identity(&owner)
                    .unwrap()
                    .dashpay()
                    .rescan_triggered
                    .contains(&first),
                "the pass's mark is dropped so the next pass re-attempts"
            );
        }

        // Another contact turns up, forward-covered at the rewound cursor —
        // exactly the round that used to store `first` without a cursor.
        *persister.fail_stores.lock().unwrap() = false;
        establish_receival_contact(&manager, &persister, wallet_id, owner, later, 200, 200).await;
        persister.stores.lock().unwrap().clear();
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("retry pass"),
            None,
            "nothing is below the rewound cursor, so no new rewind"
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the retry stores the record");
            assert_eq!(
                round.core.as_ref().and_then(|core| core.synced_height),
                Some(100),
                "the retry carries the cursor the failed round owed"
            );
            let record = round.dashpay_backfill.as_ref().unwrap();
            assert_eq!(record.covered_from(&owner, &first, 0), Some(100));
            assert_eq!(record.covered_from(&owner, &later, 0), Some(200));
            assert_eq!(
                (record.floor, record.rewound_from),
                (100, 1_000),
                "the retry keeps the failed rewind's extent"
            );
            assert!(
                record.is_pending(100),
                "the backfill still reads as climbing"
            );
            assert!(
                round.core.as_ref().unwrap().synced_height_is_rewind,
                "the owed cursor rides as a rewind"
            );
        }
        let wm = manager.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .dashpay_backfill
                .unpersisted_cursor,
            None
        );
    }

    /// A process-local mark is not coverage. A contact covered from 100
    /// whose checkpoint then drops to 50 (an older outgoing request) must
    /// be rewound to 50 — not have the lower checkpoint recorded as covered
    /// while the range 50–100 was never scanned for it
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_marked_contact_whose_checkpoint_dropped_is_rewound_not_recorded_lower() {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("first pass"),
            Some(100)
        );
        // The scan climbs; then an older outgoing publication becomes known.
        set_synced_height(&manager, wallet_id, 400).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 50, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            assert!(
                managed.dashpay().rescan_triggered.contains(&contact),
                "the mark survives the request change on this tree"
            );
        }
        persister.stores.lock().unwrap().clear();
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass after the drop"),
            Some(50),
            "a marked contact below its recorded height re-arms through the candidate path"
        );
        assert_eq!(synced_height(&manager, wallet_id).await, 50);
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the deeper rewind stores its record");
        assert_eq!(
            round.core.as_ref().and_then(|core| core.synced_height),
            Some(50)
        );
        let record = round.dashpay_backfill.as_ref().unwrap();
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(50));
        assert_eq!((record.floor, record.rewound_from), (50, 1_000));
    }

    /// While the manager's persistence fault is latched the adapter holds
    /// the durable cursor back at the last fully persisted height. A record
    /// round written then would advance it past rows that never landed, so
    /// the reconcile rewinds in memory but stores nothing — the next launch
    /// re-runs the backfill, the pre-record behaviour
    /// (dashpay/platform#4302 review). The latch never clears, so the pass's
    /// coverage is kept for the session: once the scan climbs back past the
    /// contact, later sweeps must not rewind to it again.
    #[tokio::test]
    async fn a_latched_persistence_fault_keeps_the_record_off_disk() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .sync_fault
            .store(true, std::sync::atomic::Ordering::Relaxed);
        persister.stores.lock().unwrap().clear();

        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass under a latched fault"),
            Some(100),
            "the in-memory rewind still runs the rescan"
        );
        assert!(
            persister.stores.lock().unwrap().is_empty(),
            "nothing reaches the persister while the fault is latched"
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(info.core_wallet.synced_height(), 100);
            assert_eq!(
                info.dashpay_backfill.covered_from(&owner, &contact, 0),
                Some(100),
                "the pass's coverage is kept for the session"
            );
            assert_eq!(
                info.dashpay_backfill.unpersisted_cursor,
                Some(100),
                "beside the cursor it still owes the host"
            );
        }

        // The rescan climbs back past the contact in memory; the latched
        // adapter records no durable advance. Later sweeps must not rewind to
        // the contact again.
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .core_wallet
                .update_synced_height(1_000);
        }
        for _ in 0..2 {
            assert_eq!(
                wallet
                    .identity()
                    .dashpay()
                    .reconcile_dashpay_rescan()
                    .await
                    .expect("later pass under the latched fault"),
                None,
                "a contact this session already backfilled must not be rewound to again"
            );
        }
        assert!(persister.stores.lock().unwrap().is_empty());
        let wm = manager.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .core_wallet
                .synced_height(),
            1_000
        );
    }

    /// A record round the backend refuses outright (a non-transient failure)
    /// would be refused again. Retrying it every sweep left the contact
    /// uncovered, so each sweep after the scan climbed back past it rewound
    /// to it again (dashpay/platform#4302 review). The coverage is kept for
    /// the session beside the cursor it owes, and no further record round is
    /// attempted.
    #[tokio::test]
    async fn a_permanently_refused_record_is_kept_for_the_session_without_rewinding_again() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
        set_synced_height(&manager, wallet_id, 1_000).await;
        persister.stores.lock().unwrap().clear();
        *persister.refuse_stores.lock().unwrap() = true;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("pass whose store is refused"),
            Some(100),
            "the in-memory rewind still runs the rescan"
        );
        assert_eq!(
            persister
                .refused_attempts
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        {
            let wm = manager.wallet_manager.read().await;
            let record = &wm
                .get_wallet_info(&wallet_id)
                .expect("info")
                .dashpay_backfill;
            assert_eq!(
                record.covered_from(&owner, &contact, 0),
                Some(100),
                "the refused round's coverage is kept for the session"
            );
            assert_eq!(
                record.unpersisted_cursor,
                Some(100),
                "beside the cursor it owes"
            );
            assert!(record.store_refused);
        }

        // The rescan climbs back past the contact over several advances,
        // with a sweep after each. None may rewind again or retry the store.
        for height in [400, 700, 1_000] {
            {
                let mut wm = manager.wallet_manager.write().await;
                wm.get_wallet_info_mut(&wallet_id)
                    .expect("info")
                    .core_wallet
                    .update_synced_height(height);
            }
            assert_eq!(
                wallet
                    .identity()
                    .dashpay()
                    .reconcile_dashpay_rescan()
                    .await
                    .expect("later pass"),
                None,
                "no rewind at {height} for a contact this session already backfilled"
            );
        }
        assert_eq!(
            persister
                .refused_attempts
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a refused record round is not retried"
        );
        assert!(persister.stores.lock().unwrap().is_empty());
    }

    /// The host lags memory (a healthy backlog: the adapter has not yet
    /// committed the advances that took memory to 1000). A rewind to 800
    /// must not write 800 — that would claim the rows between the host's
    /// cursor and 800 are on disk when they are still queued. The host's
    /// cursor is already below the floor, so the record is stored with no
    /// cursor, and nothing records a durable height that was never written
    /// (dashpay/platform#4302 review).
    #[tokio::test]
    async fn a_rewind_above_the_hosts_cursor_writes_no_cursor() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 800, 800).await;
        set_synced_height(&manager, wallet_id, 100).await;
        // Memory advances to 1000; the host still holds 100.
        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let mut wm = wallet.identity().wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .core_wallet
                .update_synced_height(1_000);
        }
        persister.stores.lock().unwrap().clear();

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            Some(800),
            "memory rewinds to the floor"
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the record is stored");
            assert!(
                round.core.is_none(),
                "the host's 100 is already below the floor; 800 must not be written"
            );
            assert_eq!(
                round
                    .dashpay_backfill
                    .as_ref()
                    .unwrap()
                    .covered_from(&owner, &contact, 0),
                Some(800)
            );
        }
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|cursor| cursor.height),
            Some(100),
            "the recorded durable cursor is still what the host holds"
        );
    }

    /// `spv_rescan_filters_blocking` lowers the cursor in memory only. The
    /// next record round must carry that reset, or it stores coverage
    /// justified by a rewind the host never saw (dashpay/platform#4302
    /// review): here a contact forward-covered at the reset cursor produces
    /// a round with no rewind of its own, which now carries the owed 100.
    #[tokio::test]
    async fn a_manual_rescan_reset_rides_the_next_record_round() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        set_synced_height(&manager, wallet_id, 1_000).await;
        {
            let manager = Arc::clone(&manager);
            tokio::task::spawn_blocking(move || {
                assert!(manager.spv_rescan_filters_blocking(&wallet_id, 100));
            })
            .await
            .expect("manual rescan");
        }
        assert_eq!(synced_height(&manager, wallet_id).await, 100);
        assert_eq!(
            rewind_epoch(&manager, wallet_id).await,
            1,
            "the reset arms the rewind barrier: advances queued before it are not stored after it"
        );
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
        persister.stores.lock().unwrap().clear();

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None,
            "the contact is forward-covered at the reset cursor"
        );
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the record is stored");
        let core = round.core.as_ref().expect("the owed reset rides the round");
        assert_eq!(core.synced_height, Some(100));
        assert!(core.synced_height_is_rewind);
        assert_eq!(
            round
                .dashpay_backfill
                .as_ref()
                .unwrap()
                .covered_from(&owner, &contact, 0),
            Some(200)
        );
    }

    /// Reset the cursor to `from` the way the app's "rescan blockchain"
    /// does, then model the rescan climbing back to `to` with the adapter
    /// committing an advance from rewind epoch `host_epoch`.
    async fn reset_then_climb(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        from: u32,
        to: u32,
        host_epoch: u64,
    ) {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        {
            let manager = Arc::clone(manager);
            tokio::task::spawn_blocking(move || {
                assert!(manager.spv_rescan_filters_blocking(&wallet_id, from));
            })
            .await
            .expect("manual rescan");
        }
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .expect("info")
            .core_wallet
            .update_synced_height(to);
        durable.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: to,
                advance_epoch: Some(host_epoch),
            },
        );
    }

    /// dashpay/platform#4302 device check: a manual reset owes the host the
    /// reset height, but the adapter persists the rescan's own advances as it
    /// climbs, so once the host has accepted one from the reset's epoch the
    /// debt is paid. A record round after the climb must not write the old
    /// reset height — that dragged the host back to it until the next block
    /// advance, and a kill in that window re-scanned from it.
    #[tokio::test]
    async fn an_owed_cursor_the_host_has_climbed_past_is_dropped_not_written() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        set_synced_height(&manager, wallet_id, 1_000).await;
        reset_then_climb(&manager, wallet_id, 100, 1_000, 1).await;
        assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);

        establish_receival_contact(
            &manager, &persister, wallet_id, owner, contact, 1_200, 1_200,
        )
        .await;
        persister.stores.lock().unwrap().clear();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None
        );
        {
            let stores = persister.stores.lock().unwrap();
            let round = last_stored_record(&stores).expect("the contact is recorded");
            assert!(
                round.core.is_none(),
                "no stale reset cursor rides the round: {:?}",
                round.core.as_ref().and_then(|core| core.synced_height)
            );
        }
        let wm = manager.wallet_manager.read().await;
        let record = &wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill;
        assert_eq!(record.unpersisted_cursor, None, "the paid debt is gone");
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(1_200));
    }

    /// The other side: an advance the host accepted from BEFORE the reset
    /// says nothing about the range the reset re-opened, so the debt stands
    /// and rides the next record round.
    #[tokio::test]
    async fn an_owed_cursor_is_still_paid_when_the_host_only_advanced_before_the_reset() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        set_synced_height(&manager, wallet_id, 1_000).await;
        // The host's last accepted advance is from epoch 0, before the reset
        // (epoch 1); memory has not moved since the reset.
        reset_then_climb(&manager, wallet_id, 100, 100, 0).await;
        manager
            .durable_cursors
            .lock()
            .await
            .get_mut(&wallet_id)
            .expect("seeded")
            .height = 1_000;

        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
        persister.stores.lock().unwrap().clear();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile");
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the record is stored");
        let core = round.core.as_ref().expect("the owed reset rides the round");
        assert_eq!(core.synced_height, Some(100));
        assert!(core.synced_height_is_rewind);
    }

    /// A fork replaces the chain above the last chain lock at 999 after the
    /// wallet scanned to 1000 and the host accepted that advance. The engine
    /// truncates the wallet to 999 in memory; the host keeps 1000, since a
    /// truncation is not mirrored to the persister. A contact registered at
    /// the fork height is then forward-covered at the lowered cursor, so its
    /// round rewinds nothing — yet that round must still carry the lowered
    /// cursor. Stored beside the host's 1000, the contact's coverage lets the
    /// next launch resume past the new branch's block 1000, which no scan
    /// ever tested with the contact's addresses watched.
    #[tokio::test]
    async fn should_rescan_a_new_contacts_blocks_after_a_restart_that_follows_a_chain_truncation() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
        assert_eq!(synced_height(&manager, wallet_id).await, 999);

        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 999, 999).await;
        persister.stores.lock().unwrap().clear();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None,
            "forward-covered at the truncated cursor"
        );
        let round = {
            let stores = persister.stores.lock().unwrap();
            last_stored_record(&stores)
                .expect("the contact's coverage is stored")
                .clone()
        };
        let record = round.dashpay_backfill.clone().expect("record");
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(999));

        // The process dies before the new branch's block 1000 is scanned: the
        // relaunch restores the cursor the host holds and the record it
        // stored — the only two things that decide where its scan resumes.
        let host_cursor = manager.durable_cursors.lock().await[&wallet_id].height;
        let snapshot = reload_snapshot(&manager, wallet_id, owner, host_cursor, Some(record)).await;
        let (restarted, _, _) = reload(snapshot).await;
        restarted
            .get_wallet(&wallet_id)
            .await
            .expect("restored wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after the relaunch");
        assert_eq!(
            synced_height_of(&restarted, wallet_id).await,
            999,
            "the relaunched scan must test the new branch's block 1000 with the contact watched"
        );

        let core = round
            .core
            .as_ref()
            .expect("the truncated cursor rides the round that stores the coverage");
        assert_eq!(core.synced_height, Some(999));
        assert!(core.synced_height_is_rewind);
    }

    /// The more common shape after a fork: no new contact, only coverage
    /// recorded before it, now beside the replaced branch's cursor on the
    /// host. The truncation's cursor is owed on its own, so the next sweep
    /// runs a record-only round that brings the host down to the fork.
    #[tokio::test]
    async fn a_chain_truncation_alone_is_owed_to_the_next_record_round() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        set_synced_height(&manager, wallet_id, 400).await;
        establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();
        assert_eq!(
            dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
            None,
            "forward-covered from 500"
        );
        follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
        persister.stores.lock().unwrap().clear();

        assert_eq!(
            dashpay
                .reconcile_dashpay_rescan()
                .await
                .expect("sweep after the fork"),
            None
        );
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the owed cursor alone runs a round");
        let core = round.core.as_ref().expect("the truncated cursor rides it");
        assert_eq!(core.synced_height, Some(999));
        assert!(core.synced_height_is_rewind);
        assert_eq!(
            round
                .dashpay_backfill
                .as_ref()
                .unwrap()
                .covered_from(&owner, &contact, 0),
            Some(500),
            "the coverage recorded before the fork is kept"
        );
    }

    /// The other side: once the host accepts an advance of the new branch it
    /// tracks the scan that restarted at the fork, so the truncation's debt is
    /// paid, and a later round must not drag the host back down to the fork.
    #[tokio::test]
    async fn a_new_branch_advance_the_host_accepted_pays_a_chain_truncations_debt() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
        let epoch = rewind_epoch(&manager, wallet_id).await;
        {
            let mut durable = manager.durable_cursors.lock().await;
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("info")
                .core_wallet
                .update_synced_height(1_002);
            durable.insert(
                wallet_id,
                crate::changeset::DurableCursor {
                    height: 1_002,
                    advance_epoch: Some(epoch),
                },
            );
        }

        establish_receival_contact(
            &manager, &persister, wallet_id, owner, contact, 1_100, 1_100,
        )
        .await;
        persister.stores.lock().unwrap().clear();
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile"),
            None
        );
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the contact is recorded");
        assert!(
            round.core.is_none(),
            "no paid truncation cursor rides the round: {:?}",
            round.core.as_ref().and_then(|core| core.synced_height)
        );
    }

    /// The scan reaches `tip` and the adapter commits that advance; then a
    /// fork replaces the chain above `fork`, the last chain lock, and the
    /// engine truncates the wallet to it. The truncation is not mirrored to
    /// the persister, so the host keeps `tip`.
    async fn follow_fork_after_the_host_accepted(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        tip: u32,
        fork: u32,
    ) {
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use key_wallet_manager::WalletInterface;
        {
            let mut durable = manager.durable_cursors.lock().await;
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.core_wallet.metadata.last_processed_height = tip;
            info.core_wallet.update_synced_height(tip);
            info.apply_chain_lock(ChainLock::dummy(fork));
            durable.insert(
                wallet_id,
                crate::changeset::DurableCursor {
                    height: tip,
                    advance_epoch: Some(info.rewind_barrier.epoch()),
                },
            );
        }
        WalletInterface::truncate_above(&mut *manager.wallet_manager.write().await, fork)
            .expect("a fork at the chain lock is followed");
    }

    async fn synced_height_of(
        manager: &Arc<PlatformWalletManager<ReloadPersister>>,
        wallet_id: WalletId,
    ) -> u32 {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        let wm = manager.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .core_wallet
            .synced_height()
    }

    /// A `Sent` payment must advance `Pending → Confirmed` once its
    /// transaction confirms on-chain. `send_payment` records it `Pending`
    /// and nothing else moved it, so before the confirm path was wired the
    /// entry was stuck `Pending` forever (sent payments never showed
    /// confirmed). Pins the flip, idempotency on re-detection, and that
    /// amount/memo are preserved.
    #[tokio::test]
    async fn confirm_flips_sent_payment_pending_to_confirmed() {
        use crate::wallet::identity::types::dashpay::payment::{
            PaymentDirection, PaymentEntry, PaymentStatus,
        };

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let txid = "a".repeat(64);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();

        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    txid.clone(),
                    PaymentEntry::new_sent(contact, 50_000, Some("dinner".into())),
                    &p,
                )
                .expect("record pending sent");
        }

        // Read the current entry under a short-lived read lock.
        async fn read_entry(
            iw: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
            wallet_id: &WalletId,
            owner: &Identifier,
            txid: &str,
        ) -> PaymentEntry {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(wallet_id).expect("info");
            info.identity_manager
                .managed_identity(owner)
                .unwrap()
                .dashpay()
                .payments
                .get(txid)
                .cloned()
                .expect("entry")
        }

        assert_eq!(
            read_entry(iw, &wallet_id, &owner, &txid).await.status,
            PaymentStatus::Pending,
            "precondition: entry starts Pending"
        );

        // A confirmed detection flips it to Confirmed, preserving fields.
        super::confirm_sent_payment_by_txid(&iw.wallet_manager, &wallet_id, &p, &txid).await;
        let entry = read_entry(iw, &wallet_id, &owner, &txid).await;
        assert_eq!(
            entry.status,
            PaymentStatus::Confirmed,
            "a confirmed tx must flip the Sent entry to Confirmed"
        );
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.amount_duffs, 50_000);
        assert_eq!(entry.memo.as_deref(), Some("dinner"), "memo preserved");

        // Idempotent: a second confirmed re-detection changes nothing.
        super::confirm_sent_payment_by_txid(&iw.wallet_manager, &wallet_id, &p, &txid).await;
        assert_eq!(
            read_entry(iw, &wallet_id, &owner, &txid).await.status,
            PaymentStatus::Confirmed
        );
    }

    /// A sent payment confirmed by a block must flip `Pending → Confirmed`.
    ///
    /// The wallet sees its *own* broadcast in the mempool first
    /// (`TransactionDetected`, context `Mempool`), which is not final. The
    /// transaction reaches a confirmed context only when a block mines it —
    /// delivered as [`key_wallet_manager::WalletEvent::BlockProcessed`] with
    /// the record in `updated` (a previously-known record that just
    /// confirmed). Reading finality only from `TransactionDetected` would
    /// leave the entry `Pending` forever. This drives the adapter's verdict
    /// path with a `BlockProcessed` event and pins the flip end-to-end.
    ///
    /// Also pins that the incoming-payment handler leaves the sent entry
    /// alone (the verdict is the adapter's, on the lossless channel),
    /// idempotency across a repeated block-processing round, and that the
    /// `matured` bucket (coinbase maturity) never confirms a payment.
    #[tokio::test]
    async fn block_processed_confirms_sent_payment() {
        use dashcore::blockdata::transaction::Transaction;
        use dashcore::{BlockHash, TxIn};
        use key_wallet::account::account_type::StandardAccountType;
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
        use key_wallet::WalletCoreBalance;
        use key_wallet_manager::WalletEvent;

        use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        // The sent transaction; `tx.txid()` is the payment-entry key, so the
        // entry and the confirming record agree on the same display-order
        // txid string the confirm path looks up.
        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(
                    dashcore::Txid::from_byte_array([0x5f; 32]),
                    0,
                ),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let txid = tx.txid();

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    txid.to_string(),
                    PaymentEntry::new_sent(contact, 100_000, Some("lunch".into())),
                    &p,
                )
                .expect("record pending sent");
        }

        // A block confirms the transaction; the wallet already knew it from
        // the mempool, so it rides `BlockProcessed.updated`.
        let confirmed = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InBlock(BlockInfo::new(1_499_050, BlockHash::all_zeros(), 0)),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            -100_000,
        );
        assert!(
            confirmed.is_confirmed(),
            "precondition: an InBlock record reports confirmed"
        );

        let event = WalletEvent::BlockProcessed {
            wallet_id,
            height: 1_499_050,
            chain_lock: None,
            inserted: Vec::new(),
            updated: vec![confirmed],
            matured: Vec::new(),
            balance: WalletCoreBalance::default(),
            account_balances: std::collections::BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        };

        // The payment handler must NOT write a sent-payment verdict: it runs
        // off the lossy broadcast bus, so a verdict it wrote could be lost
        // for good. Running it here first pins that separation — the entry is
        // still `Pending` afterwards.
        crate::wallet::identity::network::run_dashpay_payment_hooks(
            &iw.wallet_manager,
            &wallet_id,
            &p,
            &event,
        )
        .await;
        assert_eq!(
            read_status(iw, &wallet_id, &owner, &txid.to_string())
                .await
                .status,
            PaymentStatus::Pending,
            "the incoming-payment handler must not confirm a sent payment"
        );

        crate::changeset::core_bridge::sent_payment_verdicts(&iw.wallet_manager, &event).await;

        // Read the entry under a short-lived read lock so the re-fire below
        // can take the write lock.
        async fn read_status(
            iw: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
            wallet_id: &WalletId,
            owner: &Identifier,
            txid: &str,
        ) -> PaymentEntry {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(wallet_id).expect("info");
            info.identity_manager
                .managed_identity(owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(txid)
                .cloned()
                .expect("entry present under the sent txid")
        }

        let entry = read_status(iw, &wallet_id, &owner, &txid.to_string()).await;
        assert_eq!(
            entry.status,
            PaymentStatus::Confirmed,
            "a sent payment confirmed via BlockProcessed must flip Pending → Confirmed"
        );
        assert_eq!(entry.memo.as_deref(), Some("lunch"), "memo preserved");

        // Idempotent: a repeated block-processing round for the same txid
        // changes nothing (the transition table has no `Confirmed` + final
        // edge, so no row is even emitted).
        crate::changeset::core_bridge::sent_payment_verdicts(&iw.wallet_manager, &event).await;
        assert_eq!(
            read_status(iw, &wallet_id, &owner, &txid.to_string())
                .await
                .status,
            PaymentStatus::Confirmed,
            "re-processing the same block must not change a Confirmed entry"
        );

        // A confirmed record arriving only in the `matured` bucket (coinbase
        // maturity) must NOT confirm a payment — `matured` is never a DashPay
        // payment, so it is excluded from the adapter's finality evidence.
        let matured_tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(
                    dashcore::Txid::from_byte_array([0xC0; 32]),
                    0,
                ),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let matured_txid = matured_tx.txid();
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    matured_txid.to_string(),
                    PaymentEntry::new_sent(contact, 7_000, None),
                    &p,
                )
                .expect("record pending sent");
        }
        let matured_record = TransactionRecord::new(
            matured_tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1_499_060,
                BlockHash::all_zeros(),
                0,
            )),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            -7_000,
        );
        let matured_event = WalletEvent::BlockProcessed {
            wallet_id,
            height: 1_499_060,
            chain_lock: None,
            inserted: Vec::new(),
            updated: Vec::new(),
            matured: vec![matured_record],
            balance: WalletCoreBalance::default(),
            account_balances: std::collections::BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        };
        crate::changeset::core_bridge::sent_payment_verdicts(&iw.wallet_manager, &matured_event)
            .await;
        assert_eq!(
            read_status(iw, &wallet_id, &owner, &matured_txid.to_string())
                .await
                .status,
            PaymentStatus::Pending,
            "a confirmed record in the `matured` bucket must not confirm a payment"
        );
    }

    /// An InstantSend lock applied to a previously-seen sent payment
    /// confirms it without waiting for a block. The lock arrives as
    /// `WalletEvent::TransactionInstantLocked` (no record, just a txid); an
    /// IS lock is final for DashPay display, so the entry flips
    /// `Pending → Confirmed`. Drives the adapter's verdict path — the event
    /// carries no record, so the txid alone is the evidence.
    #[tokio::test]
    async fn instant_send_lock_confirms_sent_payment() {
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use key_wallet::WalletCoreBalance;
        use key_wallet_manager::WalletEvent;

        use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let txid = dashcore::Txid::from([0x5f; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    txid.to_string(),
                    PaymentEntry::new_sent(contact, 50_000, None),
                    &p,
                )
                .expect("record pending sent");
        }

        let event = WalletEvent::TransactionInstantLocked {
            wallet_id,
            txid,
            instant_lock: InstantLock::default(),
            balance: WalletCoreBalance::default(),
            account_balances: std::collections::BTreeMap::new(),
        };
        crate::changeset::core_bridge::sent_payment_verdicts(&iw.wallet_manager, &event).await;

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let entry = info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .expect("entry present under the sent txid");
        assert_eq!(
            entry.status,
            PaymentStatus::Confirmed,
            "an InstantSend lock must confirm a sent payment"
        );
    }

    /// A transaction first seen *with* an InstantSend lock arrives as a
    /// `TransactionDetected` whose record context is `InstantSend`. The
    /// confirm gate accepts IS context (not just mined), so it flips the
    /// entry `Pending → Confirmed` — a plain mempool sighting would not.
    #[tokio::test]
    async fn instant_send_context_record_confirms_sent_payment() {
        use dashcore::blockdata::transaction::Transaction;
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use dashcore::TxIn;
        use key_wallet::account::account_type::StandardAccountType;
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};
        use key_wallet::WalletCoreBalance;
        use key_wallet_manager::WalletEvent;

        use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(dashcore::Txid::from([0x5e; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let txid = tx.txid();
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    txid.to_string(),
                    PaymentEntry::new_sent(contact, 50_000, None),
                    &p,
                )
                .expect("record pending sent");
        }

        let record = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InstantSend(InstantLock::default()),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            -50_000,
        );
        assert!(
            !record.is_confirmed(),
            "precondition: an InstantSend record is not block-confirmed"
        );
        let event = WalletEvent::TransactionDetected {
            wallet_id,
            record: Box::new(record),
            balance: WalletCoreBalance::default(),
            account_balances: std::collections::BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        };
        crate::changeset::core_bridge::sent_payment_verdicts(&iw.wallet_manager, &event).await;

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .expect("entry")
                .status,
            PaymentStatus::Confirmed,
            "an InstantSend-context record must confirm a sent payment"
        );
    }

    /// `reconcile_sent_payments` recovers a `Pending` `Sent` payment whose
    /// live confirm event was missed: it flips the entry to `Confirmed` when
    /// the persisted core tx record reports the transaction final (mined or
    /// IS-locked), leaves a not-yet-final entry `Pending`, and is idempotent.
    #[tokio::test]
    async fn reconcile_sent_payments_confirms_from_persisted_record() {
        use dashcore::blockdata::transaction::Transaction;
        use dashcore::BlockHash;
        use key_wallet::account::account_type::StandardAccountType;
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

        use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

        // A persisted core tx record carrying only `txid` + `context` (the
        // contract `get_core_tx_record` guarantees).
        fn tx_record(txid: dashcore::Txid, context: TransactionContext) -> TransactionRecord {
            let tx = Transaction {
                version: 2,
                lock_time: 0,
                input: Vec::new(),
                output: Vec::new(),
                special_transaction_payload: None,
            };
            let mut record = TransactionRecord::new(
                tx,
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                context,
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            record.txid = txid;
            record
        }

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let mined_txid = dashcore::Txid::from([0x21; 32]);
        let mempool_txid = dashcore::Txid::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed");
            managed
                .record_dashpay_payment(
                    mined_txid.to_string(),
                    PaymentEntry::new_sent(contact, 1_000, None),
                    &p,
                )
                .expect("record mined-pending");
            managed
                .record_dashpay_payment(
                    mempool_txid.to_string(),
                    PaymentEntry::new_sent(contact, 2_000, None),
                    &p,
                )
                .expect("record mempool-pending");
        }
        {
            let mut recs = persister.records.lock().unwrap();
            recs.insert(
                mined_txid,
                tx_record(
                    mined_txid,
                    TransactionContext::InChainLockedBlock(BlockInfo::new(
                        100,
                        BlockHash::all_zeros(),
                        0,
                    )),
                ),
            );
            recs.insert(
                mempool_txid,
                tx_record(mempool_txid, TransactionContext::Mempool),
            );
        }

        let n = iw
            .dashpay()
            .reconcile_sent_payments()
            .await
            .expect("reconcile");
        assert_eq!(n, 1, "only the mined payment is confirmed this pass");

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let managed = info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed");
            assert_eq!(
                managed
                    .dashpay()
                    .payments
                    .get(&mined_txid.to_string())
                    .expect("mined entry")
                    .status,
                PaymentStatus::Confirmed,
                "a mined tx record must confirm the sent payment"
            );
            assert_eq!(
                managed
                    .dashpay()
                    .payments
                    .get(&mempool_txid.to_string())
                    .expect("mempool entry")
                    .status,
                PaymentStatus::Pending,
                "a not-yet-final tx must leave the sent payment Pending"
            );
        }

        // Idempotent: a second pass confirms nothing new (the mined entry
        // is already Confirmed, the mempool one is still not final).
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments()
                .await
                .expect("second pass"),
            0,
            "reconcile must be idempotent"
        );

        *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments()
                .await
                .expect("transient read failure must wait for the next sweep"),
            0
        );

        *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
        let err = iw
            .dashpay()
            .reconcile_sent_payments()
            .await
            .expect_err("permanent read failure must abort the reconcile sweep");
        assert!(matches!(
            err,
            PlatformWalletError::PersisterLoad(ref source) if !source.is_transient()
        ));
    }

    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_rebuilds_and_is_idempotent() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        use crate::wallet::identity::types::dashpay::payment::PaymentStatus;

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        assert!(
            contact_addresses.len() >= 2,
            "external account must pre-derive at least two addresses"
        );
        let change_address = first_standard_wallet_address(&manager, wallet_id).await;

        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
            vec![
                (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
                (change_address, 90_000, OutputRole::Change),
                (contact_addresses[1].clone(), 10_000, OutputRole::Sent),
            ],
        );
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            1,
            "one reconstructed payment should be recorded"
        );

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let entry = info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .cloned()
                .expect("reconstructed sent payment");
            assert_eq!(entry.amount_duffs, 35_000, "sum all contact outputs only");
            assert_eq!(entry.status, PaymentStatus::Confirmed);
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("second pass"),
            0,
            "reconstruction must be idempotent"
        );
    }

    /// Only a transient failure folds into "incomplete, retry next time" — the
    /// distinction stops a permanently unreadable store from silently
    /// re-running the whole sweep on every dashpay sync.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_surfaces_permanent_read_failures() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }
        let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let change_address = first_standard_wallet_address(&manager, wallet_id).await;
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
            vec![
                (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
                (change_address, 90_000, OutputRole::Change),
            ],
        );
        persister
            .records
            .lock()
            .unwrap()
            .insert(record.txid, record);

        // Transient: the sweep defers, exactly as before.
        *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("a transient read failure must wait for the next sweep"),
            0
        );

        // Permanent: the sweep reports it as a failed read.
        *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
        let err = iw
            .dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect_err("a permanent read failure must surface, not loop forever");
        assert!(
            matches!(
                err,
                PlatformWalletError::PersisterLoad(ref source) if !source.is_transient()
            ),
            "expected a permanent PersisterLoad, got {err:?}"
        );
    }

    /// One permanently unreadable row costs only its own reconstruction.
    ///
    /// Returning from inside the collection loop threw away every record read
    /// before it AND the whole matching phase, so a single corrupt row
    /// suppressed the wallet's entire `Sent` history — on every sweep, forever.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_reconstructs_around_an_unreadable_record() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }
        let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let change_address = first_standard_wallet_address(&manager, wallet_id).await;

        let readable = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
            vec![
                (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
                (change_address.clone(), 90_000, OutputRole::Change),
            ],
        );
        let corrupt = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(124, BlockHash::all_zeros(), 0)),
            vec![
                (contact_addresses[1].clone(), 30_000, OutputRole::Sent),
                (change_address, 80_000, OutputRole::Change),
            ],
        );
        let readable_txid = readable.txid;
        let corrupt_txid = corrupt.txid;
        assert_ne!(readable_txid, corrupt_txid, "the rows must be distinct");
        {
            let mut records = persister.records.lock().unwrap();
            records.insert(readable_txid, readable);
            records.insert(corrupt_txid, corrupt);
        }
        persister
            .permanently_unreadable
            .lock()
            .unwrap()
            .insert(corrupt_txid);

        let err = iw
            .dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect_err("a permanent read failure must still be reported");
        assert!(
            matches!(
                err,
                PlatformWalletError::PersisterLoad(ref source) if !source.is_transient()
            ),
            "expected a permanent PersisterLoad, got {err:?}"
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let payments = &info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments;
        assert!(
            payments.contains_key(&readable_txid.to_string()),
            "the readable record must still be reconstructed: one unreadable row \
             may not void the rest of the sweep"
        );
        assert!(
            !payments.contains_key(&corrupt_txid.to_string()),
            "the unreadable record has nothing to reconstruct from"
        );
    }

    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_does_not_overwrite_existing_entry() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
            vec![(contact_address, 50_000, OutputRole::Sent)],
        );
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    txid.to_string(),
                    PaymentEntry::new_received(contact, 7_500, Some("keep me".into())),
                    &p,
                )
                .expect("preexisting received entry");
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            0,
            "an existing txid entry must win the dedup guard"
        );

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let entry = info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .cloned()
                .expect("entry still present");
            assert_eq!(entry.amount_duffs, 7_500);
            assert_eq!(entry.status, PaymentStatus::Confirmed);
            assert_eq!(entry.memo.as_deref(), Some("keep me"));
        }
    }

    /// Reconstruction must work on the record shape the FFI actually hands
    /// back. `PlatformWalletPersistence::get_core_tx_record` rebuilds a record
    /// from the host's raw transaction bytes and fills only `transaction`,
    /// `txid` and `context` — `output_details` is always empty. The test
    /// helper populates both, which is why a version of this sweep that read
    /// `output_details` passed every unit test and matched nothing on device
    /// (`outputs_scanned=0`, `matched_txids=0` against 49 records read).
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_matches_without_output_details() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        use crate::wallet::identity::types::dashpay::payment::PaymentDirection;

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let mut record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
            vec![(contact_address, 250_000, OutputRole::Sent)],
        );
        // Exactly what the FFI returns: scripts on the decoded transaction,
        // nothing in the details vec.
        record.output_details.clear();
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            1,
            "matching must not depend on `output_details`, which the FFI leaves empty"
        );

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let entry = info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .cloned()
                .expect("reconstructed entry");
            assert_eq!(entry.direction, PaymentDirection::Sent);
            assert_eq!(entry.amount_duffs, 250_000);
            assert_eq!(entry.counterparty_id, contact);
        }
    }

    /// A contact we have also *received* from must still get its sends
    /// reconstructed. `reconcile_incoming_payments` runs first and fills the
    /// payments map with `Received` entries; a skip-guard that only asked
    /// "any payment with this contact?" read that as "already reconstructed"
    /// and permanently hid the outgoing history for every two-way contact.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_reconstructs_for_contact_with_received_history(
    ) {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        use crate::wallet::identity::types::dashpay::payment::{
            PaymentDirection, PaymentEntry, PaymentStatus,
        };

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
            vec![(contact_address, 50_000, OutputRole::Sent)],
        );
        let sent_txid = record.txid;
        persister.records.lock().unwrap().insert(sent_txid, record);

        // An unrelated incoming payment from the same contact, as the incoming
        // reconcile would have left it — a different txid, so the per-txid
        // dedup guard is not what is under test here.
        let received_txid = "11".repeat(32);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .record_dashpay_payment(
                    received_txid.clone(),
                    PaymentEntry::new_received(contact, 7_500, None),
                    &p,
                )
                .expect("preexisting received entry");
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            1,
            "received history with a contact must not suppress the sent sweep"
        );

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let payments = &info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments;
            let entry = payments.get(&sent_txid.to_string()).expect("sent entry");
            assert_eq!(entry.direction, PaymentDirection::Sent);
            assert_eq!(entry.amount_duffs, 50_000);
            assert_eq!(entry.status, PaymentStatus::Confirmed);
            // The incoming entry is untouched.
            let received = payments.get(&received_txid).expect("received entry");
            assert_eq!(received.direction, PaymentDirection::Received);
            assert_eq!(received.amount_duffs, 7_500);
        }
    }

    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_keeps_mempool_entries_pending() {
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::TransactionContext;

        use crate::wallet::identity::types::dashpay::payment::PaymentStatus;

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let record = tx_record_with_outputs(
            TransactionContext::Mempool,
            vec![(contact_address, 11_000, OutputRole::Sent)],
        );
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            1
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .expect("entry")
                .status,
            PaymentStatus::Pending,
            "a mempool tx must reconstruct as Pending until the confirm sweep flips it"
        );
    }

    /// An empty enumeration is inconclusive, so the sweep must keep retrying.
    ///
    /// After a restore the recurring `dashpay_sync()` can fire before the host
    /// has repopulated its transaction table. Treating that zero-txid answer as
    /// "nothing to reconstruct" would stamp the per-launch guard and end
    /// recovery for the rest of the process.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_retries_after_empty_enumeration() {
        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let _ = install_external_account(&manager, wallet_id, owner, contact).await;

        for pass in 1..=2 {
            assert_eq!(
                iw.dashpay()
                    .reconcile_sent_payments_from_tx_history()
                    .await
                    .expect("reconcile"),
                0,
                "an empty tx history should produce no reconstructed payments (pass {pass})"
            );
        }
        assert_eq!(
            *persister.list_wallet_core_txids_calls.lock().unwrap(),
            2,
            "an empty enumeration must not be taken as conclusive"
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            0,
            "with no txids there should be no per-record reads"
        );
    }

    /// A stretch of unused indices must not stop the walk.
    ///
    /// `send_payment` marks the chosen contact address used before
    /// `build_signed` and never rolls that back when the build fails, so a
    /// contact's real payment can sit past a hole no on-chain output bridges.
    /// The match-driven extension alone cannot cross that hole — it only
    /// extends past an address it has already seen paid — so the seed window
    /// has to be wider than one gap limit.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_crosses_a_full_unused_gap() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let _ = install_external_account(&manager, wallet_id, owner, contact).await;

        // An address a full gap limit past the materialized frontier, with
        // NOTHING paid in between — the hole a run of failed builds leaves.
        let (beyond_gap, materialized_max) = {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let account = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("external account");
            let pools = account.managed_account_type().address_pools();
            let pool = *pools.first().expect("pool");
            let materialized_max = pool.addresses().keys().copied().max().unwrap_or(0);
            let target = materialized_max + pool.gap_limit() + 1;
            let mut scan = pool.clone();
            let key_source = key_wallet::KeySource::Public(test_receiving_xpub(&owner, &contact));
            scan.generate_addresses(target + 1, &key_source)
                .expect("derive past the hole");
            (
                scan.addresses()
                    .get(&target)
                    .expect("target derived")
                    .address
                    .clone(),
                materialized_max,
            )
        };

        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(88, BlockHash::all_zeros(), 0)),
            vec![(beyond_gap, 60_000, OutputRole::Sent)],
        );
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            1,
            "a payment past a full unused gap (materialized up to {materialized_max}) must still be found"
        );
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert_eq!(
                info.identity_manager
                    .managed_identity(&owner)
                    .expect("managed")
                    .dashpay()
                    .payments
                    .get(&txid.to_string())
                    .expect("reconstructed entry")
                    .amount_duffs,
                60_000
            );
        }
    }

    /// A sweep certifies only the history that existed at the height it ran
    /// against, so the contact becomes eligible again as soon as the scan
    /// advances.
    ///
    /// The alternative — a bare "already swept" flag — ends recovery on
    /// whatever prefix of the transaction table happened to be visible. That
    /// prefix is not under our control: `dashpay_sync` runs this sweep before
    /// `reconcile_dashpay_rescan`, and on an initial or forward-only scan rows
    /// keep arriving with every new block.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_resweeps_when_the_table_changes() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let own_address = first_standard_wallet_address(&manager, wallet_id).await;

        // First pass: one unrelated transaction exists, so the scan is
        // conclusive for the table it enumerated and stamps its digest.
        let unrelated = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(10, BlockHash::all_zeros(), 0)),
            vec![(own_address, 1_000, OutputRole::Sent)],
        );
        persister
            .records
            .lock()
            .unwrap()
            .insert(unrelated.txid, unrelated);
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("first sweep");
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(
                info.identity_manager
                    .managed_identity(&owner)
                    .expect("managed")
                    .dashpay()
                    .sent_payment_reconcile_swept_table
                    .contains_key(&contact),
                "the sweep records the table digest it certified"
            );
        }

        // A payment row lands AFTER the certified pass — a rescan backfill
        // delivering history, or the wallet-event adapter committing
        // asynchronously. No chain-height advance is involved: the row's
        // arrival alone changes the table digest, so the very next sweep
        // recovers it. (The prior height-stamped guard ignored rows like
        // this until another block happened to arrive.)
        let late = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(700, BlockHash::all_zeros(), 0)),
            vec![(addresses[0].clone(), 40_000, OutputRole::Sent)],
        );
        let late_txid = late.txid;
        persister.records.lock().unwrap().insert(late_txid, late);
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("sweep after a new row"),
            1,
            "a changed table must re-open the contact immediately"
        );
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .contains_key(&late_txid.to_string()));
        }

        // Unchanged table: the new stamp holds — one enumeration, no record
        // reads, nothing recorded.
        let reads_before = *persister.get_core_tx_record_calls.lock().unwrap();
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("sweep on the unchanged table"),
            0,
            "an unchanged table must not re-run the walk"
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            reads_before,
            "an unchanged table must not re-read any records"
        );
    }

    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_skips_repeat_sweeps_after_a_real_scan() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let _ = install_external_account(&manager, wallet_id, owner, contact).await;

        // A transaction that pays someone else: the enumeration is non-empty,
        // so the scan is conclusive even though it reconstructs nothing.
        let unrelated = dashcore::Address::p2pkh(
            &dashcore::PublicKey::from_slice(&[
                0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE,
                0x87, 0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81,
                0x5B, 0x16, 0xF8, 0x17, 0x98,
            ])
            .expect("valid compressed pubkey"),
            Network::Testnet,
        );
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(11, BlockHash::all_zeros(), 0)),
            vec![(unrelated, 1_000, OutputRole::Sent)],
        );
        persister
            .records
            .lock()
            .unwrap()
            .insert(record.txid, record);

        for pass in 1..=2 {
            assert_eq!(
                iw.dashpay()
                    .reconcile_sent_payments_from_tx_history()
                    .await
                    .expect("reconcile"),
                0,
                "nothing pays this contact (pass {pass})"
            );
        }
        assert_eq!(
            *persister.list_wallet_core_txids_calls.lock().unwrap(),
            2,
            "every sweep pays exactly one txid enumeration to detect table changes"
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            1,
            "the second pass must early-exit on the digest before any tx-record fetch"
        );
    }

    /// A failed persist for one payment must be retried even when a sibling
    /// payment to the same contact was written successfully — "the contact
    /// has a `Sent` entry" is not a completion marker.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_retries_failed_write_after_sibling_success() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let record_a = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(101, BlockHash::all_zeros(), 0)),
            vec![(contact_addresses[0].clone(), 10_000, OutputRole::Sent)],
        );
        let record_b = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(102, BlockHash::all_zeros(), 0)),
            vec![(contact_addresses[1].clone(), 20_000, OutputRole::Sent)],
        );
        let txid_a = record_a.txid;
        let txid_b = record_b.txid;
        {
            let mut recs = persister.records.lock().unwrap();
            recs.insert(txid_a, record_a);
            recs.insert(txid_b, record_b);
        }

        // First sweep: one write lands, the second fails.
        *persister.allow_stores_then_fail.lock().unwrap() = Some(1);
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("first sweep"),
            1,
            "exactly one write should survive the injected failure"
        );

        // Second sweep, persistence healthy again: the stranded payment must
        // be recorded even though the contact already has a `Sent` entry.
        *persister.allow_stores_then_fail.lock().unwrap() = None;
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("second sweep"),
            1,
            "the failed sibling write must be retried on the next sweep"
        );

        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let payments = &info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments;
            assert!(payments.contains_key(&txid_a.to_string()));
            assert!(payments.contains_key(&txid_b.to_string()));
        }

        // Both recorded → the digest is stamped; an unchanged table costs
        // later sweeps one enumeration and zero record reads.
        let reads_after_success = *persister.get_core_tx_record_calls.lock().unwrap();
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("third sweep"),
            0
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            reads_after_success,
            "the third sweep must early-exit on the digest before any tx-record fetch"
        );
    }

    /// A listed txid whose record comes back `Ok(None)` means "not available
    /// yet" (the FFI collapses backend failures, missing bytes and pending
    /// InstantSend rows into a miss), so the sweep must not certify the
    /// contact as complete until every listed wallet-funded record was read.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_retries_when_listed_record_is_unavailable() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let available = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
            vec![(contact_addresses[0].clone(), 25_000, OutputRole::Sent)],
        );
        let available_txid = available.txid;
        persister
            .records
            .lock()
            .unwrap()
            .insert(available_txid, available);
        let ghost_txid = dashcore::Txid::from([0x42; 32]);
        persister
            .listed_but_unavailable
            .lock()
            .unwrap()
            .insert(ghost_txid);

        // First sweep records what it can read but must NOT stamp the guard:
        // one listed wallet-funded record was unavailable.
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("first sweep"),
            1
        );

        // The record becomes readable (e.g. the InstantSend row mined) and
        // turns out to pay the contact too — the retry must pick it up.
        persister
            .listed_but_unavailable
            .lock()
            .unwrap()
            .remove(&ghost_txid);
        let late = {
            let mut record = tx_record_with_outputs(
                TransactionContext::InBlock(BlockInfo::new(78, BlockHash::all_zeros(), 0)),
                vec![(contact_addresses[1].clone(), 30_000, OutputRole::Sent)],
            );
            record.txid = ghost_txid;
            record
        };
        persister.records.lock().unwrap().insert(ghost_txid, late);
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("second sweep"),
            1,
            "an unavailable listed record must keep the sweep retrying"
        );

        // Now conclusive: the digest is stamped and record reads stop while
        // the table stays unchanged.
        let reads_after_success = *persister.get_core_tx_record_calls.lock().unwrap();
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("third sweep"),
            0
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            reads_after_success,
            "the third sweep must early-exit on the digest before any tx-record fetch"
        );
    }

    /// Historical sends land past the initial gap window after a
    /// restore-from-seed: the resident pool materializes only the first
    /// `gap_limit` addresses, while real usage chained further. The sweep
    /// must extend its derivation window (matched index + gap limit) instead
    /// of matching only what the pool already holds.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_finds_payments_past_initial_gap_window() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::address_pool::KeySource;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let _ = install_external_account(&manager, wallet_id, owner, contact).await;

        // Derive addresses past the resident window from the same xpub the
        // account was installed with, exactly like a live wallet whose sends
        // consumed the early indices before the restore.
        let (near_address, far_address, far_index) = {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            let pools = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("external account")
                .managed_account_type()
                .address_pools();
            let pool = (*pools.first().expect("pool")).clone();
            let near_index = pool
                .highest_generated()
                .expect("resident pool has a generated window");
            let far_index = near_index + pool.gap_limit();
            let mut extended = pool;
            let key_source = KeySource::Public(test_receiving_xpub(&owner, &contact));
            extended
                .generate_addresses(extended.gap_limit() + 1, &key_source)
                .expect("extend clone past the resident window");
            (
                extended.addresses()[&near_index].address.clone(),
                extended.addresses()[&far_index].address.clone(),
                far_index,
            )
        };

        let near_record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(201, BlockHash::all_zeros(), 0)),
            vec![(near_address, 10_000, OutputRole::Sent)],
        );
        let far_record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(202, BlockHash::all_zeros(), 0)),
            vec![(far_address, 20_000, OutputRole::Sent)],
        );
        let far_txid = far_record.txid;
        {
            let mut recs = persister.records.lock().unwrap();
            recs.insert(near_record.txid, near_record);
            recs.insert(far_txid, far_record);
        }

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            2,
            "the payment at derivation index {far_index} must be found by the range walk"
        );
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&far_txid.to_string())
                .expect("payment past the initial window")
                .amount_duffs,
            20_000
        );
    }

    /// A transaction the wallet did not fund — a third party paying the
    /// watched contact address — must never be recorded as `Sent`, and
    /// skipping it is conclusive (the guard still stamps).
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_skips_transactions_wallet_did_not_fund() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(300, BlockHash::all_zeros(), 0)),
            vec![(contact_address, 40_000, OutputRole::Sent)],
        );
        let txid = record.txid;
        persister.records.lock().unwrap().insert(txid, record);
        persister.not_wallet_funded.lock().unwrap().insert(txid);

        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            0,
            "a third-party payment to the contact must not become our Sent history"
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            0,
            "a non-wallet-funded tx must be skipped without a record read"
        );
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(
                info.identity_manager
                    .managed_identity(&owner)
                    .expect("managed")
                    .dashpay()
                    .payments
                    .is_empty(),
                "no payment entry may be fabricated"
            );
        }

        // Skipping unfunded transactions is conclusive — steady state holds.
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("second sweep"),
            0
        );
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            0,
            "the second sweep must early-exit on the digest before any tx-record fetch"
        );
    }

    /// A backend that does not support wallet-scoped tx enumeration
    /// (`list_wallet_core_txids` → `Ok(None)`, the Android vtable shape)
    /// must make the sweep skip outright — not treat the backend as a
    /// perpetually incomplete empty table and re-derive candidate windows
    /// every recurring sync pass.
    #[tokio::test]
    async fn reconcile_sent_payments_from_tx_history_skips_backends_without_enumeration() {
        use dashcore::BlockHash;
        use key_wallet::managed_account::transaction_record::OutputRole;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let persister = Arc::new(RecordStorePersister::default());
        *persister.enumeration_unsupported.lock().unwrap() = true;
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
        }

        // A record exists and even pays the contact — but the backend cannot
        // enumerate, so reconstruction must not fabricate work (or entries).
        let contact_address = install_external_account(&manager, wallet_id, owner, contact)
            .await
            .remove(0);
        let record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(42, BlockHash::all_zeros(), 0)),
            vec![(contact_address, 15_000, OutputRole::Sent)],
        );
        persister
            .records
            .lock()
            .unwrap()
            .insert(record.txid, record);

        for pass in 1..=2 {
            assert_eq!(
                iw.dashpay()
                    .reconcile_sent_payments_from_tx_history()
                    .await
                    .expect("reconcile"),
                0,
                "an enumeration-less backend must reconstruct nothing (pass {pass})"
            );
        }
        assert_eq!(
            *persister.get_core_tx_record_calls.lock().unwrap(),
            0,
            "no record may be fetched when enumeration is unsupported"
        );
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(
                info.identity_manager
                    .managed_identity(&owner)
                    .expect("managed")
                    .dashpay()
                    .payments
                    .is_empty(),
                "no payment entry may be recorded without an enumeration"
            );
        }
    }

    /// The seedless drain path: `register_external_contact_account` with a
    /// **precomputed** ECDH shared secret (the Keychain signer computed it; the
    /// scalar never entered this crate) decrypts the contact's xpub and builds
    /// the `DashpayExternalAccount` — same result as the resident path. Pins the
    /// reuse that lets the deferred-crypto drain complete an external-account
    /// build once a signer is available. The contact identity is `bare` here,
    /// proving the `Some` path skips the peer-key derivation entirely.
    #[tokio::test]
    async fn register_external_with_precomputed_shared_key_builds_account() {
        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner_id)
                .expect("managed owner")
                .apply_incoming_contact_request(ContactRequest::new(
                    contact_id,
                    owner_id,
                    0,
                    0,
                    0,
                    vec![0; 96],
                    300,
                    0,
                ));
            // Our own outgoing request is rotated and older. It exposes OUR
            // receiving xpub, not the contact's, so it must not pull the
            // external account's checkpoint down to wallet birth.
            info.identity_manager
                .managed_identity_mut(&owner_id)
                .expect("managed owner")
                .apply_sent_contact_request(ContactRequest::new(
                    owner_id,
                    contact_id,
                    0,
                    0,
                    1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                    vec![0; 96],
                    50,
                    0,
                ));
            info.core_wallet.update_synced_height(1_000);
        }

        // A real 69-byte compact xpub encrypted under a known shared key — the
        // wire shape a contact would have sent us.
        let shared_key = [0x55u8; 32];
        let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);

        // Bare contact identity: the `Some` path must NOT touch the contact's
        // encryption key (the signer derives the secret out-of-crate).
        let contact = bare_identity([0x22; 32]);
        let registration = iw
            .dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external with a signer-derived shared key");
        assert_eq!(
            registration,
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built,
            "a fresh registration must report Built (AlreadyExisted must not stamp the marker)"
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.account_generation(),
            0,
            "a watch-only external account must not invalidate in-flight filter scans"
        );
        assert_eq!(
            info.synced_height(),
            1_000,
            "a watch-only external account must not rewind the filter scan"
        );
        use key_wallet::account::account_collection::DashpayAccountKey;
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        assert!(
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key),
            "the precomputed-shared-key path must build the external account (the drain's path)"
        );
    }

    /// A contact controls when their incoming request rotates, which tears
    /// down and rebuilds our watch-only `DashpayExternalAccount`. That rebuild
    /// must neither rewind the filter scan nor invalidate an in-flight scan,
    /// or every rotation (one document fee) would force a rescan of our
    /// wallet. Our payments to the contact are still found through our own
    /// spent inputs, and external accounts carry no balance of ours.
    #[tokio::test]
    async fn should_not_rewind_or_invalidate_scan_when_contact_rotation_rebuilds_external_account()
    {
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        let outgoing = ContactRequest::new(owner_id, contact_id, 0, 0, 0, vec![0; 96], 100, 0);
        let incoming = ContactRequest::new(contact_id, owner_id, 0, 0, 0, vec![0; 96], 100, 0);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner_id)
                .expect("managed owner")
                .apply_established_contact(EstablishedContact::new(contact_id, outgoing, incoming));
        }
        let shared_key = [0x55u8; 32];
        let contact = bare_identity([0x22; 32]);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted_contact_xpub(&owner_id, &contact_id, &shared_key),
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("initial external registration");

        set_synced_height(&manager, wallet_id, 1_000).await;
        let generation_before = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .account_generation()
        };

        // The contact rotates (version bits set, like a DIP-15 re-key), and
        // the sweep tears the stale external account down for a rebuild.
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.wallet_manager.write().await;
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&wallet_id)
                .expect("wallet and info");
            let rekeyed = info
                .identity_manager
                .managed_identity_mut(&owner_id)
                .expect("managed owner")
                .apply_rotated_incoming_request(
                    ContactRequest::new(
                        contact_id,
                        owner_id,
                        0,
                        0,
                        1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                        encrypted_contact_xpub(&owner_id, &contact_id, &[0x66u8; 32]),
                        900,
                        0,
                    ),
                    &p,
                )
                .expect("apply contact rotation");
            assert!(rekeyed, "established contact must be re-keyed");
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            };
            wallet.accounts.dashpay_external_accounts.remove(&key);
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .remove(&key);
        }

        let rebuild_key = [0x66u8; 32];
        let registration = iw
            .dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted_contact_xpub(&owner_id, &contact_id, &rebuild_key),
                zeroize::Zeroizing::new(rebuild_key),
            )
            .await
            .expect("rebuild external account after rotation");
        assert_eq!(
            registration,
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.synced_height(),
            1_000,
            "a contact-driven external rebuild must not rewind the filter scan"
        );
        assert_eq!(
            info.account_generation(),
            generation_before,
            "a contact-driven external rebuild must not invalidate an in-flight scan"
        );
    }

    /// Build a wallet with one owner identity (`[0x11;32]`) and one established
    /// contact (`[0x22;32]`) whose incoming / outgoing requests carry the given
    /// already-encrypted account-label ciphertexts. Returns the manager + the
    /// owner/contact ids; the caller fetches the wallet to drive the helper.
    async fn wallet_with_labeled_contact(
        incoming_label: Option<Vec<u8>>,
        outgoing_label: Option<Vec<u8>>,
    ) -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        WalletId,
        Identifier,
        Identifier,
    ) {
        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0x11; 32]);
        let contact = Identifier::from([0x22; 32]);
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        info.identity_manager
            .add_identity(bare_identity([0x11; 32]), 0, wallet_id, &p)
            .expect("add owner");
        let mut outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 200, 0);
        outgoing.encrypted_account_label = outgoing_label;
        let mut incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
        incoming.encrypted_account_label = incoming_label;
        info.identity_manager
            .managed_identity_mut(&owner)
            .expect("managed")
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        drop(wm);

        (manager, wallet_id, owner, contact)
    }

    /// Read back the stored `contact_account_label` for the test contact.
    async fn stored_label(
        manager: &PlatformWalletManager<RecordingPersister>,
        wallet_id: &WalletId,
        owner: &Identifier,
        contact: &Identifier,
    ) -> Option<String> {
        let wallet = manager.get_wallet(wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        let label = wm
            .get_wallet_info(wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(owner))
            .and_then(|m| m.dashpay().established_contacts().get(contact))
            .and_then(|c| c.contact_account_label.clone());
        label
    }

    /// DIP-15 §8.5 receive-side surfacing: the contact's `encryptedAccountLabel`
    /// on their INCOMING request is decrypted with the ECDH shared key and
    /// stored as `contact_account_label`. Re-running the helper is idempotent.
    /// (Before the helper existed, the field stayed `None` — red→green.)
    #[tokio::test]
    async fn store_contact_account_label_surfaces_incoming_label() {
        let shared = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let ct = platform_encryption::encrypt_account_label(&shared, &iv, "Main wallet");
        let (manager, wallet_id, owner, contact) =
            wallet_with_labeled_contact(Some(ct), None).await;

        let drive = || async {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .identity()
                .dashpay()
                .store_contact_account_label(&owner, &contact, &shared)
                .await;
        };
        drive().await;
        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            Some("Main wallet".to_string()),
            "the contact's incoming account label must be decrypted and surfaced"
        );
        // Idempotent: a second pass yields the same value, no panic.
        drive().await;
        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            Some("Main wallet".to_string()),
        );
    }

    /// The label is direction-specific: the surfaced value comes from the
    /// contact's INCOMING request, never our OUTGOING one (which carries a
    /// label *we* chose). Pins that an outgoing label can't win.
    #[tokio::test]
    async fn store_contact_account_label_uses_incoming_not_outgoing() {
        let shared = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let theirs = platform_encryption::encrypt_account_label(&shared, &iv, "Their account");
        let ours = platform_encryption::encrypt_account_label(&shared, &iv, "My own account");
        let (manager, wallet_id, owner, contact) =
            wallet_with_labeled_contact(Some(theirs), Some(ours)).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;

        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            Some("Their account".to_string()),
            "the surfaced label must come from the contact's INCOMING request"
        );
    }

    /// No label on the incoming request → nothing surfaced.
    #[tokio::test]
    async fn store_contact_account_label_no_label_is_none() {
        let shared = [0x55u8; 32];
        let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(None, None).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;

        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            None,
        );
    }

    /// Cosmetic-failure policy: an undecryptable ciphertext leaves the label
    /// unset — never breaks the channel, never surfaces garbage.
    #[tokio::test]
    async fn store_contact_account_label_undecryptable_is_none() {
        let shared = [0x55u8; 32];
        // 50 bytes = 16-byte IV + 34-byte body (not block-aligned) → decrypt errors.
        let (manager, wallet_id, owner, contact) =
            wallet_with_labeled_contact(Some(vec![0u8; 50]), None).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;

        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            None,
            "an undecryptable label must be left unset, not surfaced as garbage"
        );
    }

    /// AES-CBC has no integrity, so a corrupt / non-conforming-sender ciphertext
    /// can *decrypt* to valid UTF-8 that contains control characters. Unlike the
    /// undecryptable case above (the `Err` arm), this exercises the `Ok`-with-
    /// garbage **sanitize** branch: a printable-looking-but-control-laden label
    /// must be coerced to `None` so the UI shows nothing rather than garbage.
    #[tokio::test]
    async fn store_contact_account_label_control_chars_coerced_to_none() {
        let shared = [0x55u8; 32];
        let iv = [0x11u8; 16];
        // Decrypts cleanly to a string carrying a control character (bell).
        let ct = platform_encryption::encrypt_account_label(&shared, &iv, "bad\u{07}label");
        let (manager, wallet_id, owner, contact) =
            wallet_with_labeled_contact(Some(ct), None).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;

        assert_eq!(
            stored_label(&manager, &wallet_id, &owner, &contact).await,
            None,
            "a label decrypting to control characters must be suppressed, not surfaced"
        );
    }

    /// A valid raw Orchard address.
    fn orchard_address(seed: u8) -> [u8; 43] {
        use orchard::keys::{FullViewingKey, Scope, SpendingKey};

        let spending_key = SpendingKey::from_bytes([seed; 32]).expect("a valid spending key");
        FullViewingKey::from(&spending_key)
            .address_at(0u32, Scope::External)
            .to_raw_address_bytes()
    }

    /// The wallet of `wallet_with_labeled_contact`, its contact's requests
    /// carrying the given `encryptedShieldedAddress` values instead of labels.
    async fn wallet_with_contact_shielded_address(
        incoming: Option<Vec<u8>>,
        outgoing: Option<Vec<u8>>,
    ) -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        WalletId,
        Identifier,
        Identifier,
    ) {
        let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(None, None).await;
        {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let established = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .established_contact_mut(&contact)
                .expect("established");
            established.incoming_request.encrypted_shielded_address = incoming;
            established.outgoing_request.encrypted_shielded_address = outgoing;
        }
        (manager, wallet_id, owner, contact)
    }

    /// Read back the stored `contact_shielded_address` for the test contact.
    async fn stored_shielded_address(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: &WalletId,
        owner: &Identifier,
        contact: &Identifier,
    ) -> Option<[u8; 43]> {
        let wallet = manager.get_wallet(wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        wm.get_wallet_info(wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(owner))
            .and_then(|m| m.dashpay().established_contacts().get(contact))
            .and_then(|c| c.contact_shielded_address)
    }

    #[tokio::test]
    async fn should_store_the_shielded_address_of_a_contacts_incoming_request() {
        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
        let (manager, wallet_id, owner, contact) =
            wallet_with_contact_shielded_address(Some(field.to_vec()), None).await;

        let drive = || async {
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .identity()
                .dashpay()
                .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
                .await;
        };
        drive().await;
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            Some(address)
        );
        // A second pass changes nothing.
        drive().await;
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            Some(address)
        );
    }

    #[tokio::test]
    async fn should_not_take_a_contacts_shielded_address_from_the_outgoing_request() {
        let shared = [0x55u8; 32];
        let ours = platform_encryption::encrypt_shielded_address(
            &shared,
            &[0x11; 16],
            &orchard_address(7),
        );
        let (manager, wallet_id, owner, contact) =
            wallet_with_contact_shielded_address(None, Some(ours.to_vec())).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
            .await;

        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            None
        );
    }

    #[tokio::test]
    async fn should_leave_a_contact_without_a_shielded_address_it_cannot_read() {
        let shared = [0x55u8; 32];
        let (manager, wallet_id, owner, contact) =
            wallet_with_contact_shielded_address(Some(vec![0u8; 64]), None).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        wallet
            .identity()
            .dashpay()
            .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
            .await;

        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            None
        );
    }

    /// An account build that finishes after a rotation replaced the request
    /// holds the key of the request it was built from, not of the live one.
    #[tokio::test]
    async fn should_leave_the_shielded_address_alone_when_the_request_was_replaced() {
        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
        let (manager, wallet_id, owner, contact) =
            wallet_with_contact_shielded_address(Some(field.to_vec()), None).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let dashpay = wallet.identity().dashpay();

        // Built from another request than the live one: nothing is read.
        dashpay
            .store_contact_shielded_address(&owner, &contact, &[0x99u8; 96], &shared)
            .await;
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            None
        );

        // And an address the live request gave is not cleared by it.
        dashpay
            .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
            .await;
        dashpay
            .store_contact_shielded_address(&owner, &contact, &[0x99u8; 96], &[0x66u8; 32])
            .await;
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            Some(address)
        );
    }

    /// A wallet with an established contact whose incoming request carries a
    /// real encrypted xpub and the given `encryptedShieldedAddress`, and no
    /// outbound account yet.
    async fn wallet_with_contact_awaiting_its_account(
        shared_key: &[u8; 32],
        shielded_address_field: Vec<u8>,
    ) -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        Arc<RecordingPersister>,
        WalletId,
        Identifier,
        Identifier,
        Vec<u8>,
    ) {
        use crate::wallet::identity::{ContactRequest, EstablishedContact};

        let (manager, persister, wallet_id) = make_wallet().await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let payload = encrypted_contact_xpub(&owner, &contact, shared_key);
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let mut incoming =
                ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
            incoming.encrypted_shielded_address = Some(shielded_address_field);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }
        (manager, persister, wallet_id, owner, contact, payload)
    }

    /// The account and the address its request carries are one store round:
    /// there is no later write that could fail and leave the account built
    /// without the address.
    #[tokio::test]
    async fn should_store_the_shielded_address_in_the_round_that_stores_the_account() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;

        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
        let (manager, persister, wallet_id, owner, contact, payload) =
            wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        persister.stores.lock().unwrap().clear();
        let registration = wallet
            .identity()
            .dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &payload,
                zeroize::Zeroizing::new(shared),
            )
            .await
            .expect("register");
        assert_eq!(registration, ExternalAccountRegistration::Built);

        {
            let stores = persister.stores.lock().unwrap();
            let round = stores
                .iter()
                .map(|(_, cs)| cs)
                .find(|cs| !cs.account_registrations.is_empty())
                .expect("the account was stored");
            let stored = round
                .contacts
                .as_ref()
                .and_then(|contacts| contacts.established.values().next())
                .expect("the contact rides the account's round");
            assert_eq!(stored.contact_shielded_address, Some(address));
        }
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            Some(address)
        );
    }

    /// A round the store refuses builds neither the account nor the address,
    /// so the retry that builds the account reads the address again.
    #[tokio::test]
    async fn should_read_the_shielded_address_again_when_the_account_round_is_retried() {
        use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
        use key_wallet::account::account_collection::DashpayAccountKey;

        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
        let (manager, persister, wallet_id, owner, contact, payload) =
            wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let register = || async {
            wallet
                .identity()
                .dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared),
                )
                .await
        };

        *persister.fail_stores.lock().unwrap() = true;
        assert!(register().await.is_err());
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            None
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            assert!(!info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner.to_buffer(),
                    friend_identity_id: contact.to_buffer(),
                }));
        }

        *persister.fail_stores.lock().unwrap() = false;
        assert_eq!(
            register().await.expect("register"),
            ExternalAccountRegistration::Built
        );
        assert_eq!(
            stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
            Some(address)
        );
    }

    /// The seedless drain's RegisterReceiving path: `register_contact_account`
    /// with a **precomputed** receiving xpub (the Keychain signer derived our
    /// friendship key) builds the `DashpayReceivingFunds` account without
    /// touching the wallet seed. Pins the reuse the drain needs when the
    /// receiving account was never persisted (restore / first-time edge).
    #[tokio::test]
    async fn register_contact_account_with_precomputed_xpub_builds_account() {
        let (manager, _persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner = Identifier::from([0x11; 32]);
        let contact = Identifier::from([0x22; 32]);

        // A valid ExtendedPubKey to supply as the signer would.
        let supplied_xpub = test_receiving_xpub(&owner, &contact);

        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, supplied_xpub)
            .await
            .expect("register receiving account with a precomputed xpub");

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        use key_wallet::account::account_collection::DashpayAccountKey;
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        assert!(
            info.core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key),
            "the precomputed-xpub path must build the receiving account (the drain's RegisterReceiving)"
        );
    }

    /// End-to-end drain of a `RegisterReceiving` entry on a SEEDLESS wallet: the
    /// `SeedCryptoProvider` (the faithful test stand-in for the Keychain signer)
    /// supplies the receiving xpub, the drain builds the receiving account with
    /// that EXACT signer-derived xpub, and the entry is cleared from the queue.
    /// Pins that a wallet with no resident seed becomes payable purely through
    /// the signer-backed drain.
    #[tokio::test]
    async fn drain_completes_register_receiving_and_clears_queue() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, persister, wallet_id) = make_watch_only_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner = Identifier::from([0x11; 32]);
        let contact = Identifier::from([0x22; 32]);

        // The signer's seed (the faithful test stand-in derives from it).
        let seed = {
            let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
            mnemonic.to_seed("")
        };

        // Register the owner, then enqueue a RegisterReceiving op (as the
        // seedless sweep would) onto its per-identity queue.
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterReceiving,
                    enqueued_at_ms: 0,
                });
        }

        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;
        assert_eq!(drained, 1, "the RegisterReceiving entry must be drained");

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("owner resident")
                .dashpay()
                .pending_contact_crypto
                .is_empty(),
            "the queue must be cleared after a successful drain"
        );
        use key_wallet::account::account_collection::DashpayAccountKey;
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        assert!(
            info.core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key),
            "the seedless drain must build the receiving account via the signer provider"
        );
    }

    /// `pending_contact_crypto_count` (the "waiting to finish setup" banner
    /// source) MUST sum across BOTH identity buckets. An `AutoAccept` op can
    /// legitimately sit on an out-of-wallet identity, so a count walking only the
    /// wallet-owned bucket would silently under-count it — the R1 regression the
    /// per-identity move risks. Calls the real async method (not an inlined copy),
    /// so a bucket-dropping regression fails HERE.
    #[tokio::test]
    async fn pending_contact_crypto_count_method_spans_both_identity_buckets() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

        let (manager, persister, wallet_id) = make_watch_only_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owned = Identifier::from([0x41; 32]);
        let watched = Identifier::from([0x42; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            // Owned identity with a RegisterReceiving op.
            info.identity_manager
                .add_identity(
                    bare_identity([0x41; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owned");
            info.identity_manager
                .managed_identity_mut(&owned)
                .expect("owned resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owned,
                    contact_id: Identifier::from([0x01; 32]),
                    op: PendingContactCryptoOp::RegisterReceiving,
                    enqueued_at_ms: 0,
                });
            // OUT-OF-WALLET identity with an AutoAccept op — the case an
            // owned-bucket-only count would silently miss.
            info.identity_manager
                .add_out_of_wallet_identity(
                    bare_identity([0x42; 32]),
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add out-of-wallet");
            info.identity_manager
                .managed_identity_mut(&watched)
                .expect("watched resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: watched,
                    contact_id: Identifier::from([0x02; 32]),
                    op: PendingContactCryptoOp::AutoAccept,
                    enqueued_at_ms: 0,
                });
        }

        assert_eq!(
            iw.dashpay().pending_contact_crypto_count().await,
            2,
            "count must aggregate across both identity buckets, including the \
             out-of-wallet AutoAccept"
        );
    }

    /// The drain snapshot MUST reach BOTH identity buckets. A `RegisterReceiving`
    /// op on an OUT-OF-WALLET identity (the provider-only drain completes it with
    /// no signer; its arm doesn't gate on the HD index) must be processed and
    /// cleared — if the drain snapshotted only the wallet-owned bucket, this entry
    /// would be silently skipped (`drained == 0`). Pins the drain half of R1.
    #[tokio::test]
    async fn drain_processes_out_of_wallet_identity_queue() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, persister, wallet_id) = make_watch_only_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let watched = Identifier::from([0x42; 32]);
        let contact = Identifier::from([0x22; 32]);
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_out_of_wallet_identity(
                    bare_identity([0x42; 32]),
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add out-of-wallet");
            info.identity_manager
                .managed_identity_mut(&watched)
                .expect("watched resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: watched,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterReceiving,
                    enqueued_at_ms: 0,
                });
        }

        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;
        assert_eq!(
            drained, 1,
            "the drain must snapshot the out-of-wallet bucket and process its entry"
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert!(
            info.identity_manager
                .managed_identity(&watched)
                .expect("watched resident")
                .dashpay()
                .pending_contact_crypto
                .is_empty(),
            "the out-of-wallet identity's queue must be cleared after the drain"
        );
    }

    /// An unaccepted recipient PURPOSE — the actual repeating case — is decided
    /// locally, and a co-occurring sender-side hard fault does not change that.
    ///
    /// This is the discriminating test for both halves of the change:
    ///
    /// * The contact identity IS configured on the mock, and its key at the
    ///   sender index is missing — a hard fault. Under the old composed
    ///   validation the drain would fetch, merge both halves, see `hard_error`,
    ///   mark the channel broken and clear the entry. Asserting the entry is
    ///   still queued and the channel still intact therefore proves the fetch
    ///   never happened; a "hard faults only" short-circuit that still fetched
    ///   for purpose mismatches would fail here.
    /// * It pins the deliberate mixed-failure policy change: purpose-rejected
    ///   on our side wins, and the entry stays recoverable.
    ///
    /// Drained twice, because the cost avoided is per sweep, not once.
    #[tokio::test]
    async fn unaccepted_recipient_purpose_never_fetches_and_stays_recoverable() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);

        // Our key at the referenced index: valid ECDSA, but a purpose the
        // receive-side policy does not accept — a purpose-only rejection.
        let our_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::VOTING,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: EcdsaSecretKey::from_bytes(&[0x24u8; 32])
                .expect("secret")
                .public_key()
                .to_compressed()
                .to_vec()
                .into(),
            disabled_at: None,
        });
        let our_identity = Identity::V0(IdentityV0 {
            id: owner,
            public_keys: [(0u32, our_key)].into_iter().collect(),
            balance: 0,
            revision: 0,
        });

        // The contact identity the drain WOULD fetch: its key at the sender
        // index is BLS, a permanent fault. Configured on the mock so that a
        // fetch, if it happened, would succeed and escalate the verdict to
        // "broken". (A keyless contact would not work as the discriminator —
        // an absent key is retryable by design.)
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(
                contact,
                Some(identity_with_key(
                    [0xBB; 32],
                    0,
                    KeyType::BLS12_381,
                    Purpose::ENCRYPTION,
                )),
            )
            .await
            .expect("set the contact-identity fetch expectation");
        let sdk = Arc::new(sdk);

        let persister = Arc::new(RecordingPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation")
            .wallet_id();
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(our_identity, 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 0, 0);
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident");
            managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            managed
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key: vec![7u8; 96],
                        our_decryption_key_index: 0,
                        contact_encryption_key_index: 0,
                    },
                    enqueued_at_ms: 0,
                });
        }

        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        for pass in 1..=2 {
            let drained = iw
                .dashpay()
                .drain_pending_contact_crypto_until(&provider, None)
                .await;
            assert_eq!(
                drained, 0,
                "pass {pass}: a purpose-rejected entry must stay queued, not be cleared"
            );
        }

        let wm = iw.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity(&owner)
            .expect("owner resident");
        assert_eq!(
            managed.dashpay().pending_contact_crypto.len(),
            1,
            "the entry must survive repeated drains so a policy change can still pick it up"
        );
        assert!(
            !managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .expect("contact resident")
                .payment_channel_broken,
            "the channel must stay intact — reaching this verdict without the configured \
             fetch being consumed is what proves no Platform round trip was spent"
        );
    }

    /// A `RegisterExternal` entry whose fault lies in OUR OWN key is decided
    /// without a Platform round trip.
    ///
    /// The owner here is wallet-owned (so the drain gets past the HD-index
    /// bail) and its key at `recipientKeyIndex` 0 is BLS — a type that can
    /// never do ECDH, so this is one of the few genuinely permanent faults and
    /// must break the channel. (An *absent* key would not do: identities gain
    /// keys, so that is deliberately retryable.) The mock SDK has NO
    /// contact-identity fetch configured, so this can only pass if the
    /// recipient half of the validation ran *before* the fetch: the old
    /// ordering fetched first, failed transiently, and left the channel
    /// intact.
    ///
    /// That ordering is what keeps a purpose-rejected entry — which stays
    /// queued by design, and so is retried on every sweep forever — from
    /// spending a network round trip each time.
    #[tokio::test]
    async fn drain_decides_our_own_key_fault_without_fetching_the_contact() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use dpp::identity::{KeyType, Purpose};

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            // Wallet-owned (HD index 0) with a BLS key at index 0: the
            // referenced key exists but its type rules out ECDH permanently.
            info.identity_manager
                .add_identity(
                    identity_with_key([0xAA; 32], 0, KeyType::BLS12_381, Purpose::ENCRYPTION),
                    0,
                    wallet_id,
                    &p,
                )
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
            // The request the queued work below was raised for: a fault it finds
            // marks the channel broken only while it is the contact's current one.
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![7u8; 96], 0, 0);
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident");
            managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            managed
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key: vec![7u8; 96],
                        our_decryption_key_index: 0,
                        contact_encryption_key_index: 0,
                    },
                    enqueued_at_ms: 0,
                });
        }

        let provider = SeedCryptoProvider::from_seed(
            *Mnemonic::from_phrase(TEST_MNEMONIC)
                .expect("valid mnemonic")
                .to_seed(""),
            Network::Testnet,
        );
        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;

        assert_eq!(
            drained, 1,
            "a hard validation fault must clear the entry rather than retry it forever"
        );
        let wm = iw.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity(&owner)
            .expect("owner resident");
        assert!(
            managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .expect("contact resident")
                .payment_channel_broken,
            "the channel must be marked broken from our own key alone — reaching this \
             verdict proves the recipient half ran before the (unconfigured) contact fetch"
        );
    }

    /// The whole external-account build works with a **legacy key id and
    /// purpose** — derivation at that id, ECDH, AES decrypt, compact-xpub
    /// parse, registration — not just the purpose predicate.
    ///
    /// Key id 3 is the TRANSFER slot the legacy dashj cohort references, and
    /// the widened receive-side policy is what now lets it reach this code at
    /// all. The two sides are derived independently — our side through the
    /// production `ContactCryptoProvider::ecdh_shared_secret` at the real
    /// DIP-9 auth path, the sender's side by hand from our public key at that
    /// same path — so the asserted symmetry is real and not one value handed
    /// to both halves.
    ///
    /// What this does NOT prove: that a payload produced by **dashj** decrypts
    /// under our ECDH/AES conventions. That needs a dashj-generated known
    /// answer, which no fixture in this repo has. It is why the drain treats a
    /// permanent register fault on a legacy-cohort request as "leave queued"
    /// rather than "break the channel".
    #[tokio::test]
    async fn legacy_key_id_and_purpose_survive_the_whole_external_build() {
        use crate::wallet::identity::network::contact_requests::{
            ContactCryptoProvider, SeedCryptoProvider,
        };
        use crate::wallet::identity::IdentityWallet;
        use key_wallet::bip32::KeyDerivationType;

        let (manager, _persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let owner_id = Identifier::from([0xAA; 32]);
        let contact_id = Identifier::from([0xBB; 32]);

        // The legacy slot: key id 3, the one dashj documents put in
        // `recipientKeyIndex` and that the mint-side policy would refuse.
        const LEGACY_KEY_ID: u32 = 3;
        let path =
            IdentityWallet::<crate::broadcaster::SpvBroadcaster>::identity_auth_derivation_path(
                Network::Testnet,
                KeyDerivationType::ECDSA,
                0,
                LEGACY_KEY_ID,
            )
            .expect("auth path at the legacy key id");

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

        // The contact's encryption keypair (the "sender" of the request).
        let contact_secret =
            secp256k1::SecretKey::from_secret_bytes([0x42u8; 32]).expect("valid contact secret");
        let contact_public = secp256k1::PublicKey::from_secret_key(&contact_secret);

        // Our side, through the production provider.
        let ours = provider
            .ecdh_shared_secret(&path, &contact_public)
            .await
            .expect("ECDH at the legacy key id");

        // The sender's side, derived independently from our PUBLIC key at the
        // same path — the direction dashj would compute.
        let our_public = provider
            .receiving_xpub(&path)
            .await
            .expect("our xpub at the legacy key id")
            .public_key;
        let theirs =
            platform_encryption::derive_shared_key_ecdh(&contact_secret, &our_public.into());
        assert_eq!(
            ours.as_slice(),
            theirs.as_slice(),
            "both sides must derive the same secret at a TRANSFER-purpose key id"
        );

        // The sender encrypts a real compact xpub to that secret.
        let compact = {
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &contact_id,
                &owner_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&theirs, &[0x11u8; 16], &compact);

        // The production registration path: decrypt + parse + register.
        let registration = iw
            .dashpay()
            .register_external_contact_account(
                &owner_id,
                &bare_identity([0xBB; 32]),
                &encrypted,
                ours,
            )
            .await
            .expect("a legacy-key-id payload must build the external account");
        assert_eq!(
            registration,
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built,
            "the account must be built from this payload, not found pre-existing"
        );
    }

    /// A **sender-only** legacy shape — AUTHENTICATION sender against a
    /// mint-valid DECRYPTION recipient — is also shielded from the
    /// broken-channel mark when the payload fails to decrypt.
    ///
    /// The widening moved the sender rule from ENCRYPTION-only to
    /// ENCRYPTION-or-AUTHENTICATION as well, so this request reaches the
    /// decrypt purely because of the receive-side policy, exactly like the
    /// recipient-side case. A flag that inspected only the recipient key would
    /// classify it as an ordinary permanent fault and destroy the channel.
    ///
    /// The ciphertext here is deliberate garbage — standing in for the
    /// convention gap we cannot rule out without a dashj-produced fixture.
    #[tokio::test]
    async fn sender_only_legacy_shape_is_not_charged_for_a_decrypt_failure() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let key_at = |id: u32, purpose: Purpose, byte: u8| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: EcdsaSecretKey::from_bytes(&[byte; 32])
                    .expect("secret")
                    .public_key()
                    .to_compressed()
                    .to_vec()
                    .into(),
                disabled_at: None,
            })
        };

        // Our key is DECRYPTION — mint-valid, so the RECIPIENT side needed no
        // widening at all. Only the sender side does.
        let our_identity = Identity::V0(IdentityV0 {
            id: owner,
            public_keys: [(0u32, key_at(0, Purpose::DECRYPTION, 0x24))]
                .into_iter()
                .collect(),
            balance: 0,
            revision: 0,
        });
        let contact_identity = Identity::V0(IdentityV0 {
            id: contact,
            public_keys: [(0u32, key_at(0, Purpose::AUTHENTICATION, 0x42))]
                .into_iter()
                .collect(),
            balance: 0,
            revision: 0,
        });

        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(contact, Some(contact_identity))
            .await
            .expect("set the contact-identity fetch expectation");
        let sdk = Arc::new(sdk);

        let persister = Arc::new(RecordingPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation")
            .wallet_id();
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(our_identity, 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 0, 0);
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident");
            managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            managed
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterExternal {
                        // Undecryptable under any shared secret — the stand-in
                        // for a dashj/us convention mismatch.
                        encrypted_public_key: vec![7u8; 96],
                        our_decryption_key_index: 0,
                        contact_encryption_key_index: 0,
                    },
                    enqueued_at_ms: 0,
                });
        }

        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;
        assert_eq!(
            drained, 0,
            "a legacy-cohort decrypt failure must leave the entry queued, not clear it"
        );

        let wm = iw.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .identity_manager
            .managed_identity(&owner)
            .expect("owner resident");
        assert!(
            !managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .expect("contact resident")
                .payment_channel_broken,
            "a sender-only legacy shape must not have a possible convention gap charged \
             to it — the channel stays recoverable"
        );
    }

    /// How the key exchange behind the tracked request of
    /// [`drain_a_request_that_names_a_key_exchange`] stands.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum NamedKeyExchange {
        /// The contact wrote it, to our key.
        WrittenByTheContact,
        /// We wrote it, to the contact's key, and the contact's request names it.
        WrittenByUs,
        /// The request is tracked without the exchange's id, as a store that does not
        /// keep the field restores it.
        IdNotKept,
        /// The contact wrote it naming our key, with a ciphertext made for another key.
        ForAnotherKey,
        /// The contact wrote it to a key of ours that is no `ML_KEM_768_ECDH_P384` key.
        ToAKeyOfAnotherType,
    }

    /// A context provider that holds the key exchange contract and nothing else.
    struct KeyExchangeContractProvider(Arc<dpp::data_contract::DataContract>);

    impl dash_sdk::platform::ContextProvider for KeyExchangeContractProvider {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _platform_version: &dpp::version::PlatformVersion,
        ) -> Result<
            Option<Arc<dpp::data_contract::DataContract>>,
            dash_sdk::error::ContextProviderError,
        > {
            use dpp::data_contract::accessors::v0::DataContractV0Getters;
            Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<
            Option<dpp::data_contract::TokenConfiguration>,
            dash_sdk::error::ContextProviderError,
        > {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], dash_sdk::error::ContextProviderError> {
            Err(dash_sdk::error::ContextProviderError::Config(
                "no quorum keys in this test".into(),
            ))
        }

        fn get_platform_activation_height(
            &self,
        ) -> Result<u32, dash_sdk::error::ContextProviderError> {
            Ok(1)
        }
    }

    /// Drain the `RegisterExternal` entry of a contact request that names a key exchange (a
    /// `contactRequestV2` document) the contact wrote to our identity. Returns how many
    /// entries the drain cleared, whether the channel is marked broken and whether the
    /// contact's external account exists.
    ///
    /// The request names no key. The drain reads the exchange it names from Platform and
    /// opens it as the party our identity is of it: with our `ML_KEM_768_ECDH_P384` key 4
    /// where the contact wrote it, with the recovery key of the pair where we did.
    async fn drain_a_request_that_names_a_key_exchange(
        key_exchange: NamedKeyExchange,
    ) -> (usize, bool, bool) {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::{
            sender_recovery_derivation_path, ContactCryptoProvider, SeedCryptoProvider,
        };
        use crate::wallet::identity::types::dashpay::contact_request::KEY_EXCHANGE_REQUEST_KEY_INDEX;
        use dash_sdk::platform::dashpay::contact_request_v2_key_of;
        use dash_sdk::platform::key_exchange::{
            key_exchange_query, new_key_exchange, SenderRecovery, KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
        };
        use dpp::dashcore::key::rand::{rngs::StdRng, SeedableRng};
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::identity_public_key::hardened_derivation::derive_seed_tree_identity_private_key;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
        use dpp::platform_value::Value;
        use dpp::util::ml_kem_768_ecdh_p384;
        use dpp::version::PlatformVersion;
        use key_wallet::account::account_collection::DashpayAccountKey;

        const KEY_EXCHANGE_KEY_ID: u32 = 4;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let contract = Arc::new(
            dpp::system_data_contracts::load_system_data_contract(
                dpp::data_contracts::SystemDataContract::KeyExchange,
                PlatformVersion::latest(),
            )
            .expect("the bundled key exchange contract"),
        );

        // Our key for key exchanges, as the seed derives it at identity index 0.
        let encapsulation_key = |key_id: u32| {
            let private_key = derive_seed_tree_identity_private_key(
                &seed,
                Network::Testnet,
                KeyType::ML_KEM_768_ECDH_P384,
                0,
                key_id,
            )
            .expect("the ML-KEM key derives");
            let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] = private_key
                .as_slice()
                .try_into()
                .expect("an ML-KEM private key");
            ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
                .expect("the encapsulation key")
        };
        let key_exchange_key = |key_id: u32, key_type: KeyType, data: Vec<u8>| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: key_id,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: contract.id(),
                    document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
                }),
                key_type,
                read_only: false,
                data: data.into(),
                disabled_at: None,
            })
        };
        let identity_with = |id: Identifier, key: IdentityPublicKey| {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            Identity::V0(IdentityV0 {
                id,
                public_keys: [(key.id(), key)].into_iter().collect(),
                balance: 0,
                revision: 0,
            })
        };
        let our_identity = identity_with(
            owner,
            match key_exchange {
                // Consensus does not hold the key an exchange names to a type.
                NamedKeyExchange::ToAKeyOfAnotherType => {
                    key_exchange_key(KEY_EXCHANGE_KEY_ID, KeyType::ECDSA_SECP256K1, vec![2; 33])
                }
                _ => key_exchange_key(
                    KEY_EXCHANGE_KEY_ID,
                    KeyType::ML_KEM_768_ECDH_P384,
                    encapsulation_key(KEY_EXCHANGE_KEY_ID),
                ),
            },
        );
        // The contact's key, which only an exchange we write is made for.
        let contact_identity = identity_with(
            contact,
            key_exchange_key(
                9,
                KeyType::ML_KEM_768_ECDH_P384,
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                    &[7; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
                )
                .expect("the contact's encapsulation key"),
            ),
        );
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

        // The exchange, as Platform holds it, and its secret.
        let (exchange, shared_secret) = if key_exchange == NamedKeyExchange::WrittenByUs {
            let recovery_key = provider
                .key_exchange_sender_recovery_key(
                    &sender_recovery_derivation_path(Network::Testnet, 0)
                        .expect("the recovery path"),
                    &owner,
                    &contact,
                )
                .await
                .expect("our recovery key");
            let built = new_key_exchange(
                contract
                    .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
                    .expect("keyExchange"),
                owner,
                &contact_identity,
                9,
                &SenderRecovery::Key(recovery_key),
                &mut StdRng::seed_from_u64(1),
            )
            .expect("we write the exchange");
            // As Platform holds it: with the time of the block that stored it.
            let mut document = built.document;
            document.set_created_at(Some(1_700_000_000_000));
            (document, built.shared_secret)
        } else {
            let recipient_key = match key_exchange {
                NamedKeyExchange::ForAnotherKey => encapsulation_key(KEY_EXCHANGE_KEY_ID + 1),
                _ => encapsulation_key(KEY_EXCHANGE_KEY_ID),
            };
            let (kem_ciphertext, shared_secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
                &recipient_key,
                &[0x33; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
            )
            .expect("the contact encapsulates");
            let document = Document::V0(DocumentV0 {
                id: Identifier::from([0xEE; 32]),
                owner_id: contact,
                properties: [
                    ("toUserId".to_string(), Value::Identifier(owner.to_buffer())),
                    (
                        "recipientKeyIndex".to_string(),
                        Value::U32(KEY_EXCHANGE_KEY_ID),
                    ),
                    ("kemCiphertext".to_string(), Value::Bytes(kem_ciphertext)),
                    // Sealed to the contact, who alone opens it.
                    ("senderRecovery".to_string(), Value::Bytes(vec![0x5c; 60])),
                ]
                .into_iter()
                .collect(),
                created_at: Some(1_700_000_000_000),
                ..Default::default()
            });
            (document, shared_secret)
        };
        // The contact's request names the exchange, and carries the contact's receiving key
        // for the pair under the key of the contact's use of it.
        let request_key = contact_request_v2_key_of(&contact, &exchange.id(), &shared_secret);
        let compact = {
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &contact,
                &owner,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&request_key, &[0x11u8; 16], &compact);

        // On the wallet's network: the sender recovery secret is derived at a path of it.
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(KeyExchangeContractProvider(Arc::clone(&contract)))
            .build()
            .expect("mock sdk");
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(contact, Some(bare_identity([0xBB; 32])))
            .await
            .expect("set the contact-identity fetch expectation");
        sdk.mock()
            .expect_fetch(
                key_exchange_query(Arc::clone(&contract), exchange.id())
                    .expect("the key exchange query"),
                Some(exchange.clone()),
            )
            .await
            .expect("set the key exchange fetch expectation");
        let persister = Arc::new(RecordingPersister::default());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(sdk),
            Arc::clone(&persister),
            handler,
        ));
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet creation")
            .wallet_id();
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(our_identity, 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
            // A request that names a key exchange has no key index: it is tracked, and
            // queued, with the pair that marks it.
            let mut incoming = ContactRequest::new(
                contact,
                owner,
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
                0,
                encrypted.clone(),
                0,
                0,
            );
            if key_exchange != NamedKeyExchange::IdNotKept {
                incoming.key_exchange_id = Some(exchange.id());
            }
            let managed = info
                .identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident");
            managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
            managed
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key: encrypted,
                        our_decryption_key_index: KEY_EXCHANGE_REQUEST_KEY_INDEX,
                        contact_encryption_key_index: KEY_EXCHANGE_REQUEST_KEY_INDEX,
                    },
                    enqueued_at_ms: 0,
                });
        }

        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let broken = info
            .identity_manager
            .managed_identity(&owner)
            .expect("owner resident")
            .dashpay()
            .established_contacts()
            .get(&contact)
            .expect("contact resident")
            .payment_channel_broken;
        let has_external = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            });
        (drained, broken, has_external)
    }

    /// The drain reads the key exchange a contact request names, opens it with our own
    /// `ML_KEM_768_ECDH_P384` key where the contact wrote it, derives the request's key
    /// from the exchange's secret, and builds the contact's external account from the
    /// extended public key that key decrypts.
    #[tokio::test]
    async fn drain_builds_the_external_account_from_a_request_naming_the_contacts_key_exchange() {
        assert_eq!(
            drain_a_request_that_names_a_key_exchange(NamedKeyExchange::WrittenByTheContact).await,
            (1, false, true),
            "the entry is cleared, the channel is intact and the account is built"
        );
    }

    /// The exchange a contact's request names may be one we wrote, when we were the first
    /// of the two to send: the drain opens its recovery field with the recovery key of the
    /// pair, and comes to the same request key.
    #[tokio::test]
    async fn drain_builds_the_external_account_from_a_request_naming_our_own_key_exchange() {
        assert_eq!(
            drain_a_request_that_names_a_key_exchange(NamedKeyExchange::WrittenByUs).await,
            (1, false, true)
        );
    }

    /// A request tracked without the id of the exchange it names cannot be opened, and that
    /// is not the document's fault: a store that does not keep the field restored it so. It
    /// is never read as a classical request. The entry stays queued and the channel intact,
    /// for the sweep that reads the request again.
    #[tokio::test]
    async fn drain_leaves_a_request_whose_key_exchange_is_not_kept() {
        assert_eq!(
            drain_a_request_that_names_a_key_exchange(NamedKeyExchange::IdNotKept).await,
            (0, false, false)
        );
    }

    /// A ciphertext made for another key opens to a secret that keys nothing. No retry
    /// changes an immutable document, so the channel is marked broken, as for a classical
    /// request whose extended public key does not decrypt.
    #[tokio::test]
    async fn drain_marks_broken_a_request_whose_key_exchange_was_made_for_another_key() {
        assert_eq!(
            drain_a_request_that_names_a_key_exchange(NamedKeyExchange::ForAnotherKey).await,
            (1, true, false)
        );
    }

    /// Consensus does not hold the key an exchange is written to a type. An exchange that
    /// names a key of ours of another type can never be opened: permanent, as a classical
    /// request naming a key of the wrong type is.
    #[tokio::test]
    async fn drain_marks_broken_a_request_whose_key_exchange_names_a_key_of_another_type() {
        assert_eq!(
            drain_a_request_that_names_a_key_exchange(NamedKeyExchange::ToAKeyOfAnotherType).await,
            (1, true, false)
        );
    }

    /// A `RegisterExternal` entry the drain cannot complete (here: the owner
    /// isn't wallet-owned, so no HD index → it bails before any network fetch)
    /// must be **left queued**, never dropped or crashed — so a later drain can
    /// retry. Pins the deferral safety of the external op without needing a
    /// configured mock fetch.
    #[tokio::test]
    async fn drain_leaves_register_external_it_cannot_complete() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        let owner = Identifier::from([0x11; 32]);
        let contact = Identifier::from([0x22; 32]);

        // Owner is resident but OUT-OF-WALLET (no HD index), so the
        // RegisterExternal drain bails before reaching the fetch, leaving the
        // entry queued.
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_out_of_wallet_identity(
                    bare_identity([0x11; 32]),
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add out-of-wallet owner");
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: contact,
                    op: PendingContactCryptoOp::RegisterExternal {
                        encrypted_public_key: vec![7u8; 96],
                        our_decryption_key_index: 0,
                        contact_encryption_key_index: 0,
                    },
                    enqueued_at_ms: 0,
                });
        }

        struct UnusedProvider;
        #[async_trait::async_trait]
        impl ContactCryptoProvider for UnusedProvider {
            async fn receiving_xpub(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
            ) -> Result<key_wallet::bip32::ExtendedPubKey, crate::error::PlatformWalletError>
            {
                Err(crate::error::PlatformWalletError::InvalidIdentityData(
                    "unused in this test".to_string(),
                ))
            }
            async fn ecdh_shared_secret(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
                _peer: &secp256k1::PublicKey,
            ) -> Result<zeroize::Zeroizing<[u8; 32]>, crate::error::PlatformWalletError>
            {
                Ok(zeroize::Zeroizing::new([0u8; 32]))
            }
            async fn export_auto_accept_private_key(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
            ) -> Result<EcdsaSecretKey, crate::error::PlatformWalletError> {
                unimplemented!("auto-accept QR is a send-path method, not exercised by the drain")
            }
            async fn export_invitation_private_key(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
            ) -> Result<EcdsaSecretKey, crate::error::PlatformWalletError> {
                unimplemented!(
                    "invitation create is a send-path method, not exercised by the drain"
                )
            }
            async fn account_reference(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
                _compact_xpub: &[u8],
                _account_index: u32,
                _version: u32,
            ) -> Result<u32, crate::error::PlatformWalletError> {
                unimplemented!("accountReference is a send-path method, not exercised by the drain")
            }
            async fn unmask_account_reference(
                &self,
                _path: &key_wallet::bip32::DerivationPath,
                _compact_xpub: &[u8],
                _account_reference: u32,
            ) -> Result<(u32, u32), crate::error::PlatformWalletError> {
                unimplemented!("accountReference is a send-path method, not exercised by the drain")
            }
            async fn contact_info_seal(
                &self,
                _root_path: &key_wallet::bip32::DerivationPath,
                _derivation_index: u32,
                _contact_id: &[u8; 32],
                _private_data_plaintext: &[u8],
                _private_data_iv: &[u8; 16],
            ) -> Result<
                crate::wallet::identity::network::ContactInfoSealed,
                crate::error::PlatformWalletError,
            > {
                unimplemented!("contactInfo is not exercised by this drain test")
            }
            async fn contact_info_open(
                &self,
                _root_path: &key_wallet::bip32::DerivationPath,
                _derivation_index: u32,
                _enc_to_user_id: &[u8; 32],
                _private_data_blob: &[u8],
            ) -> Result<
                crate::wallet::identity::network::ContactInfoOpened,
                crate::error::PlatformWalletError,
            > {
                unimplemented!("contactInfo is not exercised by this drain test")
            }
        }

        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&UnusedProvider, None)
            .await;
        assert_eq!(
            drained, 0,
            "an un-completable RegisterExternal entry must not be counted as drained"
        );
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("owner resident")
                .dashpay()
                .pending_contact_crypto
                .len(),
            1,
            "the deferred entry must remain in the queue for a later drain"
        );
    }

    /// Confused-deputy guard (security MUST-FIX): the `ContactInfoDecrypt` drain
    /// refuses an identity this wallet does not own — it errors at the ownership
    /// check BEFORE any fetch/decrypt, so a poisoned/mis-attributed queue entry
    /// can never drive a decrypt under the wrong identity.
    #[tokio::test]
    async fn contact_info_decrypt_drain_rejects_non_owned_identity() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let (manager, _persister, wallet_id) = make_watch_only_wallet().await;
        let iw = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = iw.identity();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let not_ours = Identifier::from([0x99; 32]);
        let err = iw
            .dashpay()
            .drain_contact_info_decrypt(&not_ours, &provider)
            .await
            .expect_err("a non-owned identity must be rejected");
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(_)),
            "confused-deputy guard must reject a non-owned identity, got {err:?}"
        );
    }

    /// The signerless sweep on a seedless wallet ENQUEUES a per-owner
    /// `ContactInfoDecrypt` op (no inline decrypt, no network) for the drain to
    /// complete when a signer is available.
    #[tokio::test]
    async fn seedless_sweep_enqueues_contact_info_decrypt() {
        use crate::changeset::PendingContactCryptoKind;
        let (manager, persister, wallet_id) = make_watch_only_wallet().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet.identity();
        let owner = Identifier::from([0x11; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
        }
        let applied = iw.dashpay().sync_contact_infos().await.expect("sync");
        assert_eq!(
            applied, 0,
            "seedless sweep applies nothing inline — it defers"
        );
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("owner resident")
                .dashpay()
                .pending_contact_crypto
                .iter()
                .any(|e| e.op.kind() == PendingContactCryptoKind::ContactInfoDecrypt),
            "the seedless sweep must enqueue a ContactInfoDecrypt op for the owner"
        );
    }

    // -----------------------------------------------------------------------
    // send_payment drains the deferred contact-crypto queue first
    // -----------------------------------------------------------------------
    //
    // The original sender's external-account build is enqueued by the
    // signerless sweep and completed by the contact-crypto drain. The
    // drain runs at the start of `send_payment` (with the signer-backed
    // provider) so the external account is built before the send resolves it —
    // otherwise the first `send_payment` after establishing a contact fails the
    // external-account lookup even though the build is queued and ready.
    //
    // Coverage is split across two tests because the mock SDK's
    // `expect_fetch::<Identity>` is single-shot and the `RegisterExternal`
    // drain branch fetches the contact identity through it — a second fetch in
    // a run returns a stale identity whose key yields a different ECDH secret,
    // so the in-process drain of a `RegisterExternal` op cannot be made to
    // build the external account deterministically under the mock.
    //   * `send_payment_runs_pending_contact_crypto_drain` pins the mechanism:
    //     `send_payment` runs the drain before the external lookup (verified
    //     with a `RegisterReceiving` op, which the faithful `SeedCryptoProvider`
    //     completes with no fetch).
    //   * `send_payment_passes_external_lookup_once_account_built` pins the
    //     complementary half: once the external account exists, the lookup
    //     passes and the send proceeds past it.
    // The full drain-then-send of a queued `RegisterExternal` is exercised
    // end-to-end by the live DashPay e2e flow.

    #[tokio::test]
    async fn reserve_payment_address_needs_no_core_funds_and_rotates_with_core_send() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let (manager, persister, wallet_id, owner, contact) =
            register_sender_and_external_account().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        persister.stores.lock().unwrap().clear();
        let first = iw
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
            .unwrap();
        let second = iw
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
            .unwrap();
        assert_ne!(first, second);
        {
            let stores = persister.stores.lock().unwrap();
            for address in [&first, &second] {
                assert!(stores
                    .iter()
                    .flat_map(|(_, cs)| &cs.account_address_pools)
                    .flat_map(|pool| &pool.addresses)
                    .any(|info| &info.address == address && info.is_used()));
            }
        }
        // A subsequent transparent send must draw a third address, not reuse
        // either durably exposed withdrawal destination.
        fund_bip44_account_0(&manager, wallet_id, 0xC5, 120_000).await;
        let signer = SeedSigner::new(*seed, Network::Testnet);
        with_accepting_broadcaster(iw)
            .dashpay()
            .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
            .await
            .unwrap();
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let pools = info.core_wallet.accounts.dashpay_external_accounts[&key]
            .managed_account_type()
            .address_pools();
        assert_eq!(
            pools[0]
                .addresses()
                .values()
                .filter(|info| info.is_used())
                .count(),
            3
        );
    }

    #[tokio::test]
    async fn reserve_payment_address_survives_concurrent_core_rejection() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let (manager, persister, wallet_id, owner, contact) =
            register_sender_and_external_account().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xC6, 120_000).await;
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);
        let entered = Arc::new(tokio::sync::Barrier::new(2));
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let gated =
            with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));
        let send = async {
            gated
                .dashpay()
                .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
                .await
        };
        let reserve = async {
            entered.wait().await;
            let address = iw
                .dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await
                .unwrap();
            release.wait().await;
            address
        };
        let (send_result, reserved) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(send, reserve)
            })
            .await
            .expect("reservation must not wait for the network broadcast");
        assert!(matches!(
            send_result,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ));
        let stores = persister.stores.lock().unwrap();
        let latest = stores
            .iter()
            .rev()
            .flat_map(|(_, cs)| &cs.account_address_pools)
            .find(|pool| {
                matches!(
                    pool.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .unwrap();
        assert!(latest.addresses.iter().any(|info| info.address == reserved && info.is_used()),
            "the rejected Core send's later rollback snapshot must preserve the withdrawal reservation");
    }

    #[tokio::test]
    async fn reserve_payment_address_does_not_expose_on_persistence_failure() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let addresses = install_external_account(&manager, wallet_id, owner, contact).await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        *persister.allow_stores_then_fail.lock().unwrap() = Some(0);
        assert!(matches!(
            wallet
                .identity()
                .dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await,
            Err(PlatformWalletError::PersisterStore(_))
        ));
        *persister.allow_stores_then_fail.lock().unwrap() = None;
        *persister.fail_flush.lock().unwrap() = true;
        assert!(matches!(
            wallet
                .identity()
                .dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        *persister.fail_flush.lock().unwrap() = false;
        let next = wallet
            .identity()
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
            .unwrap();
        assert_ne!(
            next, addresses[0],
            "failed store leaves conservative in-memory consumption"
        );
        assert!(
            wallet
                .identity()
                .dashpay()
                .reserve_payment_address(&contact, &owner, &provider)
                .await
                .is_err(),
            "the owner/contact scope cannot be reversed"
        );
    }

    /// A withdrawal address is not handed out when another flush of the
    /// wallet's records took its reservation first and failed for good,
    /// though the reservation's own flush then succeeded, over nothing: a
    /// restart would hand the same address to the next payment. The address
    /// stays used in memory, so the next call hands out another one.
    #[tokio::test]
    async fn should_not_hand_out_a_payment_address_whose_reservation_another_flush_dropped() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let (manager, persister, wallet_id, owner, contact) =
            register_sender_and_external_account().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        *persister.buffered.lock().unwrap() = true;
        *persister.overtaken_by.lock().unwrap() = Some(wallet.persister().clone());
        let refused = iw
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await;
        assert!(
            matches!(&refused, Err(PlatformWalletError::Persistence(message))
                if message.contains("failed to flush payment-address reservation")),
            "{refused:?}"
        );
        assert!(
            persister.overtaken_by.lock().unwrap().is_none(),
            "a flush was overtaken"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner, contact).await,
            vec![0],
            "the address that was not handed out stays used in memory"
        );
        let next = iw
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
            .expect("a later reservation is durable");
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner, contact).await,
            vec![0, 1]
        );
        assert!(persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .rev()
            .flat_map(|(_, cs)| &cs.account_address_pools)
            .flat_map(|pool| &pool.addresses)
            .any(|info| info.address == next && info.is_used()));
    }

    /// Persister that parks the FIRST external-pool store inside `store`,
    /// after the caller has captured its whole-pool snapshot, until the
    /// test releases it. Every store is recorded in arrival order so the
    /// test can assert which snapshot reached the host last. Both waits
    /// are bounded so a regression fails the test instead of wedging the
    /// runtime on a worker thread parked inside a sync store.
    struct PausingPoolPersister {
        stores: Mutex<Vec<PlatformWalletChangeSet>>,
        parked_once: std::sync::atomic::AtomicBool,
        entered: (Mutex<bool>, std::sync::Condvar),
        release: (Mutex<bool>, std::sync::Condvar),
    }

    impl PausingPoolPersister {
        const WAIT: std::time::Duration = std::time::Duration::from_secs(5);

        fn new() -> Self {
            Self {
                stores: Mutex::new(Vec::new()),
                parked_once: std::sync::atomic::AtomicBool::new(false),
                entered: (Mutex::new(false), std::sync::Condvar::new()),
                release: (Mutex::new(false), std::sync::Condvar::new()),
            }
        }

        fn signal(flag: &(Mutex<bool>, std::sync::Condvar)) {
            *flag.0.lock().unwrap() = true;
            flag.1.notify_all();
        }

        /// Block until `flag` is raised; `false` if `WAIT` elapsed first.
        fn wait_for(flag: &(Mutex<bool>, std::sync::Condvar)) -> bool {
            let guard = flag.0.lock().unwrap();
            let (guard, _) = flag
                .1
                .wait_timeout_while(guard, Self::WAIT, |raised| !*raised)
                .unwrap();
            *guard
        }

        fn external_pool_snapshots(&self) -> Vec<Vec<key_wallet::AddressInfo>> {
            self.stores
                .lock()
                .unwrap()
                .iter()
                .flat_map(|cs| &cs.account_address_pools)
                .filter(|pool| {
                    matches!(
                        pool.account_type,
                        key_wallet::account::AccountType::DashpayExternalAccount { .. }
                    )
                })
                .map(|pool| pool.addresses.clone())
                .collect()
        }
    }

    impl PlatformWalletPersistence for PausingPoolPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            let is_external_pool = changeset.account_address_pools.iter().any(|pool| {
                matches!(
                    pool.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            });
            if is_external_pool
                && !self
                    .parked_once
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                // The snapshot is already in `changeset`; park before it
                // is recorded, exactly where a slow host write would sit.
                Self::signal(&self.entered);
                Self::wait_for(&self.release);
            }
            self.stores.lock().unwrap().push(changeset);
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// Pool snapshots are whole-pool and last-write-wins on the host. Two
    /// reservations that interleave as
    /// `A: snapshot → B: snapshot → B: store → A: store` leave A's older
    /// snapshot (B's address still unused) as the persisted truth, and a
    /// relaunch re-hands B's address. The contact-payment gate holds each
    /// reservation from snapshot through store, so B cannot even snapshot
    /// until A's store has returned. This drives that interleaving on a
    /// real multithreaded runtime with A parked inside the host store;
    /// removing the gate from `reserve_payment_address` lets B complete
    /// while A is parked and fails the first assertion.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reserve_payment_address_cannot_persist_ahead_of_a_paused_reservation() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let persister = Arc::new(PausingPoolPersister::new());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAC; 32]);
        let contact = Identifier::from([0xBD; 32]);
        install_external_account(&manager, wallet_id, owner, contact).await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let reserve = |wallet: Arc<crate::wallet::platform_wallet::PlatformWallet>| {
            let seed = seed.clone();
            tokio::spawn(async move {
                let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
                wallet
                    .identity()
                    .dashpay()
                    .reserve_payment_address(&owner, &contact, &provider)
                    .await
            })
        };

        let first = reserve(Arc::clone(&wallet));
        // The first reservation has captured its snapshot and is parked
        // inside the host store, gate still held.
        let entered = Arc::clone(&persister);
        assert!(
            tokio::task::spawn_blocking(move || PausingPoolPersister::wait_for(&entered.entered))
                .await
                .unwrap(),
            "the first reservation never reached the host store"
        );

        let mut second = reserve(Arc::clone(&wallet));
        let raced = tokio::time::timeout(std::time::Duration::from_millis(500), &mut second).await;
        let leaked = persister.external_pool_snapshots();
        // Unpark the first store before any assertion so a failure
        // reports instead of wedging runtime shutdown on the parked worker.
        PausingPoolPersister::signal(&persister.release);
        assert!(
            raced.is_err(),
            "a competing reservation completed while the first one's store was still \
             parked, so its snapshot can be overwritten by the stale one: {raced:?}"
        );
        assert!(
            leaked.is_empty(),
            "nothing may reach the host while the first store is parked"
        );

        let first = first.await.unwrap().unwrap();
        let second = second.await.unwrap().unwrap();
        assert_ne!(first, second);

        let snapshots = persister.external_pool_snapshots();
        assert_eq!(
            snapshots.len(),
            2,
            "one whole-pool snapshot per reservation"
        );
        let used = |snapshot: &[key_wallet::AddressInfo]| {
            snapshot
                .iter()
                .filter(|info| info.is_used())
                .map(|info| info.address.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(used(&snapshots[0]), vec![first.clone()]);
        let latest = used(&snapshots[1]);
        assert!(
            latest.contains(&first) && latest.contains(&second),
            "the last persisted snapshot must carry both reservations, got {latest:?}"
        );
    }

    /// `send_payment` drains the deferred contact-crypto queue before it
    /// resolves the external account. A `RegisterExternal` op can't be built
    /// from under the single-shot mock fetch (see the module comment above), so
    /// the drain's invocation is pinned with a `RegisterReceiving` op the
    /// `SeedCryptoProvider` completes with no fetch: after a (still-failing)
    /// `send_payment`, that queued op is drained. Without the send-path drain
    /// the op stays queued.
    #[tokio::test]
    async fn reserve_payment_address_runs_verified_contact_crypto_drain() {
        assert_payment_runs_pending_contact_crypto_drain(true).await;
    }

    #[tokio::test]
    async fn send_payment_runs_pending_contact_crypto_drain() {
        assert_payment_runs_pending_contact_crypto_drain(false).await;
    }

    async fn assert_payment_runs_pending_contact_crypto_drain(reserve_only: bool) {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use key_wallet::account::account_collection::DashpayAccountKey;

        let (manager, persister, wallet_id) = make_watch_only_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner = Identifier::from([0x11; 32]);
        // The contact whose RegisterReceiving op the drain should complete.
        let queued_contact = Identifier::from([0x33; 32]);
        // The (different) contact we try to pay — it has no external account,
        // so the send fails AFTER the drain has run.
        let pay_contact = Identifier::from([0x22; 32]);

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");

        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
            // A RegisterReceiving op the provider-only drain can complete.
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("owner resident")
                .dashpay_pending_contact_crypto_mut()
                .push(PendingContactCrypto {
                    owner_identity_id: owner,
                    contact_id: queued_contact,
                    op: PendingContactCryptoOp::RegisterReceiving,
                    enqueued_at_ms: 0,
                });
        }

        // A signer + provider derived from the same test seed — the production
        // posture (Keychain signer present on the send path).
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        // The send fails (no external account for `pay_contact`), but the drain
        // it runs first must have completed the queued RegisterReceiving op.
        let result = if reserve_only {
            let foreign = SeedCryptoProvider::from_seed([42; 64], Network::Testnet);
            assert!(matches!(
                iw.dashpay()
                    .reserve_payment_address(&owner, &pay_contact, &foreign)
                    .await,
                Err(PlatformWalletError::SeedMismatch { .. })
            ));
            iw.dashpay()
                .reserve_payment_address(&owner, &pay_contact, &provider)
                .await
                .map(|_| ())
        } else {
            iw.dashpay()
                .send_payment(&owner, &pay_contact, 10_000, None, &signer, &provider)
                .await
                .map(|_| ())
        };
        assert!(
            result.is_err(),
            "the send must still fail for an unbuilt external account"
        );

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let receiving_key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: queued_contact.to_buffer(),
        };
        assert!(
            info.core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&receiving_key),
            "send_payment must drain the pending contact-crypto queue before \
             failing — the queued RegisterReceiving op stays unbuilt without the drain"
        );
        assert!(
            !info
                .identity_manager
                .managed_identity(&owner)
                .expect("owner resident")
                .dashpay()
                .pending_contact_crypto
                .iter()
                .any(|e| e.contact_id == queued_contact),
            "the drained RegisterReceiving entry must be cleared from the queue"
        );
    }

    /// Once the external account IS built, `send_payment` gets PAST the
    /// external-account lookup: it no longer returns the
    /// "No DashpayExternalAccount found" error and instead fails later, at
    /// funding/transaction build (the seedless test wallet has no UTXOs). Pins
    /// the precondition the drain clears.
    #[tokio::test]
    async fn send_payment_passes_external_lookup_once_account_built() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
        }

        // Build the external account via the faithful precomputed-shared-key
        // path (what the drain ultimately calls) so the send's lookup finds it.
        let shared_key = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let compact = {
            let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
                .expect("mnemonic")
                .to_seed("");
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &owner_id,
                &contact_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
        let contact = bare_identity([0x22; 32]);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external account");

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let err = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
            .await
            .expect_err("seedless test wallet has no UTXOs, so the build must fail");

        // The point: the external-account lookup PASSED. The error is a later
        // funding/build failure, NOT the missing-account precondition. A
        // `TransactionBuild` / funding error is the expected post-lookup
        // failure for a wallet with no spendable UTXOs; only an
        // `InvalidIdentityData` carrying the missing-account message would mean
        // the lookup still failed.
        if let PlatformWalletError::InvalidIdentityData(msg) = &err {
            assert!(
                !msg.contains("No DashpayExternalAccount found"),
                "send_payment must get PAST the external-account lookup once \
                 the account is built, got: {msg}"
            );
        }
    }

    /// A contact payment funds from a DashPay **receiving** account when BIP44
    /// alone cannot cover it — the same pooled funding set a plain send uses.
    ///
    /// A BIP44-only pin on this path lets a wallet whose balance has moved
    /// into contact-receiving accounts see the funds in its total and still
    /// get `Insufficient funds` trying to pay a contact. Observed on mainnet
    /// after 8 successful contact payments drained BIP44: `available 41505,
    /// required 100000`, on a screen showing plenty.
    ///
    /// BIP44 is left empty here, so reaching the signer at all proves the
    /// receiving account was offered to selection.
    #[tokio::test]
    async fn contact_payment_funds_from_a_dashpay_receiving_account() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
        }

        // The receiving side: register the account, then give it the wallet's
        // only money. BIP44 stays empty.
        iw.dashpay()
            .register_contact_account(
                &owner_id,
                &contact_id,
                0,
                test_receiving_xpub(&owner_id, &contact_id),
            )
            .await
            .expect("register receiving account");
        plant_receival_utxo(&manager, wallet_id, owner_id, contact_id, 0x21, 1_000_000).await;

        // The sending side, so the external-account lookup passes.
        let shared_key = [0x55u8; 32];
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("mnemonic")
            .to_seed("");
        let compact = {
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &owner_id,
                &contact_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&shared_key, &[0x11u8; 16], &compact);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &bare_identity([0x22; 32]),
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external account");

        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);
        let result = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await;

        // Whatever happens later (this wallet has no live broadcaster), the one
        // outcome the fix rules out is coin selection refusing for lack of
        // funds while a funded receiving account sits right there.
        if let Err(e) = &result {
            let msg = e.to_string();
            assert!(
                !msg.contains("Insufficient funds") && !msg.contains("No UTXOs available"),
                "the contact-receiving account's 1_000_000 duffs must be offered to \
                 selection — BIP44-only funding is the bug this pins, got: {msg}"
            );
        }
    }

    /// A failed `build_signed` must release the payment address's
    /// reservation. Without the release every failed build (insufficient
    /// funds, a refusing signer) permanently advances the next index by one:
    /// enough failures before one successful payment put that payment past
    /// any gap-limit walk a restore-from-seed can perform, and sent-payment
    /// reconstruction never finds it.
    #[tokio::test]
    async fn send_payment_failed_build_returns_the_address_to_the_pool() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
        }

        let shared_key = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let compact = {
            let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
                .expect("mnemonic")
                .to_seed("");
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &owner_id,
                &contact_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
        let contact = bare_identity([0x22; 32]);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external account");

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        // Two failed builds in a row: without rollback each one consumes an
        // index and the pool's used range marches forward off-chain.
        for attempt in 1..=2 {
            iw.dashpay()
                .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
                .await
                .expect_err(
                    "seedless test wallet has no UTXOs, so the build must fail \
                     (attempt {attempt})",
                );
            let _ = attempt;
        }

        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .expect("external account present");
        let pools = account.managed_account_type().address_pools();
        let pool = pools.first().expect("external pool");
        assert_eq!(
            pool.highest_used(),
            None,
            "a failed build must not leave any address consumed"
        );
        assert_eq!(
            pool.highest_used(),
            None,
            "no on-chain use happened, so the pool's used high-water must stay unset"
        );
    }

    /// A rejected broadcast releases the UTXO reservation on EVERY account
    /// that funded the payment, not just BIP44.
    ///
    /// Pooling made this reachable: before it, one account funded the send and
    /// releasing that one was complete. Now inputs can come from a BIP32 or
    /// contact-receiving account too, and a release that still named only
    /// BIP44 would leave those reserved until the TTL backstop — so the
    /// immediate retry a user makes after "payment rejected" would fail with a
    /// spurious insufficient-funds on money that is demonstrably theirs.
    ///
    /// Neither account can cover the payment alone here, so a successful retry
    /// is only possible if BOTH were released.
    #[tokio::test]
    async fn rejected_broadcast_releases_every_pooled_funding_account() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        // 60_000 + 60_000, for an 80_000 payment: neither side alone is
        // enough, so selection must take from both and a retry must find both
        // free again.
        fund_bip44_account_0(&manager, wallet_id, 0xC1, 60_000).await;
        iw.dashpay()
            .register_contact_account(
                &owner_id,
                &contact_id,
                0,
                test_receiving_xpub(&owner_id, &contact_id),
            )
            .await
            .expect("register receiving account");
        plant_receival_utxo(&manager, wallet_id, owner_id, contact_id, 0xC2, 60_000).await;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let rejecting = with_rejecting_broadcaster(iw);
        let err = rejecting
            .dashpay()
            .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
            .await
            .expect_err("the rejecting broadcaster must fail the send");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcast(_)),
            "the send must reach the broadcast (so inputs were reserved), got: {err:?}"
        );

        // The retry is the assertion: it needs inputs from both accounts, so
        // it can only succeed if the rejection released both reservations.
        let accepting = with_accepting_broadcaster(iw);
        accepting
            .dashpay()
            .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
            .await
            .expect(
                "an immediate retry must reselect every pooled input — a reservation left \
                 on the contact-receiving account strands funds until the TTL backstop",
            );
    }

    /// A definitively rejected broadcast must release the payment address's
    /// reservation AND persist the release — unlike a failed build, the
    /// reservation was already persisted before the broadcast attempt, and
    /// a relaunch on the FFI host reads a stored reservation back as used.
    #[tokio::test]
    async fn send_payment_rejected_broadcast_returns_the_address_to_the_pool() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use key_wallet::account::AccountType;

        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        // Fund the wallet so build + sign succeed and the send reaches the
        // broadcast (and its preceding reservation persist).
        fund_bip44_account_0(&manager, wallet_id, 0xB7, 120_000).await;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        // Clear the store log so the assertions below see only the send's
        // own writes.
        persister.stores.lock().unwrap().clear();

        let iw_send = with_rejecting_broadcaster(iw);
        let err = iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect_err("the rejecting broadcaster must fail the send");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcast(_)),
            "expected the definitive-rejection error, got: {err:?}"
        );

        // In-memory: the address is back in the pool.
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            };
            let account = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get(&key)
                .expect("external account present");
            let pools = account.managed_account_type().address_pools();
            let pool = pools.first().expect("external pool");
            assert_eq!(
                pool.highest_used(),
                None,
                "a rejected broadcast must not leave any address consumed"
            );
        }

        // Persisted: the flip went out before the broadcast, so the revert
        // must have been stored after it — the LAST persisted snapshot of
        // the external account's pool shows no used address.
        let stores = persister.stores.lock().unwrap();
        let last_external_pool_snapshot = stores
            .iter()
            .rev()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .find(|entry| {
                matches!(
                    entry.account_type,
                    AccountType::DashpayExternalAccount { .. }
                )
            })
            .expect("the send must have persisted external-account pool snapshots");
        assert!(
            last_external_pool_snapshot
                .addresses
                .iter()
                .all(|address_info| !address_info.is_used()),
            "the persisted revert must show the address returned to the pool"
        );
        assert!(
            stores
                .iter()
                .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
                .filter(|entry| matches!(
                    entry.account_type,
                    AccountType::DashpayExternalAccount { .. }
                ))
                .count()
                >= 2,
            "both the pre-broadcast reservation and the post-rejection release must persist"
        );
    }

    /// Every `send_payment` contact-pool persist — the reservation before the
    /// broadcast and its settlement after — must run only AFTER the
    /// wallet-manager write guard is released.
    ///
    /// The host persistence callback is synchronous, so holding the manager's
    /// write lock across it would stall every other wallet accessor for the
    /// host write's duration, and a host store that re-entered a manager API
    /// would deadlock the non-reentrant lock. This pins that the contact
    /// pool is persisted AND that the write lock was already released each
    /// time it was — a `try_read` on the shared manager succeeds iff no writer
    /// holds it. Against the pre-fix ordering (store inside the write-guarded
    /// block) the lock-released assertion fails; with the persist deferred
    /// until after the guard drops it holds.
    #[tokio::test]
    async fn send_payment_persists_external_pool_used_flip_after_releasing_lock() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use key_wallet::account::AccountType;

        // Probe persister: on every contact-pool store (a changeset carrying
        // an external account's address pools), records whether the shared
        // wallet-manager write lock was already released — a `try_read`
        // succeeds iff no writer holds it. A `Weak` back-reference avoids a
        // persister <-> manager cycle.
        type ManagerLock = tokio::sync::RwLock<
            key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
        >;
        struct LockProbePersister {
            manager: Mutex<Option<std::sync::Weak<ManagerLock>>>,
            /// `Some(true)`: every external-pool store seen ran with the write
            /// lock released; `Some(false)`: one ran with the lock still held;
            /// `None`: never seen.
            external_pool_store_unlocked: Mutex<Option<bool>>,
        }

        impl PlatformWalletPersistence for LockProbePersister {
            fn store(
                &self,
                _wallet_id: WalletId,
                changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                let carries_external_pool = changeset
                    .account_address_pools
                    .iter()
                    .any(|e| matches!(e.account_type, AccountType::DashpayExternalAccount { .. }));
                if carries_external_pool {
                    let unlocked = self
                        .manager
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|w| w.upgrade())
                        .map(|m| m.try_read().is_ok())
                        .unwrap_or(false);
                    let mut seen = self.external_pool_store_unlocked.lock().unwrap();
                    *seen = Some(seen.unwrap_or(true) && unlocked);
                }
                Ok(())
            }
            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(ClientStartState::default())
            }
        }

        let probe = Arc::new(LockProbePersister {
            manager: Mutex::new(None),
            external_pool_store_unlocked: Mutex::new(None),
        });
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&probe)).await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // Point the probe at the shared manager lock the send will contend on.
        *probe.manager.lock().unwrap() = Some(Arc::downgrade(&iw.wallet_manager));

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&probe) as _),
                )
                .expect("add owner");
        }

        // Build the external account (same faithful precomputed-shared-key
        // path as `send_payment_passes_external_lookup_once_account_built`).
        let shared_key = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let compact = {
            let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
                .expect("mnemonic")
                .to_seed("");
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &owner_id,
                &contact_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
        let contact = bare_identity([0x22; 32]);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external account");

        // Isolate the assertion to the send path: forget any external-pool
        // store the registration round may have made (that one runs under the
        // registration write guard).
        *probe.external_pool_store_unlocked.lock().unwrap() = None;

        // Fund BIP-44 account 0 so the send builds, signs, and broadcasts —
        // reaching the reservation persist, which fires only on the path to
        // broadcast (a funding-build failure returns before it), and the
        // settlement persist after it.
        fund_bip44_account_0(&manager, wallet_id, 0xA1, 100_000).await;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let iw_send = with_accepting_broadcaster(iw);
        iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect("funded + signable send must succeed through the accepting broadcaster");

        // The contact pool was persisted (Some(_)) AND every store ran after
        // the write guard was released (Some(true)). Some(false) means one
        // ran under the held write guard; None means none was persisted.
        let observed = *probe.external_pool_store_unlocked.lock().unwrap();
        assert_eq!(
            observed,
            Some(true),
            "send_payment must persist the external-account pool AFTER \
             releasing the wallet-manager write lock (observed: {observed:?})"
        );
    }

    /// Broadcaster stub that accepts every transaction, so a send-path test
    /// can reach `send_payment`'s return value. The production `identity()`
    /// pins [`SpvBroadcaster`], whose runtime is never started in tests
    /// (`broadcast` returns `Rejected { "SPV client not started" }`); the
    /// `IdentityWallet<B>` broadcaster generic is the sanctioned injection
    /// seam, exercised here with the same-crate `pub(crate)` fields. The
    /// build + sign + fee computation all run for real — only the network
    /// transport is stubbed.
    struct AcceptingBroadcaster;

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for AcceptingBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            Ok(transaction.txid())
        }
    }

    /// THE CONTACT-PAYMENT BUILD'S OWN FENCE.
    ///
    /// The build's conflict check stops it from CONSUMING an input another
    /// dispatch has fenced. Without a fence on the selection it has just made,
    /// the stretch after the manager write guard drops — the durability store
    /// and `broadcaster.broadcast(&tx)` — would run with no pin at all. This
    /// test drives the resulting race end to end:
    ///
    /// 1. A contact payment builds, signs, releases the guard, and SUSPENDS
    ///    inside the broadcaster before submission.
    /// 2. Catch-up advances the wallet's height far past key-wallet's 24-block
    ///    reservation TTL, so the parked build's reservation is swept and its
    ///    input is selectable again.
    /// 3. A competing contact payment builds. There is exactly one spendable
    ///    UTXO, so it selects the same input the parked transaction already
    ///    spends.
    ///
    /// Without the build's own fence step 3 would SUCCEED — it would find no
    /// fence (the parked build installed none), pass its own conflict check,
    /// and return a second signed transaction against the same input, which
    /// the resuming original then races on the wire. It must be refused.
    #[tokio::test]
    async fn a_suspended_contact_payment_fences_its_inputs_against_a_competing_build() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        // ONE spendable UTXO, so the competing build can only select the very
        // outpoint the parked transaction already spends.
        fund_bip44_account_0(&manager, wallet_id, 0xD1, 1_000_000).await;
        let funded = dashcore::OutPoint {
            txid: dashcore::Txid::from_slice(&[0xD1; 32]).expect("txid"),
            vout: 0,
        };

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let stamped = synced_height(&manager, wallet_id).await;
        let entered = Arc::new(tokio::sync::Barrier::new(2));
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let gated = with_gated_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));
        let accepting = with_accepting_broadcaster(iw);

        let parked = async {
            gated
                .dashpay()
                .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
                .await
        };

        let competitor = async {
            // Parked inside `broadcast`: signed, guard dropped, nothing
            // submitted — the exact window the fence has to cover.
            entered.wait().await;

            // Ordinary historical catch-up, well past key-wallet's reservation
            // TTL. The parked build's reservation is swept; nothing but the
            // fence is holding its input now.
            set_synced_height(&manager, wallet_id, stamped + 17_000).await;

            let racing = accepting
                .dashpay()
                .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
                .await;
            release.wait().await;
            racing
        };

        let (sent, racing) = tokio::join!(parked, competitor);

        match racing {
            Err(PlatformWalletError::InputMidBroadcast { outpoint }) => assert_eq!(
                outpoint, funded,
                "the refusal must name the input the parked transaction spends"
            ),
            other => panic!(
                "a competing build must be refused while the original is mid-broadcast — \
                 unfenced, it returned a second signed transaction spending the same \
                 input, got {other:?}"
            ),
        }

        assert!(
            sent.is_ok(),
            "the parked payment itself must complete normally, got {sent:?}"
        );
    }

    /// THE FENCE MUST OUTLIVE THE REJECTED-BROADCAST RESERVATION CLEANUP.
    ///
    /// If the definitive-rejection arm dropped the fence FIRST and only then
    /// awaited `release_reservation_after_rejected_broadcast`, there would be
    /// a window: that cleanup is token-less on this path, so it performs an
    /// UNCONDITIONAL `release_reservation`, and it can only run after
    /// re-acquiring the wallet-manager read lock — an await. In that window
    /// the input is neither fenced nor (once catch-up has swept it) reserved,
    /// so a build already queued on the manager write lock could reserve it,
    /// pass the now-absent conflict check, and drop the lock with an external
    /// signer still pending. The unconditional cleanup would then delete THAT
    /// build's newer reservation, leaving the outpoint free for a second
    /// finalization to reserve and sign — two fresh conflicting handles over
    /// one input.
    ///
    /// The invariant that closes it: the fence stays up THROUGH the cleanup and
    /// comes down only after it. A queued build that runs first then meets a
    /// live fence and rolls back its own selection instead.
    ///
    /// Driven here by holding the wallet-manager WRITE lock across the
    /// broadcaster's rejection. The cleanup needs the READ lock, so it cannot
    /// complete while the test holds the write side — which makes the assertion
    /// an invariant rather than a race: the fence CANNOT be gone at this
    /// observation point, because the only code that releases it runs after a
    /// cleanup that is provably still blocked. A release that ran synchronously
    /// the instant `broadcast` returned would already have taken it down.
    #[tokio::test]
    async fn the_contact_send_fence_outlives_its_rejected_broadcast_reservation_cleanup() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        fund_bip44_account_0(&manager, wallet_id, 0xD2, 1_000_000).await;
        let funded = dashcore::OutPoint {
            txid: dashcore::Txid::from_slice(&[0xD2; 32]).expect("txid"),
            vout: 0,
        };

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let entered = Arc::new(tokio::sync::Barrier::new(2));
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let gated =
            with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));

        let parked = async {
            gated
                .dashpay()
                .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
                .await
        };

        let observer = async {
            // Signed, build guard dropped, parked inside `broadcast`.
            entered.wait().await;

            // Take the manager WRITE lock and keep it: the rejection cleanup
            // below wants the READ lock, so it is pinned outside this hold.
            let held = iw.wallet_manager.write().await;

            // Let the broadcaster return `Rejected`. The send now runs its
            // rejection arm; the cleanup blocks on the read lock.
            release.wait().await;
            for _ in 0..256 {
                tokio::task::yield_now().await;
            }

            let observed = wallet_arc.generation().in_broadcast_fence_state(&funded);
            drop(held);
            observed
        };

        let (sent, observed) = tokio::join!(parked, observer);

        assert!(
            observed.is_some(),
            "the contact-send fence must still stand while the rejected \
             broadcast's reservation cleanup is pending — it was already \
             released (observed: {observed:?})"
        );

        assert!(
            sent.is_err(),
            "a definitively rejected send must surface an error, got {sent:?}"
        );

        // …and once the cleanup HAS run, the fence comes down: a definitive
        // rejection is provable evidence nothing reached the wire, so the
        // input must be immediately reselectable.
        assert_eq!(
            wallet_arc.generation().in_broadcast_fence_state(&funded),
            None,
            "after the cleanup completes the rejected send must free its fence"
        );
    }

    /// CANCELLATION DURING THE REJECTED-BROADCAST CLEANUP MUST NOT LEAVE A
    /// PERMANENT FENCE.
    ///
    /// After `broadcast()` definitively returns `Rejected`, the send awaits
    /// the token-less reservation cleanup under the still-raised fence (the
    /// ordering proven by the sibling test above). Were the pin to carry its
    /// DEFAULT pending-on-drop verdict through that await, cancelling the send
    /// future while the cleanup waits on the manager lock would drop the pin
    /// as `Pending`: a pending-spend fence over the inputs of a transaction
    /// PROVEN never sent. No spend of it can ever be observed, and the pending
    /// phase has no deadline by design, so the outpoint would stay fenced for
    /// the manager's lifetime.
    ///
    /// The rejection verdict is therefore recorded on the pin synchronously,
    /// before the cleanup's first await gives cancellation its first
    /// opportunity, so a drop ANYWHERE afterwards settles the fence as
    /// released.
    ///
    /// The test drives the send future by hand (noop waker) so every step is
    /// deterministic: park it inside the broadcaster, pin the cleanup behind
    /// a held manager WRITE lock, poll the rejection through to the cleanup
    /// await, then DROP the future there — the cancellation described above
    /// — and require the outpoint to be left unfenced.
    #[tokio::test]
    async fn cancelling_the_rejected_broadcast_cleanup_leaves_no_fence() {
        use std::task::{Context, Poll, Waker};

        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        /// One manual poll of `future` with a waker that wakes nothing — the
        /// test itself decides when to poll again, which is what makes the
        /// interleaving deterministic rather than scheduled.
        fn poll_now<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
        }

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        fund_bip44_account_0(&manager, wallet_id, 0xD3, 1_000_000).await;
        let funded = dashcore::OutPoint {
            txid: dashcore::Txid::from_slice(&[0xD3; 32]).expect("txid"),
            vout: 0,
        };

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let entered = Arc::new(tokio::sync::Barrier::new(2));
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let gated =
            with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));

        let dashpay = gated.dashpay();
        // Box the future so dropping the binding genuinely drops — cancels —
        // the send itself (`tokio::pin!` would leave the future alive on the
        // stack behind the dropped `Pin` reference).
        let mut send = Box::pin(dashpay.send_payment(
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        ));

        // 1. Drive the send until it parks inside the broadcaster: built,
        //    signed, fence pinned, build guard released.
        assert!(
            poll_now(send.as_mut()).is_pending(),
            "the send must park inside the gated broadcaster"
        );
        entered.wait().await;

        // 2. Take the manager WRITE lock and keep it: the rejection cleanup
        //    below needs the READ side, so it cannot complete while this is
        //    held — the await cancellation will strike inside.
        let held = iw.wallet_manager.write().await;

        // 3. Let the broadcaster's rejection through, and drive the send into
        //    its rejection arm until it parks on the cleanup's manager-lock
        //    acquisition.
        assert!(
            poll_now(send.as_mut()).is_pending(),
            "the send must reach the release barrier"
        );
        release.wait().await;
        assert!(
            poll_now(send.as_mut()).is_pending(),
            "the rejected send must park on its reservation cleanup, which is \
             pinned behind the held write lock"
        );

        // Sanity: rejection established, cleanup pending, fence still raised
        // by the live pin — the exact state the finding starts from.
        assert_eq!(
            wallet_arc.generation().in_broadcast_fence_state(&funded),
            Some((1, false, false)),
            "the dispatching pin must still hold the input while the cleanup waits"
        );

        // 4. CANCELLATION: drop the send future mid-cleanup-await.
        drop(send);
        drop(held);

        // The rejection was established before the cleanup began, so the
        // cancelled cleanup must not settle the fence as a pending spend —
        // nothing was sent, so nothing could ever be observed spent to clear
        // it. The outpoint must be left unfenced.
        assert_eq!(
            wallet_arc.generation().in_broadcast_fence_state(&funded),
            None,
            "cancelling the known-rejected cleanup must not leave a \
             non-expiring pending-spend fence on an input that was never sent"
        );
    }

    /// [`GatedBroadcaster`], but the transport definitively REJECTS after the
    /// park — the shape the rejection-arm ordering test needs.
    struct GatedRejectingBroadcaster {
        entered: Arc<tokio::sync::Barrier>,
        release: Arc<tokio::sync::Barrier>,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for GatedRejectingBroadcaster {
        async fn broadcast(
            &self,
            _transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            self.entered.wait().await;
            self.release.wait().await;
            Err(crate::broadcaster::BroadcastError::Rejected {
                reason: "test rejection".to_string(),
            })
        }
    }

    fn with_gated_rejecting_broadcaster(
        real: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        entered: Arc<tokio::sync::Barrier>,
        release: Arc<tokio::sync::Barrier>,
    ) -> crate::wallet::identity::IdentityWallet<GatedRejectingBroadcaster> {
        crate::wallet::identity::IdentityWallet {
            sdk: Arc::clone(&real.sdk),
            wallet_manager: Arc::clone(&real.wallet_manager),
            wallet_id: real.wallet_id,
            asset_locks: Arc::clone(&real.asset_locks),
            persister: real.persister.clone(),
            sync_fault: Arc::clone(&real.sync_fault),
            durable_cursors: Arc::clone(&real.durable_cursors),
            generation: Arc::clone(&real.generation),
            broadcaster: Arc::new(GatedRejectingBroadcaster { entered, release }),
            sdk_writer: Arc::clone(&real.sdk_writer),
            document_erase_gate: Arc::clone(&real.document_erase_gate),
            dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
            dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: real.contact_shielded_addresses.clone(),
        }
    }

    /// Broadcaster stub that PARKS inside `broadcast` — the production
    /// suspension the in-broadcast fence exists to cover. It signals `entered`
    /// once it has the transaction (guard already dropped, nothing submitted)
    /// and waits on `release` before returning.
    struct GatedBroadcaster {
        entered: Arc<tokio::sync::Barrier>,
        release: Arc<tokio::sync::Barrier>,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for GatedBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            self.entered.wait().await;
            self.release.wait().await;
            Ok(transaction.txid())
        }
    }

    fn with_gated_broadcaster(
        real: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        entered: Arc<tokio::sync::Barrier>,
        release: Arc<tokio::sync::Barrier>,
    ) -> crate::wallet::identity::IdentityWallet<GatedBroadcaster> {
        crate::wallet::identity::IdentityWallet {
            sdk: Arc::clone(&real.sdk),
            wallet_manager: Arc::clone(&real.wallet_manager),
            wallet_id: real.wallet_id,
            asset_locks: Arc::clone(&real.asset_locks),
            persister: real.persister.clone(),
            sync_fault: Arc::clone(&real.sync_fault),
            durable_cursors: Arc::clone(&real.durable_cursors),
            generation: Arc::clone(&real.generation),
            broadcaster: Arc::new(GatedBroadcaster { entered, release }),
            sdk_writer: Arc::clone(&real.sdk_writer),
            document_erase_gate: Arc::clone(&real.document_erase_gate),
            dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
            dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: real.contact_shielded_addresses.clone(),
        }
    }

    /// Re-specialize a live `IdentityWallet<SpvBroadcaster>` onto the
    /// accepting broadcaster, sharing every other Arc (wallet manager, SDK,
    /// asset locks, persister, sdk_writer) so the two handles operate on the
    /// same wallet state.
    fn with_accepting_broadcaster(
        real: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
    ) -> crate::wallet::identity::IdentityWallet<AcceptingBroadcaster> {
        with_identity_broadcaster(real, AcceptingBroadcaster)
    }

    /// Broadcaster stub that definitively rejects every transaction, for the
    /// rejected-broadcast cleanup paths. Build + sign run for real; only the
    /// network says no.
    struct RejectingBroadcaster;

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for RejectingBroadcaster {
        async fn broadcast(
            &self,
            _transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            Err(crate::broadcaster::BroadcastError::Rejected {
                reason: "test rejection".to_string(),
            })
        }
    }

    /// [`with_accepting_broadcaster`], but the transport definitively
    /// rejects.
    fn with_rejecting_broadcaster(
        real: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
    ) -> crate::wallet::identity::IdentityWallet<RejectingBroadcaster> {
        with_identity_broadcaster(real, RejectingBroadcaster)
    }

    /// `real` with `broadcaster` in place of its own.
    fn with_identity_broadcaster<B: crate::broadcaster::TransactionBroadcaster>(
        real: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        broadcaster: B,
    ) -> crate::wallet::identity::IdentityWallet<B> {
        crate::wallet::identity::IdentityWallet {
            sdk: Arc::clone(&real.sdk),
            wallet_manager: Arc::clone(&real.wallet_manager),
            wallet_id: real.wallet_id,
            asset_locks: Arc::clone(&real.asset_locks),
            persister: real.persister.clone(),
            sync_fault: Arc::clone(&real.sync_fault),
            durable_cursors: Arc::clone(&real.durable_cursors),
            generation: Arc::clone(&real.generation),
            broadcaster: Arc::new(broadcaster),
            sdk_writer: Arc::clone(&real.sdk_writer),
            document_erase_gate: Arc::clone(&real.document_erase_gate),
            dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
            dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: real.contact_shielded_addresses.clone(),
        }
    }

    /// Plant a single spendable UTXO of `value_duffs` on BIP-44 account 0's
    /// first pool address (a real derived address, so its derivation path is
    /// resolvable and [`SeedSigner`] can sign the funding input).
    async fn fund_bip44_account_0<P: PlatformWalletPersistence + 'static>(
        manager: &Arc<PlatformWalletManager<P>>,
        wallet_id: WalletId,
        txid_byte: u8,
        value_duffs: u64,
    ) {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet registered");
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("BIP-44 managed account 0");
        let address_info = account
            .managed_account_type()
            .address_pools()
            .first()
            .expect("BIP-44 account has an address pool")
            .addresses()
            .values()
            .next()
            .expect("pool has at least one derived address")
            .clone();
        let txid = dashcore::Txid::from_slice(&[txid_byte; 32]).expect("txid");
        let outpoint = dashcore::OutPoint { txid, vout: 0 };
        account.utxos.insert(
            outpoint,
            key_wallet::Utxo {
                outpoint,
                txout: dashcore::TxOut {
                    value: value_duffs,
                    script_pubkey: address_info.address.script_pubkey(),
                },
                address: address_info.address.clone(),
                height: 100,
                is_coinbase: false,
                is_confirmed: true,
                is_instantlocked: false,
                is_locked: false,
                is_trusted: false,
            },
        );
    }

    /// Create a testnet wallet, add the sender identity, and register the
    /// external contact account for `(owner, contact)` via the faithful
    /// precomputed-shared-key path — the shared setup the two full-send fee
    /// tests build on (mirrors
    /// `send_payment_passes_external_lookup_once_account_built` up to the send).
    async fn register_sender_and_external_account() -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        Arc<RecordingPersister>,
        WalletId,
        Identifier,
        Identifier,
    ) {
        let (manager, persister, wallet_id) = make_wallet().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();

        let owner_id = Identifier::from([0x11; 32]);
        let contact_id = Identifier::from([0x22; 32]);
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(
                    bare_identity([0x11; 32]),
                    0,
                    wallet_id,
                    &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
                )
                .expect("add owner");
        }

        let shared_key = [0x55u8; 32];
        let iv = [0x11u8; 16];
        let compact = {
            let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
                .expect("mnemonic")
                .to_seed("");
            let w = key_wallet::wallet::Wallet::from_seed_bytes(
                *seed,
                Network::Testnet,
                WalletAccountCreationOptions::None,
            )
            .expect("seed wallet");
            crate::wallet::identity::crypto::dip14::derive_contact_xpub(
                &w,
                Network::Testnet,
                0,
                &owner_id,
                &contact_id,
            )
            .expect("derive a valid compact xpub")
            .compact
            .to_bytes()
        };
        let encrypted =
            platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
        let contact = bare_identity([0x22; 32]);
        iw.dashpay()
            .register_external_contact_account(
                &owner_id,
                &contact,
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .expect("register external account");

        (manager, persister, wallet_id, owner_id, contact_id)
    }

    /// A fully-successful `send_payment` whose exact change would be dust
    /// (≤ 546 duffs) must fold that remainder into the reported fee instead
    /// of dropping it silently. With one funded UTXO of `V` and a payment of
    /// `A` engineered so the change is dust, the builder emits a single
    /// output (no change) and the returned fee is `V − A` — the exact
    /// Σ(inputs) − Σ(outputs), strictly larger than the builder's
    /// size-based fee by the dropped dust. Pins the bug this PR fixed.
    #[tokio::test]
    async fn send_payment_reports_exact_fee_folding_dropped_dust_change() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;

        // One UTXO of V = A + 22,900. At 100 duffs/byte the size-based fee
        // for 1 input + 1 output is 19,200 duffs and the coin selector
        // reserves 22,600 (it sizes with a phantom change output); the
        // resulting change (300) is below the 546-duff dust threshold, so the
        // builder drops it and emits ONLY the payment output. The real fee is
        // therefore V − A = 22,900, NOT the 19,200-duff size fee.
        let amount = 50_000u64;
        let funded = amount + 22_900;
        fund_bip44_account_0(&manager, wallet_id, 0xA1, funded).await;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = with_accepting_broadcaster(wallet.identity());

        let (_txid, entry, fee) = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
            .await
            .expect("funded + signable send must succeed through the accepting broadcaster");

        // Exact fee = Σ(selected input values) − Σ(output values). The single
        // funded UTXO is the only input, and because the dust change was
        // dropped the only output is the payment itself, so Σout == amount.
        assert_eq!(
            fee,
            funded - amount,
            "the reported fee must be Σin − Σout, folding the dropped dust \
             change into the fee (V − A)"
        );
        // fee == funded − amount can ONLY hold when Σout == amount, i.e. no
        // change output was emitted: any change output would make Σout larger
        // and the fee strictly smaller. So this equality alone proves the
        // dust-drop.
        assert_eq!(
            entry.amount_duffs, amount,
            "recorded payment amount is the send amount"
        );
    }

    /// A contact payment builds outside `finalize_transaction`, and spends
    /// only final coins as well: over a coin that is neither confirmed nor
    /// InstantSend-locked it is refused as waiting, and it is sent once the
    /// coin is locked.
    #[tokio::test]
    async fn should_report_funds_awaiting_finality_for_a_contact_payment_over_waiting_coins() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let funded = 500_000u64;
        fund_bip44_account_0(&manager, wallet_id, 0xF1, funded).await;

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = with_accepting_broadcaster(wallet.identity());
        let wallet_manager = Arc::clone(&iw.wallet_manager);
        let set_finality = |is_confirmed: bool, is_instantlocked: bool| {
            let wallet_manager = Arc::clone(&wallet_manager);
            async move {
                let mut wm = wallet_manager.write().await;
                let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
                let account = info
                    .core_wallet
                    .accounts
                    .standard_bip44_accounts
                    .get_mut(&ChildIndex::ZERO)
                    .expect("BIP-44 managed account 0");
                for utxo in account.utxos.values_mut() {
                    utxo.is_confirmed = is_confirmed;
                    utxo.is_instantlocked = is_instantlocked;
                }
            }
        };

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        set_finality(false, false).await;
        let err = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect_err("the only coin is not final");
        assert!(
            matches!(
                err,
                PlatformWalletError::CoreFundsAwaitingFinality { waiting } if waiting == funded
            ),
            "expected a waiting refusal naming the coin, got {err:?}"
        );

        set_finality(false, true).await;
        iw.dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect("an InstantSend-locked coin funds the payment");
    }

    /// The control case: when the change clears the dust threshold the
    /// builder DOES emit a change output, and Σ(inputs) − Σ(outputs) then
    /// equals the ordinary size-based fee — the change output absorbs the
    /// remainder, so nothing is folded in. Confirms the fee computation is
    /// not blindly inflating every send.
    #[tokio::test]
    async fn send_payment_reports_size_fee_when_change_is_emitted() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;

        // One UTXO of V = A + 23,600. Change = V − A − size_fee = 23,600 −
        // 22,600 = 1000 > 546, so the builder emits a 1000-duff change output.
        // Σout = A + 1000, so the fee is V − Σout = 22,600 — the size-based fee
        // for a 1-input, 2-output type-3 tx (226 bytes: base 78 + 148 input)
        // at 100 duffs/byte, with NO dust folded in.
        let amount = 50_000u64;
        let funded = amount + 23_600;
        fund_bip44_account_0(&manager, wallet_id, 0xB2, funded).await;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = with_accepting_broadcaster(wallet.identity());

        let (_txid, _entry, fee) = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
            .await
            .expect("funded + signable send must succeed through the accepting broadcaster");

        // The change output absorbed the remainder: the fee is the plain
        // size-based fee, NOT the full V − A.
        assert!(
            fee < funded - amount,
            "with a change output emitted the fee must be smaller than V − A \
             (the change absorbs the remainder), got fee={fee}, V−A={}",
            funded - amount
        );
        assert_eq!(
            fee, 22_600,
            "Σin − Σout equals the size-based fee for a 1-input, 2-output \
             type-3 tx at 100 duffs/byte when change is emitted"
        );
    }

    // -----------------------------------------------------------------------
    // Prepared (two-step) contact payments
    // -----------------------------------------------------------------------

    /// The same wallet's core handle, re-specialized onto a test broadcaster:
    /// shares the manager and the generation, so the age guard and the
    /// in-broadcast fence see the real wallet.
    fn core_with<Bc: crate::broadcaster::TransactionBroadcaster>(
        real: &crate::CoreWallet<crate::broadcaster::SpvBroadcaster>,
        broadcaster: Bc,
    ) -> crate::CoreWallet<Bc> {
        crate::CoreWallet::new(
            Arc::clone(&real.sdk),
            Arc::clone(&real.wallet_manager),
            real.wallet_id,
            Arc::new(broadcaster),
            Arc::clone(real.generation()),
        )
    }

    fn test_signer_and_provider() -> (
        SeedSigner,
        crate::wallet::identity::network::contact_requests::SeedCryptoProvider,
    ) {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        (
            SeedSigner::new(*seed, Network::Testnet),
            crate::wallet::identity::network::contact_requests::SeedCryptoProvider::from_seed(
                *seed,
                Network::Testnet,
            ),
        )
    }

    async fn external_used_indices<P: PlatformWalletPersistence + 'static>(
        manager: &Arc<PlatformWalletManager<P>>,
        wallet_id: WalletId,
        owner_id: Identifier,
        contact_id: Identifier,
    ) -> Vec<u32> {
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let wm = wallet.identity().wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            })
            .expect("external account present");
        let pools = account.managed_account_type().address_pools();
        let mut used: Vec<u32> = pools
            .first()
            .expect("external pool")
            .addresses()
            .values()
            .filter(|info| info.is_used())
            .map(|info| info.index)
            .collect();
        used.sort_unstable();
        used
    }

    fn persisted_external_pool_snapshots(persister: &RecordingPersister) -> usize {
        persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .filter(|entry| {
                matches!(
                    entry.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .count()
    }

    /// The script the payment output of `tx` pays — found by its amount, since
    /// the builder does not keep the payment output first.
    fn payment_script(tx: &dashcore::Transaction, amount_duffs: u64) -> dashcore::ScriptBuf {
        let mut paying = tx
            .output
            .iter()
            .filter(|output| output.value == amount_duffs);
        let output = paying.next().expect("the payment output");
        assert!(paying.next().is_none(), "the amount picks one output");
        output.script_pubkey.clone()
    }

    /// Broadcaster stub whose outcome is unknown: the transaction may have
    /// reached the network.
    struct MaybeSentBroadcaster;

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for MaybeSentBroadcaster {
        async fn broadcast(
            &self,
            _transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            Err(crate::broadcaster::BroadcastError::MaybeSent {
                reason: "test timeout".to_string(),
            })
        }
    }

    /// Let the wallet observe, chain-locked, a payment to `address` made from
    /// coins it does not hold — another device on the same seed paying the
    /// contact — through key-wallet's own transaction checking. Then drop the
    /// account's records, as the ChainLock eviction does without
    /// `keep-finalized-transactions`, so only the address state is left as
    /// evidence of the payment.
    async fn observe_foreign_payment_then_evict<P: PlatformWalletPersistence + 'static>(
        manager: &Arc<PlatformWalletManager<P>>,
        wallet_id: WalletId,
        owner_id: Identifier,
        contact_id: Identifier,
        address: &dashcore::Address,
        txid_byte: u8,
    ) {
        use key_wallet::transaction_checking::{
            BlockInfo, TransactionContext, WalletTransactionChecker,
        };

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let mut wm = wallet.identity().wallet_manager.write().await;
        let (core_wallet, info) = wm
            .get_wallet_mut_and_info_mut(&wallet_id)
            .expect("wallet and info");
        let tx = dashcore::Transaction {
            version: 2,
            lock_time: 0,
            input: vec![dashcore::TxIn {
                previous_output: dashcore::OutPoint::new(
                    dashcore::Txid::from_slice(&[txid_byte; 32]).expect("txid"),
                    0,
                ),
                ..Default::default()
            }],
            output: vec![dashcore::TxOut {
                value: 30_000,
                script_pubkey: address.script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let result = info
            .core_wallet
            .check_core_transaction(
                &tx,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    200,
                    dashcore::BlockHash::all_zeros(),
                    1_700_000_000,
                )),
                core_wallet,
                true,
                true,
            )
            .await;
        assert!(
            result.is_relevant,
            "a payment to a contact address is ours to see"
        );
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get_mut(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            })
            .expect("external account");
        account.transactions_mut().clear();
    }

    /// Prepare reports the exact fee before anything is sent and leaves the
    /// address pool alone; the send broadcasts that very transaction, marks
    /// the address used and records the payment.
    #[tokio::test]
    async fn should_send_the_transaction_whose_fee_the_prepared_payment_showed() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xD1, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        persister.stores.lock().unwrap().clear();
        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("a funded wallet prepares the payment");
        let fee = prepared.fee_duffs();
        let prepared_txid = prepared.txid();
        assert!(fee > 0, "a signed transaction pays a fee");
        assert_eq!(prepared.total_duffs(), 50_000 + fee);
        assert_eq!(
            persisted_external_pool_snapshots(&persister),
            0,
            "nothing is persisted while the payment only waits for confirmation"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty(),
            "a prepared payment does not claim its address"
        );

        let (txid, entry, sent_fee) = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect("the accepting broadcaster takes it");
        assert_eq!(txid, prepared_txid, "the shown transaction is the sent one");
        assert_eq!(
            sent_fee, fee,
            "the fee cannot move between confirm and send"
        );
        assert_eq!(entry.amount_duffs, 50_000);
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0]
        );
        assert_eq!(
            persisted_external_pool_snapshots(&persister),
            2,
            "the reservation is stored before the broadcast, the used flag after it"
        );
        let recorded = {
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(&owner_id))
                .map(|identity| identity.dashpay().payments.contains_key(&txid.to_string()))
        };
        assert_eq!(
            recorded,
            Some(true),
            "the payment is recorded on the sender"
        );
    }

    /// Abandoning frees the inputs and persists nothing — neither does a
    /// prepare that cannot be funded — so no backend ever holds a used flag
    /// for an address that was never paid. The next prepare spends the same
    /// coin to the same, never exposed, address.
    #[tokio::test]
    async fn should_free_inputs_and_persist_nothing_when_a_prepared_payment_is_abandoned() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin: while it is reserved nothing else can fund a payment.
        fund_bip44_account_0(&manager, wallet_id, 0xD2, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        persister.stores.lock().unwrap().clear();
        let first = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("first prepare");
        let first_output = payment_script(first.transaction(), 100_000);

        let blocked = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await;
        assert!(
            blocked.is_err(),
            "the only coin is reserved by the waiting payment"
        );

        iw.dashpay().abandon_prepared_payment(first).await;
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        assert_eq!(
            persisted_external_pool_snapshots(&persister),
            0,
            "a preview, a failed prepare and an abandon write no address state"
        );

        let again = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("abandon released the reservation");
        assert_eq!(
            payment_script(again.transaction(), 100_000),
            first_output,
            "the never-broadcast address is handed out again"
        );
        iw.dashpay().abandon_prepared_payment(again).await;
    }

    /// Two payments prepared to one contact at once pay the same address; the
    /// first one sent takes it, and the second is refused with its inputs
    /// released instead of paying that address twice.
    #[tokio::test]
    async fn should_refuse_a_second_payment_prepared_to_the_same_address() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xD6, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        let first = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                30_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("first prepare");
        iw.dashpay()
            .send_prepared_payment(first)
            .await
            .expect("first send");
        // The first payment's change is still unconfirmed and its input is
        // spent, so the second needs a coin of its own.
        fund_bip44_account_0(&manager, wallet_id, 0xD7, 120_000).await;
        let second = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                30_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("second prepare");
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the first send took the first address"
        );

        // A third prepared before the second is sent targets the same address
        // as the second.
        fund_bip44_account_0(&manager, wallet_id, 0xD8, 120_000).await;
        let third = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                30_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("third prepare");
        assert_eq!(
            payment_script(second.transaction(), 30_000),
            payment_script(third.transaction(), 30_000),
            "nothing claims the address before the send"
        );
        iw.dashpay()
            .send_prepared_payment(second)
            .await
            .expect("second send");
        let err = iw
            .dashpay()
            .send_prepared_payment(third)
            .await
            .expect_err("the address the second payment took must not be paid again");
        assert!(
            matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .len(),
            2,
            "the refused payment marked nothing"
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                30_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the refusal released its inputs");
        iw.dashpay().abandon_prepared_payment(retry).await;
    }

    /// Another device on the same seed pays the contact at the waiting
    /// payment's address, and the ChainLock then evicts that record. The
    /// address state key-wallet set when it saw the payment is what is left,
    /// and it is enough: the send is refused, and an abandon leaves the
    /// address used.
    #[tokio::test]
    async fn should_keep_an_address_paid_meanwhile_used_after_its_record_is_evicted() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xD5, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let address_of = |prepared: &crate::PreparedDashPayPayment<AcceptingBroadcaster>| {
            dashcore::Address::from_script(
                &payment_script(prepared.transaction(), 50_000),
                Network::Testnet,
            )
            .expect("a P2PKH payment output")
        };

        // Send refused.
        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let paid = address_of(&prepared);
        observe_foreign_payment_then_evict(&manager, wallet_id, owner_id, contact_id, &paid, 0xE1)
            .await;
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("a second payment to an address already paid must not go out");
        assert!(
            matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0]
        );

        // Abandon leaves it used.
        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the refused send released its inputs");
        let paid_next = address_of(&prepared);
        assert_ne!(paid_next, paid, "the next payment goes to a fresh address");
        observe_foreign_payment_then_evict(
            &manager, wallet_id, owner_id, contact_id, &paid_next, 0xE2,
        )
        .await;
        iw.dashpay().abandon_prepared_payment(prepared).await;
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .len(),
            2,
            "an address paid on-chain is never handed out again"
        );
    }

    /// A resident record pays the waiting payment's address while the pool
    /// still shows it available. The send is refused and marks it used, so
    /// the next prepare moves on instead of being refused the same way.
    #[tokio::test]
    async fn should_refuse_and_mark_an_available_address_a_record_pays() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xDB, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let paid_script = payment_script(prepared.transaction(), 50_000);
        let paid_address = dashcore::Address::from_script(&paid_script, Network::Testnet)
            .expect("a P2PKH payment output");
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let account = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner_id.to_buffer(),
                    friend_identity_id: contact_id.to_buffer(),
                })
                .expect("external account");
            // A record only, the address left available — the state a revert
            // without the record check used to leave behind.
            let record = tx_record_with_outputs(
                key_wallet::transaction_checking::TransactionContext::Mempool,
                vec![(
                    paid_address,
                    30_000,
                    key_wallet::managed_account::transaction_record::OutputRole::Sent,
                )],
            );
            account.transactions_mut().insert(record.txid, record);
        }

        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("an address a record pays must not be paid again");
        assert!(
            matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the refusal records the payment it found"
        );
        let next = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the refusal released its inputs");
        assert_ne!(
            payment_script(next.transaction(), 50_000),
            paid_script,
            "the next payment goes to a fresh address"
        );
        iw.dashpay().abandon_prepared_payment(next).await;
    }

    /// A definitive rejection releases the inputs and returns the address,
    /// persisted; the retry takes the same address.
    #[tokio::test]
    async fn should_return_inputs_and_address_when_a_prepared_payment_is_rejected() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xD3, 120_000).await;
        let (signer, provider) = test_signer_and_provider();

        let rejecting = core_with(wallet_arc.core(), RejectingBroadcaster);
        let prepared = iw
            .dashpay()
            .prepare_payment(
                &rejecting,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let rejected_output = payment_script(prepared.transaction(), 100_000);
        persister.stores.lock().unwrap().clear();
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("the rejecting broadcaster fails the send");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcast(_)),
            "got {err:?}"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty(),
            "nothing reached the network, so the address is free again"
        );
        assert_eq!(
            persisted_external_pool_snapshots(&persister),
            2,
            "the reservation and its release are both persisted"
        );

        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let retry = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the rejection released the only coin");
        assert_eq!(
            payment_script(retry.transaction(), 100_000),
            rejected_output,
            "the retry reuses the address, so failed attempts open no gap"
        );
        iw.dashpay()
            .send_prepared_payment(retry)
            .await
            .expect("the retry goes out");
    }

    /// An ambiguous broadcast keeps both the address and the input fence: the
    /// transaction may be on the network.
    #[tokio::test]
    async fn should_keep_address_and_inputs_when_a_prepared_payment_maybe_sent() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so a second prepare can only succeed by reselecting it.
        fund_bip44_account_0(&manager, wallet_id, 0xD9, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), MaybeSentBroadcaster);

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        persister.stores.lock().unwrap().clear();
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("an unknown outcome is not a success");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcastUnconfirmed(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the address may already be paid"
        );
        assert_eq!(
            persisted_external_pool_snapshots(&persister),
            2,
            "the reservation, then the used flag — no rollback"
        );
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let again = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await;
        assert!(
            matches!(
                again,
                Err(PlatformWalletError::CorePooledInsufficientFunds {
                    available: Some(0),
                    ..
                })
            ),
            "the possibly-sent transaction's only input stays fenced"
        );
    }

    /// A send whose reservation cannot be stored sends nothing, releases its
    /// inputs and returns its address, so the retry pays the same address.
    #[tokio::test]
    async fn should_return_the_address_when_a_prepared_reservation_cannot_be_stored() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xDA, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let first_output = payment_script(prepared.transaction(), 100_000);
        *persister.fail_stores.lock().unwrap() = true;
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("an unstored reservation must not be broadcast");
        *persister.fail_stores.lock().unwrap() = false;
        assert!(
            matches!(err, PlatformWalletError::PersisterStore(_)),
            "got {err:?}"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the failed send released the only coin");
        assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
        iw.dashpay().abandon_prepared_payment(retry).await;
    }

    /// A payment held on the confirmation screen past the reservation age
    /// bound is refused before its address is marked, and gives back its
    /// inputs so the host can prepare it again.
    #[tokio::test]
    async fn should_refuse_a_stale_prepared_payment_before_the_mark() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xD4, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), RejectingBroadcaster);

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        {
            use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let height = info.core_wallet.last_processed_height();
            info.core_wallet.update_last_processed_height(
                height + crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS,
            );
        }
        persister.stores.lock().unwrap().clear();
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("an aged reservation must not be broadcast");
        // The rejecting broadcaster would have answered TransactionBroadcast:
        // StaleReservation proves the send stopped before it.
        assert!(
            matches!(err, PlatformWalletError::StaleReservation),
            "got {err:?}"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        assert_eq!(persisted_external_pool_snapshots(&persister), 0);
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let again = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the refusal released the coin for a fresh prepare");
        iw.dashpay().abandon_prepared_payment(again).await;
    }

    /// Rejects every transaction, after letting the wallet observe — and
    /// evict — another device's payment to the contact address the
    /// transaction pays: the observation lands while the send is in flight.
    struct ForeignPaymentThenRejectBroadcaster {
        manager: Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
        owner_id: Identifier,
        contact_id: Identifier,
        address: dashcore::Address,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for ForeignPaymentThenRejectBroadcaster {
        async fn broadcast(
            &self,
            _transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            observe_foreign_payment_then_evict(
                &self.manager,
                self.wallet_id,
                self.owner_id,
                self.contact_id,
                &self.address,
                0xE3,
            )
            .await;
            Err(crate::broadcaster::BroadcastError::Rejected {
                reason: "test rejection".to_string(),
            })
        }
    }

    /// Accepts every transaction, recording what was durable when it ran: the
    /// flush count and whether the last stored contact pool had the payment's
    /// address reserved.
    struct DurabilityProbeBroadcaster {
        persister: Arc<RecordingPersister>,
        seen: Mutex<Option<(usize, bool)>>,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for DurabilityProbeBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            use key_wallet::managed_account::address_pool::AddressState;

            let flushes = self
                .persister
                .flushes
                .load(std::sync::atomic::Ordering::SeqCst);
            let reserved =
                self.persister
                    .stores
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
                    .find(|entry| {
                        matches!(
                            entry.account_type,
                            key_wallet::account::AccountType::DashpayExternalAccount { .. }
                        )
                    })
                    .is_some_and(|entry| {
                        entry.addresses.iter().any(|info| {
                            matches!(info.state, AddressState::Reserved { .. })
                                && transaction.output.iter().any(|output| {
                                    output.script_pubkey == info.address.script_pubkey()
                                })
                        })
                    });
            *self.seen.lock().unwrap() = Some((flushes, reserved));
            Ok(transaction.txid())
        }
    }

    /// The reservation is stored, and flushed on a backend that buffers,
    /// before the broadcaster runs.
    #[tokio::test]
    async fn should_durably_reserve_a_prepared_payment_before_the_broadcast() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xDC, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        *persister.buffered.lock().unwrap() = true;
        let probe = Arc::new(DurabilityProbeBroadcaster {
            persister: Arc::clone(&persister),
            seen: Mutex::new(None),
        });
        let core = crate::CoreWallet::new(
            Arc::clone(&wallet_arc.core().sdk),
            Arc::clone(&wallet_arc.core().wallet_manager),
            wallet_arc.core().wallet_id,
            Arc::clone(&probe),
            Arc::clone(wallet_arc.core().generation()),
        );

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let flushes_before = persister.flushes.load(std::sync::atomic::Ordering::SeqCst);
        iw.dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect("send");
        let (flushes_at_broadcast, reserved_at_broadcast) =
            probe.seen.lock().unwrap().expect("the broadcaster ran");
        assert!(
            flushes_at_broadcast > flushes_before,
            "a buffering backend is flushed before the network sees the transaction"
        );
        assert!(
            reserved_at_broadcast,
            "the stored pool holds the address reserved when the broadcaster runs"
        );
    }

    /// A reservation that a buffering backend accepts but cannot flush is
    /// not on disk, so nothing is sent and the inputs come back. The error
    /// is the flush's, kind kept: a transient flush is retried with another
    /// flush, which the store-side reissue attestation says nothing about.
    #[tokio::test]
    async fn should_send_nothing_when_a_prepared_reservation_cannot_be_flushed() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xDD, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let probe = Arc::new(DurabilityProbeBroadcaster {
            persister: Arc::clone(&persister),
            seen: Mutex::new(None),
        });
        let core = crate::CoreWallet::new(
            Arc::clone(&wallet_arc.core().sdk),
            Arc::clone(&wallet_arc.core().wallet_manager),
            wallet_arc.core().wallet_id,
            Arc::clone(&probe),
            Arc::clone(wallet_arc.core().generation()),
        );

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let first_output = payment_script(prepared.transaction(), 100_000);
        *persister.buffered.lock().unwrap() = true;
        *persister.fail_flushes.lock().unwrap() = true;
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("an unflushed reservation must not be broadcast");
        *persister.fail_flushes.lock().unwrap() = false;
        assert!(
            matches!(
                &err,
                PlatformWalletError::PersisterFlush(source)
                    if source.kind() == Some(PersistenceErrorKind::Transient)
            ),
            "got {err:?}"
        );
        assert!(
            probe.seen.lock().unwrap().is_none(),
            "the broadcaster never ran"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the failed send released the only coin");
        assert_eq!(
            payment_script(retry.transaction(), 100_000),
            first_output,
            "the failed send gave its address back"
        );
        iw.dashpay().abandon_prepared_payment(retry).await;
    }

    /// A prepared payment's reservation is not on disk when another flush of
    /// the wallet's records took it first and failed for good, though its own
    /// flush then succeeded, over nothing: nothing is sent, the address and
    /// the inputs come back, and the error is a flush whose buffered round
    /// was discarded.
    #[tokio::test]
    async fn should_send_nothing_when_another_flush_dropped_a_prepared_reservation() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xD1, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let probe = Arc::new(DurabilityProbeBroadcaster {
            persister: Arc::clone(&persister),
            seen: Mutex::new(None),
        });
        let core = crate::CoreWallet::new(
            Arc::clone(&wallet_arc.core().sdk),
            Arc::clone(&wallet_arc.core().wallet_manager),
            wallet_arc.core().wallet_id,
            Arc::clone(&probe),
            Arc::clone(wallet_arc.core().generation()),
        );

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let first_output = payment_script(prepared.transaction(), 100_000);
        *persister.buffered.lock().unwrap() = true;
        *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("a reservation another flush dropped must not be broadcast");
        assert!(
            matches!(
                &err,
                PlatformWalletError::PersisterFlush(source)
                    if source.kind() == Some(PersistenceErrorKind::Fatal)
            ),
            "got {err:?}"
        );
        assert!(
            persister.overtaken_by.lock().unwrap().is_none(),
            "a flush was overtaken"
        );
        assert!(
            probe.seen.lock().unwrap().is_none(),
            "the broadcaster never ran"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the failed send released the only coin");
        assert_eq!(
            payment_script(retry.transaction(), 100_000),
            first_output,
            "the address was released, so the retry pays it"
        );
        iw.dashpay()
            .send_prepared_payment(retry)
            .await
            .expect("the retry's reservation is durable");
        assert!(
            probe
                .seen
                .lock()
                .unwrap()
                .is_some_and(|(_, reserved)| reserved),
            "the retry reached the network with its reservation stored"
        );
    }

    /// A prepared payment's reservation is not on disk either while another
    /// flush of the wallet's records holds it, one that then fails
    /// transiently and puts it back: nothing is sent, the address and the
    /// inputs come back, and the error is a flush to be tried again, not a
    /// lost round.
    #[tokio::test]
    async fn should_send_nothing_when_another_flush_took_a_prepared_reservation_and_put_it_back() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xD3, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let probe = Arc::new(DurabilityProbeBroadcaster {
            persister: Arc::clone(&persister),
            seen: Mutex::new(None),
        });
        let core = crate::CoreWallet::new(
            Arc::clone(&wallet_arc.core().sdk),
            Arc::clone(&wallet_arc.core().wallet_manager),
            wallet_arc.core().wallet_id,
            Arc::clone(&probe),
            Arc::clone(wallet_arc.core().generation()),
        );

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        *persister.buffered.lock().unwrap() = true;
        persister
            .overtaking_puts_back
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("a reservation another flush holds must not be broadcast");
        assert!(
            matches!(
                &err,
                PlatformWalletError::PersisterFlush(source)
                    if source.kind() == Some(PersistenceErrorKind::Transient)
            ),
            "got {err:?}"
        );
        assert!(
            persister.overtaken_by.lock().unwrap().is_none(),
            "a flush was overtaken"
        );
        assert!(
            probe.seen.lock().unwrap().is_none(),
            "the broadcaster never ran"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the failed send released the only coin");
        iw.dashpay()
            .send_prepared_payment(retry)
            .await
            .expect("the retry's reservation is durable");
        assert!(
            probe
                .seen
                .lock()
                .unwrap()
                .is_some_and(|(_, reserved)| reserved),
            "the retry reached the network with its reservation stored"
        );
    }

    /// A direct send's reservation is not on disk when another flush of the
    /// wallet's records took it first and failed for good, though its own
    /// flush then succeeded, over nothing: nothing is sent, and the address
    /// and the inputs come back for the retry.
    #[tokio::test]
    async fn should_send_nothing_when_another_flush_dropped_a_send_s_reservation() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xD2, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let sending = with_identity_broadcaster(
            iw,
            DurabilityProbeBroadcaster {
                persister: Arc::clone(&persister),
                seen: Mutex::new(None),
            },
        );
        *persister.buffered.lock().unwrap() = true;
        *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
        let err = sending
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect_err("a reservation another flush dropped must not be broadcast");
        assert!(
            matches!(
                &err,
                PlatformWalletError::PersisterFlush(source)
                    if source.kind() == Some(PersistenceErrorKind::Fatal)
            ),
            "got {err:?}"
        );
        assert!(
            persister.overtaken_by.lock().unwrap().is_none(),
            "a flush was overtaken"
        );
        assert!(
            sending.broadcaster.seen.lock().unwrap().is_none(),
            "the broadcaster never ran"
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        sending
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect("the failed send released the only coin");
        assert!(
            sending
                .broadcaster
                .seen
                .lock()
                .unwrap()
                .is_some_and(|(_, reserved)| reserved),
            "the retry reached the network with its reservation stored"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the address was released, so the retry pays it"
        );
    }

    /// Broadcaster that, while it holds the transaction, checks whether a
    /// teardown of the funding generation could start, then accepts it.
    struct TeardownProbeBroadcaster {
        generation: Arc<crate::wallet::core::WalletGeneration>,
        teardown_blocked: Arc<Mutex<Option<bool>>>,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for TeardownProbeBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            let blocked = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                self.generation.teardown_guard(),
            )
            .await
            .is_err();
            *self.teardown_blocked.lock().unwrap() = Some(blocked);
            Ok(transaction.txid())
        }
    }

    /// The native send holds the generation's lifecycle gate through the
    /// broadcast, so a wallet removal cannot complete while its payment is on
    /// the way to the network — without relying on a host wrapper to take it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_hold_the_lifecycle_gate_through_a_prepared_broadcast() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xDE, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let teardown_blocked = Arc::new(Mutex::new(None));
        let core = core_with(
            wallet_arc.core(),
            TeardownProbeBroadcaster {
                generation: Arc::clone(wallet_arc.core().generation()),
                teardown_blocked: Arc::clone(&teardown_blocked),
            },
        );

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        iw.dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect("send");
        assert_eq!(
            *teardown_blocked.lock().unwrap(),
            Some(true),
            "a teardown could start while the payment was being broadcast"
        );
    }

    /// A payment whose wallet was removed after it was prepared is refused
    /// by the liveness check as `WalletRemovedBeforeSend` — the error hosts
    /// read as "nothing was sent" — and never reaches the broadcaster.
    #[tokio::test]
    async fn should_refuse_a_removed_wallets_prepared_payment_before_the_network() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        fund_bip44_account_0(&manager, wallet_id, 0xDF, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        // Rejecting, so a send that reached the broadcaster would surface as
        // `TransactionBroadcast` rather than the refusal.
        let core = core_with(wallet_arc.core(), RejectingBroadcaster);
        let prepared = wallet_arc
            .identity()
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");

        manager.remove_wallet(&wallet_id).await.expect("remove");
        let err = wallet_arc
            .identity()
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("a removed wallet's payment is not sent");
        assert!(
            matches!(err, PlatformWalletError::WalletRemovedBeforeSend(_)),
            "got {err:?}"
        );
    }

    /// A prepared send parked inside the host store of its reservation holds
    /// the contact-payment gate, so a competing reservation for the same
    /// contact cannot store its snapshot first and then be overwritten by
    /// the older one. Removing the gate from `send_prepared_payment` lets the
    /// competing reservation complete while the send is parked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_not_persist_a_reserved_payout_address_ahead_of_a_paused_prepared_send() {
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        let persister = Arc::new(PausingPoolPersister::new());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = Identifier::from([0xAE; 32]);
        let contact = Identifier::from([0xBE; 32]);
        install_external_account(&manager, wallet_id, owner, contact).await;
        fund_bip44_account_0(&manager, wallet_id, 0xE0, 120_000).await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet.core(), AcceptingBroadcaster);
        let prepared = wallet
            .identity()
            .dashpay()
            .prepare_payment(&core, &owner, &contact, 50_000, None, &signer, &provider)
            .await
            .expect("prepare");
        assert!(
            persister.external_pool_snapshots().is_empty(),
            "prepare stores no pool"
        );

        let sending = Arc::clone(&wallet);
        let mut send = tokio::spawn(async move {
            sending
                .identity()
                .dashpay()
                .send_prepared_payment(prepared)
                .await
        });
        let entered = Arc::clone(&persister);
        assert!(
            tokio::task::spawn_blocking(move || PausingPoolPersister::wait_for(&entered.entered))
                .await
                .unwrap(),
            "the send never reached the host store of its reservation"
        );

        let reserving = Arc::clone(&wallet);
        let mut reserve = tokio::spawn(async move {
            let provider = SeedCryptoProvider::from_seed(
                *Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed(""),
                Network::Testnet,
            );
            reserving
                .identity()
                .dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await
        });
        let raced = tokio::time::timeout(std::time::Duration::from_millis(500), &mut reserve).await;
        let leaked = persister.external_pool_snapshots();
        // Unpark before asserting, so a failure reports instead of wedging
        // runtime shutdown on the parked worker.
        PausingPoolPersister::signal(&persister.release);
        assert!(
            raced.is_err(),
            "a competing reservation completed while the send's reservation store was \
             parked: {raced:?}"
        );
        assert!(
            leaked.is_empty(),
            "nothing may reach the host while the reservation store is parked"
        );

        (&mut send).await.unwrap().expect("send");
        let reserved = reserve.await.unwrap().expect("reserve");
        let snapshots = persister.external_pool_snapshots();
        let taken = |snapshot: &[key_wallet::AddressInfo]| {
            snapshot
                .iter()
                .filter(|info| !info.is_available())
                .map(|info| info.address.clone())
                .collect::<Vec<_>>()
        };
        let last = taken(snapshots.last().expect("snapshots"));
        assert_eq!(
            last.len(),
            2,
            "both payments' addresses persist as taken: {last:?}"
        );
        assert!(last.contains(&reserved));
    }

    /// Another device pays the contact at this payment's address while the
    /// send is in flight, and the ChainLock evicts that record before the
    /// network rejects this send. Releasing the reservation must not erase
    /// the observed payment: the address stays used.
    #[tokio::test]
    async fn should_keep_an_address_paid_during_a_prepared_send_after_a_rejection() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xDD, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);

        // Learn the address the payment will take, then prepare it for real
        // on a core whose broadcaster stages the foreign payment.
        let probe = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("probe prepare");
        let address = dashcore::Address::from_script(
            &payment_script(probe.transaction(), 50_000),
            Network::Testnet,
        )
        .expect("a P2PKH payment output");
        iw.dashpay().abandon_prepared_payment(probe).await;

        let racing = core_with(
            wallet_arc.core(),
            ForeignPaymentThenRejectBroadcaster {
                manager: Arc::clone(&manager),
                wallet_id,
                owner_id,
                contact_id,
                address: address.clone(),
            },
        );
        let prepared = iw
            .dashpay()
            .prepare_payment(
                &racing,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("the broadcaster rejects");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcast(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the release only drops the claim; the observed payment keeps the address used"
        );
        // The observation stores no contact pool, so settle must: the last
        // stored snapshot shows the address used.
        let stored_used = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .rev()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .find(|entry| {
                matches!(
                    entry.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .is_some_and(|entry| {
                entry.addresses.iter().any(|info| {
                    info.address.script_pubkey() == address.script_pubkey() && info.is_used()
                })
            });
        assert!(stored_used, "the observed payment's used flag reaches disk");
        let next = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the rejection released the inputs");
        assert_ne!(
            payment_script(next.transaction(), 50_000),
            address.script_pubkey(),
            "the paid address is not handed out again"
        );
        iw.dashpay().abandon_prepared_payment(next).await;
    }

    /// The single-shot send takes the address the same way: reserved across
    /// the broadcast, so a rejection releases only the reservation. A payment
    /// another device made there meanwhile, its record evicted by the
    /// ChainLock, keeps the address used — in memory and on disk — and the
    /// next payment goes elsewhere.
    #[tokio::test]
    async fn should_keep_an_address_paid_during_send_payment_after_a_rejection() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xDE, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);

        let address = next_send_address(iw, &accepting, owner_id, contact_id).await;

        let racing = with_identity_broadcaster(
            iw,
            ForeignPaymentThenRejectBroadcaster {
                manager: Arc::clone(&manager),
                wallet_id,
                owner_id,
                contact_id,
                address: address.clone(),
            },
        );
        let err = racing
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect_err("the broadcaster rejects");
        assert!(
            matches!(err, PlatformWalletError::TransactionBroadcast(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the release only drops the reservation; the observed payment keeps the address used"
        );
        let stored_used = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .rev()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .find(|entry| {
                matches!(
                    entry.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .is_some_and(|entry| {
                entry.addresses.iter().any(|info| {
                    info.address.script_pubkey() == address.script_pubkey() && info.is_used()
                })
            });
        assert!(stored_used, "the observed payment's used flag reaches disk");
        let next = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the rejection released the inputs");
        assert_ne!(
            payment_script(next.transaction(), 50_000),
            address.script_pubkey(),
            "the paid address is not handed out again"
        );
        iw.dashpay().abandon_prepared_payment(next).await;
    }

    /// The address `send_payment` would pay, learned from a prepare that is
    /// abandoned at once.
    async fn next_send_address(
        iw: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        core: &crate::wallet::core::CoreWallet<AcceptingBroadcaster>,
        owner_id: Identifier,
        contact_id: Identifier,
    ) -> dashcore::Address {
        let (signer, provider) = test_signer_and_provider();
        let probe = iw
            .dashpay()
            .prepare_payment(
                core,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("probe prepare");
        let address = dashcore::Address::from_script(
            &payment_script(probe.transaction(), 50_000),
            Network::Testnet,
        )
        .expect("a P2PKH payment output");
        iw.dashpay().abandon_prepared_payment(probe).await;
        address
    }

    /// Make resident a mempool record paying `paid` on the contact's external
    /// account, leaving the address available — another device's payment the
    /// pool never marked.
    async fn plant_resident_contact_payment(
        iw: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        wallet_id: WalletId,
        owner_id: Identifier,
        contact_id: Identifier,
        paid: &dashcore::Address,
    ) {
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get_mut(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            })
            .expect("external account");
        let record = tx_record_with_outputs(
            key_wallet::transaction_checking::TransactionContext::Mempool,
            vec![(
                paid.clone(),
                30_000,
                key_wallet::managed_account::transaction_record::OutputRole::Sent,
            )],
        );
        account.transactions_mut().insert(record.txid, record);
    }

    /// A single-shot send whose reservation cannot be stored sends nothing
    /// and gives back its inputs and its address, so the immediate retry
    /// pays from the same coin to the same address.
    #[tokio::test]
    async fn should_release_inputs_and_address_when_send_payment_cannot_store_its_reservation() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xDF, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let address = next_send_address(iw, &accepting, owner_id, contact_id).await;

        let iw_send = with_accepting_broadcaster(iw);
        *persister.fail_stores.lock().unwrap() = true;
        let err = iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect_err("an unstored reservation must not be broadcast");
        *persister.fail_stores.lock().unwrap() = false;
        assert!(
            matches!(err, PlatformWalletError::PersisterStore(_)),
            "got {err:?}"
        );
        assert_eq!(
            next_send_address(iw, &accepting, owner_id, contact_id).await,
            address,
            "the address is released"
        );

        iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
            .expect("the failed send released the only coin");
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the retry paid the same address"
        );
    }

    /// An address a resident record pays while the pool still shows it
    /// available — another device on the same seed paid the contact there —
    /// is marked used and skipped, not paid a second time.
    #[tokio::test]
    async fn should_skip_an_available_address_a_record_pays_in_send_payment() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE0, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

        let iw_send = with_accepting_broadcaster(iw);
        iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect("send");
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0, 1],
            "the paid address is marked used and the payment takes the next one"
        );
    }

    /// A prepare runs the same walk as `send_payment`: an address a resident
    /// record pays is marked used and stored, and the payment takes the next
    /// one, so the confirmation never shows an address the send would refuse.
    #[tokio::test]
    async fn should_skip_an_available_address_a_record_pays_in_prepare_payment() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE4, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
        persister.stores.lock().unwrap().clear();

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        assert_ne!(
            payment_script(prepared.transaction(), 50_000),
            paid.script_pubkey(),
            "the paid address is not put on the confirmation"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the paid address is marked used"
        );
        let stored_used = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .any(|entry| {
                entry.addresses.iter().any(|info| {
                    info.address.script_pubkey() == paid.script_pubkey() && info.is_used()
                })
            });
        assert!(stored_used, "the address found paid reaches disk");
        iw.dashpay().abandon_prepared_payment(prepared).await;
    }

    /// The contact external address at `index`, from the derived pool.
    async fn external_address_at(
        iw: &crate::wallet::identity::IdentityWallet<crate::broadcaster::SpvBroadcaster>,
        wallet_id: WalletId,
        owner_id: Identifier,
        contact_id: Identifier,
        index: u32,
    ) -> dashcore::Address {
        let wm = iw.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            })
            .expect("external account")
            .managed_account_type()
            .address_pools()
            .first()
            .expect("external pool")
            .address_at_index(index)
            .expect("derived index")
    }

    /// Consecutive paid addresses are all marked in one walk, and the
    /// payment takes the first unpaid one after them.
    #[tokio::test]
    async fn should_mark_every_consecutive_paid_address_before_preparing() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE7, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let _ = next_send_address(iw, &accepting, owner_id, contact_id).await;
        for index in [0, 1] {
            let paid = external_address_at(iw, wallet_id, owner_id, contact_id, index).await;
            plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
        }
        let third = external_address_at(iw, wallet_id, owner_id, contact_id, 2).await;

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        assert_eq!(
            payment_script(prepared.transaction(), 50_000),
            third.script_pubkey()
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0, 1]
        );
        iw.dashpay().abandon_prepared_payment(prepared).await;
    }

    /// A paid address past the next available one is not reached by the
    /// walk: the next available address is still unpaid, so it is the one
    /// paid and nothing is marked.
    #[tokio::test]
    async fn should_not_mark_a_paid_address_beyond_the_next_available_one() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE8, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let first = next_send_address(iw, &accepting, owner_id, contact_id).await;
        let second = external_address_at(iw, wallet_id, owner_id, contact_id, 1).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &second).await;

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        assert_eq!(
            payment_script(prepared.transaction(), 50_000),
            first.script_pubkey()
        );
        assert!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id)
                .await
                .is_empty()
        );
        iw.dashpay().abandon_prepared_payment(prepared).await;
    }

    /// A prepare through the core handle of a removed wallet writes nothing
    /// back for it: the found-paid store is gated on the generation.
    #[tokio::test]
    async fn should_refuse_to_prepare_through_a_removed_wallets_core_handle() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE9, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

        manager.remove_wallet(&wallet_id).await.expect("remove");
        persister.stores.lock().unwrap().clear();
        let result = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await;
        assert!(
            result.is_err(),
            "a removed wallet's payment is not prepared"
        );
        let stored_pool = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .any(|(_, changeset)| !changeset.account_address_pools.is_empty());
        assert!(
            !stored_pool,
            "no pool rows are written back for a removed wallet"
        );
    }

    /// The single-shot send holds the generation's lifecycle gate through the
    /// broadcast, as the prepared send does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_hold_the_lifecycle_gate_through_a_send_payment_broadcast() {
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xEA, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let teardown_blocked = Arc::new(Mutex::new(None));
        let iw_send = with_identity_broadcaster(
            iw,
            TeardownProbeBroadcaster {
                generation: Arc::clone(wallet_arc.core().generation()),
                teardown_blocked: Arc::clone(&teardown_blocked),
            },
        );

        iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect("send");
        assert_eq!(
            *teardown_blocked.lock().unwrap(),
            Some(true),
            "a teardown could start while the payment was being broadcast"
        );
    }

    /// An address found paid at prepare that cannot be stored fails the
    /// prepare with the store's error, and nothing is signed or reserved.
    #[tokio::test]
    async fn should_fail_the_prepare_when_an_address_found_paid_cannot_be_stored() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE5, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

        *persister.fail_stores.lock().unwrap() = true;
        let err = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                50_000,
                None,
                &signer,
                &provider,
            )
            .await
            .err()
            .expect("the evidence store fails the prepare");
        assert!(
            matches!(err, PlatformWalletError::PersisterStore(_)),
            "got {err:?}"
        );
        *persister.fail_stores.lock().unwrap() = false;
        // Nothing was reserved: the whole balance can still be prepared.
        let full = iw
            .dashpay()
            .prepare_payment(
                &accepting,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the inputs were never reserved");
        iw.dashpay().abandon_prepared_payment(full).await;
    }

    /// Once the broadcast succeeded, a payment record that cannot be stored
    /// is logged, not returned: an error would read as "not sent" and invite
    /// a second payment.
    #[tokio::test]
    async fn should_return_the_txid_when_send_payment_cannot_store_its_record() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE6, 120_000).await;
        let (signer, provider) = test_signer_and_provider();

        *persister.fail_payment_records.lock().unwrap() = true;
        let (_txid, entry, _fee) = with_accepting_broadcaster(iw)
            .dashpay()
            .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
            .await
            .expect("a broadcast payment is reported sent");
        assert_eq!(entry.amount_duffs, 50_000);
    }

    /// An address found paid is stored used even when the send then fails
    /// before it stores its own reservation — here on insufficient funds —
    /// so a relaunch after the record is evicted does not hand it out again.
    #[tokio::test]
    async fn should_store_an_address_found_paid_even_when_the_send_build_fails() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE1, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
        persister.stores.lock().unwrap().clear();

        let iw_send = with_accepting_broadcaster(iw);
        iw_send
            .dashpay()
            .send_payment(&owner_id, &contact_id, 10_000_000, None, &signer, &provider)
            .await
            .expect_err("more than the wallet holds");
        let stored_used = persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .any(|entry| {
                entry.addresses.iter().any(|info| {
                    info.address.script_pubkey() == paid.script_pubkey() && info.is_used()
                })
            });
        assert!(stored_used, "the address found paid reaches disk");
    }

    /// An address found paid that cannot be stored fails the send with the
    /// store's error, before anything is reserved, even when the send would
    /// have failed anyway on the build.
    #[tokio::test]
    async fn should_report_a_failed_store_of_an_address_found_paid_in_send_payment() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        fund_bip44_account_0(&manager, wallet_id, 0xE3, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
        let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

        *persister.fail_stores.lock().unwrap() = true;
        let err = with_accepting_broadcaster(iw)
            .dashpay()
            .send_payment(&owner_id, &contact_id, 10_000_000, None, &signer, &provider)
            .await
            .expect_err("more than the wallet holds");
        *persister.fail_stores.lock().unwrap() = false;
        assert!(
            matches!(err, PlatformWalletError::PersisterStore(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the mark stays in memory"
        );
    }

    /// A prepared send refused because a record pays its address reports a
    /// failure to store that evidence, not the plain conflict — and still
    /// gives back its inputs and keeps the mark in memory.
    #[tokio::test]
    async fn should_report_a_failed_store_when_a_prepared_payment_is_refused_on_a_paid_address() {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet_arc = manager.get_wallet(&wallet_id).await.expect("wallet");
        let iw = wallet_arc.identity();
        // One coin, so the retry proves the inputs were released.
        fund_bip44_account_0(&manager, wallet_id, 0xE2, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

        let prepared = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("prepare");
        let paid = dashcore::Address::from_script(
            &payment_script(prepared.transaction(), 100_000),
            Network::Testnet,
        )
        .expect("a P2PKH payment output");
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
        *persister.fail_stores.lock().unwrap() = true;
        let err = iw
            .dashpay()
            .send_prepared_payment(prepared)
            .await
            .expect_err("a paid address must not be paid again");
        *persister.fail_stores.lock().unwrap() = false;
        assert!(
            matches!(err, PlatformWalletError::PersisterStore(_)),
            "got {err:?}"
        );
        assert_eq!(
            external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
            vec![0],
            "the mark stays in memory"
        );
        let retry = iw
            .dashpay()
            .prepare_payment(
                &core,
                &owner_id,
                &contact_id,
                100_000,
                None,
                &signer,
                &provider,
            )
            .await
            .expect("the refused send released the only coin");
        iw.dashpay().abandon_prepared_payment(retry).await;
    }

    /// Broadcaster stub that accepts every transaction and keeps a copy, so a
    /// send-path test can read the inputs the build selected.
    struct RecordingBroadcaster {
        sent: Mutex<Vec<dashcore::Transaction>>,
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for RecordingBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
            self.sent
                .lock()
                .expect("recorded transactions")
                .push(transaction.clone());
            Ok(transaction.txid())
        }
    }

    /// A DashPay payment of 1 DASH from a wallet holding a 1,000 DASH
    /// masternode collateral and a 5 DASH coin spends the 5 DASH coin, and a
    /// payment only the collateral could cover is refused. The payment path
    /// selects largest-first, so without the lock the collateral would be the
    /// first coin it takes.
    #[tokio::test]
    async fn should_pay_a_contact_from_the_spare_coin_and_never_the_masternode_collateral() {
        use crate::test_support::{masternode_registration, MASTERNODE_COLLATERAL_DUFFS};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        const DASH: u64 = 100_000_000;
        let (manager, _persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        fund_bip44_account_0(&manager, wallet_id, 0xC0, MASTERNODE_COLLATERAL_DUFFS).await;
        fund_bip44_account_0(&manager, wallet_id, 0xC1, 5 * DASH).await;
        let collateral = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([0xC0; 32]),
            vout: 0,
        };
        let spare = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([0xC1; 32]),
            vout: 0,
        };

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            wm.check_transaction_in_all_wallets(
                &masternode_registration(collateral),
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    101,
                    dashcore::BlockHash::all_zeros(),
                    1_700_000_000,
                )),
                true,
                true,
            )
            .await;
        }

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        let signer = SeedSigner::new(*seed, Network::Testnet);
        let broadcaster = Arc::new(RecordingBroadcaster {
            sent: Mutex::new(Vec::new()),
        });
        let real = wallet.identity();
        let iw = crate::wallet::identity::IdentityWallet {
            sdk: Arc::clone(&real.sdk),
            wallet_manager: Arc::clone(&real.wallet_manager),
            wallet_id: real.wallet_id,
            asset_locks: Arc::clone(&real.asset_locks),
            persister: real.persister.clone(),
            sync_fault: Arc::clone(&real.sync_fault),
            durable_cursors: Arc::clone(&real.durable_cursors),
            generation: Arc::clone(&real.generation),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: real.contact_shielded_addresses.clone(),
            broadcaster: Arc::clone(&broadcaster),
            sdk_writer: Arc::clone(&real.sdk_writer),
            document_erase_gate: Arc::clone(&real.document_erase_gate),
            dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
            dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
        };

        let err = iw
            .dashpay()
            .send_payment(&owner_id, &contact_id, 6 * DASH, None, &signer, &provider)
            .await
            .expect_err("6 DASH needs the collateral");
        assert!(
            matches!(&err, PlatformWalletError::TransactionBuild(reason)
                if reason.to_lowercase().contains("insufficient")),
            "expected a funding shortfall, got {err:?}"
        );

        iw.dashpay()
            .send_payment(&owner_id, &contact_id, DASH, None, &signer, &provider)
            .await
            .expect("the spare coin covers 1 DASH");
        let sent = broadcaster.sent.lock().expect("recorded transactions");
        assert_eq!(sent.len(), 1, "one payment was broadcast");
        let inputs: Vec<_> = sent[0]
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect();
        assert_eq!(inputs, vec![spare], "only the spare coin may be spent");
    }
}
