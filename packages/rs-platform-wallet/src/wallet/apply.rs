//! Apply a [`PlatformWalletChangeSet`] onto a [`PlatformWalletInfo`] during restore.
//!
//! Invariants:
//! - Idempotent on repeated application.
//! - Monotonic asset-lock recovery (`Consumed`/`DrainCompleted` never regress; conflicting UUID or
//!   shielded recipient is rejected).
//! - Orphan contact/overlay entries whose owner identity is absent are skipped (with a warning for
//!   inserts).
//! - Core state (`cs.core`), token balances, invitations, backfill, registration snapshots,
//!   pending contact crypto, and shielded deltas are intentionally not replayed here.

use dpp::prelude::Identifier;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::Wallet;

use crate::changeset::{
    AssetLockEntry, ContactChangeSet, DpnsNameStateChangeSet, IdentityChangeSet,
    IdentityKeysChangeSet, PlatformWalletChangeSet,
};
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::identity::IdentityManager;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Errors returned by [`PlatformWalletInfo::apply_changeset`] and `PlatformWallet::apply`.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ApplyError {
    #[error("core wallet apply failed: {0}")]
    CoreApply(String),

    #[error("wallet not found in manager: {0:?}")]
    WalletNotFound([u8; 32]),
}

impl From<AssetLockEntry> for TrackedAssetLock {
    fn from(entry: AssetLockEntry) -> Self {
        Self {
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
        }
    }
}

fn route_to_identity<V>(
    manager: &mut IdentityManager,
    entries: impl IntoIterator<Item = (Identifier, V)>,
    warn_label: Option<&'static str>,
    mut apply: impl FnMut(&mut ManagedIdentity, V),
) {
    for (owner_id, value) in entries {
        match manager.managed_identity_mut(&owner_id) {
            Some(managed) => apply(managed, value),
            None => {
                if let Some(label) = warn_label {
                    tracing::warn!(
                        owner = %owner_id,
                        "skipping {label} during apply: owner identity not in wallet"
                    );
                }
            }
        }
    }
}

