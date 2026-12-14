//! Apply a [`PlatformWalletChangeSet`] onto a [`PlatformWalletInfo`]
//! during restore.
//!
//! Inverse of the mutation methods that emit changesets:
//! given a persisted [`PlatformWalletChangeSet`], it replays each
//! sub-changeset onto the in-memory state so the wallet converges to
//! the same state the original mutations produced.
//!
//! # Invariants
//!
//! - **Idempotent.** Applying the same changeset N times produces the
//!   same state as applying it once. Callers may re-run apply on
//!   startup or after a partial write without additional bookkeeping.
//! - **Monotonic asset-lock recovery.** A stale snapshot cannot erase an
//!   operation UUID or regress a consumed tombstone. A conflicting UUID
//!   cannot rebind the existing operation.
//! - **No re-emission.** `apply_changeset` returns `Result<(), _>`, not
//!   a new changeset. Mutation bookkeeping that internally produces
//!   changesets (e.g. `update_balance`) discards them.
//! - **Best-effort routing.** Contact entries whose owner identity
//!   isn't present in the wallet are logged with `tracing::warn!` and
//!   skipped — orphans usually mean a stale persisted entry from
//!   before the owner identity was removed.
//! - **Core is not replayed.** `cs.core` is dropped. `key_wallet` keeps
//!   core state current at runtime, and boot restores it from the
//!   persister's `ClientStartState`, not from changeset replay.
//!
//! # Ordering
//!
//! 1. `cs.core` — dropped (see the invariant above).
//! 2. `cs.identities` — insert/update entries, then `removed`, then
//!    primary identity fixup.
//! 3. `cs.contacts` — sent/incoming inserts, tombstone removes,
//!    established promotions (each routed to the owning `ManagedIdentity`).
//! 4. `cs.platform_addresses` — direct map insert / remove on the
//!    cached balance map.
//! 5. `cs.asset_locks` — insert / remove tracked locks (with the
//!    `AssetLockEntry` → `TrackedAssetLock` field rename).
//! 6. `cs.token_balances` — drained but **not replayed** here. The
//!    canonical home of token-balance state is the
//!    [`IdentitySyncManager`](crate::manager::identity_sync::IdentitySyncManager)
//!    cache, which is rebuilt by the next sync pass; the FFI persister
//!    surfaces upserts/tombstones to the Swift side via its own
//!    callback. There is nothing on `PlatformWalletInfo` to apply
//!    them onto.
//! 7. `update_balance()` — recompute the cached `WalletBalance` from
//!    the current UTXO set; the returned changeset is discarded.

use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::Wallet;

use crate::changeset::PlatformWalletChangeSet;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Errors returned by [`PlatformWalletInfo::apply_changeset`] and the
/// `PlatformWallet::apply` async wrapper.
///
/// Only restore failures that *cascade* (i.e. would cause downstream
/// entries to be silently dropped) are surfaced as errors. Orphan
/// entries that fail to route are logged and skipped.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ApplyError {
    /// Re-applying the core (`key_wallet`) sub-changeset failed. Usually
    /// means the target wallet lacks the key material to re-derive an
    /// HD account, or the changeset is for a different network.
    ///
    /// Stored as `String` to keep the platform-wallet public API
    /// decoupled from `key_wallet`'s error enum.
    ///
    /// Not constructed today: `apply_changeset` drops `cs.core` instead of
    /// replaying it (see the module docs).
    #[error("core wallet apply failed: {0}")]
    CoreApply(String),

    /// The target wallet has been removed from the `WalletManager`
    /// between the caller obtaining the `Arc<PlatformWallet>` handle
    /// and calling `apply`. Returned by the `PlatformWallet::apply`
    /// async wrapper, never by `PlatformWalletInfo::apply_changeset`
    /// itself.
    #[error("wallet not found in manager: {0:?}")]
    WalletNotFound([u8; 32]),
}

