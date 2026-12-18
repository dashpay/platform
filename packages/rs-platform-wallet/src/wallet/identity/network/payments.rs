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

        let synced_height = info.core_wallet.synced_height();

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

        let mut floor: Option<u32> = None;
        let mut to_mark: Vec<(Identifier, Identifier, u32, u32)> = Vec::new();
        let mut restored: Vec<(Identifier, Identifier)> = Vec::new();
        for (owner, contact, account_index) in receival_accounts.iter().copied() {
            let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                continue;
            };
            let dashpay = managed.dashpay();
            let checkpoint = if !dashpay.sent_sweep_completed()
                && dashpay.earliest_sent_core_height(&contact).is_none()
            {
                if synced_height <= info.core_wallet.birth_height().saturating_sub(1) {
                    synced_height
                } else {
                    continue;
                }
            } else {
                receiving_scan_checkpoint(info, &owner, &contact)
            };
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

        let mut staged = info.dashpay_backfill.clone();
        staged.retain(|owner, contact, account_index| {
            receival_accounts.contains(&(*owner, *contact, account_index))
        });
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
        let cursor_to_write =
            needed_cursor.filter(|cursor| durable.is_none_or(|durable| *cursor < durable.height));
        let cursor_now = floor.unwrap_or(synced_height);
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
                info.dashpay_backfill = staged;
                if let Some(cursor) = cursor_to_write.filter(|_| durable) {
                    durable_cursors
                        .insert(self.wallet_id, crate::changeset::DurableCursor::at(cursor));
                }
            }
            Settled::Retry => return Ok(floor),
            Settled::SessionOnly => {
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

        const HISTORICAL_SEED_GAP_MULTIPLE: u32 = 5;

        type OwnerContact = (Identifier, Identifier);
        type ContactScriptIndex = BTreeMap<ScriptBuf, OwnerContact>;

        /// Per-contact derivation context: a private clone of the contact's external address pool
        /// plus the key source to extend it with, so the historical range walk below never mutates
        /// resident wallet state and runs outside the wallet-manager lock.
        struct ContactWindow {
            owner: Identifier,
            contact: Identifier,
            pool: AddressPool,
            key_source: KeySource,
        }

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
            return Ok(0);
        };
        let table_digest = wallet_tx_table_digest(&listed);

        let stale: BTreeSet<(Identifier, Identifier)> = contact_digests
            .iter()
            .filter(|(_, _, stored)| *stored != Some(table_digest))
            .map(|(owner, contact, _)| (*owner, *contact))
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }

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

        struct FundedTx {
            txid: String,
            status: PaymentStatus,
            outputs: Vec<(ScriptBuf, u64)>,
        }
        let mut incomplete_scan = false;
        let txid_count = listed.len();
        let mut funded: Vec<FundedTx> = Vec::new();
        let mut transient_misses = crate::wallet::persister::TransientMissTally::default();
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

        let observed_scripts: BTreeSet<&ScriptBuf> = funded
            .iter()
            .flat_map(|tx| tx.outputs.iter().map(|(script, _)| script))
            .collect();
        let mut address_matches: ContactScriptIndex = BTreeMap::new();
        for window in &mut windows {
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
        let mut transient_misses = crate::wallet::persister::TransientMissTally::default();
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
            if sent_payment_status_for_record(&record) != PaymentStatus::Confirmed {
                continue;
            }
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

pub(crate) async fn record_incoming_dashpay_payments(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &crate::wallet::persister::WalletPersister,
    record: &key_wallet::managed_account::transaction_record::TransactionRecord,
) {
    use key_wallet::managed_account::transaction_record::OutputRole;
    use std::collections::BTreeMap;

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

/// Record a `Received` [`PaymentEntry`] for each `(owner, contact, txid, amount_duffs)` total,
/// applying the shared txid-dedup guard so an existing entry for a txid (including the owner's own
/// `Sent` record when both identities live in one wallet) is never overwritten.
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

/// Whether a transaction record is final enough for a `Sent` [`PaymentEntry`] — the ONE definition
/// of "final for DashPay display", shared by the wallet-event adapter's live verdict path
/// (`sent_payment_verdicts`), the reconcile sweep, and the tx-history reconstruction sweep, so the
/// three can never disagree.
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
    /// outcome is known.
    Reserved,
}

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

fn mark_contact_addresses_paid_on_chain(
    external_account: &mut key_wallet::managed_account::ManagedCoreFundsAccount,
    contact_xpub: &key_wallet::bip32::ExtendedPubKey,
) -> Result<bool, PlatformWalletError> {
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

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Reserve a fresh DIP-15 Core payout address without selecting Core funds.
    ///
    /// Use this after the user confirms a Platform or shielded withdrawal to a contact. The address
    /// shares the Core send pool and its used flag is persisted before it is returned. Once
    /// exposed, it is never released, including when the withdrawal is rejected or its outcome is
    /// unknown. Do not call this for previews: every successful call consumes an index. This does
    /// not submit a payment or record payment history.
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
    /// Derives the next payment address from the contact's `DashpayExternalAccount` address pool,
    /// builds and broadcasts the transaction via the injected broadcaster, and records the
    /// [`PaymentEntry`] on the sender's [`ManagedIdentity`].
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
    /// The `Txid` of the broadcast transaction, the newly created [`PaymentEntry`] recording the
    /// outgoing payment, and the exact network fee in duffs (inputs − outputs) of the broadcast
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

        self.drain_pending_contact_crypto_verified(provider, None)
            .await?;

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

            let mut builder = core_transaction_builder()
                .set_current_height(current_height)
                .set_selection_strategy(SelectionStrategy::LargestFirst)
                .add_output(&payment_address, amount_duffs);

            let mut funding_paths: std::collections::HashMap<
                dashcore::Address,
                key_wallet::bip32::DerivationPath,
            > = std::collections::HashMap::new();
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
                    release_unsent_contact_address(info, &key, &payment_address);
                    return Err(funds_awaiting_finality(&e)
                        .unwrap_or_else(|| PlatformWalletError::TransactionBuild(e.to_string())));
                }
            };

            if let Some(outpoint) = info.generation.in_broadcast_conflict(&tx) {
                for at in &offered_accounts {
                    if let Some(managed) = info.core_wallet.accounts.funds_account_mut(at) {
                        managed.release_reservation(&tx);
                    }
                }
                release_unsent_contact_address(info, &key, &payment_address);
                return Err(PlatformWalletError::InputMidBroadcast { outpoint });
            }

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
                let mut in_broadcast_pin = in_broadcast_pin;
                in_broadcast_pin.settle_released_on_drop();
                release_reservation_after_rejected_broadcast(
                    &self.wallet_manager,
                    &self.wallet_id,
                    &funding_accounts,
                    &tx,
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
                in_broadcast_pin.settle_pending_spend();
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
mod tests;
