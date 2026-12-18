//! Changeset types for delta-based wallet persistence.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use dashcore::blockdata::transaction::{OutPoint, Transaction};
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::Txid;

use dash_sdk::platform::address_sync::AddressFunds;
use dpp::prelude::AssetLockProof;
use key_wallet::account::AccountType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::{AddressInfo, Network, PlatformP2PKHAddress, Utxo};

use crate::changeset::dashpay_backfill::DashPayBackfillRecord;
use crate::changeset::identity_scan_state::IdentityScanStateEntry;
use crate::changeset::wallet_accounting::apply_wallet_accounting;
use crate::wallet::platform_addresses::P2pqkhAddressEntry;
use crate::wallet::platform_wallet::WalletId;

use dpp::balances::credits::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID};
use dpp::prelude::{Identifier, Revision};

use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;

use crate::changeset::merge::Merge;
use crate::wallet::identity::state::managed_identity::{
    BlockTime, DpnsNameInfo, IdentityStatus, ManagedIdentity,
};
use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact, PaymentEntry,
};

/// Platform-owned projection of the core-wallet deltas that upstream's
/// `WalletEvent` bus delivers.
///
/// Built by the platform-wallet event adapter from `WalletEvent` variants emitted by
/// `WalletManager`. Every field is additive except [`Self::sweeps`] and [`Self::truncations`]. A
/// persister applies the truncations first, then the additive fields, then the sweeps; everything
/// but the truncations describes the wallet after the last of them. The merge implementation keeps
/// that true (see [`Self::truncations`]), coalesces the record vecs newest-wins (by txid for the
/// wallet-level `records`, by `(txid, account)` for `account_records` — see
/// [`fold_same_txid_records`]), uses monotonic-max for the height watermarks, `extend` for the
/// utxo vecs and for `sweeps` (in emission order — see the field), and last-write-wins for the
/// IS-lock map. [`Self::outpoint_locks`] carries unlocks as well as locks, and merges
/// last-write-wins per outpoint.
///
/// # Why a projection instead of the upstream type
///
/// Upstream `key_wallet::changeset::WalletChangeSet` was deleted in favour of `WalletEvent`.
/// Forking that deleted type would re-introduce the merge-ordering hazards the upstream PR removed.
/// This projection captures exactly what the persister needs (records to write, UTXOs to
/// add/remove, height checkpoints, IS-lock updates) without inheriting the merge complexity of the
/// deleted upstream type.
///
/// Not `PartialEq` — `TransactionRecord` upstream is `Debug + Clone` only, so structural equality
/// on `records` would require us to fork the upstream type. Tests that need to inspect a
/// changeset's contents reach into individual fields directly.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CoreChangeSet {
    /// Transaction records produced by this batch — one WALLET-LEVEL
    /// record per txid.
    pub records: Vec<TransactionRecord>,

    /// The per-account record SLICES behind [`Self::records`], exactly as upstream emitted them
    /// (one record per matched account, contact-watch-only slices filtered out).
    #[cfg_attr(feature = "serde", serde(default))]
    pub account_records: Vec<TransactionRecord>,

    /// UTXOs to remove — outpoints that records in this batch spent.
    pub spent_utxos: Vec<Utxo>,

    /// UTXOs to add — outputs created by records in this batch that pay to one of our addresses
    /// (i.e. `OutputRole::Received` or `OutputRole::Change` per the upstream `TransactionRecord`).
    pub new_utxos: Vec<Utxo>,

    /// InstantSend locks observed for records that are NOT yet in a chain-locked block (i.e.
    /// records still in `Mempool`, `InstantSend`, or `InBlock` context — anything
    /// `InChainLockedBlock` is excluded since chain-lock finality already supersedes IS).
    pub instant_locks_for_non_final_records: BTreeMap<Txid, InstantLock>,

    /// From `WalletEvent::BlockProcessed.height` — advance the wallet's
    /// `last_processed_height` to this value. Monotonic-max on merge.
    pub last_processed_height: Option<u32>,

    /// From `WalletEvent::SyncHeightAdvanced.height` — advance the durable filter-batch sync
    /// checkpoint to this value. Monotonic-max on merge.
    pub synced_height: Option<u32>,

    /// Whether [`synced_height`](Self::synced_height) is a REWIND rather than an advance. The
    /// DashPay rescan reconcile lowers the durable cursor deliberately and stores the lowered value
    /// with the backfill record that vouches for it; that value must replace whatever the round is
    /// merged behind instead of losing to the ordinary monotonic max.
    ///
    /// Merge is an ordered reset/advance composition — `advance(a)·advance(b) = advance(max)`,
    /// `x·rewind(b) = rewind(b)`, `rewind(a)·advance(b) = rewind(max(a, b))` — which is
    /// associative, so how a backend groups rounds into accumulations never changes the result.
    /// Meaningless while `synced_height` is `None`. Hosts that write the cursor they are handed
    /// honour it directly; the SQLite backend keeps its monotonic max and does not store the
    /// backfill record, so it neither needs nor sees it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub synced_height_is_rewind: bool,

    /// Addresses freshly derived as a side effect of processing the
    /// records in this batch — i.e.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub addresses_derived: Vec<key_wallet_manager::DerivedAddress>,

    /// Addresses the wallet marked **used** while processing the records in this batch — the
    /// persistence-seam counterpart of upstream `wallet_checker`'s in-memory `mark_address_used`
    /// calls, which the `WalletEvent` bus does not carry.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub addresses_marked_used: Vec<key_wallet::transaction_checking::DerivedAddressInfo>,

    /// Post-batch highest-used derivation indexes for every account that had an address marked used
    /// in this batch, read from the authoritative in-memory pools (`AddressPool::highest_used`)
    /// right after the wallet processed the records.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub account_highest_used: BTreeMap<AccountType, HighestUsedIndexes>,

    /// Highest chainlock the wallet has applied (mirrors
    /// `WalletMetadata::last_applied_chain_lock`).
    ///
    /// Monotonic-max on merge by `block_height` (a chainlock at a lower height never overwrites a
    /// higher one — chain locks are strictly forward-advancing per upstream's contract).
    pub last_applied_chain_lock: Option<ChainLock>,

    /// Sweeps this batch carries, in the order the wallet emitted them.
    #[cfg_attr(feature = "serde", serde(default))]
    pub sweeps: Vec<SweepBatch>,

    /// The engine's verdict on every `Received` / `Change` output this batch's records carry that
    /// the engine did NOT credit to the owning account's UTXO set, keyed by outpoint.
    ///
    /// A persister that derives its UTXO rows from record roles (the FFI projection does:
    /// `record_new_utxos_ffi` walks `output_details`) otherwise materialises an UNSPENT row for a
    /// coin the engine itself never held. The engine skips a recognised output only when it has
    /// already observed the outpoint spent in a block (#649), when the record is a doomed mempool
    /// transaction whose input a block already spent, or when the coin was consumed between emit
    /// and drain. In the first shape the spender can be a transaction the wallet never recorded at
    /// all — a coin spent by a transaction with no wallet-owned output (a CoinJoin collateral burn:
    /// sole `OP_RETURN` output) that was processed while the coin was not yet in `utxos` matches
    /// nothing and is discarded (rust-dashcore#992) — so no later record, spend emit or sweep ever
    /// corrects the row, and the store's own restore path hands the phantom coin back to the engine
    /// on every launch. This map is the only channel that carries the engine's decision to the
    /// store at the moment the evidence exists: `observed_spent_outpoints` is pruned at the
    /// finality boundary long before a scan ends.
    #[cfg_attr(feature = "serde", serde(default))]
    pub utxo_credit_verdicts: BTreeMap<OutPoint, UtxoCreditVerdict>,

    /// Changes to the outpoints the wallet keeps out of coin selection:
    /// `true` locks the outpoint, `false` unlocks it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub outpoint_locks: BTreeMap<OutPoint, bool>,

    /// Chain truncations this batch carries, in the order the wallet
    /// emitted them — the other subtractive part of this type, and the only
    /// one that lowers a height.
    ///
    /// A persister applies these BEFORE every other field, in order. The
    /// rest of the changeset is therefore what the wallet recorded after the
    /// last truncation: a transaction a truncation removed and a block of
    /// the new branch mined again is deleted and then stored once, in its
    /// new block, and a height recorded on the new branch is raised from the
    /// lowered one.
    ///
    /// Merge keeps that reading true when a truncation arrives after content
    /// this changeset already holds: that content is rewritten as the
    /// truncation left it — removed transactions and their coins dropped,
    /// kept ones demoted to unconfirmed, spends of restored coins dropped,
    /// both heights capped at the fork — before the truncation is appended. A
    /// sweep already in the changeset releases the restored coins, and, when
    /// the truncation removed its winner, the coins the wallet credits again
    /// from a transaction the same truncation removed.
    ///
    /// `serde(default)` for the same backward-compatible reading as
    /// [`Self::sweeps`].
    #[cfg_attr(feature = "serde", serde(default))]
    pub truncations: Vec<ChainTruncation>,
}

/// One `ChainTruncated` event: a fork replaced the chain above `height` and
/// the wallet dropped what it recorded from the blocks above it.
///
/// A persister applies it before the rest of the changeset that carries it
/// (see [`CoreChangeSet::truncations`]) and atomically with it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ChainTruncation {
    /// Height of the last block the fork keeps. Stored `synced_height` and
    /// `last_processed_height` above it are lowered to it.
    pub height: u32,
    /// Transactions removed: recorded in blocks above `height` and not
    /// InstantSend-locked. Their rows and every UTXO they created go.
    pub txids: Vec<Txid>,
    /// InstantSend-locked transactions recorded in blocks above `height`.
    /// The network mines them again, so they are kept as unconfirmed: the
    /// coins they spent stay spent and their outputs stay InstantSend-locked.
    /// Their records read `Mempool`; see
    /// [`CoreChangeSet::is_unconfirmed_instant_send_locked`].
    pub unconfirmed_txids: Vec<Txid>,
    /// Coins the removed transactions spent, unspent again.
    pub restored_outpoints: Vec<OutPoint>,
}

/// Why the engine did not credit a `Received` / `Change` output of a
/// record it emitted — see [`CoreChangeSet::utxo_credit_verdicts`].
///
/// A persister may treat [`Self::ObservedSpent`] and [`Self::Doomed`] as positive evidence that the
/// coin is not spendable and store its row as spent; [`Self::Uncredited`] carries no context and
/// only says "do not hand this coin back as unspent on a re-delivery".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UtxoCreditVerdict {
    /// Not in the owning account's `utxos`: the wallet observed a block at
    /// `height` spending this outpoint before the output was recognised,
    /// so `update_utxos` never inserted it (the #649 skip).
    ObservedSpent {
        /// Height of the block the wallet observed spending the outpoint.
        height: u32,
    },
    /// Not in `utxos`: the record is an unconfirmed transaction one of
    /// whose inputs a block already spent, so it can never confirm and
    /// nothing it created was credited (`doomed_by_a_settled_spend`).
    Doomed,
    /// Not in `utxos` for a reason the bridge cannot name — an account-level
    /// spent mark, a spend, an abandon or a sweep between emit and drain.
    Uncredited,
}