impl PlatformWalletInfo {
    /// Apply a [`PlatformWalletChangeSet`] onto this `PlatformWalletInfo`,
    /// using `wallet` as the source of HD key material for any account
    /// types that need to be re-derived.
    ///
    /// Consumes the changeset by value; tests that replay must
    /// `.clone()` at the call site. See the module docs for
    /// invariants and ordering.
    pub fn apply_changeset(
        &mut self,
        wallet: &mut Wallet,
        cs: PlatformWalletChangeSet,
    ) -> Result<(), ApplyError> {
        let PlatformWalletChangeSet {
            core,
            identities,
            identity_keys,
            contacts,
            platform_addresses,
            asset_locks,
            token_balances,
            dashpay_profiles,
            dashpay_payments_overlay,
            // DashPay invitations (DIP-13) are persistence-only here: the
            // "Sent invitations" list is the Swift SwiftData mirror, and the
            // Rust manager holds no in-memory invitation state in v1 (reclaim
            // is future). Drop explicitly so future readers don't expect a
            // replay hook.
            invitations: _,
            dpns_name_states,
            identity_scan_state,
            // The backfill record is persistence-only here: the reconcile
            // sweep mutates `PlatformWalletInfo::dashpay_backfill` directly
            // and the start-state path restores it at load. No replay hook.
            dashpay_backfill: _,
            // Registration-round metadata / per-account specs /
            // per-pool snapshots are persistence-only — the
            // canonical in-memory wallet state is built up at
            // creation time before this apply path ever runs.
            // Drop them explicitly so future readers don't expect
            // a replay hook here.
            wallet_metadata: _,
            account_registrations: _,
            provider_key_account_registrations: _,
            account_address_pools: _,
            account_pool_resets: _,
            // The deferred contact-crypto queue is persistence-only here too:
            // the in-memory queue is mutated directly at the enqueue (sweep)
            // and drain (signer-present) sites, and restored at load via the
            // start-state path. No changeset-replay hook in apply.
            pending_contact_crypto_added: _,
            // The key exchange book is persistence-only here too: the sync mutates each
            // identity's book directly as it reads the buckets, and a load restores it from
            // the store. No changeset-replay hook in apply.
            key_exchanges: _,
            pending_contact_crypto_cleared: _,
            // Shielded deltas are owned by `ShieldedWallet` (which
            // mutates its store directly during sync / spend); the
            // canonical in-memory state lives there and the
            // changeset is persistence-side only. Drop here.
            shielded: _,
        } = cs;

        // 1. Core wallet state. In the new event-bus model, a
        //    `CoreChangeSet` flows OUT (event adapter → persister) but
        //    is never replayed back IN through this apply path —
        //    upstream `key_wallet`'s `process_block` keeps the
        //    in-memory `ManagedWalletInfo` up to date at runtime, and
        //    boot-time state restoration goes through
        //    `ClientStartState` (the persister's `load()` payload),
        //    not through changeset replay. The core field on `cs` is
        //    therefore informational here and intentionally not
        //    applied; we drop it explicitly so future readers don't
        //    expect a re-application path that does not exist.
        drop(core);

        // 2. Identities.
        if let Some(id_cs) = identities {
            let crate::changeset::IdentityChangeSet {
                identities,
                removed,
            } = id_cs;

            for (_id, entry) in identities {
                self.identity_manager.apply_identity_entry(entry);
            }
            // Best-effort removals across both buckets. Routed
            // through `remove_for_apply` so the manager's side-index
            // stays in lockstep with the buckets without us having to
            // reach in and touch the index from out here.
            for removed_id in &removed {
                self.identity_manager.remove_for_apply(removed_id);
            }
        }

        // 2a'. Identity-scan verdict. Replayed rather than dropped: unlike the
        //      registration metadata below it, this one has live in-memory
        //      state on the identity manager, and it is read on the next
        //      bring-up to decide whether the identity set may be treated as
        //      settled. A verdict that survived to persistence and then got
        //      dropped on the way back in would leave a partial scan looking
        //      complete — the exact failure the verdict exists to prevent.
        if let Some(scan) = identity_scan_state {
            self.identity_manager
                .record_identity_scan(wallet.wallet_id, scan);
        }

        // 2a. DPNS name states (username marketplace): upserts land
        //     first, then tombstones, into the in-memory working set —
        //     same LWW-then-remove discipline as the rest of this
        //     function.
        if let Some(dpns_cs) = dpns_name_states {
            let crate::changeset::DpnsNameStateChangeSet { names, removed } = dpns_cs;
            self.dpns_name_states.extend(names);
            for document_id in &removed {
                self.dpns_name_states.remove(document_id);
            }
        }

        // 2b. Identity keys. Runs after the scalar identity pass so
        //     the owning ManagedIdentity is guaranteed to exist before
        //     we layer keys into it. Upserts land first, then removals,
        //     matching the discipline used across the rest of this
        //     function. Orphan entries (owner not in the wallet) are
        //     logged and skipped by the per-entry apply helpers.
        if let Some(keys_cs) = identity_keys {
            let crate::changeset::IdentityKeysChangeSet { upserts, removed } = keys_cs;
            // Thread the wallet network through so the key-apply
            // path can reproduce DIP-9 derivation paths for any
            // entry that carries `(wallet_id, derivation_indices)`.
            let network = wallet.network;
            for (_key, entry) in upserts {
                self.identity_manager
                    .apply_identity_key_entry(entry, network);
            }
            for (identity_id, key_id) in removed {
                self.identity_manager
                    .apply_identity_key_removal(&identity_id, key_id);
            }
        }

        // 3. Contacts. Each entry routes to its owning ManagedIdentity by
        //    `(owner, contact)` key; orphans (owner not in the wallet)
        //    are logged and skipped. Every map mutation goes through the
        //    `apply_*` replay methods — the relationship maps are sealed
        //    to the state layer, and the replay methods reproduce
        //    persisted state without re-running the live invariants
        //    (`apply_established_contact` additionally drops both
        //    pending sides per the contract).
        if let Some(contact_cs) = contacts {
            let crate::changeset::ContactChangeSet {
                sent_requests,
                removed_sent,
                incoming_requests,
                removed_incoming,
                established,
                ignored,
                unignored,
                private_contact_requests_positions,
                private_shielded_addresses,
                removed_private_shielded_addresses,
            } = contact_cs;

            for (key, entry) in sent_requests {
                match self.identity_manager.managed_identity_mut(&key.owner_id) {
                    Some(managed) => {
                        managed.apply_sent_contact_request(entry.request);
                    }
                    None => tracing::warn!(
                        owner = %key.owner_id,
                        "skipping sent contact request during apply: owner identity not in wallet"
                    ),
                }
            }
            for (key, entry) in incoming_requests {
                match self.identity_manager.managed_identity_mut(&key.owner_id) {
                    Some(managed) => {
                        managed.apply_incoming_contact_request(entry.request);
                    }
                    None => tracing::warn!(
                        owner = %key.owner_id,
                        "skipping incoming contact request during apply: owner identity not in wallet"
                    ),
                }
            }
            for key in removed_sent {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&key.owner_id) {
                    managed.apply_removed_sent(&key.recipient_id);
                }
            }
            for key in removed_incoming {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&key.owner_id) {
                    managed.apply_removed_incoming(&key.sender_id);
                }
            }
            // Established promotions — drop any matching pending
            // entries on both sides per the auto-establishment contract.
            for (key, established) in established {
                match self.identity_manager.managed_identity_mut(&key.owner_id) {
                    Some(managed) => {
                        managed.apply_established_contact(established);
                    }
                    None => tracing::warn!(
                        owner = %key.owner_id,
                        "skipping established contact during apply: owner identity not in wallet"
                    ),
                }
            }
            // Ignored senders (per-sender mute, local-only). Restore the
            // in-memory suppression set so the sync ingest path won't
            // resurrect an ignored sender's requests after a restart.
            // `unignored` is applied AFTER `ignored` so an un-ignore in the
            // same delta wins (the sender ends up not ignored). Orphan
            // owners are logged and skipped.
            for (owner_id, sender_id) in ignored {
                match self.identity_manager.managed_identity_mut(&owner_id) {
                    Some(managed) => {
                        managed.apply_ignored_sender(sender_id);
                    }
                    None => tracing::warn!(
                        owner = %owner_id,
                        "skipping ignored sender during apply: owner identity not in wallet"
                    ),
                }
            }
            for (owner_id, sender_id) in unignored {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&owner_id) {
                    managed.apply_unignored_sender(&sender_id);
                }
            }
            // The private contact request scan state: each owner's read
            // position, and its contacts' shielded addresses, removals last.
            for (owner_id, position) in private_contact_requests_positions {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&owner_id) {
                    managed.apply_private_contact_requests_position(position);
                }
            }
            for ((owner_id, contact_id), address) in private_shielded_addresses {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&owner_id) {
                    managed.apply_private_shielded_address(contact_id, address);
                }
            }
            for (owner_id, contact_id) in removed_private_shielded_addresses {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&owner_id) {
                    managed.apply_removed_private_shielded_address(&contact_id);
                }
            }
        }

        // 3b. DashPay profile/payment overlays. Applied AFTER identities
        //     so the target ManagedIdentity exists. Only touches dashpay
        //     fields — does not require the identity blob.
        if let Some(profiles) = dashpay_profiles {
            for (id, profile) in profiles {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&id) {
                    *managed.dashpay_profile_mut() = profile;
                }
            }
        }
        if let Some(payments) = dashpay_payments_overlay {
            for (id, payments_map) in payments {
                if let Some(managed) = self.identity_manager.managed_identity_mut(&id) {
                    managed.dashpay_payments_mut().extend(payments_map);
                }
            }
        }

        // 4. Platform address balances. Each entry carries its own
        //    account index so we route to the right
        //    ManagedPlatformAccount instead of lumping everything
        //    onto the first account. Callers are expected to pass a
        //    wallet-scoped changeset; we don't double-check
        //    `entry.wallet_id` because `PlatformWalletInfo` doesn't
        //    know its own id.
        //
        //    `p2pqkh_addresses` are not applied here: they belong to the
        //    wallet's `PlatformAddressWallet`. `PlatformWallet::apply`
        //    hands them to it, and a load restores them from the
        //    persister's `PlatformAddressSyncStartState`.
        if let Some(addr_cs) = platform_addresses {
            for entry in addr_cs.addresses {
                // An index of 2^31 or above names no account.
                if let Some(account) = ChildIndex::new(entry.account_index).ok().and_then(|index| {
                    self.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    account.set_address_credit_balance(entry.address, entry.funds.balance, None);
                    // Nonce isn't stored on `ManagedPlatformAccount`;
                    // callers that need it persist it via their own
                    // store (see evo-tool's platform_address_balances
                    // table which writes both `balance` and `nonce`
                    // from the changeset).
                }
            }
        }

        // 5. Asset locks. Move each entry by value through the
        //    `AssetLockEntry → TrackedAssetLock` mapping — the only
        //    field difference is `amount_duffs` vs `amount`. The
        //    `Transaction` inside the entry transfers ownership
        //    directly into the wallet map with no clone.
        //
        //    `Consumed` is a terminal tombstone. Keep it in memory so
        //    exact-outpoint retries produce `AssetLockAlreadyConsumed`
        //    rather than the less truthful `AssetLockNotTracked`; proof
        //    waiters and actionable-list consumers exclude it by status.
        //    Replaying the persisted tombstone therefore preserves the
        //    same classification after a restart.
        if let Some(al_cs) = asset_locks {
            for (out_point, mut entry) in al_cs.asset_locks {
                if let Some(existing) = self.tracked_asset_locks.get_mut(&out_point) {
                    if !entry.preserve_recovery_metadata(
                        existing.operation_id,
                        existing.shielded_recipient,
                    ) {
                        continue;
                    }
                    if existing.status == AssetLockStatus::DrainCompleted
                        || (existing.status.is_consumed() && !entry.status.is_consumed())
                    {
                        existing.operation_id = entry.operation_id;
                        existing.shielded_recipient = entry.shielded_recipient;
                        continue;
                    }
                }
                self.tracked_asset_locks.insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: entry.operation_id,
                        out_point: entry.out_point,
                        transaction: entry.transaction,
                        account_index: entry.account_index,
                        funding_type: entry.funding_type,
                        identity_index: entry.identity_index,
                        amount: entry.amount_duffs,
                        status: entry.status,
                        proof: entry.proof,
                        shielded_recipient: entry.shielded_recipient,
                    },
                );
            }
            for out_point in al_cs.removed {
                // Match changeset folding and durable stores: a stale removal
                // cannot erase the terminal operation-recovery tombstone.
                if self
                    .tracked_asset_locks
                    .get(&out_point)
                    .is_some_and(|entry| entry.status.is_consumed())
                {
                    continue;
                }
                self.tracked_asset_locks.remove(&out_point);
            }
        }

        // 6. Token balances. The persistent cache lives entirely on
        //    the FFI / Swift side now; the in-memory canonical balance
        //    state lives on `IdentitySyncManager`, which gets rebuilt
        //    by the next sync pass rather than replayed from a
        //    changeset. Drop the field explicitly so future readers
        //    don't expect a mutation hook here.
        drop(token_balances);

        // 7. Recompute cached UI balance from the now-restored UTXO set.
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        self.core_wallet.update_balance();
        // Mirror the recomputed balance into the lock-free Arc that the
        // UI reads.
        let core_balance = &self.core_wallet.balance;
        self.generation.set(
            core_balance.confirmed(),
            core_balance.unconfirmed(),
            core_balance.immature(),
            core_balance.locked(),
        );

        Ok(())
    }
}

#[cfg(test)]
mod tests;
