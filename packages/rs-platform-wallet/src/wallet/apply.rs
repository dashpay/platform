//! Apply a [`PlatformWalletChangeSet`] onto a [`PlatformWalletInfo`]
//! during restore.

use std::collections::BTreeSet;

use dpp::prelude::Identifier;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::Wallet;

use crate::changeset::PlatformWalletChangeSet;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Errors returned by [`PlatformWalletInfo::apply_changeset`] and the
/// `PlatformWallet::apply` async wrapper.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ApplyError {
    /// Re-applying the core (`key_wallet`) sub-changeset failed.
    #[error("core wallet apply failed: {0}")]
    CoreApply(String),

    /// The target wallet has been removed from the `WalletManager` between the caller obtaining the
    /// `Arc<PlatformWallet>` handle and calling `apply`. Returned by the `PlatformWallet::apply`
    /// async wrapper, never by `PlatformWalletInfo::apply_changeset` itself.
    #[error("wallet not found in manager: {0:?}")]
    WalletNotFound([u8; 32]),
}

impl PlatformWalletInfo {
    /// Drop the marketplace rows of an identity that leaves the wallet. A row another identity
    /// holds for one of the same names stays.
    pub(crate) fn forget_dpns_names_of(&mut self, identity_id: &Identifier) {
        self.dpns_name_states
            .retain(|(owner, _), _| owner != identity_id);
    }

    /// Apply a [`PlatformWalletChangeSet`] onto this `PlatformWalletInfo`, using `wallet` as the
    /// source of HD key material for any account types that need to be re-derived.
    ///
    /// Consumes the changeset by value; tests that replay must `.clone()` at the call site. See the
    /// module docs for invariants and ordering.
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
            dashpay_backfill: _,
            // Incoming credit rows and resume heights are persistence-only: the
            // incoming credit watch keeps its resume heights itself and is seeded
            // from the start state at load and at registration. No replay hook.
            incoming_credits: _,
            wallet_metadata: _,
            account_registrations: _,
            provider_key_account_registrations: _,
            account_address_pools: _,
            account_pool_resets: _,
            pending_contact_crypto_added: _,
            // The key exchange book is persistence-only here too: the sync mutates each
            // identity's book directly as it reads the buckets, and a load restores it from
            // the store. No changeset-replay hook in apply.
            key_exchanges: _,
            pending_contact_crypto_cleared: _,
            shielded: _,
        } = cs;

        drop(core);

        let mut removed_identities = BTreeSet::new();
        if let Some(id_cs) = identities {
            let crate::changeset::IdentityChangeSet {
                identities,
                removed,
            } = id_cs;

            for (_id, entry) in identities {
                self.identity_manager.apply_identity_entry(entry);
            }
            for removed_id in &removed {
                self.identity_manager.remove_for_apply(removed_id);
            }
            removed_identities = removed;
        }

        if let Some(scan) = identity_scan_state {
            self.identity_manager
                .record_identity_scan(wallet.wallet_id, scan);
        }

        if let Some(dpns_cs) = dpns_name_states {
            let crate::changeset::DpnsNameStateChangeSet { names, removed } = dpns_cs;
            self.dpns_name_states.extend(names);
            for key in &removed {
                self.dpns_name_states.remove(key);
            }
        }
        // After the upserts: a merged changeset can carry a row of an identity it also removes.
        for removed_id in &removed_identities {
            self.forget_dpns_names_of(removed_id);
        }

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

        if let Some(addr_cs) = platform_addresses {
            for entry in addr_cs.addresses {
                if let Some(account) = ChildIndex::new(entry.account_index).ok().and_then(|index| {
                    self.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    account.set_address_credit_balance(entry.address, entry.funds.balance, None);
                }
            }
        }

        if let Some(al_cs) = asset_locks {
            for (out_point, mut entry) in al_cs.asset_locks {
                if let Some(existing) = self.tracked_asset_locks.get_mut(&out_point) {
                    if !entry.preserve_recovery_metadata(
                        existing.operation_id,
                        existing.shielded_recipient,
                        existing.identity_recipient,
                        existing.minimum_recipient_credits,
                        existing.platform_address_recipients.as_ref(),
                    ) {
                        continue;
                    }
                    if existing.status.is_completion_receipt()
                        || (existing.status.is_consumed() && !entry.status.is_consumed())
                    {
                        existing.operation_id = entry.operation_id;
                        existing.shielded_recipient = entry.shielded_recipient;
                        existing.identity_recipient = entry.identity_recipient;
                        existing.minimum_recipient_credits = entry.minimum_recipient_credits;
                        existing.platform_address_recipients = entry.platform_address_recipients;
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
                        identity_recipient: entry.identity_recipient,
                        minimum_recipient_credits: entry.minimum_recipient_credits,
                        platform_address_recipients: entry.platform_address_recipients,
                    },
                );
            }
            for out_point in al_cs.removed {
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

        drop(token_balances);

        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        self.core_wallet.update_balance();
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