/// One `TransactionsSwept` event: the transactions it removed, the
/// transaction that beat them, and the coins its removal actually freed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SweepBatch {
    /// The removed transactions. Their rows and every UTXO they created go.
    pub txids: Vec<Txid>,
    /// The transaction whose arrival settled the inputs — final, and therefore the reason the
    /// removed ones can never confirm. Not necessarily wallet-relevant: it can pay entirely to
    /// outside addresses and still sweep, which is why it cannot be looked up to work out what it
    /// took.
    pub superseded_by: Txid,
    /// Mined height of `superseded_by` when the sweep was triggered by its arrival in a block;
    /// `None` when it was triggered by an InstantSend-locked winner still waiting to be mined
    /// (upstream's only two triggers — an unlocked mempool arrival never sweeps).
    ///
    /// This is the winner's finality context, straight from the event: the winner need not be
    /// wallet-relevant, so no persister can look its height up in its own records. A
    /// held-but-unfunded input is mirrored as a durable placeholder in EITHER case; this field
    /// decides the placeholder's lifetime. `Some` stamps the winner's own block height — the
    /// projection of upstream's `observed_spent_outpoints` — and the placeholder is collectible
    /// once `min(chainlock_height, synced_height)` reaches it, upstream's
    /// `prune_finalized_observed_spends` boundary counting applied chainlocks only. `None`
    /// (IS-locked winner, unmined) leaves the placeholder UNSTAMPED and never collectible: under
    /// DIP-10 the lock alone settles the input — upstream retains it in the account's
    /// `spent_outpoints`, a hold with no height that no record survives to rebuild — and an
    /// IS-locked winner has no mining deadline, so no watermark can ever prove the funding output
    /// delivered-or-never. An unstamped placeholder resolves only through proof: funding
    /// materialisation, a later block-context sweep's re-stamp, or a release.
    #[cfg_attr(feature = "serde", serde(default))]
    pub winner_mined_height: Option<u32>,
    /// Of the inputs those removed transactions claimed, the ones that came
    /// free — no surviving transaction spends them too.
    pub released_outpoints: Vec<OutPoint>,
    /// A truncation later in the same changeset dropped the block
    /// `winner_mined_height` names, taking with it every hold this batch
    /// leaves: a store applies the batch but keeps no placeholder held by
    /// `superseded_by`. Set only by [`Merge`]; an event never carries it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub winner_dropped: bool,
}

/// Highest-used derivation index per pool slot for one account, as
/// carried by [`CoreChangeSet::account_highest_used`].
///
/// Accounts expose at most two persisted highest-used watermarks (external / internal). Standard
/// accounts map their External / Internal pools onto the matching slot; single-pool accounts
/// (provider keys, identity funding) surface their sole pool in `external`. `None` means the pool
/// has never had a used address (or the account has no such pool) — distinct from `Some(0)`, which
/// means index #0 is used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HighestUsedIndexes {
    /// Highest used index of the external (or sole) pool.
    pub external: Option<u32>,
    /// Highest used index of the internal (change) pool.
    pub internal: Option<u32>,
}

impl HighestUsedIndexes {
    /// Fold `other` in with monotonic-max semantics per slot —
    /// watermarks only advance, `None` never overwrites `Some`.
    pub fn merge_max(&mut self, other: Self) {
        if let Some(v) = other.external {
            self.external = Some(self.external.map_or(v, |e| e.max(v)));
        }
        if let Some(v) = other.internal {
            self.internal = Some(self.internal.map_or(v, |e| e.max(v)));
        }
    }
}

pub(crate) fn fold_same_txid_records(records: &mut Vec<TransactionRecord>) {
    fold_groups(records);
    for record in records.iter_mut() {
        apply_wallet_accounting(record);
    }
}

fn fold_groups(records: &mut Vec<TransactionRecord>) {
    use key_wallet::managed_account::transaction_record::OutputRole;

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

/// Replace-or-append fold shared by the record vecs in [`CoreChangeSet`]'s merge: each incoming
/// record either SUPERSEDES the existing record with the same key (in place, keeping the earlier
/// record's position so unrelated records never reorder) or appends. `other` is by the `Merge`
/// contract the later changeset, so incoming records are the newer observations.
fn coalesce_newest_wins<K: std::hash::Hash + Eq>(
    existing: &mut Vec<TransactionRecord>,
    incoming: Vec<TransactionRecord>,
    key: impl Fn(&TransactionRecord) -> K,
) {
    use std::collections::hash_map::Entry;
    use std::collections::HashMap;

    if incoming.is_empty() {
        return;
    }
    if existing.is_empty() {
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
            Entry::Occupied(slot) => existing[*slot.get()] = r,
            Entry::Vacant(slot) => {
                slot.insert(existing.len());
                existing.push(r);
            }
        }
    }
}

/// Keep one record per `(txid, account_type)` before folding account contributions. The record with
/// the higher [`context_rank`] wins wholesale; on equal rank the later record wins. Records are
/// never spliced together: a record's amounts, inputs and outputs are only coherent with the
/// context they were observed under, so mixing a later body with an earlier, higher-ranked context
/// would fabricate a record whose finality no single observation ever reported.
// TODO(unify-record-coalescing): `coalesce_newest_wins` (the `Merge` path)
// can regress a confirmed record to an older mempool slice; this helper
// keeps the higher-ranked record. Unify them once `Merge` semantics are
// reviewed.
pub(crate) fn coalesce_account_records(records: &mut Vec<TransactionRecord>) {
    let mut positions = BTreeMap::new();
    for record in std::mem::take(records) {
        let key = (record.txid, record.account_type);
        if let Some(&position) = positions.get(&key) {
            let previous: &TransactionRecord = &records[position];
            if context_rank(&record.context) >= context_rank(&previous.context) {
                records[position] = record;
            }
        } else {
            positions.insert(key, records.len());
            records.push(record);
        }
    }
}

/// Rank a [`TransactionContext`](key_wallet::transaction_checking::TransactionContext) by how far
/// along the confirmation lifecycle the observation is. Used by [`fold_same_txid_records`] so a
/// fold never regresses a confirmed context to a stale mempool one.
fn context_rank(context: &key_wallet::transaction_checking::TransactionContext) -> u8 {
    use key_wallet::transaction_checking::TransactionContext;
    match context {
        TransactionContext::Mempool => 0,
        TransactionContext::InstantSend(_) => 1,
        TransactionContext::InBlock(_) => 2,
        TransactionContext::InChainLockedBlock(_) => 3,
    }
}

impl CoreChangeSet {
    /// Whether `record`, one of this changeset's records, is unconfirmed
    /// and InstantSend-locked in the wallet this changeset describes.
    ///
    /// A record's own `InstantSend` context says so. So does a `Mempool`
    /// record that a truncation in this changeset kept: a truncation keeps
    /// only InstantSend-locked transactions, and the wallet holds the lock
    /// of a transaction it has seen mined only as a txid, with no lock to
    /// put back into the record's context (see [`Self::rewind_to`]). A
    /// projection that writes the lock state of a record and its outputs
    /// reads it here, not from the context alone.
    pub fn is_unconfirmed_instant_send_locked(&self, record: &TransactionRecord) -> bool {
        match record.context {
            TransactionContext::InstantSend(_) => true,
            TransactionContext::Mempool => self
                .truncations
                .iter()
                .any(|truncation| truncation.unconfirmed_txids.contains(&record.txid)),
            TransactionContext::InBlock(_) | TransactionContext::InChainLockedBlock(_) => false,
        }
    }

    /// Rewrite this changeset as `truncation` left the wallet, so that what
    /// it holds can be applied after that truncation instead of before it —
    /// see [`Self::truncations`].
    ///
    /// A kept record is demoted to `Mempool`, as the wallet demotes its
    /// own: its lock payload is not held anywhere, and a made-up one would
    /// be stored and later read back as a real lock. Its lock state is read
    /// through [`Self::is_unconfirmed_instant_send_locked`].
    fn rewind_to(&mut self, truncation: &ChainTruncation) {
        let removed: HashSet<&Txid> = truncation.txids.iter().collect();
        let demoted: HashSet<&Txid> = truncation.unconfirmed_txids.iter().collect();
        let restored: HashSet<&OutPoint> = truncation.restored_outpoints.iter().collect();

        for records in [&mut self.records, &mut self.account_records] {
            records.retain(|record| !removed.contains(&record.txid));
            for record in records.iter_mut() {
                if demoted.contains(&record.txid) {
                    record.update_context(TransactionContext::Mempool);
                }
            }
        }
        self.new_utxos
            .retain(|coin| !removed.contains(&coin.outpoint.txid));
        for coin in &mut self.new_utxos {
            if demoted.contains(&coin.outpoint.txid) {
                coin.is_confirmed = false;
                coin.is_instantlocked = true;
                coin.height = 0;
            }
        }
        // A spend is undone when its coin is restored, and moot when the
        // transaction that created the coin is gone.
        let undone =
            |outpoint: &OutPoint| restored.contains(outpoint) || removed.contains(&outpoint.txid);
        self.spent_utxos.retain(|coin| !undone(&coin.outpoint));
        self.utxo_credit_verdicts
            .retain(|outpoint, _| !undone(outpoint));
        self.instant_locks_for_non_final_records
            .retain(|txid, _| !removed.contains(txid));
        self.last_processed_height = self
            .last_processed_height
            .map(|height| height.min(truncation.height));
        self.synced_height = self
            .synced_height
            .map(|height| height.min(truncation.height));
        // Sweeps are applied last, so a coin an earlier sweep left with its
        // winner would be written spent again after the truncation freed it.
        for batch in &mut self.sweeps {
            // Round by round, the truncation deletes the holds this batch
            // stamped above the fork; folded, the batch is applied after it.
            if batch
                .winner_mined_height
                .is_some_and(|height| height > truncation.height)
            {
                batch.winner_dropped = true;
            }
            for outpoint in &truncation.restored_outpoints {
                if !batch.released_outpoints.contains(outpoint) {
                    batch.released_outpoints.push(*outpoint);
                }
            }
        }
    }
}

