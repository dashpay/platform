//! Changeset types for delta-based wallet persistence.
//!
//! Every wallet mutation produces a [`PlatformWalletChangeSet`] delta that is applied to in-memory
//! state and persisted atomically.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use dash_sdk::platform::address_sync::AddressFunds;
use dashcore::blockdata::transaction::{OutPoint, Transaction};
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::Txid;
use dpp::balances::credits::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID};
use dpp::prelude::{AssetLockProof, Identifier, Revision};
use key_wallet::account::AccountType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
use key_wallet::managed_account::transaction_record::{OutputRole, TransactionRecord};
use key_wallet::transaction_checking::{DerivedAddressInfo, TransactionContext};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::{AddressInfo, Network, PlatformP2PKHAddress, Utxo};
use key_wallet_manager::DerivedAddress;

use crate::changeset::dashpay_backfill::DashPayBackfillRecord;
use crate::changeset::merge::{
    extend_dedup_by_key, impl_merge_fields, merge_map_tombstone, merge_max_opt,
    merge_set_tombstone, Merge,
};
use crate::changeset::start_state::IdentityScanStateEntry;
use crate::changeset::wallet_accounting::apply_wallet_accounting;
use crate::changeset::ShieldedChangeSet;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::identity::state::managed_identity::{
    BlockTime, DpnsNameInfo, IdentityStatus, ManagedIdentity,
};
use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact, PaymentEntry,
};
use crate::wallet::platform_addresses::P2pqkhAddressEntry;
use crate::wallet::platform_wallet::WalletId;

// ---------------------------------------------------------------------------
// Core wallet changeset — projection of upstream `WalletEvent` data
// ---------------------------------------------------------------------------

/// Platform-owned projection of Core wallet deltas from `WalletEvent`.
///
/// Additive except [`Self::sweeps`]. Merge coalesces `records` by `txid` and `account_records` by
/// `(txid, account_type)` newest-wins, takes monotonic max for heights/chain-locks/highest-used,
/// appends UTXOs and `sweeps` in emission order, and applies newest-wins to locks and verdicts.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CoreChangeSet {
    /// Wallet-level folded transaction records (one per txid).
    pub records: Vec<TransactionRecord>,
    /// Per-account transaction record slices (contact-watch-only slices filtered out).
    #[cfg_attr(feature = "serde", serde(default))]
    pub account_records: Vec<TransactionRecord>,
    /// UTXOs spent by records in this batch.
    pub spent_utxos: Vec<Utxo>,
    /// UTXOs created by records in this batch.
    pub new_utxos: Vec<Utxo>,
    /// InstantSend locks for non-final records (last-write-wins per txid).
    pub instant_locks_for_non_final_records: BTreeMap<Txid, InstantLock>,
    /// `BlockProcessed.height` watermark (monotonic-max on merge).
    pub last_processed_height: Option<u32>,
    /// `SyncHeightAdvanced.height` filter-batch sync checkpoint.
    pub synced_height: Option<u32>,
    /// Whether `synced_height` is an intentional rewind (associative reset/advance composition).
    #[cfg_attr(feature = "serde", serde(default))]
    pub synced_height_is_rewind: bool,
    /// Freshly derived addresses deduped by `(account_type, pool_type, derivation_index)`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub addresses_derived: Vec<DerivedAddress>,
    /// Addresses marked used in this batch, deduped by `(account_type, pool_type, index)`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub addresses_marked_used: Vec<DerivedAddressInfo>,
    /// Post-batch highest-used derivation indexes per account (monotonic-max per slot).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub account_highest_used: BTreeMap<AccountType, HighestUsedIndexes>,
    /// Highest applied chain lock (monotonic-max by `block_height`).
    pub last_applied_chain_lock: Option<ChainLock>,
    /// Subtractive sweep batches in emission order (never reordered or collapsed).
    #[cfg_attr(feature = "serde", serde(default))]
    pub sweeps: Vec<SweepBatch>,
    /// Verdicts for `Received`/`Change` outputs not credited to the owning account's UTXO set.
    #[cfg_attr(feature = "serde", serde(default))]
    pub utxo_credit_verdicts: BTreeMap<OutPoint, UtxoCreditVerdict>,
    /// Outpoint lock/unlock deltas (`true` = locked, `false` = unlocked; newest-wins per outpoint).
    #[cfg_attr(feature = "serde", serde(default))]
    pub outpoint_locks: BTreeMap<OutPoint, bool>,
}

/// Why the engine did not credit a `Received` / `Change` output of an emitted record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UtxoCreditVerdict {
    /// Block at `height` was already observed spending this outpoint before output recognition.
    ObservedSpent { height: u32 },
    /// Unconfirmed transaction whose input a block already spent.
    Doomed,
    /// Not in `utxos` for an unspecified reason (spend/abandon/sweep between emit and drain).
    Uncredited,
}

/// One `TransactionsSwept` event: removed txids, winning txid, optional winner mined height, and
/// outpoints freed by the sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SweepBatch {
    pub txids: Vec<Txid>,
    pub superseded_by: Txid,
    #[cfg_attr(feature = "serde", serde(default))]
    pub winner_mined_height: Option<u32>,
    pub released_outpoints: Vec<OutPoint>,
}

/// Highest-used derivation index per pool slot for one account (`None` = unused / absent).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HighestUsedIndexes {
    pub external: Option<u32>,
    pub internal: Option<u32>,
}

impl HighestUsedIndexes {
    /// Monotonic-max merge per slot (`None` never overwrites `Some`).
    pub fn merge_max(&mut self, other: Self) {
        merge_max_opt(&mut self.external, other.external);
        merge_max_opt(&mut self.internal, other.internal);
    }
}

/// Fold per-account [`TransactionRecord`] slices sharing a txid into one wallet-level record, then
/// recompute wallet-level `net_amount` and `direction` via [`apply_wallet_accounting`].
pub(crate) fn fold_same_txid_records(records: &mut Vec<TransactionRecord>) {
    fold_groups(records);
    for record in records.iter_mut() {
        apply_wallet_accounting(record);
    }
}

fn fold_groups(records: &mut Vec<TransactionRecord>) {
    if records.len() < 2 {
        return;
    }
    let mut by_txid: BTreeMap<Txid, Vec<usize>> = BTreeMap::new();
    for (i, r) in records.iter().enumerate() {
        by_txid.entry(r.txid).or_default().push(i);
    }
    if by_txid.values().all(|g| g.len() < 2) {
        return;
    }

    let mut drop_idx: BTreeSet<usize> = BTreeSet::new();
    let mut folded: BTreeMap<usize, TransactionRecord> = BTreeMap::new();
    for group in by_txid.values().filter(|g| g.len() >= 2) {
        let base_pos = group
            .iter()
            .copied()
            .find(|&i| !records[i].input_details.is_empty())
            .unwrap_or(group[0]);
        let mut merged = records[base_pos].clone();
        let mut net: i64 = 0;
        let mut seen_inputs: BTreeSet<u32> = merged.input_details.iter().map(|d| d.index).collect();
        let mut seen_outputs: BTreeSet<u32> =
            merged.output_details.iter().map(|d| d.index).collect();

        for &i in group {
            let r = &records[i];
            net = net.saturating_add(r.net_amount);
            if merged.fee.is_none() {
                merged.fee = r.fee;
            }
            if i != base_pos {
                for d in &r.input_details {
                    if seen_inputs.insert(d.index) {
                        merged.input_details.push(d.clone());
                    }
                }
                for d in &r.output_details {
                    if seen_outputs.insert(d.index) {
                        merged.output_details.push(d.clone());
                    } else if matches!(d.role, OutputRole::Received | OutputRole::Change) {
                        // Owned role wins over another slice's account-local `Sent` classification.
                        if let Some(existing) = merged
                            .output_details
                            .iter_mut()
                            .find(|o| o.index == d.index)
                        {
                            if !matches!(existing.role, OutputRole::Received | OutputRole::Change) {
                                *existing = d.clone();
                            }
                        }
                    }
                }
                drop_idx.insert(i);
            }
            if context_rank(&r.context) > context_rank(&merged.context) {
                merged.context = r.context.clone();
            }
        }
        drop_idx.insert(base_pos);
        let first_pos = group[0];
        drop_idx.remove(&first_pos);
        merged.net_amount = net;
        folded.insert(first_pos, merged);
    }

    let old = std::mem::take(records);
    for (i, r) in old.into_iter().enumerate() {
        if let Some(merged) = folded.remove(&i) {
            records.push(merged);
        } else if !drop_idx.contains(&i) {
            records.push(r);
        }
    }
}