impl PlatformWalletInfo {
    /// Apply a [`PlatformWalletChangeSet`] onto this `PlatformWalletInfo`.
    pub fn apply_changeset(
        &mut self,
        wallet: &mut Wallet,
        cs: PlatformWalletChangeSet,
    ) -> Result<(), ApplyError> {
        let PlatformWalletChangeSet {
            core: _,
            identities,
            identity_keys,
            contacts,
            platform_addresses,
            asset_locks,
            token_balances: _,
            dashpay_profiles,
            dashpay_payments_overlay,
            invitations: _,
            dpns_name_states,
            identity_scan_state,
            dashpay_backfill: _,
            wallet_metadata: _,
            account_registrations: _,
            provider_key_account_registrations: _,
            account_address_pools: _,
            account_pool_resets: _,
            pending_contact_crypto_added: _,
            pending_contact_crypto_cleared: _,
            shielded: _,
        } = cs;

        // 1. Identities and scan verdict.
        if let Some(IdentityChangeSet {
            identities,
            removed,
        }) = identities
        {
            for (_id, entry) in identities {
                self.identity_manager.apply_identity_entry(entry);
            }
            for removed_id in &removed {
                self.identity_manager.remove_for_apply(removed_id);
            }
        }
        if let Some(scan) = identity_scan_state {
            self.identity_manager
                .record_identity_scan(wallet.wallet_id, scan);
        }

        // 2. DPNS marketplace name states.
        if let Some(DpnsNameStateChangeSet { names, removed }) = dpns_name_states {
            self.dpns_name_states.extend(names);
            for document_id in &removed {
                self.dpns_name_states.remove(document_id);
            }
        }

        // 3. Identity keys (after identities so owners exist).
        if let Some(IdentityKeysChangeSet { upserts, removed }) = identity_keys {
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

        // 4. Contacts and DashPay overlays.
        if let Some(ContactChangeSet {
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
        }) = contacts
        {
            let mgr = &mut self.identity_manager;
            route_to_identity(
                mgr,
                sent_requests
                    .into_iter()
                    .map(|(k, e)| (k.owner_id, e.request)),
                Some("sent contact request"),
                |m, req| {
                    m.apply_sent_contact_request(req);
                },
            );
            route_to_identity(
                mgr,
                incoming_requests
                    .into_iter()
                    .map(|(k, e)| (k.owner_id, e.request)),
                Some("incoming contact request"),
                |m, req| {
                    m.apply_incoming_contact_request(req);
                },
            );
            route_to_identity(
                mgr,
                removed_sent
                    .into_iter()
                    .map(|k| (k.owner_id, k.recipient_id)),
                None,
                |m, id| {
                    m.apply_removed_sent(&id);
                },
            );
            route_to_identity(
                mgr,
                removed_incoming
                    .into_iter()
                    .map(|k| (k.owner_id, k.sender_id)),
                None,
                |m, id| {
                    m.apply_removed_incoming(&id);
                },
            );
            route_to_identity(
                mgr,
                established.into_iter().map(|(k, est)| (k.owner_id, est)),
                Some("established contact"),
                |m, est| {
                    m.apply_established_contact(est);
                },
            );
            route_to_identity(mgr, ignored, Some("ignored sender"), |m, sender| {
                m.apply_ignored_sender(sender);
            });
            route_to_identity(mgr, unignored, None, |m, sender| {
                m.apply_unignored_sender(&sender);
            });
            route_to_identity(mgr, private_contact_requests_positions, None, |m, pos| {
                m.apply_private_contact_requests_position(pos);
            });
            route_to_identity(
                mgr,
                private_shielded_addresses
                    .into_iter()
                    .map(|((owner, contact), addr)| (owner, (contact, addr))),
                None,
                |m, (contact, addr)| {
                    m.apply_private_shielded_address(contact, addr);
                },
            );
            route_to_identity(
                mgr,
                removed_private_shielded_addresses,
                None,
                |m, contact| {
                    m.apply_removed_private_shielded_address(&contact);
                },
            );
        }
        if let Some(profiles) = dashpay_profiles {
            route_to_identity(&mut self.identity_manager, profiles, None, |m, profile| {
                *m.dashpay_profile_mut() = profile;
            });
        }
        if let Some(payments) = dashpay_payments_overlay {
            route_to_identity(&mut self.identity_manager, payments, None, |m, map| {
                m.dashpay_payments_mut().extend(map);
            });
        }

        // 5. Platform address balances.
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

        // 6. Asset locks (monotonic recovery metadata and terminality).
        if let Some(al_cs) = asset_locks {
            for (out_point, mut entry) in al_cs.asset_locks {
                if let Some(existing) = self.tracked_asset_locks.get_mut(&out_point) {
                    if !entry.fold_into_existing(
                        existing.status.clone(),
                        &mut existing.operation_id,
                        &mut existing.shielded_recipient,
                    ) {
                        continue;
                    }
                }
                self.tracked_asset_locks.insert(out_point, entry.into());
            }
            for out_point in al_cs.removed {
                if self
                    .tracked_asset_locks
                    .get(&out_point)
                    .is_some_and(|e| e.status.is_consumed())
                {
                    continue;
                }
                self.tracked_asset_locks.remove(&out_point);
            }
        }

        // 7. Recompute cached balance and mirror to UI generation counter.
        self.core_wallet.update_balance();
        let b = &self.core_wallet.balance;
        self.generation
            .set(b.confirmed(), b.unconfirmed(), b.immature(), b.locked());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use dash_sdk::platform::address_sync::AddressFunds;
    use dashcore::{OutPoint, Transaction};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use key_wallet::bip32::{ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
    use key_wallet::{Network, PlatformP2PKHAddress};

    use super::*;
    use crate::changeset::{
        AssetLockChangeSet, ContactRequestEntry, IdentityEntry, PlatformAddressBalanceEntry,
        PlatformAddressChangeSet, ReceivedContactRequestKey, SentContactRequestKey,
        TokenBalanceChangeSet, SHIELDED_RECIPIENT_SIZE,
    };
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::state::managed_identity::{BlockTime, DpnsNameInfo};
    use crate::wallet::identity::{
        ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact, PaymentEntry,
        PaymentStatus,
    };
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    const WALLET_ID: [u8; 32] = [9u8; 32];

    struct ApplyHarness {
        wallet: Wallet,
        info: PlatformWalletInfo,
        persister: WalletPersister,
    }

    impl ApplyHarness {
        fn new() -> Self {
            let wallet = Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None)
                .expect("wallet");
            let info = PlatformWalletInfo {
                core_wallet: ManagedWalletInfo::from_wallet(&wallet, 0),
                generation: Arc::new(WalletGeneration::new()),
                identity_manager: IdentityManager::new(),
                tracked_asset_locks: BTreeMap::new(),
                observed_input_conflicts: Default::default(),
                finalized_spends: Default::default(),
                dpns_name_states: BTreeMap::new(),
                dashpay_backfill: Default::default(),
                rewind_barrier: Default::default(),
                tracked_collaterals: Default::default(),
                funding_issuance_floors: Default::default(),
            };
            Self {
                wallet,
                info,
                persister: WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence)),
            }
        }

        fn with_platform_account(mut self) -> Self {
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            let pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            self.info
                .core_wallet
                .accounts
                .insert_platform_account(ManagedPlatformAccount::new(
                    ChildIndex::ZERO,
                    ChildIndex::ZERO,
                    pool,
                    false,
                ));
            self
        }

        fn apply(&mut self, cs: PlatformWalletChangeSet) {
            self.info
                .apply_changeset(&mut self.wallet, cs)
                .expect("apply");
        }

        fn apply_asset_lock(&mut self, entry: AssetLockEntry) {
            let mut al = AssetLockChangeSet::default();
            al.asset_locks.insert(entry.out_point, entry);
            self.apply(al.into());
        }

        fn add_identity(&mut self, byte: u8, idx: u32) -> Identifier {
            self.info
                .identity_manager
                .add_identity(test_identity(byte, 1), idx, WALLET_ID, &self.persister)
                .expect("add identity");
            Identifier::from([byte; 32])
        }

        fn managed(&self, id: &Identifier) -> &ManagedIdentity {
            self.info
                .identity_manager
                .managed_identity(id)
                .expect("managed identity")
        }

        fn managed_mut(&mut self, id: &Identifier) -> &mut ManagedIdentity {
            self.info
                .identity_manager
                .managed_identity_mut(id)
                .expect("managed identity")
        }

        fn identity_snapshot(&self, id: Identifier) -> PlatformWalletChangeSet {
            let mut cs = IdentityChangeSet::default();
            cs.identities
                .insert(id, IdentityEntry::from_managed(self.managed(&id)));
            cs.into()
        }
    }