impl Merge for CoreChangeSet {
    fn merge(&mut self, other: Self) {
        for truncation in &other.truncations {
            self.rewind_to(truncation);
        }
        // A later record reinstates a swept transaction. Remove its sweep because backends
        // replay sweeps after records. Keep the aggregate release set: other losers still need
        // it, and surviving records protect their inputs.
        //
        // Invalidate old credit verdicts for outputs explicitly credited or re-projected by
        // newer records before consuming them. Match outpoints, not txids: re-projecting just
        // the BIP44 change slice must not erase a CoinJoin slice's uncredited verdict.
        if !self.utxo_credit_verdicts.is_empty() {
            use key_wallet::managed_account::transaction_record::OutputRole;
            let reprojected: std::collections::HashSet<OutPoint> = other
                .records
                .iter()
                .chain(other.account_records.iter())
                .flat_map(|record| {
                    record
                        .output_details
                        .iter()
                        .filter(|detail| {
                            matches!(detail.role, OutputRole::Received | OutputRole::Change)
                        })
                        .map(move |detail| OutPoint {
                            txid: record.txid,
                            vout: detail.index,
                        })
                })
                .collect();
            let credited: std::collections::HashSet<OutPoint> =
                other.new_utxos.iter().map(|utxo| utxo.outpoint).collect();
            self.utxo_credit_verdicts.retain(|outpoint, _| {
                !reprojected.contains(outpoint) && !credited.contains(outpoint)
            });
        }
        if !other.records.is_empty() && !self.sweeps.is_empty() {
            let reinstated: std::collections::HashSet<Txid> =
                other.records.iter().map(|record| record.txid).collect();
            for batch in &mut self.sweeps {
                batch.txids.retain(|txid| !reinstated.contains(txid));
            }
            self.sweeps.retain(|batch| !batch.txids.is_empty());
        }
        // A truncation that removed a sweep's winner and the transaction
        // funding an input the sweep holds leaves that hold without a
        // spender. A coin the wallet credits again from the funding
        // transaction is released, as round-by-round storage leaves it: the
        // truncation deleted the held row, and the returning one is unspent.
        // An output carrying a credit verdict is not credited (a kept child
        // can spend it), so it stays as the round stores it.
        for truncation in self.truncations.iter().chain(&other.truncations) {
            let removed: HashSet<&Txid> = truncation.txids.iter().collect();
            for batch in self
                .sweeps
                .iter_mut()
                .filter(|batch| removed.contains(&batch.superseded_by))
            {
                for utxo in &other.new_utxos {
                    if removed.contains(&utxo.outpoint.txid)
                        && !other.utxo_credit_verdicts.contains_key(&utxo.outpoint)
                        && !batch.released_outpoints.contains(&utxo.outpoint)
                    {
                        batch.released_outpoints.push(utxo.outpoint);
                    }
                }
            }
        }

        coalesce_newest_wins(&mut self.records, other.records, |r| r.txid);
        coalesce_newest_wins(&mut self.account_records, other.account_records, |r| {
            (r.txid, r.account_type)
        });
        self.spent_utxos.extend(other.spent_utxos);
        self.new_utxos.extend(other.new_utxos);

        self.instant_locks_for_non_final_records
            .extend(other.instant_locks_for_non_final_records);

        if let Some(h) = other.last_processed_height {
            self.last_processed_height = Some(
                self.last_processed_height
                    .map_or(h, |existing| existing.max(h)),
            );
        }
        if let Some(h) = other.synced_height {
            if other.synced_height_is_rewind {
                self.synced_height = Some(h);
                self.synced_height_is_rewind = true;
            } else {
                // An advance composes by max, and keeps a rewind a rewind:
                // `rewind(a)·advance(b)` still has to replace anything an
                // outer accumulation merges this result behind. A flag with
                // no height beside it is meaningless, so it must not turn
                // this advance into a rewind.
                if self.synced_height.is_none() {
                    self.synced_height_is_rewind = false;
                }
                self.synced_height = Some(self.synced_height.map_or(h, |existing| existing.max(h)));
            }
        }

        if let Some(other_cl) = other.last_applied_chain_lock {
            let take = self
                .last_applied_chain_lock
                .as_ref()
                .is_none_or(|existing| other_cl.block_height >= existing.block_height);
            if take {
                self.last_applied_chain_lock = Some(other_cl);
            }
        }

        if !other.addresses_derived.is_empty() {
            let mut seen: std::collections::HashSet<(
                key_wallet::account::AccountType,
                key_wallet::managed_account::address_pool::AddressPoolType,
                u32,
            )> = self
                .addresses_derived
                .iter()
                .map(|d| (d.account_type, d.pool_type, d.derivation_index))
                .collect();
            for d in other.addresses_derived {
                let key = (d.account_type, d.pool_type, d.derivation_index);
                if seen.insert(key) {
                    self.addresses_derived.push(d);
                }
            }
        }

        if !other.addresses_marked_used.is_empty() {
            let mut seen: std::collections::HashSet<(
                key_wallet::account::AccountType,
                key_wallet::managed_account::address_pool::AddressPoolType,
                u32,
            )> = self
                .addresses_marked_used
                .iter()
                .map(|d| (d.account_type, d.pool_type, d.info.index))
                .collect();
            for d in other.addresses_marked_used {
                let key = (d.account_type, d.pool_type, d.info.index);
                if seen.insert(key) {
                    self.addresses_marked_used.push(d);
                }
            }
        }

        for (account_type, indexes) in other.account_highest_used {
            self.account_highest_used
                .entry(account_type)
                .or_default()
                .merge_max(indexes);
        }

        self.sweeps.extend(other.sweeps);
        self.truncations.extend(other.truncations);

        self.utxo_credit_verdicts.extend(other.utxo_credit_verdicts);

        self.outpoint_locks.extend(other.outpoint_locks);
    }

    fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.account_records.is_empty()
            && self.sweeps.is_empty()
            && self.truncations.is_empty()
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

/// A scalar-only snapshot of a managed identity's state, keyed into
/// [`IdentityChangeSet`] by identity ID.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityEntry {
    /// Identity identifier.
    pub id: Identifier,
    /// Identity balance (credits).
    pub balance: Credits,
    /// On-chain identity revision; used as the monotonic gate for
    /// `balance`/`revision` replacement in merge + apply.
    pub revision: Revision,
    /// HD identity index used during registration.
    pub identity_index: Option<u32>,
    /// Last block time when balance was updated.
    pub last_updated_balance_block_time: Option<BlockTime>,
    /// Last block time when keys were synced.
    pub last_synced_keys_block_time: Option<BlockTime>,
    /// DPNS usernames with acquisition metadata.
    pub dpns_names: Vec<DpnsNameInfo>,
    /// DPNS labels this identity is currently contending for —
    /// mirrored from `ManagedIdentity.contested_dpns_names`.
    pub contested_dpns_names: Vec<String>,
    /// Identity lifecycle status on Platform.
    pub status: IdentityStatus,
    /// Wallet identifier (`SHA256(root_pub_key || chain_code)`) of
    /// the wallet that owns this identity, if known.
    pub wallet_id: Option<[u8; 32]>,
    /// DashPay profile snapshot (display name, bio, avatar, public
    /// message). `None` until the profile has been fetched or set.
    pub dashpay_profile: Option<DashPayProfile>,
    /// DashPay payment history keyed by transaction id (hex string).
    pub dashpay_payments: BTreeMap<String, PaymentEntry>,
    /// Cached contact profiles keyed by the contact's identity id.
    pub contact_profiles: BTreeMap<Identifier, ContactProfileEntry>,
    /// Senders this identity has chosen to **ignore** (per-sender mute, =
    /// block, reversible — local-only).
    pub ignored_senders: BTreeSet<Identifier>,
}

impl IdentityEntry {
    /// Capture a scalar-only snapshot of a [`ManagedIdentity`] as an entry.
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

/// The wallet slot `(identity_index, key_index)` of an identity key.
///
/// Paired with `wallet_id` on [`IdentityKeyEntry`] and the key's own type and data, this is what a
/// client needs to derive a candidate private key from the wallet's mnemonic and check it against
/// the key. It is a slot to check, not a promise of recovery: only a candidate the check accepts is
/// the key's private key (an identity update can stamp the slot on an ECDSA key the wallet did not
/// derive, which the check then refuses). The slot does not name the derivation: the key type does
/// (DIP-9's ECDSA identity path for an ECDSA key, the hardened tree for a post-quantum one), so a
/// client derives by the key's type through the typed, checked derive
/// (`derive_identity_key_from_seed_for_key`, over FFI
/// `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`) with the key's data as the
/// expected data, never on the ECDSA path whatever the type. platform-wallet itself never carries
/// or persists the key bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeyDerivationIndices {
    /// Identity index (hardened).
    pub identity_index: u32,
    /// Key index within the identity (hardened).
    pub key_index: u32,
}

/// A derivation breadcrumb as the raw `(wallet_id, identity_index, key_index)` triple passed to
/// `ManagedIdentity::add_key` / `add_keys`. `Some` lets the client re-derive the private key from
/// the wallet seed. `None` gives no coordinates: a key the persister does not hold yet is
/// watch-only, and one it holds keeps its breadcrumb (see
/// [`IdentityKeyEntry::derivation_indices`]).
pub type KeyDerivationBreadcrumb = ([u8; 32], u32, u32);

/// One public key paired with its derivation breadcrumb — the unit `ManagedIdentity::add_keys`
/// consumes and `discovery::breadcrumb_decisions` produces.
///
/// Discovery and loading derive a candidate private key of each key's type, validate it against the
/// on-chain key, and emit a breadcrumb (the slot) only when it matches. The candidate itself is
/// never carried out: the client derives the key on demand from the Keychain seed at the
/// breadcrumb. A `None` `breadcrumb` gives no coordinates (see
/// [`IdentityKeyEntry::derivation_indices`]).
pub struct KeyWithBreadcrumb {
    /// The DPP public-key record.
    pub key: dpp::identity::IdentityPublicKey,
    /// Derivation coordinates for re-derivable keys; `None` gives none.
    pub breadcrumb: Option<KeyDerivationBreadcrumb>,
}

/// A single identity-key entry in an [`IdentityKeysChangeSet`].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeyEntry {
    /// Owning identity.
    pub identity_id: Identifier,
    /// Key id inside that identity's public-key map.
    pub key_id: KeyID,
    /// The DPP public-key record.
    pub public_key: IdentityPublicKey,
    /// 20-byte RIPEMD160(SHA256) of the compressed public key. Precomputed on the Rust side so
    /// clients don't need RIPEMD-160 implementations of their own.
    pub public_key_hash: [u8; 20],
    /// The wallet whose mnemonic derives this key.
    pub wallet_id: Option<[u8; 32]>,
    /// `(identity_index, key_index)` slot the client needs to re-derive the
    /// private key, by the key's type, with the key's data as the expected
    /// data of the typed derive (see [`IdentityKeyDerivationIndices`]).
    ///
    /// An ECDSA key gets its slot from the flow that added it (registration, an identity update) by
    /// its type alone, as before post-quantum keys; a post-quantum key gets one only where Rust
    /// derived the key of its type at the slot and found it is the key (discovery, loading). A
    /// client must still check what it derives against the key's data: the ECDSA slots a flow
    /// stamps are not checked against the key's bytes.
    pub derivation_indices: Option<IdentityKeyDerivationIndices>,
}

/// Changes to per-identity key storage.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityKeysChangeSet {
    /// Inserted or updated identity keys keyed by (identity_id, key_id).
    pub upserts: BTreeMap<(Identifier, KeyID), IdentityKeyEntry>,
    /// Identity keys explicitly removed, keyed by (identity_id, key_id).
    pub removed: BTreeSet<(Identifier, KeyID)>,
}