/// Unified in-place record coalescing shared by `CoreChangeSet::merge` and
/// [`coalesce_account_records`]. Preserves the first-seen slot order and replaces an existing
/// record only when `should_replace(existing, incoming)` returns `true`.
fn coalesce_records<K: Hash + Eq>(
    existing: &mut Vec<TransactionRecord>,
    incoming: Vec<TransactionRecord>,
    key: impl Fn(&TransactionRecord) -> K,
    mut should_replace: impl FnMut(&TransactionRecord, &TransactionRecord) -> bool,
) {
    if incoming.is_empty() {
        return;
    }
    if existing.is_empty() && incoming.len() == 1 {
        *existing = incoming;
        return;
    }
    let mut index: HashMap<K, usize> = existing
        .iter()
        .enumerate()
        .map(|(i, r)| (key(r), i))
        .collect();
    for r in incoming {
        match index.entry(key(&r)) {
            Entry::Occupied(slot) => {
                let pos = *slot.get();
                if should_replace(&existing[pos], &r) {
                    existing[pos] = r;
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(existing.len());
                existing.push(r);
            }
        }
    }
}

/// Keep one record per `(txid, account_type)`: higher [`context_rank`] wins wholesale; on equal
/// rank the later record wins.
pub(crate) fn coalesce_account_records(records: &mut Vec<TransactionRecord>) {
    if records.len() < 2 {
        return;
    }
    let incoming = std::mem::take(records);
    coalesce_records(
        records,
        incoming,
        |r| (r.txid, r.account_type),
        |prev, next| context_rank(&next.context) >= context_rank(&prev.context),
    );
}

fn context_rank(context: &TransactionContext) -> u8 {
    match context {
        TransactionContext::Mempool => 0,
        TransactionContext::InstantSend(_) => 1,
        TransactionContext::InBlock(_) => 2,
        TransactionContext::InChainLockedBlock(_) => 3,
    }
}

impl Merge for CoreChangeSet {
    fn merge(&mut self, other: Self) {
        // Drop older credit verdicts for outputs re-projected or outright credited by `other`.
        if !self.utxo_credit_verdicts.is_empty() {
            let reprojected: HashSet<OutPoint> = other
                .records
                .iter()
                .chain(other.account_records.iter())
                .flat_map(|record| {
                    record
                        .output_details
                        .iter()
                        .filter(|d| matches!(d.role, OutputRole::Received | OutputRole::Change))
                        .map(move |d| OutPoint {
                            txid: record.txid,
                            vout: d.index,
                        })
                })
                .collect();
            let credited: HashSet<OutPoint> = other.new_utxos.iter().map(|u| u.outpoint).collect();
            self.utxo_credit_verdicts
                .retain(|op, _| !reprojected.contains(op) && !credited.contains(op));
        }

        // A later record reinstating a previously swept txid retracts it from earlier sweeps.
        if !other.records.is_empty() && !self.sweeps.is_empty() {
            let reinstated: HashSet<Txid> = other.records.iter().map(|r| r.txid).collect();
            for batch in &mut self.sweeps {
                batch.txids.retain(|txid| !reinstated.contains(txid));
            }
            self.sweeps.retain(|batch| !batch.txids.is_empty());
        }

        coalesce_records(&mut self.records, other.records, |r| r.txid, |_, _| true);
        coalesce_records(
            &mut self.account_records,
            other.account_records,
            |r| (r.txid, r.account_type),
            |_, _| true,
        );
        self.spent_utxos.extend(other.spent_utxos);
        self.new_utxos.extend(other.new_utxos);
        self.instant_locks_for_non_final_records
            .extend(other.instant_locks_for_non_final_records);

        merge_max_opt(&mut self.last_processed_height, other.last_processed_height);
        if let Some(h) = other.synced_height {
            if other.synced_height_is_rewind {
                self.synced_height = Some(h);
                self.synced_height_is_rewind = true;
            } else {
                if self.synced_height.is_none() {
                    self.synced_height_is_rewind = false;
                }
                merge_max_opt(&mut self.synced_height, Some(h));
            }
        }
        if let Some(other_cl) = other.last_applied_chain_lock {
            if self
                .last_applied_chain_lock
                .as_ref()
                .is_none_or(|e| other_cl.block_height >= e.block_height)
            {
                self.last_applied_chain_lock = Some(other_cl);
            }
        }

        extend_dedup_by_key(&mut self.addresses_derived, other.addresses_derived, |d| {
            (d.account_type, d.pool_type, d.derivation_index)
        });
        extend_dedup_by_key(
            &mut self.addresses_marked_used,
            other.addresses_marked_used,
            |d| (d.account_type, d.pool_type, d.info.index),
        );
        for (account_type, indexes) in other.account_highest_used {
            self.account_highest_used
                .entry(account_type)
                .or_default()
                .merge_max(indexes);
        }

        self.sweeps.extend(other.sweeps);
        self.utxo_credit_verdicts.extend(other.utxo_credit_verdicts);
        self.outpoint_locks.extend(other.outpoint_locks);
    }

    fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.account_records.is_empty()
            && self.sweeps.is_empty()
            && self.spent_utxos.is_empty()
            && self.new_utxos.is_empty()
            && self.instant_locks_for_non_final_records.is_empty()
            && self.last_processed_height.is_none()
            && self.synced_height.is_none()
            && self.addresses_derived.is_empty()
            && self.addresses_marked_used.is_empty()
            && self.account_highest_used.is_empty()
            && self.last_applied_chain_lock.is_none()
            && self.utxo_credit_verdicts.is_empty()
            && self.outpoint_locks.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Identities
// ---------------------------------------------------------------------------

/// Scalar-only snapshot of a [`ManagedIdentity`] (keys live in [`IdentityKeysChangeSet`],
/// contacts live in [`ContactChangeSet`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityEntry {
    pub id: Identifier,
    pub balance: Credits,
    /// Monotonic gate for replacing `balance`, `revision`, and `last_updated_balance_block_time`.
    pub revision: Revision,
    pub identity_index: Option<u32>,
    pub last_updated_balance_block_time: Option<BlockTime>,
    pub last_synced_keys_block_time: Option<BlockTime>,
    pub dpns_names: Vec<DpnsNameInfo>,
    pub contested_dpns_names: Vec<String>,
    pub status: IdentityStatus,
    pub wallet_id: Option<[u8; 32]>,
    pub dashpay_profile: Option<DashPayProfile>,
    pub dashpay_payments: BTreeMap<String, PaymentEntry>,
    pub contact_profiles: BTreeMap<Identifier, ContactProfileEntry>,
    /// Union on merge; explicit removals go through `ContactChangeSet::unignored`.
    pub ignored_senders: BTreeSet<Identifier>,
}

impl IdentityEntry {
    pub fn from_managed(managed: &ManagedIdentity) -> Self {
        let (balance, last_updated_balance_block_time) = managed.balance_snapshot_for_persistence();
        Self {
            id: managed.identity.id(),
            balance,
            revision: managed.identity.revision(),
            identity_index: managed.identity_index,
            last_updated_balance_block_time,
            last_synced_keys_block_time: managed.last_synced_keys_block_time,
            dpns_names: managed.dpns_names.clone(),
            contested_dpns_names: managed.contested_dpns_names.clone(),
            status: managed.status,
            wallet_id: managed.wallet_id,
            dashpay_profile: managed.dashpay().profile.clone(),
            dashpay_payments: managed.dashpay().payments.clone(),
            contact_profiles: managed.dashpay().contact_profiles.clone(),
            ignored_senders: managed.dashpay().ignored_senders().clone(),
        }
    }
}

/// Wallet slot `(identity_index, key_index)` for an identity key; clients derive by key type and
/// verify against the key's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeyDerivationIndices {
    pub identity_index: u32,
    pub key_index: u32,
}

/// Raw `(wallet_id, identity_index, key_index)` derivation breadcrumb.
pub type KeyDerivationBreadcrumb = ([u8; 32], u32, u32);

/// Public key paired with its optional derivation breadcrumb.
pub struct KeyWithBreadcrumb {
    pub key: IdentityPublicKey,
    pub breadcrumb: Option<KeyDerivationBreadcrumb>,
}

/// Single identity-key entry in [`IdentityKeysChangeSet`] (no private material).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeyEntry {
    pub identity_id: Identifier,
    pub key_id: KeyID,
    pub public_key: IdentityPublicKey,
    /// Precomputed 20-byte `RIPEMD160(SHA256(compressed_pubkey))`.
    pub public_key_hash: [u8; 20],
    pub wallet_id: Option<[u8; 32]>,
    /// `None` supplies no new coordinates; updates preserve an existing breadcrumb for the same key.
    pub derivation_indices: Option<IdentityKeyDerivationIndices>,
}

/// Changes to per-identity key storage keyed by `(identity_id, key_id)`.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeysChangeSet {
    pub upserts: BTreeMap<(Identifier, KeyID), IdentityKeyEntry>,
    pub removed: BTreeSet<(Identifier, KeyID)>,
}