    fn test_identity(byte: u8, revision: u64) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([byte; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision,
        })
    }

    fn test_request(sender: u8, recipient: u8) -> ContactRequest {
        ContactRequest::new(
            Identifier::from([sender; 32]),
            Identifier::from([recipient; 32]),
            0,
            0,
            0,
            vec![0u8; 96],
            100_000,
            0,
        )
    }

    fn identity_cs_entry(
        byte: u8,
        idx: u32,
        revision: u64,
        wallet_id: Option<[u8; 32]>,
    ) -> IdentityEntry {
        let mut m = ManagedIdentity::new(test_identity(byte, revision), idx);
        m.wallet_id = wallet_id;
        IdentityEntry::from_managed(&m)
    }

    fn asset_lock_stub(
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
        operation_id: Option<[u8; 16]>,
    ) -> AssetLockEntry {
        AssetLockEntry {
            operation_id,
            out_point: OutPoint::default(),
            transaction: Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type,
            identity_index: 0,
            amount_duffs: 5_000,
            status,
            proof: None,
            shielded_recipient: None,
        }
    }

    fn addr_entry(address_index: u32, byte: u8, balance: u64) -> PlatformAddressBalanceEntry {
        PlatformAddressBalanceEntry {
            wallet_id: [0; 32],
            account_index: 0,
            address_index,
            address: PlatformP2PKHAddress::new([byte; 20]),
            funds: AddressFunds {
                balance,
                nonce: 0,
                as_of_height: 0,
            },
        }
    }

    #[test]
    fn apply_empty_and_token_balance_changesets_are_noops() {
        let mut h = ApplyHarness::new();
        h.apply(PlatformWalletChangeSet::default());
        assert!(h.info.identity_manager.is_empty());
        assert!(h.info.tracked_asset_locks.is_empty());

        let (id, tok) = (Identifier::from([5; 32]), Identifier::from([10; 32]));
        let mut t = TokenBalanceChangeSet::default();
        t.balances.insert((id, tok), 999);
        t.removed_balances.insert((id, tok));
        h.apply(t.into());
    }

    #[test]
    fn apply_identities_insert_remove_idempotent_and_revision_gated() {
        let mut h = ApplyHarness::new();
        let (id_a, id_b) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let id_cs = |entries: Vec<(Identifier, IdentityEntry)>| {
            PlatformWalletChangeSet::from(IdentityChangeSet {
                identities: entries.into_iter().collect(),
                removed: BTreeSet::new(),
            })
        };
        let rem_cs = |id| {
            PlatformWalletChangeSet::from(IdentityChangeSet {
                identities: BTreeMap::new(),
                removed: BTreeSet::from([id]),
            })
        };

        let insert_cs = id_cs(vec![
            (id_a, identity_cs_entry(1, 0, 5, Some([1; 32]))),
            (id_b, identity_cs_entry(2, 1, 1, Some([1; 32]))),
        ]);
        h.apply(insert_cs.clone());
        h.apply(insert_cs);
        assert_eq!(h.info.identity_manager.identity_count(), 2);
        assert_eq!(h.managed(&id_a).identity_index, Some(0));
        assert_eq!(h.managed(&id_a).wallet_id, Some([1; 32]));

        // Stale lower revision must not clobber revision 5.
        h.apply(id_cs(vec![(
            id_a,
            identity_cs_entry(1, 0, 2, Some([1; 32])),
        )]));
        assert_eq!(h.managed(&id_a).identity.revision(), 5);

        // Removing id_a twice is idempotent; removing sole remaining id_b empties bucket.
        let rem_a = rem_cs(id_a);
        h.apply(rem_a.clone());
        h.apply(rem_a);
        assert_eq!(h.info.identity_manager.identity_count(), 1);
        assert!(h.info.identity_manager.managed_identity(&id_a).is_none());
        assert!(h.info.identity_manager.managed_identity(&id_b).is_some());

        h.apply(rem_cs(id_b));
        assert!(h.info.identity_manager.is_empty());
    }

    #[test]
    fn apply_contacts_orphan_tombstone_and_established_promotion() {
        let mut h = ApplyHarness::new();
        let (owner, other) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let skey = |o, r| SentContactRequestKey {
            owner_id: o,
            recipient_id: r,
        };
        let req_e = |a, b| ContactRequestEntry {
            request: test_request(a, b),
        };

        // Orphan contact entry must not error.
        h.apply(
            ContactChangeSet {
                sent_requests: BTreeMap::from([(
                    skey(Identifier::from([99; 32]), other),
                    req_e(99, 2),
                )]),
                ..Default::default()
            }
            .into(),
        );

        // Seed owner with pending sent + incoming.
        let mut m = ManagedIdentity::new(test_identity(1, 0), 0);
        m.apply_sent_contact_request(test_request(1, 2));
        m.apply_incoming_contact_request(test_request(2, 1));
        h.apply(
            IdentityChangeSet {
                identities: BTreeMap::from([(owner, IdentityEntry::from_managed(&m))]),
                removed: BTreeSet::new(),
            }
            .into(),
        );

        // Explicit sent tombstone drops pending sent.
        h.apply(
            ContactChangeSet {
                removed_sent: BTreeSet::from([skey(owner, other)]),
                ..Default::default()
            }
            .into(),
        );
        assert!(!h
            .managed(&owner)
            .dashpay()
            .sent_contact_requests()
            .contains_key(&other));

        // Re-seed pending sent, then established promotion drops both pending sides.
        h.apply(
            ContactChangeSet {
                sent_requests: BTreeMap::from([(skey(owner, other), req_e(1, 2))]),
                ..Default::default()
            }
            .into(),
        );
        h.apply(
            ContactChangeSet {
                established: BTreeMap::from([(
                    skey(owner, other),
                    EstablishedContact::new(other, test_request(1, 2), test_request(2, 1)),
                )]),
                ..Default::default()
            }
            .into(),
        );
        let dp = h.managed(&owner).dashpay();
        assert!(dp.established_contacts().contains_key(&other));
        assert!(dp.sent_contact_requests().is_empty() && dp.incoming_contact_requests().is_empty());
    }

    #[test]
    fn apply_platform_addresses_and_full_changeset_idempotence() {
        let mut h = ApplyHarness::new().with_platform_account();
        let (p1, p2) = (
            PlatformP2PKHAddress::new([10; 20]),
            PlatformP2PKHAddress::new([20; 20]),
        );
        let bals = |h: &ApplyHarness| {
            let acc = h
                .info
                .core_wallet
                .first_platform_payment_managed_account()
                .unwrap();
            (
                acc.address_credit_balance(&p1),
                acc.address_credit_balance(&p2),
            )
        };

        h.apply(
            PlatformAddressChangeSet {
                addresses: vec![addr_entry(0, 10, 100), addr_entry(1, 20, 200)],
                ..Default::default()
            }
            .into(),
        );
        assert_eq!(bals(&h), (100, 200));

        let id = Identifier::from([3; 32]);
        let full = PlatformWalletChangeSet {
            identities: Some(IdentityChangeSet {
                identities: BTreeMap::from([(id, identity_cs_entry(3, 0, 0, Some([4; 32])))]),
                removed: BTreeSet::new(),
            }),
            platform_addresses: Some(PlatformAddressChangeSet {
                addresses: vec![addr_entry(0, 10, 150), addr_entry(1, 20, 0)],
                ..Default::default()
            }),
            token_balances: Some(TokenBalanceChangeSet {
                balances: BTreeMap::from([((id, Identifier::from([8; 32])), 42)]),
                removed_balances: BTreeSet::new(),
            }),
            ..Default::default()
        };
        h.apply(full.clone());
        h.apply(full);
        assert_eq!(
            (h.info.identity_manager.identity_count(), bals(&h)),
            (1, (150, 0))
        );
    }

    #[test]
    fn apply_asset_locks_rename_recovery_metadata_and_terminality() {
        use AssetLockFundingType::{
            AssetLockShieldedAddressTopUp as Shielded, IdentityRegistration,
        };
        use AssetLockStatus::{
            Broadcast, Built, ChainLocked, Consumed, DrainCompleted, RecoveredFromChain,
        };
        let op = OutPoint::default();
        let rem_op = || {
            PlatformWalletChangeSet::from(AssetLockChangeSet {
                asset_locks: BTreeMap::new(),
                removed: BTreeSet::from([op]),
            })
        };

        let mut h = ApplyHarness::new();
        h.apply_asset_lock(asset_lock_stub(IdentityRegistration, Built, None));
        assert_eq!(h.info.tracked_asset_locks[&op].amount, 5_000);
        let mut consumed: AssetLockEntry = (&h.info.tracked_asset_locks[&op]).into();
        consumed.status = Consumed;
        consumed.proof = None;
        h.apply_asset_lock(consumed);
        h.apply(rem_op());
        assert_eq!(h.info.tracked_asset_locks[&op].status, Consumed);

        let mut h = ApplyHarness::new();
        let op_id = Some([42; 16]);
        let rcpt = Some([0x81; SHIELDED_RECIPIENT_SIZE]);
        let mut first = asset_lock_stub(Shielded, Broadcast, op_id);
        first.shielded_recipient = rcpt;
        h.apply_asset_lock(first);
        h.apply_asset_lock(asset_lock_stub(Shielded, RecoveredFromChain, None));
        let cur = &h.info.tracked_asset_locks[&op];
        assert_eq!(
            (cur.operation_id, cur.shielded_recipient, cur.status.clone()),
            (op_id, rcpt, RecoveredFromChain)
        );

        let mut bad = asset_lock_stub(Shielded, Consumed, Some([43; 16]));
        h.apply_asset_lock(bad.clone());
        bad.operation_id = op_id;
        bad.shielded_recipient = Some([0x82; SHIELDED_RECIPIENT_SIZE]);
        h.apply_asset_lock(bad);
        assert_eq!(h.info.tracked_asset_locks[&op].status, RecoveredFromChain);

        let mut cl = asset_lock_stub(Shielded, ChainLocked, op_id);
        cl.shielded_recipient = rcpt;
        h.apply_asset_lock(cl.clone());
        h.apply_asset_lock(cl);
        assert_eq!(h.info.tracked_asset_locks[&op].status, ChainLocked);

        for status in [Consumed, Broadcast, DrainCompleted, Consumed, Broadcast] {
            h.apply_asset_lock(asset_lock_stub(Shielded, status, op_id));
        }
        h.apply(rem_op());
        assert_eq!(
            (
                h.info.tracked_asset_locks[&op].operation_id,
                h.info.tracked_asset_locks[&op].status.clone()
            ),
            (op_id, DrainCompleted)
        );
    }

    #[test]
    fn round_trip_identities_dpns_block_times_profiles_and_payments() {
        let mut a = ApplyHarness::new();
        let mut b = ApplyHarness::new();
        assert_eq!(
            a.info
                .identity_manager
                .highest_registration_index(&WALLET_ID),
            None
        );

        let id1 = a.add_identity(1, 0);
        let id2 = a.add_identity(2, 5);
        assert_eq!(
            a.info
                .identity_manager
                .highest_registration_index(&WALLET_ID),
            Some(5)
        );

        // Add + double-apply idempotence.
        let snap1 = a.identity_snapshot(id1);
        b.apply(snap1.clone());
        b.apply(snap1);
        b.apply(a.identity_snapshot(id2));
        assert_eq!(
            b.info
                .identity_manager
                .highest_registration_index(&WALLET_ID),
            Some(5)
        );
        assert_eq!(b.managed(&id1).wallet_id, Some(WALLET_ID));

        // DPNS name + block times.
        let bt = BlockTime::new(100, 200, 1_700_000_000);
        let p = a.persister.clone();
        a.managed_mut(&id1).add_dpns_name(
            DpnsNameInfo {
                label: "alice".into(),
                acquired_at: Some(123_456),
            },
            &p,
        );
        a.managed_mut(&id1).update_balance_block_time(bt, &p);
        a.managed_mut(&id1).update_keys_sync_block_time(bt, &p);
        b.apply(a.identity_snapshot(id1));
        assert_eq!(
            b.managed(&id1).dpns_names.first().map(|n| n.label.as_str()),
            Some("alice")
        );
        assert_eq!(b.managed(&id1).last_updated_balance_block_time, Some(bt));
        assert_eq!(b.managed(&id1).last_synced_keys_block_time, Some(bt));

        // DashPay profile set -> clear, contact profile set -> avatar cleared.
        let profile = DashPayProfile {
            display_name: Some("alice".into()),
            bio: Some("test bio".into()),
            avatar_url: Some("https://example.com/avatar.png".into()),
            avatar_hash: Some([0xaa; 32]),
            avatar_fingerprint: Some([0xbb; 8]),
            public_message: Some("hello world".into()),
            core_payment_address: Some(vec![0x00; 21]),
            platform_payment_address: Some(vec![0x01; 21]),
            shielded_address: Some(vec![0x02; 43]),
        };
        a.managed_mut(&id1)
            .set_dashpay_profile(Some(profile.clone()), &p);
        a.managed_mut(&id1).dashpay_contact_profiles_mut().insert(
            id2,
            ContactProfileEntry {
                profile: Some(DashPayProfile {
                    display_name: Some("Bob".into()),
                    avatar_url: Some("https://x/b.png".into()),
                    ..Default::default()
                }),
                checked_at_ms: 100,
            },
        );
        b.apply(a.identity_snapshot(id1));
        assert_eq!(b.managed(&id1).dashpay().profile, Some(profile));
        assert_eq!(
            b.managed(&id1).dashpay().contact_profiles[&id2]
                .profile
                .as_ref()
                .and_then(|pr| pr.display_name.as_deref()),
            Some("Bob")
        );

        a.managed_mut(&id1).set_dashpay_profile(None, &p);
        a.managed_mut(&id1).dashpay_contact_profiles_mut().insert(
            id2,
            ContactProfileEntry {
                profile: Some(DashPayProfile {
                    display_name: Some("Bob".into()),
                    avatar_url: None,
                    ..Default::default()
                }),
                checked_at_ms: 200,
            },
        );
        b.apply(a.identity_snapshot(id1));
        assert_eq!(b.managed(&id1).dashpay().profile, None);
        assert_eq!(
            b.managed(&id1).dashpay().contact_profiles[&id2]
                .profile
                .as_ref()
                .and_then(|pr| pr.avatar_url.as_deref()),
            None
        );

        // Payment record + status overwrite.
        let tx_id = "a".repeat(64);
        let pending = PaymentEntry::new_sent(id2, 12_000, Some("lunch".into()));
        a.managed_mut(&id1)
            .record_dashpay_payment(tx_id.clone(), pending.clone(), &p)
            .expect("record");
        b.apply(a.identity_snapshot(id1));
        assert_eq!(
            b.managed(&id1).dashpay().payments.get(&tx_id),
            Some(&pending)
        );

        let mut confirmed = pending;
        confirmed.status = PaymentStatus::Confirmed;
        a.managed_mut(&id1)
            .record_dashpay_payment(tx_id.clone(), confirmed, &p)
            .expect("confirm");
        b.apply(a.identity_snapshot(id1));
        assert_eq!(
            b.managed(&id1).dashpay().payments[&tx_id].status,
            PaymentStatus::Confirmed
        );

        // Remove id2 on A and replay tombstone on B.
        a.info
            .identity_manager
            .remove_identity(&id2, &p)
            .expect("remove");
        let mut rem = IdentityChangeSet::default();
        rem.removed.insert(id2);
        b.apply(rem.into());
        assert_eq!(
            (
                a.info.identity_manager.identity_count(),
                b.info.identity_manager.identity_count()
            ),
            (1, 1)
        );
    }

    #[test]
    fn round_trip_contact_requests_remove_and_auto_establish() {
        let mut a = ApplyHarness::new();
        let mut b = ApplyHarness::new();
        let owner = a.add_identity(1, 0);
        b.add_identity(1, 0);
        let other = Identifier::from([2; 32]);
        let p = a.persister.clone();

        // Sent without incoming -> stays pending, then explicit remove_sent_contact_request.
        a.managed_mut(&owner)
            .add_sent_contact_request(test_request(1, 2), &p)
            .expect("sent");
        let mut sent_cs = ContactChangeSet::default();
        sent_cs.sent_requests.insert(
            SentContactRequestKey {
                owner_id: owner,
                recipient_id: other,
            },
            ContactRequestEntry {
                request: test_request(1, 2),
            },
        );
        b.apply(sent_cs.into());
        assert!(b
            .managed(&owner)
            .dashpay()
            .sent_contact_requests()
            .contains_key(&other));
        assert!(b
            .managed(&owner)
            .dashpay()
            .established_contacts()
            .is_empty());

        let (_, remove_cs) = a.managed_mut(&owner).remove_sent_contact_request(&other);
        b.apply(remove_cs.into());
        assert!(a
            .managed(&owner)
            .dashpay()
            .sent_contact_requests()
            .is_empty());
        assert!(b
            .managed(&owner)
            .dashpay()
            .sent_contact_requests()
            .is_empty());

        // Incoming then outgoing -> auto-establish on A, replay incoming + established on B.
        a.managed_mut(&owner)
            .add_incoming_contact_request(test_request(2, 1), &p)
            .expect("incoming");
        let mut in_cs = ContactChangeSet::default();
        in_cs.incoming_requests.insert(
            ReceivedContactRequestKey {
                owner_id: owner,
                sender_id: other,
            },
            ContactRequestEntry {
                request: test_request(2, 1),
            },
        );
        a.managed_mut(&owner)
            .add_sent_contact_request(test_request(1, 2), &p)
            .expect("auto-establish");
        let est = a.managed(&owner).dashpay().established_contacts()[&other].clone();
        let mut est_cs = ContactChangeSet::default();
        est_cs.established.insert(
            SentContactRequestKey {
                owner_id: owner,
                recipient_id: other,
            },
            est,
        );
        b.apply(in_cs.into());
        b.apply(est_cs.into());
        for h in [&a, &b] {
            let dp = h.managed(&owner).dashpay();
            assert!(dp.established_contacts().contains_key(&other));
            assert!(dp.sent_contact_requests().is_empty());
            assert!(dp.incoming_contact_requests().is_empty());
        }
    }
}