impl Merge for IdentityKeysChangeSet {
    fn merge(&mut self, other: Self) {
        // Last-write-wins per composite key. Matches the discipline
        // used by other scalar-entry changesets in this module; the
        // "don't emit both upsert + remove for the same key in one
        // mutation" invariant is enforced on the emitter side. A later
        // entry without a derivation breadcrumb (a refresh, a limits
        // update) keeps the earlier one's, as every persister keeps a
        // stored one: a buffered write that only knows the key's new state
        // must not turn a wallet-derived key watch-only. Only for the same
        // public key in the same wallet scope (or none): the coordinates
        // derive that key, not another one under the same row id.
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

/// Changes to the identity store.
///
/// Carries inserted/updated identities and tombstones for removals.
///
/// # Merge ordering hazard
///
/// `IdentityChangeSet::merge` does NOT resolve `identities` vs `removed` for the same key — both
/// fields are extended independently. Apply runs inserts before removes, so a merged changeset that
/// contains both an insert and a tombstone for the same identity will end up "removed". Same hazard
/// as [`ContactChangeSet`]; same mitigation: every current emitter produces only one of {insert,
/// tombstone} per key per mutation.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityChangeSet {
    /// Inserted or updated identities keyed by identifier.
    pub identities: BTreeMap<Identifier, IdentityEntry>,
    /// Identities removed from the wallet.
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
                    for (tx_id, payment) in &entry.dashpay_payments {
                        existing
                            .dashpay_payments
                            .insert(tx_id.clone(), payment.clone());
                    }
                    for (contact_id, profile) in &entry.contact_profiles {
                        existing
                            .contact_profiles
                            .insert(*contact_id, profile.clone());
                    }
                    // Ignored senders: UNION. A sender ignored in either
                    // snapshot stays ignored; un-ignore is carried by an
                    // explicit `ContactChangeSet::unignored` removal, so a
                    // snapshot that no longer lists a sender must NOT silently
                    // un-ignore them at merge time.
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

/// A single contact request entry in the changeset.
///
/// Modelled after [`crate::wallet::identity::ContactRequest`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactRequestEntry {
    /// The contact request.
    pub request: ContactRequest,
}

/// Key for sent contact requests: the **owner** sent a request TO the
/// **recipient**. Used for `sent_requests` and `removed_sent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SentContactRequestKey {
    /// The identity owned by this wallet (the sender).
    pub owner_id: Identifier,
    /// The identity we sent the request to.
    pub recipient_id: Identifier,
}

/// Key for incoming contact requests: the **owner** received a request FROM the **sender**. Used
/// for `incoming_requests` and `removed_incoming`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReceivedContactRequestKey {
    /// The identity owned by this wallet (the recipient).
    pub owner_id: Identifier,
    /// The identity that sent the request to us.
    pub sender_id: Identifier,
}

/// Changes to the DashPay contact store.
///
/// All maps and sets key by `(owner_identity_id, contact_identity_id)` — the first element is
/// always the identity owned by this wallet. This matches `ManagedIdentity`'s per-identity
/// `sent_contact_requests` / `incoming_contact_requests` / `established_contacts` layout and the
/// evo-tool DB shape, so `apply_changeset` can route each entry to the correct `ManagedIdentity`
/// without disambiguation logic.
///
/// # Auto-establishment contract
///
/// When a contact is added to `established`, the `apply` path MUST drop any matching entries in
/// `sent_contact_requests` and `incoming_contact_requests` for the same `(owner, contact)` pair —
/// establishment implies the pending requests on both sides are consumed. Mutation methods rely on
/// this contract and do NOT also emit `removed_sent` / `removed_incoming` tombstones for the
/// auto-establishment case; those sets are reserved for explicit removals (e.g.
/// `remove_sent_contact_request`).
///
/// `established` carries the full [`EstablishedContact`] (both underlying [`ContactRequest`]s)
/// rather than a bare `(owner, contact)` pair, so `apply_changeset` can reconstruct the contact
/// without access to any prior runtime state.
///
/// # Merge reconciliation
///
/// Every apply layer (in-memory, SQLite, FFI projection) runs all inserts before all removes, so a
/// merged changeset that carried the same key in both an insert map and its opposing tombstone set
/// would always resolve to "removed". `ContactChangeSet::merge` therefore reconciles each
/// insert-vs-tombstone pair last-write-wins per key: the newer delta's action for a key cancels the
/// older opposing action (a `sent_requests` insert clears a prior `removed_sent`, an un-ignore
/// clears a prior ignore, and vice versa), keeping the two sets disjoint. This covers
/// `sent_requests` vs `removed_sent`, `incoming_requests` vs `removed_incoming`, `ignored` vs
/// `unignored`, and `private_shielded_addresses` vs `removed_private_shielded_addresses`.
/// `established` and `private_contact_requests_positions` have no opposing tombstone set and ride
/// plain last-write-wins.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactChangeSet {
    /// Sent contact requests keyed by (owner → recipient).
    pub sent_requests: BTreeMap<SentContactRequestKey, ContactRequestEntry>,
    /// Sent requests explicitly removed (e.g. `remove_sent_contact_request`).
    pub removed_sent: BTreeSet<SentContactRequestKey>,
    /// Incoming contact requests keyed by (owner ← sender).
    pub incoming_requests: BTreeMap<ReceivedContactRequestKey, ContactRequestEntry>,
    /// Incoming requests explicitly removed (e.g. `remove_incoming_contact_request`).
    pub removed_incoming: BTreeSet<ReceivedContactRequestKey>,
    /// Newly established contacts keyed by (owner, contact).
    pub established: BTreeMap<SentContactRequestKey, EstablishedContact>,
    /// Ignored senders (per-sender mute, = block, reversible — local-only),
    /// keyed by `(owner, sender)`.
    pub ignored: BTreeSet<(Identifier, Identifier)>,
    /// Senders **un-ignored** in this delta, keyed by `(owner, sender)`.
    pub unignored: BTreeSet<(Identifier, Identifier)>,
    /// The position of DashPay's private contact request store each owner identity reads from next,
    /// keyed by owner, with the fingerprint of the scanning keys it holds for: every entry before
    /// it was read with those keys and what it held for the owner stored. Written only for a
    /// backend attesting
    /// [`PRIVATE_CONTACT_REQUEST_SCAN_STATE`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE),
    /// and only after the stores of what the entries before it held, so a restored position never
    /// covers a request that did not reach disk. A rewind (un-ignoring a sender, or the scanning
    /// keys changing) writes the lower position. Last write wins.
    #[cfg_attr(feature = "serde", serde(default))]
    pub private_contact_requests_positions: BTreeMap<Identifier, PrivateContactRequestsPosition>,
    /// The Orchard address each contact's tracked private request to the owner carries, keyed by
    /// `(owner, contact)`: 43 bytes, an 11-byte diversifier and a 32-byte transmission key.
    #[cfg_attr(
        feature = "serde",
        serde(
            default,
            with = "crate::changeset::serde_adapters::private_shielded_addresses"
        )
    )]
    pub private_shielded_addresses: BTreeMap<(Identifier, Identifier), [u8; 43]>,
    /// `(owner, contact)` pairs whose tracked private request carries no shielded address any more:
    /// the removal tombstone for [`Self::private_shielded_addresses`].
    #[cfg_attr(feature = "serde", serde(default))]
    pub removed_private_shielded_addresses: BTreeSet<(Identifier, Identifier)>,
}

/// Where an identity reads DashPay's private contact request store from
/// next, and the scanning keys that position holds for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PrivateContactRequestsPosition {
    /// The store position read from next.
    pub position: u64,
    /// SHA-256 over the identity's HD index and each `ECDSA_SECP256K1` `ENCRYPTION` or `DECRYPTION`
    /// key (id, purpose and data, in key id order) the entries before `position` were scanned with
    /// (`ManagedIdentity::private_scan_key_fingerprint`).
    pub key_fingerprint: [u8; 32],
    /// Whether a private contact request this identity paid for may still be unresolved: written
    /// set before such a payment may reach the network, and cleared once the identity holds no
    /// private request it is paying for or has not read back (each read back, definitively
    /// rejected, or released before it was broadcast). Loaded set, it holds the identity's public
    /// contact requests, sent or accepted, in every build, until a restoration from the shielded
    /// store restores the reservations it stands for
    /// (`PlatformWallet::restore_private_contact_payments`). A build without the `shielded` feature
    /// never restores them, so it keeps the identity held: its private payment may still execute,
    /// and a public request would publish the pair the private one kept off chain.
    #[cfg_attr(feature = "serde", serde(default))]
    pub private_payments_unresolved: bool,
}

impl Merge for ContactChangeSet {
    fn merge(&mut self, other: Self) {
        // Insert-vs-tombstone pairs are reconciled last-write-wins per key:
        // `other` is the newer delta, so a key it inserts cancels an older
        // same-key tombstone and vice versa. Without this the two sets could
        // both carry the same key and apply (which runs inserts before
        // removes at every layer) would always resolve to "removed" — losing
        // a re-send / re-ignore that happened after a remove / un-ignore.
        // The three pairs share this idiom; `established` has no opposing
        // tombstone set and rides plain last-write-wins.
        for key in other.removed_sent.iter() {
            self.sent_requests.remove(key);
        }
        for key in other.sent_requests.keys() {
            self.removed_sent.remove(key);
        }
        self.sent_requests.extend(other.sent_requests);
        self.removed_sent.extend(other.removed_sent);

        for key in other.removed_incoming.iter() {
            self.incoming_requests.remove(key);
        }
        for key in other.incoming_requests.keys() {
            self.removed_incoming.remove(key);
        }
        self.incoming_requests.extend(other.incoming_requests);
        self.removed_incoming.extend(other.removed_incoming);

        self.established.extend(other.established);

        for key in other.unignored.iter() {
            self.ignored.remove(key);
        }
        for key in other.ignored.iter() {
            self.unignored.remove(key);
        }
        self.ignored.extend(other.ignored);
        self.unignored.extend(other.unignored);

        self.private_contact_requests_positions
            .extend(other.private_contact_requests_positions);

        for key in other.removed_private_shielded_addresses.iter() {
            self.private_shielded_addresses.remove(key);
        }
        for key in other.private_shielded_addresses.keys() {
            self.removed_private_shielded_addresses.remove(key);
        }
        self.private_shielded_addresses
            .extend(other.private_shielded_addresses);
        self.removed_private_shielded_addresses
            .extend(other.removed_private_shielded_addresses);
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

/// One updated platform payment address inside a
/// [`PlatformAddressChangeSet`].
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

/// Changes to a wallet's platform address state: balance rows of its
/// `P2pkh` addresses, rows of its `P2pqkh` addresses, and its sync cursor.
///
/// Addresses are never removed: they are derived from the HD seed. A
/// drained address has balance 0.
///
/// The sync cursor (`sync_height`, `sync_timestamp`, `last_known_recent_block`) is what lets a
/// restarted wallet catch up from where it was, without a full scan. It is the wallet's own: every
/// wallet has its own provider, and its passes move only its cursor. A persister keeps one cursor
/// per wallet id, with that wallet's balance rows; one cursor shared by the wallets of a network
/// would let one wallet's pass move another's past changes it has not fetched.
///
/// # What a store does with the cursor
///
/// Each part is an update of its own: a part that is `Some` replaces the stored one, also when it
/// is lower or zero, and a part that is `None` leaves it. Only a changeset with all three `None`
/// carries no cursor. A store does not keep the larger of what it holds and what arrives.
///
/// Changesets reach a store in the order they were written, each on top of the rows and the cursor
/// the ones before it left. The wallet writes them in that order. A host that hands a store an
/// older changeset again puts an older cursor over a newer one: its lower height only has the next
/// pass fetch more, but its timestamp replaces a newer zero, and the scan that zero asked for is
/// not made.
///
/// The wallet's own writes carry the whole cursor, with a height above zero, or none of it. That is
/// also all the FFI persister can hand a host: its callback takes three numbers, a missing part as
/// zero, and is not called when all three are zero.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlatformAddressChangeSet {
    /// Updated platform addresses produced by the last sync pass.
    pub addresses: Vec<PlatformAddressBalanceEntry>,
    /// `P2pqkh` addresses the wallet derived, and new proven states of
    /// ones it holds.
    #[cfg_attr(feature = "serde", serde(default))]
    pub p2pqkh_addresses: Vec<P2pqkhAddressEntry>,
    /// The height the next sync pass catches up from. `None` means "no
    /// change" of this part.
    pub sync_height: Option<u64>,
    /// The block time of the pass's last tree scan or catch-up, in Unix seconds, and `Some(0)` when
    /// the next pass has to scan the tree again: the scan left an address unresolved.
    pub sync_timestamp: Option<u64>,
    /// Last block height with recent address changes (compaction marker),
    /// and `Some(0)` when the pass saw none. `None` means "no change".
    pub last_known_recent_block: Option<u64>,
}

impl Merge for PlatformAddressChangeSet {
    fn merge(&mut self, other: Self) {
        self.addresses.extend(other.addresses);
        self.p2pqkh_addresses.extend(other.p2pqkh_addresses);
        if other.sync_height.is_some() {
            self.sync_height = other.sync_height;
        }
        if other.sync_timestamp.is_some() {
            self.sync_timestamp = other.sync_timestamp;
        }
        if other.last_known_recent_block.is_some() {
            self.last_known_recent_block = other.last_known_recent_block;
        }
    }