impl Merge for IdentityKeysChangeSet {
    fn merge(&mut self, other: Self) {
        for (id, mut entry) in other.upserts {
            if entry.derivation_indices.is_none() {
                if let Some(earlier) = self.upserts.get(&id) {
                    let same_key = earlier.public_key_hash == entry.public_key_hash
                        && earlier.public_key.key_type() == entry.public_key.key_type()
                        && earlier.public_key.data() == entry.public_key.data();
                    let same_scope =
                        entry.wallet_id.is_none() || entry.wallet_id == earlier.wallet_id;
                    if earlier.derivation_indices.is_some() && same_key && same_scope {
                        entry.wallet_id = earlier.wallet_id;
                        entry.derivation_indices = earlier.derivation_indices;
                    }
                }
            }
            self.upserts.insert(id, entry);
        }
        self.removed.extend(other.removed);
    }

    fn is_empty(&self) -> bool {
        self.upserts.is_empty() && self.removed.is_empty()
    }
}

/// Changes to the identity store (emitters produce at most one of upsert/remove per key per round).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityChangeSet {
    pub identities: BTreeMap<Identifier, IdentityEntry>,
    pub removed: BTreeSet<Identifier>,
}

impl Merge for IdentityChangeSet {
    fn merge(&mut self, other: Self) {
        for (id, entry) in other.identities {
            self.identities
                .entry(id)
                .and_modify(|existing| {
                    if entry.revision >= existing.revision {
                        existing.balance = entry.balance;
                        existing.revision = entry.revision;
                        existing.last_updated_balance_block_time =
                            entry.last_updated_balance_block_time;
                    }
                    existing.last_synced_keys_block_time = entry.last_synced_keys_block_time;
                    existing.status = entry.status;
                    existing.wallet_id = entry.wallet_id;
                    existing.dashpay_profile = entry.dashpay_profile.clone();
                    existing.dpns_names = entry.dpns_names.clone();
                    existing.contested_dpns_names = entry.contested_dpns_names.clone();
                    existing
                        .dashpay_payments
                        .extend(entry.dashpay_payments.clone());
                    existing
                        .contact_profiles
                        .extend(entry.contact_profiles.clone());
                    existing
                        .ignored_senders
                        .extend(entry.ignored_senders.iter().copied());
                })
                .or_insert(entry);
        }
        self.removed.extend(other.removed);
    }

    fn is_empty(&self) -> bool {
        self.identities.is_empty() && self.removed.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Contacts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactRequestEntry {
    pub request: ContactRequest,
}

/// Key for sent contact requests (`owner_id` -> `recipient_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SentContactRequestKey {
    pub owner_id: Identifier,
    pub recipient_id: Identifier,
}

/// Key for incoming contact requests (`owner_id` <- `sender_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReceivedContactRequestKey {
    pub owner_id: Identifier,
    pub sender_id: Identifier,
}

/// Changes to the DashPay contact store.
///
/// Insert-vs-tombstone pairs (`sent_requests`/`removed_sent`, `incoming_requests`/`removed_incoming`,
/// `ignored`/`unignored`, `private_shielded_addresses`/`removed_private_shielded_addresses`) are
/// reconciled last-operation-wins per key so insert and tombstone sets stay disjoint.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactChangeSet {
    pub sent_requests: BTreeMap<SentContactRequestKey, ContactRequestEntry>,
    pub removed_sent: BTreeSet<SentContactRequestKey>,
    pub incoming_requests: BTreeMap<ReceivedContactRequestKey, ContactRequestEntry>,
    pub removed_incoming: BTreeSet<ReceivedContactRequestKey>,
    pub established: BTreeMap<SentContactRequestKey, EstablishedContact>,
    pub ignored: BTreeSet<(Identifier, Identifier)>,
    pub unignored: BTreeSet<(Identifier, Identifier)>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub private_contact_requests_positions: BTreeMap<Identifier, PrivateContactRequestsPosition>,
    #[cfg_attr(
        feature = "serde",
        serde(
            default,
            with = "crate::changeset::serde_adapters::private_shielded_addresses"
        )
    )]
    pub private_shielded_addresses: BTreeMap<(Identifier, Identifier), [u8; 43]>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub removed_private_shielded_addresses: BTreeSet<(Identifier, Identifier)>,
}

/// Read cursor and scanning-key fingerprint for DashPay's private contact request store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PrivateContactRequestsPosition {
    pub position: u64,
    pub key_fingerprint: [u8; 32],
    /// Set while a private contact payment may still be unresolved; holds public requests until
    /// shielded restoration clears it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub private_payments_unresolved: bool,
}

impl Merge for ContactChangeSet {
    fn merge(&mut self, other: Self) {
        merge_map_tombstone(
            &mut self.sent_requests,
            &mut self.removed_sent,
            other.sent_requests,
            other.removed_sent,
        );
        merge_map_tombstone(
            &mut self.incoming_requests,
            &mut self.removed_incoming,
            other.incoming_requests,
            other.removed_incoming,
        );
        self.established.extend(other.established);
        merge_set_tombstone(
            &mut self.ignored,
            &mut self.unignored,
            other.ignored,
            other.unignored,
        );
        self.private_contact_requests_positions
            .extend(other.private_contact_requests_positions);
        merge_map_tombstone(
            &mut self.private_shielded_addresses,
            &mut self.removed_private_shielded_addresses,
            other.private_shielded_addresses,
            other.removed_private_shielded_addresses,
        );
    }

    fn is_empty(&self) -> bool {
        self.sent_requests.is_empty()
            && self.removed_sent.is_empty()
            && self.incoming_requests.is_empty()
            && self.removed_incoming.is_empty()
            && self.established.is_empty()
            && self.ignored.is_empty()
            && self.unignored.is_empty()
            && self.private_contact_requests_positions.is_empty()
            && self.private_shielded_addresses.is_empty()
            && self.removed_private_shielded_addresses.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Platform Addresses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlatformAddressBalanceEntry {
    pub wallet_id: WalletId,
    pub account_index: u32,
    pub address_index: u32,
    pub address: PlatformP2PKHAddress,
    #[cfg_attr(
        feature = "serde",
        serde(with = "crate::changeset::serde_adapters::address_funds")
    )]
    pub funds: AddressFunds,
}

/// Changes to a wallet's platform address balances and per-wallet sync cursor.
///
/// Cursor parts replace on `Some` (even if lower or zero) so a `Some(0)` timestamp forcing a tree
/// rescan is preserved.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlatformAddressChangeSet {
    pub addresses: Vec<PlatformAddressBalanceEntry>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub p2pqkh_addresses: Vec<P2pqkhAddressEntry>,
    pub sync_height: Option<u64>,
    pub sync_timestamp: Option<u64>,
    pub last_known_recent_block: Option<u64>,
}

impl_merge_fields!(PlatformAddressChangeSet {
    extend: addresses,
    extend: p2pqkh_addresses,
    opt_replace: sync_height,
    opt_replace: sync_timestamp,
    opt_replace: last_known_recent_block,
});

// ---------------------------------------------------------------------------
// Asset Locks
// ---------------------------------------------------------------------------

/// Changes to the asset-lock store.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AssetLockChangeSet {
    pub asset_locks: BTreeMap<OutPoint, AssetLockEntry>,
    pub removed: BTreeSet<OutPoint>,
}

/// Byte length of a raw Orchard payment address (`OrchardAddress::to_raw_bytes`).
pub const SHIELDED_RECIPIENT_SIZE: usize = 43;

/// Raw 43-byte Orchard payment address carried independently of the `shielded` feature.
pub type ShieldedRecipientRaw = [u8; SHIELDED_RECIPIENT_SIZE];

/// Single asset-lock entry in [`AssetLockChangeSet`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AssetLockEntry {
    #[cfg_attr(feature = "serde", serde(default))]
    pub operation_id: Option<[u8; 16]>,
    pub out_point: OutPoint,
    pub transaction: Transaction,
    pub account_index: u32,
    #[cfg_attr(
        feature = "serde",
        serde(with = "crate::changeset::serde_adapters::asset_lock_funding_type")
    )]
    pub funding_type: AssetLockFundingType,
    pub identity_index: u32,
    pub amount_duffs: u64,
    pub status: AssetLockStatus,
    #[cfg_attr(
        feature = "serde",
        serde(with = "crate::changeset::serde_adapters::optional_asset_lock_proof")
    )]
    pub proof: Option<AssetLockProof>,
    #[cfg_attr(
        feature = "serde",
        serde(
            default,
            with = "crate::changeset::serde_adapters::optional_shielded_recipient"
        )
    )]
    pub shielded_recipient: Option<ShieldedRecipientRaw>,
}

impl AssetLockEntry {
    /// Preserve immutable `operation_id` and `shielded_recipient` when folding a possibly stale
    /// snapshot; returns `false` on a conflicting UUID or recipient so the caller discards it.
    #[must_use = "a conflicting operation snapshot must not be applied"]
    pub(crate) fn preserve_recovery_metadata(
        &mut self,
        previous_operation_id: Option<[u8; 16]>,
        previous_shielded_recipient: Option<ShieldedRecipientRaw>,
    ) -> bool {
        if let Some(previous_id) = previous_operation_id {
            if self
                .operation_id
                .is_some_and(|incoming| incoming != previous_id)
            {
                tracing::warn!(out_point = %self.out_point, "Ignoring asset-lock snapshot with a conflicting operation ID");
                return false;
            }
            self.operation_id = Some(previous_id);
        }
        if let Some(previous_recipient) = previous_shielded_recipient {
            if self
                .shielded_recipient
                .is_some_and(|incoming| incoming != previous_recipient)
            {
                tracing::warn!(out_point = %self.out_point, "Ignoring asset-lock snapshot with a conflicting shielded recipient");
                return false;
            }
            self.shielded_recipient = Some(previous_recipient);
        }
        true
    }