    fn is_empty(&self) -> bool {
        self.addresses.is_empty()
            && self.p2pqkh_addresses.is_empty()
            && self.sync_height.is_none()
            && self.sync_timestamp.is_none()
            && self.last_known_recent_block.is_none()
    }
}

/// Changes to the asset lock store.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AssetLockChangeSet {
    /// Asset lock entries keyed by outpoint (txid + output index).
    pub asset_locks: BTreeMap<OutPoint, AssetLockEntry>,
    /// Asset locks removed (consumed by identity registration / top-up).
    pub removed: BTreeSet<OutPoint>,
}

/// Byte length of a raw Orchard payment address (`OrchardAddress::to_raw_bytes`).
pub const SHIELDED_RECIPIENT_SIZE: usize = 43;

/// The raw bytes of an Orchard payment address, as `OrchardAddress::to_raw_bytes`
/// gives them and every FFI surface carries them (`recipient_raw_43`).
pub type ShieldedRecipientRaw = [u8; SHIELDED_RECIPIENT_SIZE];

/// The recipient an asset lock is built to pay, recorded on its tracked row
/// before the lock is dispatched so a resume pays it rather than whatever the
/// resuming call names.
///
/// Only two funding types record one. A shielded funding (Type 18) records its
/// Orchard address. An unbound identity top-up (`IdentityTopUpNotBound`)
/// records its identity: its credit output is the next address of the wallet's
/// unbound top-up account, so nothing on chain names the identity. A bound
/// top-up names its identity by the account's registration index and records
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockRecipient {
    /// The raw Orchard address a shielded funding pays.
    Shielded(ShieldedRecipientRaw),
    /// The identity an identity top-up pays.
    Identity(Identifier),
}

/// A single asset lock entry in the changeset.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AssetLockEntry {
    /// Stable host operation identifier; legacy rows have no identifier.
    #[cfg_attr(feature = "serde", serde(default))]
    pub operation_id: Option<[u8; 16]>,
    /// The outpoint identifying this credit output (txid + vout).
    pub out_point: OutPoint,
    /// The full asset lock transaction.
    pub transaction: Transaction,
    /// BIP44 account index that funded this asset lock (UTXO source).
    pub account_index: u32,
    /// Which funding account to derive the one-time key from.
    #[cfg_attr(
        feature = "serde",
        serde(with = "crate::changeset::serde_adapters::asset_lock_funding_type")
    )]
    pub funding_type: AssetLockFundingType,
    /// Identity index used during creation.
    pub identity_index: u32,
    /// The amount locked (in duffs).
    pub amount_duffs: u64,
    /// Current status on Core chain.
    pub status: AssetLockStatus,
    /// The asset lock proof, available once IS-locked or ChainLocked.
    #[cfg_attr(
        feature = "serde",
        serde(with = "crate::changeset::serde_adapters::optional_asset_lock_proof")
    )]
    pub proof: Option<AssetLockProof>,
    /// The Orchard recipient a shielded funding was built to pay (raw 43-byte
    /// address); `None` for other funding types and for legacy rows.
    #[cfg_attr(
        feature = "serde",
        serde(
            default,
            with = "crate::changeset::serde_adapters::optional_shielded_recipient"
        )
    )]
    pub shielded_recipient: Option<ShieldedRecipientRaw>,
    /// The identity an unbound identity top-up (`IdentityTopUpNotBound`) was
    /// built to pay, or was later assigned to pay; `None` for other funding
    /// types and for an unbound lock nothing records a recipient for (one
    /// rebuilt from the chain). Like `operation_id`, immutable once recorded.
    #[cfg_attr(feature = "serde", serde(default))]
    pub identity_recipient: Option<Identifier>,
    /// Minimum payout confirmed when building a wallet drain. Absent for legacy and other locks.
    #[cfg_attr(feature = "serde", serde(default))]
    pub minimum_recipient_credits: Option<u64>,
}

impl AssetLockEntry {
    /// Preserve the immutable operation association and recorded recipients
    /// when folding or replaying a possibly stale snapshot. Returns false for
    /// a conflicting UUID or recipient: the caller must discard the whole
    /// snapshot so its lifecycle cannot be attached to a different operation
    /// or redirect a pending funding.
    #[must_use = "a conflicting operation snapshot must not be applied"]
    pub(crate) fn preserve_recovery_metadata(
        &mut self,
        previous_operation_id: Option<[u8; 16]>,
        previous_shielded_recipient: Option<ShieldedRecipientRaw>,
        previous_identity_recipient: Option<Identifier>,
        previous_minimum_recipient_credits: Option<u64>,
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
        if let Some(previous_recipient) = previous_identity_recipient {
            if self
                .identity_recipient
                .is_some_and(|incoming| incoming != previous_recipient)
            {
                tracing::warn!(out_point = %self.out_point, "Ignoring asset-lock snapshot with a conflicting identity recipient");
                return false;
            }
            self.identity_recipient = Some(previous_recipient);
        }
        // A stale snapshot cannot lower the confirmed payout.
        self.minimum_recipient_credits = self
            .minimum_recipient_credits
            .max(previous_minimum_recipient_credits);
        true
    }
}

impl Merge for AssetLockChangeSet {
    fn merge(&mut self, other: Self) {
        for (out_point, mut entry) in other.asset_locks {
            if let Some(existing) = self.asset_locks.get_mut(&out_point) {
                if !entry.preserve_recovery_metadata(
                    existing.operation_id,
                    existing.shielded_recipient,
                    existing.identity_recipient,
                    existing.minimum_recipient_credits,
                ) {
                    continue;
                }
                if existing.status == AssetLockStatus::DrainCompleted
                    || (existing.status.is_consumed() && !entry.status.is_consumed())
                {
                    existing.operation_id = entry.operation_id;
                    existing.shielded_recipient = entry.shielded_recipient;
                    existing.identity_recipient = entry.identity_recipient;
                    existing.minimum_recipient_credits = entry.minimum_recipient_credits;
                    continue;
                }
            }
            self.removed.remove(&out_point);
            self.asset_locks.insert(out_point, entry);
        }
        // Tombstones folded after a Consumed upsert are dropped — Consumed
        // rows are deliberately retained for historical lookup (see the
        // variant doc). Any other pending upsert is dropped WITH the
        // tombstone landing: a removal is upstream's newer word for the
        // outpoint (a lock tracked and then swept, or a Built row rejected
        // at broadcast, inside one fold), and carrying the dead upsert
        // alongside the tombstone would make every store's correctness
        // depend on applying upserts before removals. Together with the
        // retraction above this keeps the invariant every backend relies
        // on: a merged changeset never carries both an upsert and a
        // tombstone for the same outpoint.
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

/// Lifecycle status of an inviter-side invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InvitationStatus {
    /// Created and shared; the funding asset lock is unspent.
    Created,
    /// The voucher was consumed — an identity was registered from it.
    Claimed,
    /// The inviter reclaimed the unspent voucher back into their wallet.
    Reclaimed,
}

/// A single inviter-side invitation record (DIP-13).
///
/// **No secret is stored.** The one-time voucher private key is HD-derived and
/// re-derivable from `funding_index` on demand (for re-packaging or reclaiming an
/// unclaimed invitation); it is never persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InvitationEntry {
    /// The funding asset lock's outpoint (this record's identity).
    pub out_point: OutPoint,
    /// DIP-13 invitation funding index (`m/9'/coin'/5'/3'/<funding_index>'`);
    /// re-derives the voucher key.
    pub funding_index: u32,
    /// Amount locked in the voucher (duffs).
    pub amount_duffs: u64,
    /// Advisory expiry (unix seconds).
    pub expiry_unix: u32,
    /// Unix seconds when the invitation was created.
    pub created_at_secs: u32,
    /// Whether the inviter opted into the contact-bootstrap ("send a request
    /// back to me").
    pub has_inviter: bool,
    /// Current lifecycle status.
    pub status: InvitationStatus,
}

/// Inviter-side invitation records emitted by `create_invitation` (and, later,
/// reclaim + a status sync that flips `Created → Claimed`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InvitationChangeSet {
    /// Invitation records keyed by funding outpoint. Last write wins on merge.
    pub invitations: BTreeMap<OutPoint, InvitationEntry>,
    /// Invitations removed from tracking.
    pub removed: BTreeSet<OutPoint>,
}

impl Merge for InvitationChangeSet {
    fn merge(&mut self, other: Self) {
        self.invitations.extend(other.invitations);
        self.removed.extend(other.removed);
    }

    fn is_empty(&self) -> bool {
        self.invitations.is_empty() && self.removed.is_empty()
    }
}

/// Where a tracked DPNS name currently stands relative to the wallet
/// identity that owned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DpnsNameSaleStatus {
    /// The wallet identity is the document's `$ownerId`.
    Owned,
    /// The name left the identity through a purchase; `to` is the buyer.
    Sold { to: Identifier },
    /// The name left the identity through a plain transfer (gift /
    /// off-market handover); `to` is the recipient.
    Transferred { to: Identifier },
}

/// One tracked DPNS `domain` document belonging to (or recently departed from) a wallet identity,
/// **with sale state** — the marketplace-facing superset of the label-only `DpnsNameInfo` list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DpnsNameStateEntry {
    /// The DPNS `domain` document id (this record's identity; stable
    /// across transfers and purchases).
    pub document_id: Identifier,
    /// The wallet identity this row is tracked for.
    pub wallet_identity_id: Identifier,
    /// Display label (e.g. "Alice").
    pub label: String,
    /// Homograph-normalized label (e.g. "a11ce").
    pub normalized_label: String,
    /// Normalized parent domain (today always "dash").
    pub normalized_parent_domain_name: String,
    /// Listed sale price in credits (`$price`). `None` = not for sale.
    pub price: Option<Credits>,
    /// Ownership status relative to `wallet_identity_id`.
    pub status: DpnsNameSaleStatus,
    /// Document `$createdAt` (ms since epoch) when the document carries it.
    pub created_at_ms: Option<u64>,
    /// Document `$updatedAt` (ms) — bumps on price changes.
    pub updated_at_ms: Option<u64>,
    /// Document `$transferredAt` (ms) — set on purchase/transfer.
    pub transferred_at_ms: Option<u64>,
    /// Wall-clock ms of the sync pass / confirmed transition that wrote
    /// this row.
    pub last_synced_at_ms: u64,
}

/// DPNS name-state records emitted by the marketplace sync pass and by the
/// set-price / delist / purchase / transfer orchestration ops.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DpnsNameStateChangeSet {
    /// Name states keyed by domain document id.
    pub names: BTreeMap<Identifier, DpnsNameStateEntry>,
    /// Document ids removed from tracking entirely.
    pub removed: BTreeSet<Identifier>,
}

impl Merge for DpnsNameStateChangeSet {
    fn merge(&mut self, other: Self) {
        for document_id in other.names.keys() {
            self.removed.remove(document_id);
        }
        for document_id in &other.removed {
            self.names.remove(document_id);
        }
        self.names.extend(other.names);
        self.removed.extend(other.removed);
    }

    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.removed.is_empty()
    }
}

/// Per-(identity, token) balance changes emitted by
/// [`crate::manager::identity_sync::IdentitySyncManager::sync_now`].
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TokenBalanceChangeSet {
    /// Updated token balances keyed by `(identity_id, token_id)`.
    /// Last write wins on merge.
    pub balances: BTreeMap<(Identifier, Identifier), u64>,

    /// Balances removed (sync returned `None`, i.e. the identity no
    /// longer holds this token on Platform).
    pub removed_balances: BTreeSet<(Identifier, Identifier)>,
}

impl Merge for TokenBalanceChangeSet {
    fn merge(&mut self, other: Self) {
        self.balances.extend(other.balances);
        self.removed_balances.extend(other.removed_balances);
    }

    fn is_empty(&self) -> bool {
        self.balances.is_empty() && self.removed_balances.is_empty()
    }
}

/// Per-wallet metadata captured at registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WalletMetadataEntry {
    /// Network the wallet is bound to.
    pub network: Network,
    /// Network-INDEPENDENT 32-byte id shared by every network's wallet
    /// derived from the same seed.
    pub wallet_group_id: [u8; 32],
    /// Best estimate of the chain tip at creation time. `0` means
    /// "scan from genesis / unknown".
    pub birth_height: u32,
}

/// One entry per registered account.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AccountRegistrationEntry {
    /// The account variant being registered.
    pub account_type: AccountType,
    /// Bincode-encoded extended public key for this account.
    pub account_xpub: ExtendedPubKey,
}

/// Non-secp256k1 extended public key carried by a
/// [`ProviderKeyAccountEntry`].
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProviderKeyExtendedPubKey {
    /// Extended BLS public key of a `ProviderOperatorKeys` account.
    #[cfg(feature = "bls")]
    Bls(key_wallet::derivation_bls_bip32::ExtendedBLSPubKey),
    /// Extended Ed25519 public key of a `ProviderPlatformKeys` account.
    #[cfg(feature = "eddsa")]
    EdDSA(key_wallet::derivation_slip10::ExtendedEd25519PubKey),
}

/// One pre-derived platform-node (Ed25519) public key captured at registration, in the forms the
/// host displays without needing the seed again.
///
/// Ed25519/SLIP-10 is hardened-only — there is no public-key derivation, so the wallet can never
/// extend its platform-node pool on demand the way the BLS operator pool does (non-hardened
/// `ckd_pub` off the account xpub). Pre-generating a fixed batch while the seed is in hand at
/// registration is therefore the only way to list these keys later from an external-signable /
/// watch-only wallet without re-prompting for the mnemonic. Only the public parts are carried — the
/// private scalar stays resolver-gated per index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProviderPlatformNodePubKey {
    /// Hardened key index within the platform-node pool (`#0..`).
    pub index: u32,
    /// Raw 32-byte Ed25519 public key at this index.
    pub public_key: [u8; 32],
    /// The 20-byte platform node id — `SHA256(ed25519 pubkey)[..20]`
    /// (Tenderdash convention, rust-dashcore #884) of the Ed25519 public
    /// key, exactly what a ProRegTx `platform_node_id` field carries.
    pub node_id: [u8; 20],
}

/// One entry per provider **key-material** account captured at registration — the BLS operator-key
/// account ([`AccountType::ProviderOperatorKeys`]) and the EdDSA platform-node-key account
/// ([`AccountType::ProviderPlatformKeys`]).
///
/// Upstream stores these in dedicated `Option` fields on the `AccountCollection`, which
/// `all_accounts()` deliberately excludes, so they never enter the
/// [`Self::account_xpub`](AccountRegistrationEntry) snapshot the ECDSA accounts ride. Carried on
/// [`PlatformWalletChangeSet`] as `Vec<ProviderKeyAccountEntry>`. Persistence backends use the
/// account type to identify the key curve and rebuild a watch-only `BLSAccount` or `EdDSAAccount`.
/// Append-only merge, same as [`AccountRegistrationEntry`].
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProviderKeyAccountEntry {
    /// `ProviderOperatorKeys` (BLS) or `ProviderPlatformKeys` (EdDSA).
    pub account_type: AccountType,
    /// The account's extended public key.
    pub extended_public_key: ProviderKeyExtendedPubKey,
}

/// Address-pool snapshot for one `(account_type, pool_type)` pair.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AccountAddressPoolEntry {
    /// Which account this pool belongs to.
    pub account_type: AccountType,
    /// Pool variant (External / Internal / Absent / AbsentHardened).
    pub pool_type: AddressPoolType,
    /// Snapshot of every `AddressInfo` entry in the pool at emit time.
    pub addresses: Vec<AddressInfo>,
}

pub(crate) fn account_address_pool_entries<'a>(
    account_type: AccountType,
    pools: impl IntoIterator<Item = &'a AddressPool>,
) -> Vec<AccountAddressPoolEntry> {
    pools
        .into_iter()
        .filter_map(|pool| {
            let addresses: Vec<AddressInfo> = pool.addresses().values().cloned().collect();
            if addresses.is_empty() {
                return None;
            }
            Some(AccountAddressPoolEntry {
                account_type,
                pool_type: pool.pool_type(),
                addresses,
            })
        })
        .collect()
}

/// A DashPay contact-crypto operation that the background sync sweep could not perform because key
/// material wasn't available at the time (watch-only wallet / Keychain signer not unlocked).
///
/// The sweep runs with no signer; rather than churn (receiving account) or irreversibly break the
/// channel (external account), it **enqueues** the op here and the entry is drained when a signer
/// becomes available (Keychain unlock, or any signer-present DashPay action). The queue carries
/// **only ciphertext + public key indices** — never a secret — so it is safe to persist, which it
/// must be: a restore-from-Keychain is exactly when a discovered contact would otherwise be
/// stranded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PendingContactCryptoOp {
    /// Derive our own DashPay receiving xpub (the friendship key) and register
    /// the receiving account.
    RegisterReceiving,
    /// Decrypt the contact's encrypted xpub via ECDH and register the external
    /// (sending) account.
    RegisterExternal {
        /// The contact's DIP-15 `encryptedPublicKey` blob (ciphertext).
        encrypted_public_key: Vec<u8>,
        /// Our decryption key index (validated upstream).
        our_decryption_key_index: u32,
        /// The contact's encryption key index (validated upstream).
        contact_encryption_key_index: u32,
    },
    /// Re-fetch + decrypt this identity's contactInfo documents. Idempotent;
    /// carries no payload (the drain re-fetches the owned docs).
    ContactInfoDecrypt,
    /// Verify a DIP-15 `autoAcceptProof` on an inbound contact request and, if
    /// valid + unexpired, auto-accept it (send the reciprocal). No payload — the
    /// `contact_id` is the request sender; the drain re-loads the request (and
    /// its proof) from the incoming-requests map. Verify + accept both need a
    /// signer, so this can only run in the signer-present drain, never the sweep.
    AutoAccept,
}

/// The kind discriminant of a [`PendingContactCryptoOp`] — the part of the
/// dedup identity that ignores the (secret-free) payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PendingContactCryptoKind {
    RegisterReceiving,
    RegisterExternal,
    ContactInfoDecrypt,
    AutoAccept,
}

impl PendingContactCryptoOp {
    /// The kind discriminant, for dedup keying.
    pub fn kind(&self) -> PendingContactCryptoKind {
        match self {
            Self::RegisterReceiving => PendingContactCryptoKind::RegisterReceiving,
            Self::RegisterExternal { .. } => PendingContactCryptoKind::RegisterExternal,
            Self::ContactInfoDecrypt => PendingContactCryptoKind::ContactInfoDecrypt,
            Self::AutoAccept => PendingContactCryptoKind::AutoAccept,
        }
    }
}

/// One deferred contact-crypto op.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingContactCrypto {
    /// The wallet-owned identity the op is for.
    pub owner_identity_id: Identifier,
    /// The contact identity the op concerns.
    pub contact_id: Identifier,
    /// What to do once a signer is available.
    pub op: PendingContactCryptoOp,
    /// Unix-millis enqueue time — observability / ordering only, NOT part of
    /// the dedup identity.
    pub enqueued_at_ms: u64,
}

impl PendingContactCrypto {
    /// The dedup identity: `(owner, contact, kind)`.
    pub fn key(&self) -> PendingContactCryptoKey {
        PendingContactCryptoKey {
            owner_identity_id: self.owner_identity_id,
            contact_id: self.contact_id,
            kind: self.op.kind(),
        }
    }
}

/// Dedup / removal identity for a [`PendingContactCrypto`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingContactCryptoKey {
    pub owner_identity_id: Identifier,
    pub contact_id: Identifier,
    pub kind: PendingContactCryptoKind,
}

/// Insert `entry` into a deferred-crypto queue, replacing any existing entry
/// with the same [`PendingContactCryptoKey`] (latest payload wins) so the
/// queue holds at most one op per `(owner, contact, kind)`.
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

pub(crate) type PaymentOverlay = BTreeMap<Identifier, BTreeMap<String, PaymentEntry>>;

pub(crate) fn merge_payment_overlays(target: &mut PaymentOverlay, other: PaymentOverlay) {
    for (id, payments) in other {
        target.entry(id).or_default().extend(payments);
    }
}