    /// Validate recovery metadata and terminality (`DrainCompleted`/`Consumed`) against an
    /// existing record. Returns `true` if `self` should replace the existing record; otherwise
    /// backfills any newly supplied metadata into `existing_*` and returns `false`.
    pub(crate) fn fold_into_existing(
        &mut self,
        existing_status: AssetLockStatus,
        existing_operation_id: &mut Option<[u8; 16]>,
        existing_shielded_recipient: &mut Option<ShieldedRecipientRaw>,
    ) -> bool {
        if !self.preserve_recovery_metadata(*existing_operation_id, *existing_shielded_recipient) {
            return false;
        }
        if existing_status == AssetLockStatus::DrainCompleted
            || (existing_status.is_consumed() && !self.status.is_consumed())
        {
            *existing_operation_id = self.operation_id;
            *existing_shielded_recipient = self.shielded_recipient;
            return false;
        }
        true
    }
}

impl Merge for AssetLockChangeSet {
    fn merge(&mut self, other: Self) {
        for (out_point, mut entry) in other.asset_locks {
            if let Some(existing) = self.asset_locks.get_mut(&out_point) {
                if !entry.fold_into_existing(
                    existing.status.clone(),
                    &mut existing.operation_id,
                    &mut existing.shielded_recipient,
                ) {
                    continue;
                }
            }
            self.removed.remove(&out_point);
            self.asset_locks.insert(out_point, entry);
        }
        for out_point in other.removed {
            let consumed = self
                .asset_locks
                .get(&out_point)
                .is_some_and(|entry| entry.status.is_consumed());
            if !consumed {
                self.asset_locks.remove(&out_point);
                self.removed.insert(out_point);
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.asset_locks.is_empty() && self.removed.is_empty()
    }
}

// ---------------------------------------------------------------------------
// DashPay Invitations (DIP-13)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InvitationStatus {
    Created,
    Claimed,
    Reclaimed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InvitationEntry {
    pub out_point: OutPoint,
    pub funding_index: u32,
    pub amount_duffs: u64,
    pub expiry_unix: u32,
    pub created_at_secs: u32,
    pub has_inviter: bool,
    pub status: InvitationStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InvitationChangeSet {
    pub invitations: BTreeMap<OutPoint, InvitationEntry>,
    pub removed: BTreeSet<OutPoint>,
}

impl_merge_fields!(InvitationChangeSet {
    extend: invitations,
    extend: removed,
});

// ---------------------------------------------------------------------------
// DPNS name states (username marketplace)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DpnsNameSaleStatus {
    Owned,
    Sold { to: Identifier },
    Transferred { to: Identifier },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DpnsNameStateEntry {
    pub document_id: Identifier,
    pub wallet_identity_id: Identifier,
    pub label: String,
    pub normalized_label: String,
    pub normalized_parent_domain_name: String,
    pub price: Option<Credits>,
    pub status: DpnsNameSaleStatus,
    pub created_at_ms: Option<u64>,
    pub updated_at_ms: Option<u64>,
    pub transferred_at_ms: Option<u64>,
    pub last_synced_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DpnsNameStateChangeSet {
    pub names: BTreeMap<Identifier, DpnsNameStateEntry>,
    pub removed: BTreeSet<Identifier>,
}

impl Merge for DpnsNameStateChangeSet {
    fn merge(&mut self, other: Self) {
        merge_map_tombstone(
            &mut self.names,
            &mut self.removed,
            other.names,
            other.removed,
        );
    }

    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.removed.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Token Balances
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TokenBalanceChangeSet {
    pub balances: BTreeMap<(Identifier, Identifier), u64>,
    pub removed_balances: BTreeSet<(Identifier, Identifier)>,
}

impl_merge_fields!(TokenBalanceChangeSet {
    extend: balances,
    extend: removed_balances,
});

// ---------------------------------------------------------------------------
// Wallet registration metadata + per-account spec / address-pool snapshots
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WalletMetadataEntry {
    pub network: Network,
    pub wallet_group_id: [u8; 32],
    pub birth_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AccountRegistrationEntry {
    pub account_type: AccountType,
    pub account_xpub: ExtendedPubKey,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProviderKeyExtendedPubKey {
    #[cfg(feature = "bls")]
    Bls(key_wallet::derivation_bls_bip32::ExtendedBLSPubKey),
    #[cfg(feature = "eddsa")]
    EdDSA(key_wallet::derivation_slip10::ExtendedEd25519PubKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProviderPlatformNodePubKey {
    pub index: u32,
    pub public_key: [u8; 32],
    pub node_id: [u8; 20],
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProviderKeyAccountEntry {
    pub account_type: AccountType,
    pub extended_public_key: ProviderKeyExtendedPubKey,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AccountAddressPoolEntry {
    pub account_type: AccountType,
    pub pool_type: AddressPoolType,
    pub addresses: Vec<AddressInfo>,
}

/// Snapshot non-empty address pools of one account into [`AccountAddressPoolEntry`] rows.
pub(crate) fn account_address_pool_entries<'a>(
    account_type: AccountType,
    pools: impl IntoIterator<Item = &'a AddressPool>,
) -> Vec<AccountAddressPoolEntry> {
    pools
        .into_iter()
        .filter_map(|pool| {
            let addresses: Vec<AddressInfo> = pool.addresses().values().cloned().collect();
            (!addresses.is_empty()).then(|| AccountAddressPoolEntry {
                account_type,
                pool_type: pool.pool_type(),
                addresses,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Deferred contact-crypto queue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PendingContactCryptoOp {
    RegisterReceiving,
    RegisterExternal {
        encrypted_public_key: Vec<u8>,
        our_decryption_key_index: u32,
        contact_encryption_key_index: u32,
    },
    ContactInfoDecrypt,
    AutoAccept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PendingContactCryptoKind {
    RegisterReceiving,
    RegisterExternal,
    ContactInfoDecrypt,
    AutoAccept,
}

impl PendingContactCryptoOp {
    pub fn kind(&self) -> PendingContactCryptoKind {
        match self {
            Self::RegisterReceiving => PendingContactCryptoKind::RegisterReceiving,
            Self::RegisterExternal { .. } => PendingContactCryptoKind::RegisterExternal,
            Self::ContactInfoDecrypt => PendingContactCryptoKind::ContactInfoDecrypt,
            Self::AutoAccept => PendingContactCryptoKind::AutoAccept,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingContactCrypto {
    pub owner_identity_id: Identifier,
    pub contact_id: Identifier,
    pub op: PendingContactCryptoOp,
    pub enqueued_at_ms: u64,
}

impl PendingContactCrypto {
    pub fn key(&self) -> PendingContactCryptoKey {
        PendingContactCryptoKey {
            owner_identity_id: self.owner_identity_id,
            contact_id: self.contact_id,
            kind: self.op.kind(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingContactCryptoKey {
    pub owner_identity_id: Identifier,
    pub contact_id: Identifier,
    pub kind: PendingContactCryptoKind,
}

/// Upsert `entry` into `queue` keyed by [`PendingContactCryptoKey`] (latest payload wins).
pub fn upsert_pending_contact_crypto(
    queue: &mut Vec<PendingContactCrypto>,
    entry: PendingContactCrypto,
) {
    if let Some(slot) = queue.iter_mut().find(|e| e.key() == entry.key()) {
        *slot = entry;
    } else {
        queue.push(entry);
    }
}

// ---------------------------------------------------------------------------
// Top-Level PlatformWalletChangeSet
// ---------------------------------------------------------------------------

pub(crate) type PaymentOverlay = BTreeMap<Identifier, BTreeMap<String, PaymentEntry>>;

/// Fold `other` into `target` with last-write-wins per `(owner, txid)`.
pub(crate) fn merge_payment_overlays(target: &mut PaymentOverlay, other: PaymentOverlay) {
    for (id, payments) in other {
        target.entry(id).or_default().extend(payments);
    }
}

/// Top-level delta encompassing all wallet state changes from an operation.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlatformWalletChangeSet {
    pub core: Option<CoreChangeSet>,
    pub identities: Option<IdentityChangeSet>,
    pub identity_keys: Option<IdentityKeysChangeSet>,
    pub contacts: Option<ContactChangeSet>,
    pub platform_addresses: Option<PlatformAddressChangeSet>,
    pub asset_locks: Option<AssetLockChangeSet>,
    pub invitations: Option<InvitationChangeSet>,
    pub dpns_name_states: Option<DpnsNameStateChangeSet>,
    pub token_balances: Option<TokenBalanceChangeSet>,
    pub dashpay_profiles: Option<BTreeMap<Identifier, Option<DashPayProfile>>>,
    pub dashpay_payments_overlay: Option<BTreeMap<Identifier, BTreeMap<String, PaymentEntry>>>,
    pub wallet_metadata: Option<WalletMetadataEntry>,
    pub identity_scan_state: Option<IdentityScanStateEntry>,
    pub dashpay_backfill: Option<DashPayBackfillRecord>,
    pub account_registrations: Vec<AccountRegistrationEntry>,
    pub provider_key_account_registrations: Vec<ProviderKeyAccountEntry>,
    pub account_address_pools: Vec<AccountAddressPoolEntry>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub account_pool_resets: Vec<AccountType>,
    pub pending_contact_crypto_added: Vec<PendingContactCrypto>,
    pub pending_contact_crypto_cleared: Vec<PendingContactCryptoKey>,
    #[cfg_attr(all(feature = "serde", not(feature = "shielded")), serde(skip))]
    pub shielded: Option<ShieldedChangeSet>,
}

macro_rules! impl_from_sub_changeset {
    ( $( $sub:ty => $field:ident ),* $(,)? ) => {
        $(
            impl From<$sub> for PlatformWalletChangeSet {
                fn from(cs: $sub) -> Self {
                    Self {
                        $field: Some(cs),
                        ..Default::default()
                    }
                }
            }
        )*
    };
}

impl_from_sub_changeset! {
    PlatformAddressChangeSet => platform_addresses,
    IdentityChangeSet => identities,
    IdentityKeysChangeSet => identity_keys,
    ContactChangeSet => contacts,
    AssetLockChangeSet => asset_locks,
    TokenBalanceChangeSet => token_balances,
    DpnsNameStateChangeSet => dpns_name_states,
}

fn evict_reset_pool_rows(this: &mut PlatformWalletChangeSet, other: &PlatformWalletChangeSet) {
    if other.account_pool_resets.is_empty() {
        return;
    }
    let is_reset = |account: &AccountType| other.account_pool_resets.contains(account);
    this.account_address_pools
        .retain(|e| !is_reset(&e.account_type));
    if let Some(core) = this.core.as_mut() {
        core.addresses_derived
            .retain(|d| !is_reset(&d.account_type));
        core.addresses_marked_used
            .retain(|u| !is_reset(&u.account_type));
    }
}

impl_merge_fields!(PlatformWalletChangeSet {
    @pre evict_reset_pool_rows;
    merge: core,
    merge: identities,
    merge: identity_keys,
    merge: contacts,
    merge: platform_addresses,
    merge: asset_locks,
    merge: invitations,
    merge: dpns_name_states,
    merge: token_balances,
    opt_map_extend: dashpay_profiles,
    payment_overlay: dashpay_payments_overlay,
    opt_replace: wallet_metadata,
    scan_state: identity_scan_state,
    opt_replace: dashpay_backfill,
    extend: account_registrations,
    extend: provider_key_account_registrations,
    extend: account_address_pools,
    dedup_vec: account_pool_resets,
    extend: pending_contact_crypto_added,
    extend: pending_contact_crypto_cleared,
    merge: shielded,
});

#[cfg(all(test, feature = "serde"))]
mod serde_compat_tests {
    use super::*;

    #[test]
    fn sweeps_serde_compat_and_round_trip() {
        let pre_sweep = r#"{
            "records": [], "spent_utxos": [], "new_utxos": [],
            "instant_locks_for_non_final_records": {},
            "last_processed_height": 1000, "synced_height": 900,
            "account_highest_used": {}, "last_applied_chain_lock": null
        }"#;
        let cs: CoreChangeSet = serde_json::from_str(pre_sweep).expect("pre-sweep deserializes");
        assert!(cs.sweeps.is_empty());
        assert_eq!(
            (cs.last_processed_height, cs.synced_height),
            (Some(1000), Some(900))
        );

        let batch = SweepBatch {
            txids: vec![Txid::from_byte_array([0x11; 32])],
            superseded_by: Txid::from_byte_array([0x22; 32]),
            winner_mined_height: Some(4_242),
            released_outpoints: vec![OutPoint::new(Txid::from_byte_array([0x33; 32]), 7)],
        };
        let encoded = serde_json::to_string(&CoreChangeSet {
            sweeps: vec![batch.clone()],
            ..Default::default()
        })
        .expect("serialize");
        let decoded: CoreChangeSet = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded.sweeps, vec![batch]);
    }
}

#[cfg(test)]
mod tests {
    use dashcore::{Address, BlockHash, PubkeyHash, PublicKey, ScriptBuf, TxOut};
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use key_wallet::account::StandardAccountType;
    use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressState, PublicKeyType};
    use key_wallet::managed_account::transaction_record::{
        InputDetail, OutputDetail, TransactionDirection,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::BlockInfo;

    use super::*;
    use crate::test_support::core_fixtures::spend_of;

    const TEST_PUBKEY_G: [u8; 33] = [
        0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87,
        0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16,
        0xf8, 0x17, 0x98,
    ];

    fn bip44_0() -> AccountType {
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        }
    }

    fn contact_account(friend: u8) -> AccountType {
        AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [1; 32],
            friend_identity_id: [friend; 32],
        }
    }

    fn outpoint(byte: u8, vout: u32) -> OutPoint {
        OutPoint::new(Txid::from_byte_array([byte; 32]), vout)
    }

    fn asset_lock_entry(op: OutPoint, status: AssetLockStatus) -> AssetLockEntry {
        AssetLockEntry {
            operation_id: None,
            shielded_recipient: None,
            out_point: op,
            transaction: Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount_duffs: 1,
            status,
            proof: None,
        }
    }

    fn dpns_entry(
        doc: Identifier,
        identity: Identifier,
        price: Option<Credits>,
        status: DpnsNameSaleStatus,
    ) -> DpnsNameStateEntry {
        DpnsNameStateEntry {
            document_id: doc,
            wallet_identity_id: identity,
            label: "Alice".into(),
            normalized_label: "a11ce".into(),
            normalized_parent_domain_name: "dash".into(),
            price,
            status,
            created_at_ms: Some(1),
            updated_at_ms: None,
            transferred_at_ms: None,
            last_synced_at_ms: 2,
        }
    }

    fn identity_stub(id: Identifier) -> IdentityEntry {
        IdentityEntry {
            id,
            balance: 0,
            revision: 0,
            identity_index: None,
            last_updated_balance_block_time: None,
            last_synced_keys_block_time: None,
            dpns_names: Vec::new(),
            contested_dpns_names: Vec::new(),
            status: IdentityStatus::Unknown,
            wallet_id: None,
            dashpay_profile: None,
            dashpay_payments: BTreeMap::new(),
            contact_profiles: BTreeMap::new(),
            ignored_senders: BTreeSet::new(),
        }
    }

    fn stub_marked_used(
        account_type: AccountType,
        pool_type: AddressPoolType,
        index: u32,
    ) -> DerivedAddressInfo {
        let pubkey = PublicKey::from_slice(&TEST_PUBKEY_G).expect("valid pubkey");
        DerivedAddressInfo {
            account_type,
            pool_type,
            info: AddressInfo {
                address: Address::p2pkh(&pubkey, Network::Testnet),
                public_key: Some(PublicKeyType::ECDSA(TEST_PUBKEY_G.to_vec())),
                index,
                path: DerivationPath::from(vec![
                    ChildNumber::Normal(ChildIndex::ZERO),
                    ChildNumber::Normal(ChildIndex::new(index).expect("child")),
                ]),
                state: AddressState::Used,
            },
        }
    }

    fn record_stub(
        txid_byte: u8,
        account_type: AccountType,
        outputs: &[(u32, OutputRole)],
    ) -> TransactionRecord {
        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let mut record = TransactionRecord::new(
            tx,
            account_type,
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            outputs
                .iter()
                .map(|&(index, role)| OutputDetail {
                    index,
                    role,
                    address: None,
                    value: 1,
                })
                .collect(),
            0,
        );
        record.txid = Txid::from_byte_array([txid_byte; 32]);
        record
    }

    #[test]
    fn account_pool_resets_evict_earlier_pool_and_core_rows() {
        let (replaced, other) = (contact_account(2), contact_account(3));
        let pool = |account_type| AccountAddressPoolEntry {
            account_type,
            pool_type: AddressPoolType::Absent,
            addresses: Vec::new(),
        };
        let derived = |account_type, idx| {
            let used = stub_marked_used(account_type, AddressPoolType::Absent, idx);
            DerivedAddress {
                account_type,
                pool_type: used.pool_type,
                derivation_index: idx,
                public_key: PublicKey::from_slice(&TEST_PUBKEY_G).expect("pubkey"),
                address: used.info.address,
            }
        };
        let core_rows = |idx| CoreChangeSet {
            addresses_derived: vec![derived(replaced, idx), derived(other, idx)],
            addresses_marked_used: vec![
                stub_marked_used(replaced, AddressPoolType::Absent, idx),
                stub_marked_used(other, AddressPoolType::Absent, idx),
            ],
            ..Default::default()
        };

        let mut merged = PlatformWalletChangeSet {
            core: Some(core_rows(0)),
            account_address_pools: vec![pool(replaced), pool(other)],
            account_pool_resets: vec![replaced],
            ..Default::default()
        };
        merged.merge(PlatformWalletChangeSet {
            core: Some(core_rows(1)),
            account_address_pools: vec![pool(replaced)],
            account_pool_resets: vec![replaced],
            ..Default::default()
        });

        assert_eq!(merged.account_pool_resets, vec![replaced]);
        assert_eq!(
            merged
                .account_address_pools
                .iter()
                .map(|e| e.account_type)
                .collect::<Vec<_>>(),
            vec![other, replaced]
        );
        let core = merged.core.expect("core");
        assert_eq!(
            core.addresses_derived
                .iter()
                .map(|d| (d.account_type, d.derivation_index))
                .collect::<Vec<_>>(),
            vec![(other, 0), (replaced, 1), (other, 1)]
        );
        assert_eq!(
            core.addresses_marked_used
                .iter()
                .map(|u| (u.account_type, u.info.index))
                .collect::<Vec<_>>(),
            vec![(other, 0), (replaced, 1), (other, 1)]
        );
        assert!(!PlatformWalletChangeSet {
            account_pool_resets: vec![replaced],
            ..Default::default()
        }
        .is_empty());
    }

    #[test]
    fn identity_keys_merge_preserves_breadcrumb_only_for_same_key_and_scope() {
        let id = Identifier::from([0x54; 32]);
        let key = |byte: u8,
                   hash: u8,
                   disabled_at: Option<u64>,
                   wallet_id: Option<[u8; 32]>,
                   key_index: Option<u32>| IdentityKeyEntry {
            identity_id: id,
            key_id: 3,
            public_key: IdentityPublicKeyV0 {
                id: 3,
                data: vec![byte; 33].into(),
                disabled_at,
                ..Default::default()
            }
            .into(),
            public_key_hash: [hash; 20],
            wallet_id,
            derivation_indices: key_index.map(|key_index| IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index,
            }),
        };
        let fold = |a: IdentityKeyEntry, b: IdentityKeyEntry| {
            let mut cs = IdentityKeysChangeSet::default();
            cs.upserts.insert((id, 3), a);
            let mut next = IdentityKeysChangeSet::default();
            next.upserts.insert((id, 3), b);
            cs.merge(next);
            cs.upserts[&(id, 3)].clone()
        };

        let base = key(1, 1, None, Some([9; 32]), Some(3));
        assert_eq!(
            fold(base.clone(), key(1, 1, Some(7), None, None)),
            key(1, 1, Some(7), Some([9; 32]), Some(3))
        );
        assert_eq!(
            fold(base.clone(), key(1, 1, Some(7), Some([9; 32]), None)),
            key(1, 1, Some(7), Some([9; 32]), Some(3))
        );
        assert_eq!(
            fold(base.clone(), key(1, 1, Some(8), Some([9; 32]), Some(4))),
            key(1, 1, Some(8), Some([9; 32]), Some(4))
        );
        assert_eq!(
            fold(key(1, 1, None, None, None), key(1, 1, Some(9), None, None)),
            key(1, 1, Some(9), None, None)
        );
        for mismatch in [
            key(2, 2, None, None, None),
            key(2, 1, None, None, None),
            key(1, 2, None, None, None),
            key(1, 1, None, Some([8; 32]), None),
        ] {
            assert_eq!(fold(base.clone(), mismatch.clone()), mismatch);
        }
    }

    #[test]
    fn identity_merge_gates_balance_by_revision_and_replaces_dpns_snapshots() {
        let id = Identifier::from([0x53; 32]);
        for rev in [6, 7, 8] {
            let mut old = identity_stub(id);
            old.revision = 7;
            old.balance = 100;
            old.last_updated_balance_block_time = Some(BlockTime::new(10, 42, 1000));
            let mut inc = old.clone();
            inc.revision = rev;
            inc.balance = 200;
            inc.last_updated_balance_block_time = Some(BlockTime::new(20, 50, 2000));
            let mut cs = IdentityChangeSet::default();
            cs.identities.insert(id, old.clone());
            let mut next = IdentityChangeSet::default();
            next.identities.insert(id, inc.clone());
            cs.merge(next);
            let exp = if rev >= 7 { &inc } else { &old };
            let m = &cs.identities[&id];
            assert_eq!(
                (m.balance, m.revision, m.last_updated_balance_block_time),
                (
                    exp.balance,
                    exp.revision,
                    exp.last_updated_balance_block_time
                )
            );
        }

        // Owned and contested DPNS names replace wholesale (allowing departure to empty).
        let with_names = |owned: &[&str], contested: &[&str]| {
            let mut e = identity_stub(id);
            e.dpns_names = owned
                .iter()
                .map(|l| DpnsNameInfo {
                    label: (*l).into(),
                    acquired_at: None,
                })
                .collect();
            e.contested_dpns_names = contested.iter().map(|l| (*l).into()).collect();
            let mut cs = IdentityChangeSet::default();
            cs.identities.insert(id, e);
            cs
        };
        let mut cs = with_names(&["sold", "kept"], &["old", "retained"]);
        cs.merge(with_names(&["kept", "bought"], &["retained", "new"]));
        assert_eq!(
            cs.identities[&id]
                .dpns_names
                .iter()
                .map(|n| n.label.as_str())
                .collect::<Vec<_>>(),
            ["kept", "bought"]
        );
        assert_eq!(cs.identities[&id].contested_dpns_names, ["retained", "new"]);
        cs.merge(with_names(&[], &[]));
        assert!(cs.identities[&id].dpns_names.is_empty());
        assert!(cs.identities[&id].contested_dpns_names.is_empty());
    }

    #[test]
    fn empty_take_and_shielded_slot_invariants() {
        let mut empty = PlatformWalletChangeSet {
            shielded: Default::default(),
            ..Default::default()
        };
        assert!(empty.is_empty());
        assert!(empty.take().is_none());
        empty.merge(PlatformWalletChangeSet::default());
        assert!(empty.is_empty());

        #[cfg(all(feature = "serde", not(feature = "shielded")))]
        {
            let value = serde_json::to_value(PlatformWalletChangeSet::default()).expect("json");
            assert!(!value.as_object().expect("obj").contains_key("shielded"));
        }

        let mut al = AssetLockChangeSet::default();
        al.asset_locks.insert(
            OutPoint::default(),
            asset_lock_entry(OutPoint::default(), AssetLockStatus::Built),
        );
        let mut cs = PlatformWalletChangeSet::from(al);
        assert!(cs.take().is_some());
        assert!(cs.is_empty());
    }

    #[test]
    fn asset_lock_merge_preserves_terminality_recovery_metadata_and_reinstatement() {
        use AssetLockStatus::{
            Broadcast, Built, ChainLocked, Consumed, DrainCompleted, RecoveredFromChain,
        };
        let op = outpoint(0x61, 0);
        let cs_of = |st| AssetLockChangeSet {
            asset_locks: BTreeMap::from([(op, asset_lock_entry(op, st))]),
            removed: BTreeSet::new(),
        };
        let rem = || AssetLockChangeSet {
            asset_locks: BTreeMap::new(),
            removed: BTreeSet::from([op]),
        };

        let mut cert = cs_of(Consumed);
        for next in [
            cs_of(DrainCompleted),
            cs_of(Consumed),
            cs_of(Broadcast),
            rem(),
        ] {
            cert.merge(next);
        }
        assert_eq!(cert.asset_locks[&op].status, DrainCompleted);
        assert!(!cert.removed.contains(&op));

        let mut cons = cs_of(Consumed);
        cons.merge(cs_of(RecoveredFromChain));
        cons.merge(rem());
        assert_eq!(cons.asset_locks[&op].status, Consumed);
        assert!(cons.removed.is_empty());

        let mut a = cs_of(RecoveredFromChain);
        a.merge(cs_of(ChainLocked));
        assert_eq!(a.asset_locks[&op].status, ChainLocked);
        a.merge(cs_of(Consumed));
        assert_eq!(a.asset_locks[&op].status, Consumed);

        let mut orig = cs_of(Broadcast);
        orig.asset_locks.get_mut(&op).unwrap().operation_id = Some([42; 16]);
        orig.asset_locks.get_mut(&op).unwrap().shielded_recipient =
            Some([0x71; SHIELDED_RECIPIENT_SIZE]);
        orig.merge(cs_of(RecoveredFromChain));
        let cur = &orig.asset_locks[&op];
        assert_eq!(
            (cur.status.clone(), cur.operation_id, cur.shielded_recipient),
            (
                RecoveredFromChain,
                Some([42; 16]),
                Some([0x71; SHIELDED_RECIPIENT_SIZE])
            )
        );
        let expected = orig.asset_locks.clone();
        let mut bad = cs_of(Consumed);
        bad.asset_locks.get_mut(&op).unwrap().operation_id = Some([43; 16]);
        orig.merge(bad);
        assert_eq!(orig.asset_locks, expected);
        let mut bad2 = cs_of(ChainLocked);
        bad2.asset_locks.get_mut(&op).unwrap().shielded_recipient =
            Some([0x72; SHIELDED_RECIPIENT_SIZE]);
        orig.merge(bad2);
        assert_eq!(orig.asset_locks, expected);

        let mut br = cs_of(Built);
        br.merge(rem());
        assert!(br.removed.contains(&op) && !br.asset_locks.contains_key(&op));
        for st in [Consumed, RecoveredFromChain] {
            let mut r = rem();
            r.merge(cs_of(st.clone()));
            assert!(r.removed.is_empty() && r.asset_locks[&op].status == st);
        }
    }

    #[test]
    fn dpns_name_state_and_contact_tombstone_reconciliation() {
        let (doc, other, id, buyer) = (
            Identifier::from([0x61; 32]),
            Identifier::from([0x62; 32]),
            Identifier::from([0x63; 32]),
            Identifier::from([0x64; 32]),
        );
        let mut cs = DpnsNameStateChangeSet::default();
        assert!(cs.is_empty());
        cs.names.insert(
            doc,
            dpns_entry(doc, id, Some(5_000), DpnsNameSaleStatus::Owned),
        );
        cs.merge(DpnsNameStateChangeSet {
            names: BTreeMap::from([(
                doc,
                dpns_entry(doc, id, None, DpnsNameSaleStatus::Sold { to: buyer }),
            )]),
            removed: BTreeSet::from([other]),
        });
        assert_eq!(
            cs.names[&doc].status,
            DpnsNameSaleStatus::Sold { to: buyer }
        );
        assert!(cs.removed.contains(&other));
        cs.merge(DpnsNameStateChangeSet {
            names: BTreeMap::new(),
            removed: BTreeSet::from([doc]),
        });
        assert!(!cs.names.contains_key(&doc) && cs.removed.contains(&doc));
        cs.merge(DpnsNameStateChangeSet {
            names: BTreeMap::from([(doc, dpns_entry(doc, id, Some(7), DpnsNameSaleStatus::Owned))]),
            removed: BTreeSet::new(),
        });
        assert!(!cs.removed.contains(&doc) && cs.names[&doc].price == Some(7));
        let mut replay = cs.clone();
        replay.merge(cs.clone());
        assert_eq!(replay, cs);

        let blocked = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let unblocked = (Identifier::from([1; 32]), Identifier::from([3; 32]));
        let mut c = ContactChangeSet {
            ignored: BTreeSet::from([blocked, unblocked]),
            ..Default::default()
        };
        c.merge(ContactChangeSet {
            unignored: BTreeSet::from([unblocked]),
            ..Default::default()
        });
        assert!(
            c.ignored == BTreeSet::from([blocked]) && c.unignored == BTreeSet::from([unblocked])
        );
        c.merge(ContactChangeSet {
            ignored: BTreeSet::from([unblocked]),
            ..Default::default()
        });
        assert!(c.ignored.contains(&unblocked) && !c.unignored.contains(&unblocked));

        let req = ContactRequestEntry {
            request: ContactRequest::new(
                Identifier::from([1; 32]),
                Identifier::from([2; 32]),
                0,
                0,
                0,
                vec![0; 96],
                100_000,
                0,
            ),
        };
        let skey = SentContactRequestKey {
            owner_id: Identifier::from([1; 32]),
            recipient_id: Identifier::from([2; 32]),
        };
        let mut s = ContactChangeSet {
            removed_sent: BTreeSet::from([skey]),
            ..Default::default()
        };
        s.merge(ContactChangeSet {
            sent_requests: BTreeMap::from([(skey, req.clone())]),
            ..Default::default()
        });
        assert!(s.sent_requests.contains_key(&skey) && !s.removed_sent.contains(&skey));
        s.merge(ContactChangeSet {
            removed_sent: BTreeSet::from([skey]),
            ..Default::default()
        });
        assert!(!s.sent_requests.contains_key(&skey) && s.removed_sent.contains(&skey));

        let rkey = ReceivedContactRequestKey {
            owner_id: Identifier::from([2; 32]),
            sender_id: Identifier::from([1; 32]),
        };
        let mut r = ContactChangeSet {
            removed_incoming: BTreeSet::from([rkey]),
            ..Default::default()
        };
        r.merge(ContactChangeSet {
            incoming_requests: BTreeMap::from([(rkey, req)]),
            ..Default::default()
        });
        assert!(r.incoming_requests.contains_key(&rkey) && !r.removed_incoming.contains(&rkey));
        r.merge(ContactChangeSet {
            removed_incoming: BTreeSet::from([rkey]),
            ..Default::default()
        });
        assert!(!r.incoming_requests.contains_key(&rkey) && r.removed_incoming.contains(&rkey));
    }

    #[test]
    fn pending_contact_crypto_platform_address_and_token_balance_merges() {
        let (owner, contact) = (Identifier::from([0x11; 32]), Identifier::from([0x22; 32]));
        let recv = PendingContactCrypto {
            owner_identity_id: owner,
            contact_id: contact,
            op: PendingContactCryptoOp::RegisterReceiving,
            enqueued_at_ms: 1,
        };
        let ext = |payload: Vec<u8>, ts: u64| PendingContactCrypto {
            owner_identity_id: owner,
            contact_id: contact,
            op: PendingContactCryptoOp::RegisterExternal {
                encrypted_public_key: payload,
                our_decryption_key_index: 4,
                contact_encryption_key_index: 5,
            },
            enqueued_at_ms: ts,
        };
        let ext1 = ext(vec![1, 2, 3], 7);
        let ext2 = ext(vec![9, 9], 999);
        assert_eq!(ext1.key(), ext2.key());
        assert_ne!(recv.key(), ext1.key());

        let mut cs = PlatformWalletChangeSet {
            pending_contact_crypto_added: vec![recv.clone()],
            ..Default::default()
        };
        assert!(!cs.is_empty());
        assert!(!PlatformWalletChangeSet {
            pending_contact_crypto_cleared: vec![ext1.key()],
            ..Default::default()
        }
        .is_empty());
        cs.merge(PlatformWalletChangeSet {
            pending_contact_crypto_added: vec![ext1.clone()],
            pending_contact_crypto_cleared: vec![recv.key()],
            ..Default::default()
        });
        assert_eq!(
            (
                cs.pending_contact_crypto_added.len(),
                cs.pending_contact_crypto_cleared.len()
            ),
            (2, 1)
        );

        let mut q = Vec::new();
        upsert_pending_contact_crypto(&mut q, recv.clone());
        upsert_pending_contact_crypto(&mut q, recv);
        upsert_pending_contact_crypto(&mut q, ext1);
        upsert_pending_contact_crypto(&mut q, ext2);
        assert_eq!(q.len(), 2);
        let stored = q
            .iter()
            .find(|e| e.op.kind() == PendingContactCryptoKind::RegisterExternal)
            .expect("external");
        assert_eq!(stored.enqueued_at_ms, 999);

        // PlatformAddressChangeSet: append-only addresses + part-by-part cursor replacement.
        let addr_entry = |i, b, bal, nonce| PlatformAddressBalanceEntry {
            wallet_id: [9; 32],
            account_index: 0,
            address_index: i,
            address: PlatformP2PKHAddress::new([b; 20]),
            funds: AddressFunds {
                balance: bal,
                nonce,
                as_of_height: 0,
            },
        };
        let mut pa = PlatformAddressChangeSet {
            addresses: vec![addr_entry(0, 1, 100, 1)],
            sync_height: Some(1101),
            sync_timestamp: Some(1_700_000_100),
            last_known_recent_block: Some(1100),
            ..Default::default()
        };
        pa.merge(PlatformAddressChangeSet {
            addresses: vec![addr_entry(0, 1, 200, 2), addr_entry(1, 2, 50, 3)],
            sync_height: Some(1001),
            sync_timestamp: Some(0),
            last_known_recent_block: Some(0),
            ..Default::default()
        });
        assert_eq!(pa.addresses.len(), 3);
        assert_eq!(
            (
                pa.sync_height,
                pa.sync_timestamp,
                pa.last_known_recent_block
            ),
            (Some(1001), Some(0), Some(0))
        );
        pa.merge(PlatformAddressChangeSet {
            sync_timestamp: Some(1_700_000_200),
            ..Default::default()
        });
        assert_eq!(
            (
                pa.sync_height,
                pa.sync_timestamp,
                pa.last_known_recent_block
            ),
            (Some(1001), Some(1_700_000_200), Some(0))
        );

        // TokenBalanceChangeSet LWW + tombstone union.
        let (ia, ib, tx, ty) = (
            Identifier::from([1; 32]),
            Identifier::from([2; 32]),
            Identifier::from([10; 32]),
            Identifier::from([11; 32]),
        );
        let mut tb = TokenBalanceChangeSet {
            balances: BTreeMap::from([((ia, tx), 100)]),
            removed_balances: BTreeSet::from([(ia, ty)]),
        };
        tb.merge(TokenBalanceChangeSet {
            balances: BTreeMap::from([((ia, tx), 200), ((ib, tx), 50)]),
            removed_balances: BTreeSet::from([(ib, ty)]),
        });
        assert_eq!(tb.balances[&(ia, tx)], 200);
        assert_eq!(tb.balances[&(ib, tx)], 50);
        assert!(tb.removed_balances.contains(&(ia, ty)) && tb.removed_balances.contains(&(ib, ty)));
    }

    #[test]
    fn core_changeset_marked_used_highest_used_and_rewind_associativity() {
        let acct = bip44_0();
        let mut cs = CoreChangeSet {
            addresses_marked_used: vec![stub_marked_used(acct, AddressPoolType::External, 5)],
            ..Default::default()
        };
        assert!(!cs.is_empty());
        cs.merge(CoreChangeSet {
            addresses_marked_used: vec![
                stub_marked_used(acct, AddressPoolType::External, 5),
                stub_marked_used(acct, AddressPoolType::Internal, 5),
                stub_marked_used(acct, AddressPoolType::External, 6),
            ],
            ..Default::default()
        });
        assert_eq!(cs.addresses_marked_used.len(), 3);

        let mut hu = CoreChangeSet::default();
        hu.account_highest_used.insert(
            acct,
            HighestUsedIndexes {
                external: Some(5),
                internal: None,
            },
        );
        assert!(!hu.is_empty());
        hu.merge(CoreChangeSet {
            account_highest_used: BTreeMap::from([(
                acct,
                HighestUsedIndexes {
                    external: Some(2),
                    internal: Some(1),
                },
            )]),
            ..Default::default()
        });
        assert_eq!(
            hu.account_highest_used[&acct],
            HighestUsedIndexes {
                external: Some(5),
                internal: Some(1)
            }
        );

        let mk = |h: Option<u32>, rw: bool, bf: bool| PlatformWalletChangeSet {
            core: (h.is_some() || rw).then(|| CoreChangeSet {
                synced_height: h,
                synced_height_is_rewind: rw,
                ..Default::default()
            }),
            dashpay_backfill: bf.then(DashPayBackfillRecord::default),
            ..Default::default()
        };
        let adv = |h| mk(Some(h), false, false);
        let rw = |h| mk(Some(h), true, true);
        let fold = |mut a: PlatformWalletChangeSet, b| {
            a.merge(b);
            a
        };
        let cur = |c: &PlatformWalletChangeSet| {
            c.core.as_ref().map_or((None, false), |k| {
                (k.synced_height, k.synced_height_is_rewind)
            })
        };

        for (triple, expected) in [
            (
                [adv(1_000), adv(100), mk(None, false, true)],
                (Some(1_000), false),
            ),
            ([adv(1_000), rw(100), adv(150)], (Some(150), true)),
            ([rw(500), adv(900), rw(200)], (Some(200), true)),
            ([adv(1_000), adv(1_200), rw(100)], (Some(100), true)),
            (
                [adv(1_000), mk(None, true, false), adv(100)],
                (Some(1_000), false),
            ),
            (
                [adv(1_000), mk(None, false, false), adv(100)],
                (Some(1_000), false),
            ),
            (
                [rw(500), mk(None, true, false), adv(900)],
                (Some(900), true),
            ),
        ] {
            let [a, b, c] = triple.clone();
            assert_eq!(cur(&fold(fold(a, b), c)), expected);
            let [a, b, c] = triple;
            assert_eq!(cur(&fold(a, fold(b, c))), expected);
        }
    }

    #[test]
    fn utxo_credit_verdict_merge_rules() {
        let obs = |height| UtxoCreditVerdict::ObservedSpent { height };
        let mut older = CoreChangeSet {
            utxo_credit_verdicts: BTreeMap::from([
                (outpoint(1, 0), UtxoCreditVerdict::Uncredited),
                (outpoint(2, 0), obs(10)),
            ]),
            ..Default::default()
        };
        let newer = CoreChangeSet {
            utxo_credit_verdicts: BTreeMap::from([
                (outpoint(1, 0), obs(11)),
                (outpoint(3, 0), UtxoCreditVerdict::Doomed),
            ]),
            ..Default::default()
        };
        assert!(!newer.is_empty());
        older.merge(newer);
        assert_eq!(
            older.utxo_credit_verdicts,
            BTreeMap::from([
                (outpoint(1, 0), obs(11)),
                (outpoint(2, 0), obs(10)),
                (outpoint(3, 0), UtxoCreditVerdict::Doomed)
            ])
        );

        let cj = AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        };
        let mut base = CoreChangeSet {
            account_records: vec![
                record_stub(1, bip44_0(), &[(0, OutputRole::Change)]),
                record_stub(1, cj, &[(1, OutputRole::Received)]),
            ],
            utxo_credit_verdicts: BTreeMap::from([
                (outpoint(1, 0), obs(10)),
                (outpoint(1, 1), obs(10)),
                (outpoint(1, 2), UtxoCreditVerdict::Uncredited),
            ]),
            ..Default::default()
        };
        let re = record_stub(
            1,
            bip44_0(),
            &[(0, OutputRole::Change), (2, OutputRole::Sent)],
        );
        base.merge(CoreChangeSet {
            records: vec![re.clone()],
            account_records: vec![re],
            ..Default::default()
        });
        assert_eq!(base.utxo_credit_verdicts.get(&outpoint(1, 0)), None);
        assert_eq!(
            base.utxo_credit_verdicts.get(&outpoint(1, 1)),
            Some(&obs(10))
        );
        assert_eq!(
            base.utxo_credit_verdicts.get(&outpoint(1, 2)),
            Some(&UtxoCreditVerdict::Uncredited)
        );

        let script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([7; 20]));
        let addr = Address::from_script(&script, Network::Testnet).unwrap();
        let mut credited = CoreChangeSet {
            utxo_credit_verdicts: BTreeMap::from([(outpoint(1, 0), UtxoCreditVerdict::Doomed)]),
            ..Default::default()
        };
        credited.merge(CoreChangeSet {
            new_utxos: vec![Utxo::new(
                outpoint(1, 0),
                TxOut {
                    value: 1,
                    script_pubkey: script,
                },
                addr,
                100,
                false,
            )],
            ..Default::default()
        });
        assert!(credited.utxo_credit_verdicts.is_empty());
    }

    #[test]
    fn coalesce_account_records_keeps_latest_highest_rank() {
        let make = |net: i64, ctx: TransactionContext| {
            let addrs = [5u8, 9].map(|t| {
                Address::new(
                    Network::Testnet,
                    dashcore::address::Payload::PubkeyHash(PubkeyHash::from_byte_array([t; 20])),
                )
            });
            let idx = usize::from(net == 900);
            let mut tx = spend_of(
                &[outpoint(5, 1), outpoint(9, 1)],
                addrs
                    .iter()
                    .zip([500, 900])
                    .map(|(a, value)| TxOut {
                        value,
                        script_pubkey: a.script_pubkey(),
                    })
                    .collect(),
            );
            tx.version = 2;
            tx.lock_time = 1;
            let mut r = TransactionRecord::new(
                tx,
                bip44_0(),
                ctx,
                TransactionType::Standard,
                if net == 500 {
                    TransactionDirection::Incoming
                } else {
                    TransactionDirection::Internal
                },
                vec![InputDetail {
                    index: idx as u32,
                    value: net as u64 + 100,
                    address: addrs[idx].clone(),
                }],
                vec![OutputDetail {
                    index: idx as u32,
                    role: if net == 500 {
                        OutputRole::Received
                    } else {
                        OutputRole::Change
                    },
                    address: Some(addrs[idx].clone()),
                    value: net as u64,
                }],
                net,
            );
            r.fee = (net == 900).then_some(200);
            r.label = format!("snapshot {net}");
            r
        };
        let blk = || TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0));
        for (earlier, later, exp_net, exp_conf) in [
            (blk(), TransactionContext::Mempool, 500, true),
            (
                TransactionContext::Mempool,
                TransactionContext::Mempool,
                900,
                false,
            ),
            (TransactionContext::Mempool, blk(), 900, true),
        ] {
            let (e, l) = (make(500, earlier), make(900, later));
            let exp = if exp_net == 500 { e.clone() } else { l.clone() };
            let mut recs = vec![e, l];
            coalesce_account_records(&mut recs);
            assert_eq!(recs.len(), 1);
            let got = &recs[0];
            assert_eq!(
                (
                    got.net_amount,
                    matches!(got.context, TransactionContext::InBlock(_))
                ),
                (exp_net, exp_conf)
            );
            assert_eq!(
                (got.fee, &got.label, got.direction, &got.context),
                (exp.fee, &exp.label, exp.direction, &exp.context)
            );
        }
    }
}