/// Delta of all wallet state changes from a single operation.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlatformWalletChangeSet {
    /// Core-wallet deltas projected from upstream `WalletEvent`s: transaction records, UTXO
    /// add/remove, height checkpoints, IS-lock updates for non-final records.
    pub core: Option<CoreChangeSet>,
    /// Identity changes (registered, updated).
    pub identities: Option<IdentityChangeSet>,
    /// Identity key changes (public keys + private-key storage) keyed
    /// by `(identity_id, key_id)`.
    pub identity_keys: Option<IdentityKeysChangeSet>,
    /// DashPay contact changes (requests sent/received, established).
    pub contacts: Option<ContactChangeSet>,
    /// Platform address balance/nonce changes.
    pub platform_addresses: Option<PlatformAddressChangeSet>,
    /// Asset lock lifecycle changes (created, locked, used).
    pub asset_locks: Option<AssetLockChangeSet>,
    /// DashPay invitation (DIP-13) records — inviter-side create/reclaim.
    pub invitations: Option<InvitationChangeSet>,
    /// DPNS name states with sale price (username marketplace) — emitted
    /// by the marketplace sync pass and the trade orchestration ops.
    pub dpns_name_states: Option<DpnsNameStateChangeSet>,
    /// Platform token balance / watch changes.
    pub token_balances: Option<TokenBalanceChangeSet>,
    /// DashPay profile overlays keyed by identity ID.
    pub dashpay_profiles: Option<BTreeMap<Identifier, Option<DashPayProfile>>>,
    /// DashPay payment history overlays keyed by identity ID.
    pub dashpay_payments_overlay: Option<BTreeMap<Identifier, BTreeMap<String, PaymentEntry>>>,
    /// Per-wallet metadata emitted once at registration. See
    /// [`WalletMetadataEntry`] for the merge policy.
    pub wallet_metadata: Option<WalletMetadataEntry>,
    /// Verdict of the most recent gap-limit identity scan.
    pub identity_scan_state: Option<IdentityScanStateEntry>,
    /// Durable record of the DashPay coreHeight backfill — which receival contacts the historical
    /// rescan covers, from which height each, and the extent of the rescan.
    ///
    /// Durability caveat, the same one `identity_scan_state` carries: a host
    /// that has not adopted the slot keeps today's behaviour — the backfill
    /// re-fires on every launch — which is slow but never lossy.
    pub dashpay_backfill: Option<DashPayBackfillRecord>,
    /// Per-account registration entries emitted at registration / on later `add_account` calls. See
    /// [`AccountRegistrationEntry`] for the merge policy (plain `Vec::extend`, dedup is the
    /// apply-side caller's job).
    pub account_registrations: Vec<AccountRegistrationEntry>,
    /// Provider key-material accounts (BLS operator keys / EdDSA
    /// platform-node keys) emitted at registration.
    pub provider_key_account_registrations: Vec<ProviderKeyAccountEntry>,
    /// Address-pool snapshots emitted at wallet create (initial
    /// gap-limit population) and on any pool extension / "used" flip.
    pub account_address_pools: Vec<AccountAddressPoolEntry>,
    /// Accounts whose stored address-pool rows a backend drops before it
    /// applies this round's [`Self::account_address_pools`]: an account that
    /// is registered again under another xpub derives other addresses at the
    /// same pool indices, and rows of the old xpub must not survive beside
    /// them. Emitted for an outbound `DashpayExternalAccount` in the round
    /// that registers it; on a first registration there is nothing stored
    /// and the reset drops nothing. Each account appears once.
    #[cfg_attr(feature = "serde", serde(default))]
    pub account_pool_resets: Vec<AccountType>,
    /// Deferred contact-crypto ops enqueued by the seedless background sweep
    /// (key material unavailable).
    pub pending_contact_crypto_added: Vec<PendingContactCrypto>,
    /// Keys of deferred ops to remove (drained successfully, or permanently
    /// failed).
    pub pending_contact_crypto_cleared: Vec<PendingContactCryptoKey>,
    /// Shielded sub-wallet deltas: per-subwallet decrypted notes,
    /// spent marks, sync watermarks, nullifier checkpoints.
    #[cfg_attr(all(feature = "serde", not(feature = "shielded")), serde(skip))]
    pub shielded: Option<crate::changeset::ShieldedChangeSet>,
    /// Private key exchange deltas: the identities' cursors over the key exchange buckets, the
    /// exchanges they opened and the secrets wrapped again. Persistence-only on replay; see
    /// [`KeyExchangeChangeSet`](crate::changeset::key_exchange::KeyExchangeChangeSet).
    ///
    /// Last, after `shielded`, so that a changeset saved before it keeps every field's position
    /// in a sequence encoding that admits missing trailing fields. A raw bincode payload still
    /// needs a format version of its own, as the `CoreChangeSet` note says.
    #[cfg_attr(feature = "serde", serde(default))]
    pub key_exchanges: Option<crate::changeset::key_exchange::KeyExchangeChangeSet>,
}

impl From<PlatformAddressChangeSet> for PlatformWalletChangeSet {
    fn from(cs: PlatformAddressChangeSet) -> Self {
        Self {
            platform_addresses: Some(cs),
            ..Default::default()
        }
    }
}

impl From<IdentityChangeSet> for PlatformWalletChangeSet {
    fn from(cs: IdentityChangeSet) -> Self {
        Self {
            identities: Some(cs),
            ..Default::default()
        }
    }
}

impl From<IdentityKeysChangeSet> for PlatformWalletChangeSet {
    fn from(cs: IdentityKeysChangeSet) -> Self {
        Self {
            identity_keys: Some(cs),
            ..Default::default()
        }
    }
}

impl From<ContactChangeSet> for PlatformWalletChangeSet {
    fn from(cs: ContactChangeSet) -> Self {
        Self {
            contacts: Some(cs),
            ..Default::default()
        }
    }
}

impl From<AssetLockChangeSet> for PlatformWalletChangeSet {
    fn from(cs: AssetLockChangeSet) -> Self {
        Self {
            asset_locks: Some(cs),
            ..Default::default()
        }
    }
}

impl From<TokenBalanceChangeSet> for PlatformWalletChangeSet {
    fn from(cs: TokenBalanceChangeSet) -> Self {
        Self {
            token_balances: Some(cs),
            ..Default::default()
        }
    }
}

impl From<DpnsNameStateChangeSet> for PlatformWalletChangeSet {
    fn from(cs: DpnsNameStateChangeSet) -> Self {
        Self {
            dpns_name_states: Some(cs),
            ..Default::default()
        }
    }
}

impl Merge for PlatformWalletChangeSet {
    fn merge(&mut self, other: Self) {
        if !other.account_pool_resets.is_empty() {
            let is_reset =
                |account_type: &AccountType| other.account_pool_resets.contains(account_type);
            self.account_address_pools
                .retain(|entry| !is_reset(&entry.account_type));
            if let Some(core) = self.core.as_mut() {
                core.addresses_derived
                    .retain(|derived| !is_reset(&derived.account_type));
                core.addresses_marked_used
                    .retain(|used| !is_reset(&used.account_type));
            }
        }
        self.core.merge(other.core);
        self.identities.merge(other.identities);
        self.identity_keys.merge(other.identity_keys);
        self.contacts.merge(other.contacts);
        self.platform_addresses.merge(other.platform_addresses);
        self.asset_locks.merge(other.asset_locks);
        self.invitations.merge(other.invitations);
        self.dpns_name_states.merge(other.dpns_name_states);
        self.token_balances.merge(other.token_balances);
        if let Some(other_profiles) = other.dashpay_profiles {
            self.dashpay_profiles
                .get_or_insert_with(Default::default)
                .extend(other_profiles);
        }
        if let Some(other_payments) = other.dashpay_payments_overlay {
            merge_payment_overlays(
                self.dashpay_payments_overlay
                    .get_or_insert_with(Default::default),
                other_payments,
            );
        }
        if let Some(meta) = other.wallet_metadata {
            self.wallet_metadata = Some(meta);
        }
        if let Some(scan) = other.identity_scan_state {
            self.identity_scan_state = Some(match self.identity_scan_state.take() {
                Some(previous) => scan.superseding(&previous),
                None => scan,
            });
        }
        if let Some(record) = other.dashpay_backfill {
            self.dashpay_backfill = Some(record);
        }
        self.account_registrations
            .extend(other.account_registrations);
        self.provider_key_account_registrations
            .extend(other.provider_key_account_registrations);
        self.account_address_pools
            .extend(other.account_address_pools);
        for reset in other.account_pool_resets {
            if !self.account_pool_resets.contains(&reset) {
                self.account_pool_resets.push(reset);
            }
        }
        self.pending_contact_crypto_added
            .extend(other.pending_contact_crypto_added);
        self.pending_contact_crypto_cleared
            .extend(other.pending_contact_crypto_cleared);
        self.key_exchanges.merge(other.key_exchanges);
        self.shielded.merge(other.shielded);
    }

    fn is_empty(&self) -> bool {
        let core_empty = self.core.is_empty()
            && self.identities.is_empty()
            && self.identity_keys.is_empty()
            && self.contacts.is_empty()
            && self.platform_addresses.is_empty()
            && self.asset_locks.is_empty()
            && self.invitations.is_empty()
            && self.dpns_name_states.is_empty()
            && self.token_balances.is_empty()
            && self.dashpay_profiles.as_ref().is_none_or(|m| m.is_empty())
            && self
                .dashpay_payments_overlay
                .as_ref()
                .is_none_or(|m| m.is_empty())
            && self.wallet_metadata.is_none()
            && self.identity_scan_state.is_none()
            && self.dashpay_backfill.is_none()
            && self.account_registrations.is_empty()
            && self.provider_key_account_registrations.is_empty()
            && self.account_address_pools.is_empty()
            && self.account_pool_resets.is_empty()
            && self.pending_contact_crypto_added.is_empty()
            && self.pending_contact_crypto_cleared.is_empty()
            && self.key_exchanges.is_empty();
        core_empty && self.shielded.as_ref().is_none_or(|s| s.is_empty())
    }
}

#[cfg(all(test, feature = "serde"))]
mod serde_compat_tests {
    use super::*;

    #[test]
    fn a_pre_sweep_payload_deserializes_with_no_sweeps() {
        let json = r#"{
            "records": [],
            "spent_utxos": [],
            "new_utxos": [],
            "instant_locks_for_non_final_records": {},
            "last_processed_height": 1000,
            "synced_height": 900,
            "account_highest_used": {},
            "last_applied_chain_lock": null
        }"#;

        let cs: CoreChangeSet =
            serde_json::from_str(json).expect("a pre-sweep payload must still deserialize");
        assert!(cs.sweeps.is_empty());
        assert_eq!(cs.last_processed_height, Some(1000));
        assert_eq!(cs.synced_height, Some(900));
    }

    #[test]
    fn a_populated_sweep_batch_round_trips() {
        let loser = Txid::from_byte_array([0x11; 32]);
        let winner = Txid::from_byte_array([0x22; 32]);
        let released = OutPoint::new(Txid::from_byte_array([0x33; 32]), 7);
        let cs = CoreChangeSet {
            sweeps: vec![SweepBatch {
                txids: vec![loser],
                superseded_by: winner,
                winner_mined_height: Some(4_242),
                released_outpoints: vec![released],
                winner_dropped: false,
            }],
            ..Default::default()
        };

        let encoded = serde_json::to_string(&cs).expect("a sweep-carrying changeset serializes");
        let decoded: CoreChangeSet =
            serde_json::from_str(&encoded).expect("and reads back identically");

        assert_eq!(decoded.sweeps.len(), 1);
        let batch = &decoded.sweeps[0];
        assert_eq!(batch.txids, vec![loser]);
        assert_eq!(batch.superseded_by, winner);
        assert_eq!(batch.winner_mined_height, Some(4_242));
        assert_eq!(batch.released_outpoints, vec![released]);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod utxo_credit_verdict_merge_tests;

#[cfg(test)]
mod coalesce_account_records_tests;

#[cfg(test)]
mod chain_truncation_merge_tests {
    //! A truncation folded into a changeset that already holds content must
    //! leave what an in-order store would hold: persisters apply the
    //! truncations first, so the merge has to undo, in the earlier content,
    //! what each later truncation undid in the wallet.

    use super::*;
    use dashcore::{Address, BlockHash, TxOut};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::transaction_checking::BlockInfo;

    /// Height of the last block every fork in these tests keeps.
    const FORK: u32 = 100;

    fn txid(byte: u8) -> Txid {
        Txid::from_byte_array([byte; 32])
    }

    fn outpoint(byte: u8) -> OutPoint {
        OutPoint {
            txid: txid(byte),
            vout: 0,
        }
    }

    fn in_block(height: u32) -> TransactionContext {
        TransactionContext::InBlock(BlockInfo::new(height, BlockHash::all_zeros(), 0))
    }

    fn record(txid_byte: u8, context: TransactionContext) -> TransactionRecord {
        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let mut record = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
            },
            context,
            key_wallet::transaction_checking::transaction_router::TransactionType::Standard,
            key_wallet::managed_account::transaction_record::TransactionDirection::Incoming,
            Vec::new(),
            Vec::new(),
            0,
        );
        record.txid = txid(txid_byte);
        record
    }

    /// A confirmed coin created by `txid_byte` in the block at `height`.
    fn coin(txid_byte: u8, height: u32) -> Utxo {
        let address = Address::dummy(Network::Testnet, 1);
        let txout = TxOut {
            value: 1_000,
            script_pubkey: address.script_pubkey(),
        };
        let mut coin = Utxo::new(outpoint(txid_byte), txout, address, height, false);
        coin.is_confirmed = true;
        coin
    }

    /// What a block at `height` holding `txid_byte`, which spends
    /// `spent_byte`'s coin, adds to a changeset.
    fn block_with(txid_byte: u8, height: u32, spent_byte: u8) -> CoreChangeSet {
        CoreChangeSet {
            records: vec![record(txid_byte, in_block(height))],
            account_records: vec![record(txid_byte, in_block(height))],
            new_utxos: vec![coin(txid_byte, height)],
            spent_utxos: vec![coin(spent_byte, FORK)],
            last_processed_height: Some(height),
            synced_height: Some(height),
            ..CoreChangeSet::default()
        }
    }

    fn truncation(
        height: u32,
        removed: &[u8],
        unconfirmed: &[u8],
        restored: &[u8],
    ) -> CoreChangeSet {
        CoreChangeSet {
            truncations: vec![ChainTruncation {
                height,
                txids: removed.iter().copied().map(txid).collect(),
                unconfirmed_txids: unconfirmed.iter().copied().map(txid).collect(),
                restored_outpoints: restored.iter().copied().map(outpoint).collect(),
            }],
            ..CoreChangeSet::default()
        }
    }

    fn spent(cs: &CoreChangeSet) -> Vec<OutPoint> {
        cs.spent_utxos.iter().map(|coin| coin.outpoint).collect()
    }

    #[test]
    fn should_report_a_changeset_carrying_only_a_truncation_as_not_empty() {
        assert!(!truncation(FORK, &[1], &[], &[]).is_empty());
    }

    #[test]
    fn should_drop_a_removed_transaction_recorded_before_its_truncation() {
        let mut cs = block_with(1, FORK + 1, 9);
        cs.utxo_credit_verdicts
            .insert(outpoint(1), UtxoCreditVerdict::Uncredited);

        cs.merge(truncation(FORK, &[1], &[], &[9]));

        assert!(cs.records.is_empty());
        assert!(cs.account_records.is_empty());
        assert!(cs.new_utxos.is_empty(), "its coin never existed");
        assert!(
            cs.spent_utxos.is_empty(),
            "the coin it spent is unspent again"
        );
        assert!(cs.utxo_credit_verdicts.is_empty());
        assert_eq!(cs.truncations.len(), 1, "the store still has to be told");
    }

    #[test]
    fn should_store_a_transaction_mined_again_once_in_its_new_block() {
        let mut cs = block_with(1, FORK + 2, 9);
        cs.merge(truncation(FORK, &[1], &[], &[9]));
        cs.merge(block_with(1, FORK + 1, 9));

        assert_eq!(cs.records.len(), 1);
        assert_eq!(cs.records[0].height(), Some(FORK + 1));
        assert_eq!(cs.account_records.len(), 1);
        assert_eq!(cs.new_utxos.len(), 1);
        assert_eq!(cs.new_utxos[0].height, FORK + 1);
        assert_eq!(spent(&cs), [outpoint(9)], "spent once, by the new block");
        assert_eq!(
            cs.truncations[0].txids,
            [txid(1)],
            "the old row is deleted before the new one is stored"
        );
    }

    #[test]
    fn should_not_let_a_height_from_before_a_truncation_outlive_it() {
        let heights = |synced, processed| CoreChangeSet {
            synced_height: Some(synced),
            last_processed_height: Some(processed),
            ..CoreChangeSet::default()
        };

        let mut cs = heights(FORK + 5, FORK + 6);
        cs.merge(truncation(FORK, &[], &[], &[]));
        assert_eq!(cs.synced_height, Some(FORK));
        assert_eq!(cs.last_processed_height, Some(FORK));

        cs.merge(heights(FORK + 2, FORK + 1));
        assert_eq!(cs.synced_height, Some(FORK + 2));
        assert_eq!(cs.last_processed_height, Some(FORK + 1));
    }

    #[test]
    fn should_not_invent_a_height_for_a_changeset_that_carried_none() {
        let mut cs = CoreChangeSet::default();
        cs.merge(truncation(FORK, &[], &[], &[]));

        assert_eq!(cs.synced_height, None);
        assert_eq!(cs.last_processed_height, None);
    }

    #[test]
    fn should_demote_a_kept_transaction_recorded_before_its_truncation() {
        let mut cs = block_with(2, FORK + 1, 9);
        cs.merge(truncation(FORK, &[], &[2], &[]));

        assert!(matches!(cs.records[0].context, TransactionContext::Mempool));
        assert!(matches!(
            cs.account_records[0].context,
            TransactionContext::Mempool
        ));
        let coin = &cs.new_utxos[0];
        assert_eq!(
            (coin.is_confirmed, coin.is_instantlocked, coin.height),
            (false, true, 0)
        );
        assert_eq!(spent(&cs), [outpoint(9)], "what it spent stays spent");

        cs.merge(block_with(2, FORK + 1, 9));
        assert_eq!(cs.records.len(), 1);
        assert_eq!(cs.records[0].height(), Some(FORK + 1), "mined again");
    }

    #[test]
    fn should_apply_two_truncations_in_the_order_they_happened() {
        let mut cs = block_with(1, FORK + 3, 8);
        cs.merge(truncation(FORK + 1, &[1], &[], &[8]));
        cs.merge(block_with(2, FORK + 2, 9));
        cs.merge(truncation(FORK, &[2], &[], &[9]));
        cs.merge(CoreChangeSet {
            synced_height: Some(FORK + 1),
            ..CoreChangeSet::default()
        });

        assert!(cs.records.is_empty());
        assert!(cs.new_utxos.is_empty());
        assert!(cs.spent_utxos.is_empty());
        let heights: Vec<u32> = cs.truncations.iter().map(|t| t.height).collect();
        assert_eq!(heights, [FORK + 1, FORK]);
        assert_eq!(cs.synced_height, Some(FORK + 1));
        assert_eq!(cs.last_processed_height, Some(FORK));
    }

    #[test]
    fn should_release_a_restored_coin_from_a_sweep_recorded_before_the_truncation() {
        let mut cs = CoreChangeSet {
            sweeps: vec![SweepBatch {
                txids: vec![txid(5)],
                superseded_by: txid(6),
                winner_mined_height: Some(FORK + 1),
                released_outpoints: vec![outpoint(7)],
                winner_dropped: false,
            }],
            ..CoreChangeSet::default()
        };

        cs.merge(truncation(FORK, &[6], &[], &[7, 9]));

        assert_eq!(
            cs.sweeps[0].released_outpoints,
            [outpoint(7), outpoint(9)],
            "the removed winner no longer holds the coin, and nothing is listed twice"
        );
        assert_eq!(cs.sweeps[0].txids, [txid(5)], "the loser stays removed");
    }

    #[test]
    fn should_mark_only_the_earlier_sweeps_whose_winner_block_a_truncation_dropped() {
        let batch = |winner: u8, height: Option<u32>| SweepBatch {
            txids: vec![txid(5)],
            superseded_by: txid(winner),
            winner_mined_height: height,
            released_outpoints: vec![],
            winner_dropped: false,
        };
        let mut cs = CoreChangeSet {
            sweeps: vec![
                batch(6, Some(FORK + 1)),
                batch(7, Some(FORK)),
                batch(8, None),
            ],
            ..CoreChangeSet::default()
        };
        let mut later = truncation(FORK, &[], &[], &[]);
        later.sweeps.push(batch(9, Some(FORK + 1)));

        cs.merge(later);

        let dropped: Vec<bool> = cs.sweeps.iter().map(|b| b.winner_dropped).collect();
        assert_eq!(dropped, [true, false, false, false]);
    }

    #[test]
    fn should_keep_what_a_truncation_does_not_name() {
        let mut cs = block_with(3, FORK, 9);
        cs.records.push(record(4, TransactionContext::Mempool));
        cs.instant_locks_for_non_final_records
            .insert(txid(4), InstantLock::default());

        cs.merge(truncation(FORK, &[1], &[2], &[8]));

        assert_eq!(cs.records.len(), 2);
        assert_eq!(cs.records[0].height(), Some(FORK));
        assert_eq!(cs.new_utxos.len(), 1);
        assert!(cs.new_utxos[0].is_confirmed);
        assert_eq!(spent(&cs), [outpoint(9)]);
        assert_eq!(cs.instant_locks_for_non_final_records.len(), 1);
        assert_eq!(cs.synced_height, Some(FORK));
    }

    #[test]
    fn should_read_a_transaction_a_merged_truncation_keeps_as_instant_send_locked() {
        let mut cs = block_with(2, FORK + 1, 9);
        cs.records.push(record(4, TransactionContext::Mempool));
        cs.merge(truncation(FORK, &[], &[2], &[]));

        let kept = cs.records.iter().find(|r| r.txid == txid(2)).unwrap();
        assert!(
            cs.is_unconfirmed_instant_send_locked(kept),
            "a truncation keeps only InstantSend-locked transactions"
        );
        let unrelated = cs.records.iter().find(|r| r.txid == txid(4)).unwrap();
        assert!(
            !cs.is_unconfirmed_instant_send_locked(unrelated),
            "a mempool record no truncation names is not locked"
        );
    }

    #[test]
    fn should_read_an_instant_send_context_as_locked_and_a_block_as_not() {
        let cs = CoreChangeSet::default();

        assert!(cs.is_unconfirmed_instant_send_locked(&record(
            1,
            TransactionContext::InstantSend(InstantLock::default())
        )));
        assert!(!cs.is_unconfirmed_instant_send_locked(&record(1, in_block(FORK))));
        assert!(!cs.is_unconfirmed_instant_send_locked(&record(1, TransactionContext::Mempool)));
    }

    #[test]
    fn should_not_read_a_kept_transaction_mined_again_as_unconfirmed() {
        let mut cs = block_with(2, FORK + 1, 9);
        cs.merge(truncation(FORK, &[], &[2], &[]));
        cs.merge(block_with(2, FORK + 1, 9));

        assert!(!cs.is_unconfirmed_instant_send_locked(&cs.records[0]));
    }
}
