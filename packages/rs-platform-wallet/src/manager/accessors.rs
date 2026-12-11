//! Read-only accessors on [`PlatformWalletManager`].

use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash};
use std::sync::Arc;

use dashcore::{OutPoint, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{
    AddressInfo, AddressPool, AddressPoolType, AddressState,
};
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::utxo::Utxo;
use key_wallet::WalletCoreBalance;

use crate::changeset::{PersistenceCapabilities, PlatformWalletPersistence};
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::dpns_sync::DpnsSyncManager;
use crate::manager::identity_sync::IdentitySyncManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::ShieldedSyncManager;
use crate::manager::state_transition_watch::StateTransitionWatch;
use crate::spv::SpvRuntime;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Result of [`PlatformWalletManager::provider_masternode_txs_blocking`]:
/// the wallet's network (for base58 address encoding on the FFI side),
/// its retained provider special transactions with their confirmation
/// height and in-block position (for same-block ordering), a DML snapshot
/// (`proTxHash -> is_valid`, `None` when the
/// deterministic masternode list isn't available yet), and two
/// derive-and-compare ownership maps for the key kinds that live ONLY in
/// payloads (never as on-chain addresses):
///
///   * operator BLS public key (48 bytes) ⇒ derivation index, and
///   * platform node id (SHA256[..20] Tenderdash, 20 bytes) ⇒ derivation index.
///
/// Owner / voting keys ARE on-chain addresses, so their ownership is
/// resolved app-side against the persisted `PersistentCoreAddress` rows;
/// operator / platform keys can't be, so they're derived here from the
/// wallet's provider accounts and matched against each masternode's
/// payload key. Operator keys derive from the account xpub with no seed;
/// platform-node keys need the seed (resident wallets only — watch-only
/// yields an empty map, a documented follow-up).
pub type ProviderMasternodeTxs = (
    dashcore::Network,
    // Each tuple is `(block_height, in_block_position, tx)`. The position
    // orders same-block provider updates for the aggregation's latest-wins
    // (Core applies them in `block.vtx` order). Stamped during block
    // processing (rust-dashcore#891); 0 for legacy rows persisted before
    // the field existed.
    Vec<(u32, u32, dashcore::Transaction)>,
    Option<std::collections::HashMap<[u8; 32], bool>>,
    std::collections::HashMap<[u8; 48], u32>,
    std::collections::HashMap<[u8; 20], u32>,
);

use super::PlatformWalletManager;

/// Snapshot of [`PlatformAddressSyncManager`] tunables and last-event
/// counters, returned from
/// [`PlatformWalletManager::platform_address_sync_config_blocking`].
///
/// `last_event_wallet_count` was dropped — it aliased
/// `watch_list_size` (both read `wallets.len()`) and rendering it as
/// an independent observation in the explorer was misleading. If a
/// real per-event footprint metric ever lands on the sync manager,
/// add it back as a separate field sourced from there.
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressSyncConfigSnapshot {
    pub interval_seconds: u64,
    pub watch_list_size: usize,
    pub last_event_unix_seconds: u64,
}

/// One row of the account-balance snapshot returned by
/// [`PlatformWalletManager::account_balances_blocking`]. Named fields
/// rather than a positional tuple so adding the next field
/// (`pool_count`, `last_used_height`, …) doesn't ripple through every
/// destructuring site.
#[derive(Debug, Clone, Copy)]
pub struct AccountBalanceRow {
    pub account_type: AccountType,
    /// This wallet's balance in the account, computed from live UTXOs.
    /// Zero for keys-only accounts and for a contact's watch-only
    /// `DashpayExternalAccount`, whose outputs belong to the contact.
    /// The rows sum to the wallet's live Core balance, which can differ
    /// from the separately published wallet balance until it is refreshed.
    pub balance: WalletCoreBalance,
    pub keys_used: u32,
    pub keys_total: u32,
}

/// Snapshot of [`IdentitySyncManager`] tunables / queue depth, returned
/// from [`PlatformWalletManager::identity_sync_config_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct IdentitySyncConfigSnapshot {
    pub interval_seconds: u64,
    pub queue_depth: usize,
}

/// Snapshot of the core SPV state for a single wallet, returned from
/// [`PlatformWalletManager::core_wallet_state_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct CoreWalletStateSnapshot {
    pub synced_height: u32,
    pub last_processed_height: u32,
}

/// Snapshot of the identity-wallet scan state for a single wallet,
/// returned from
/// [`PlatformWalletManager::identity_wallet_state_blocking`].
///
/// `last_scanned_index` is sourced from
/// `IdentityManager::highest_registration_index`, which replaced the
/// old explicit `last_scanned_index` watermark — see the doc comment
/// on that accessor.
///
/// `scan_pending` is reserved for future use; the gap-limit scan now
/// resumes implicitly from `highest_registration_index + 1` rather
/// than carrying a flag on the manager, so this value is always
/// `false` today.
#[derive(Debug, Clone, Copy)]
pub struct IdentityWalletStateSnapshot {
    pub last_scanned_index: u32,
    pub scan_pending: bool,
}

/// Snapshot of the platform-address provider state for a single
/// wallet, returned from
/// [`PlatformWalletManager::platform_address_provider_state_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressProviderStateSnapshot {
    pub initialized: bool,
    pub accounts_watched: usize,
    pub found_count: usize,
    pub known_balances_count: usize,
    pub watermark_height: u32,
}

// `WalletInfoMetadataSnapshot` and `wallet_info_metadata_blocking`
// were removed: the diagnostic explorer's "PlatformWalletInfo Metadata"
// section duplicated `CoreWalletStateSnapshot` (heights) and
// surfaced fields with no active populator (total_transactions is
// event-driven; first_loaded_at isn't stamped on this path; name /
// description are wallet-row labels, not part of the in-memory diag
// surface). Re-add only if a future caller needs the name/description
// specifically.

/// One row of the tracked-asset-lock list, returned from
/// [`PlatformWalletManager::tracked_asset_locks_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct TrackedAssetLockSnapshot {
    pub outpoint: OutPoint,
    /// 0 = `AssetLockBuilder` index funding type variant; project the
    /// upstream `AssetLockFundingType` enum into a u8 lazily — see
    /// [`asset_lock_funding_type_to_u8`].
    pub lock_type: u8,
    /// 0=Built, 1=Broadcast, 2=InstantSendLocked, 3=ChainLocked,
    /// 4=Consumed, 5=RecoveredFromChain, 6=DrainCompleted.
    pub status: u8,
    pub registration_index: u32,
    pub instant_lock_present: bool,
    pub chain_lock_height: u32,
    /// The identity an unbound identity top-up (lock type 2) pays; a resume
    /// pays it and refuses any other (`TrackedAssetLock::identity_recipient`).
    pub identity_recipient: Option<dpp::prelude::Identifier>,
    /// An unbound top-up that records no identity and has a live status
    /// (never `RecoveredFromChain`, which Platform has most likely used): no
    /// resume pays it until the user assigns a recipient, with the
    /// acknowledgement that Platform may already have used it
    /// (`TrackedAssetLock::is_unassigned_identity_top_up`).
    ///
    /// `false` does not mean the lock records an identity: an unbound top-up
    /// at status 5 with no `identity_recipient` is left unflagged, so it stays
    /// out of the ordinary pending list, yet it can still be assigned with
    /// that acknowledgement. Test `identity_recipient` for a missing
    /// recipient.
    pub identity_recipient_unassigned: bool,
    /// An external Platform-address funding (lock type 4) that recorded the
    /// addresses it pays (`TrackedAssetLock::platform_address_recipients`).
    pub has_platform_address_recipients: bool,
}

/// Snapshot of the per-account metadata for a single account.
///
/// Carries no `is_watch_only` or `custom_name`: upstream's
/// `ManagedCoreFundsAccount` / `ManagedCoreKeysAccount` have neither, and
/// watch-only is a wallet-level property (read off `Wallet.wallet_type`).
/// Add such fields here only if the upstream variants gain them.
#[derive(Debug, Clone, Copy)]
pub struct AccountMetadataSnapshot {
    pub total_transactions: u64,
    pub total_utxos: u64,
}

/// Snapshot of one address-pool slot for the per-account drill-down.
#[derive(Debug, Clone)]
pub struct AccountAddressPoolSnapshot {
    /// 0=External, 1=Internal, 2=Absent, 3=AbsentHardened.
    pub pool_type: u8,
    pub gap_limit: u32,
    /// `i64`-encoded so `-1` cleanly signals "no addresses used yet"
    /// without needing a side-channel. Fits inside the FFI surface
    /// without splitting the field.
    pub last_used_index: i64,
    pub addresses: Vec<AccountAddressInfoSnapshot>,
}

/// Snapshot of a single derived address inside an
/// [`AccountAddressPoolSnapshot`].
#[derive(Debug, Clone)]
pub struct AccountAddressInfoSnapshot {
    /// 20-byte HASH160 of the derived public key (i.e. the P2PKH
    /// payload). Sourced from the address's `script_pubkey`.
    pub pubkey_hash: [u8; 20],
    pub address_index: u32,
    pub is_used: bool,
    /// Encoded address as the user would see it (Base58check P2PKH for
    /// every account variant the explorer surfaces today). Built from
    /// `AddressInfo.address.to_string()`.
    pub address: String,
    /// Raw bytes of the public key that derived this address — empty
    /// when `AddressInfo.public_key` is `None` (e.g. address-only
    /// pools that don't carry the derived key). Variant info (ECDSA /
    /// EdDSA / BLS) is not surfaced separately; the bytes are typed
    /// implicitly by the owning account variant.
    pub public_key_bytes: Vec<u8>,
}

/// Snapshot of one UTXO row inside an account.
#[derive(Debug, Clone)]
pub struct AccountUtxoSnapshot {
    pub outpoint: OutPoint,
    pub value_duffs: u64,
    pub script_pubkey: Vec<u8>,
    pub height: u32,
    pub is_locked: bool,
}

/// One row of a wallet's UTXO inventory page — see [`wallet_utxos_page`].
///
/// Carries the owning account alongside the coin so a store that keys its
/// rows by account can file a healed row under the right one, and the
/// address the engine derived from the script so the store never has to
/// re-derive it. The flags are the engine's own (`Utxo` fields); a coin the
/// engine holds is by definition unspent from its point of view.
#[derive(Debug, Clone)]
pub struct WalletUtxoRow {
    pub account_type: AccountType,
    pub outpoint: OutPoint,
    pub value_duffs: u64,
    pub script_pubkey: Vec<u8>,
    /// Base58Check address of `script_pubkey`, as the engine holds it.
    pub address: String,
    pub height: u32,
    pub is_confirmed: bool,
    pub is_instantlocked: bool,
    pub is_coinbase: bool,
    pub is_locked: bool,
}

/// Cursor for [`wallet_utxos_page`]: the last row of the previous page.
/// The walk is ordered by `(AccountType, OutPoint)`, so an account is
/// exhausted before the next one starts and a cursor is exact — no row is
/// visited twice or skipped because a concurrent round inserted beside it.
pub type WalletUtxoCursor = (AccountType, OutPoint);

/// Page size [`wallet_utxos_page`] uses when the caller passes 0.
pub const WALLET_UTXO_PAGE_DEFAULT: usize = 512;
/// Largest page [`wallet_utxos_page`] returns — enforced here, not trusted
/// from the caller, because the inventory's size is chain-controlled
/// (anyone who knows a watched address can grow it with dust).
pub const WALLET_UTXO_PAGE_MAX: usize = 4096;

/// One store row the store asks the engine to classify — see
/// [`classify_outpoints`]. `account_type` and `script_pubkey` are the
/// store's own record of who owns the coin, which the verdict checks
/// against the engine's pools rather than trusting.
#[derive(Debug, Clone)]
pub struct OutpointOwnershipQuery {
    pub account_type: AccountType,
    pub outpoint: OutPoint,
    pub script_pubkey: Vec<u8>,
}

/// The engine's answer for one [`OutpointOwnershipQuery`].
///
/// Only [`Self::KnownUncredited`] is positive evidence a reconciler may act
/// on: the owning account recorded the funding transaction (its txid is in
/// the account's records or its finalized set), recognises the output's
/// script as its own, does not hold the coin, AND a funds account holds a
/// record whose transaction spends the outpoint, in a block the wallet's
/// last applied ChainLock covers. The last condition is what makes the
/// answer durable: no fork the engine follows can drop that spender (see
/// `final_spends_among`). Absence from `utxos` alone is not:
/// `update_utxos` removes the inputs of a mempool spend that may never
/// confirm, and a conflict sweep releases a loser's other inputs without
/// reinserting their coins — both leave the coin absent with its funding
/// known, and both are states the store deliberately keeps restorable.
/// Everything else says nothing: `Unknown` covers those, a funding
/// transaction this session never processed (after a restart the finalized
/// set is empty), and a spender the engine never recorded at all (the
/// rust-dashcore#992 shape, which only the emit-time verdict can name);
/// `NotOwned` a script the account's pools do not monitor, which the engine
/// could never have credited in the first place.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutpointClass {
    /// The engine has no opinion.
    Unknown = 0,
    /// The coin is in a funds account's live `utxos`.
    Unspent = 1,
    /// The owning account knows the funding txid, owns the script, does
    /// not hold the coin, and a record in a ChainLocked block spends the
    /// outpoint.
    KnownUncredited = 2,
    /// The owning account's pools do not monitor the script.
    NotOwned = 3,
}

impl OutpointClass {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Whether `account_type` is a contact's watch-only chain
/// (`DashpayExternalAccount`): coins there belong to the contact, so the
/// inventory omits them and the classifier has no verdict for them.
///
/// Delegates to key-wallet's exhaustive [`AccountType::is_contact_owned`],
/// the predicate `account_balances_blocking` and the persistence seam use,
/// so a future contact-owned account type is left out everywhere at once.
pub fn is_watch_only_contact(account_type: &AccountType) -> bool {
    account_type.is_contact_owned()
}

/// One page of `wallet_id`'s UTXO inventory across every funds account
/// that is not a contact's watch-only chain, in `(AccountType, OutPoint)`
/// order, starting strictly after `after`. Returns the rows and whether
/// more follow. `limit` is clamped to `1..=WALLET_UTXO_PAGE_MAX`, with 0
/// meaning [`WALLET_UTXO_PAGE_DEFAULT`]. An unknown wallet is an empty
/// terminal page.
///
/// A UTXO set that moves between pages (a round landing mid-walk) can drop
/// a row out of ONE walk or repeat one; both are benign for the insert-only,
/// idempotent store reconcile this serves, which re-runs on a cadence.
pub fn wallet_utxos_page(
    wm: &key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
    wallet_id: &WalletId,
    after: Option<&WalletUtxoCursor>,
    limit: usize,
) -> (Vec<WalletUtxoRow>, bool) {
    use std::ops::Bound;

    let limit = if limit == 0 {
        WALLET_UTXO_PAGE_DEFAULT
    } else {
        limit.min(WALLET_UTXO_PAGE_MAX)
    };
    let Some(info) = wm.get_wallet_info(wallet_id) else {
        return (Vec::new(), false);
    };
    let mut accounts: Vec<(
        AccountType,
        &key_wallet::managed_account::ManagedCoreFundsAccount,
    )> = info
        .core_wallet
        .accounts
        .all_accounts()
        .iter()
        .filter_map(|a| {
            a.as_funds()
                .map(|funds| (a.managed_account_type().to_account_type(), funds))
        })
        // A contact's watch-only chain is not this wallet's money: its
        // coins never enter the inventory, so no store ever heals them in
        // as the user's. Decided here, not by the store, so a renumbered
        // tag or a new watch-only account type cannot repoint the gate.
        .filter(|(account_type, _)| !is_watch_only_contact(account_type))
        .collect();
    accounts.sort_by_key(|account| account.0);

    let mut rows = Vec::with_capacity(limit);
    let mut has_more = false;
    'accounts: for (account_type, funds) in accounts {
        let start = match after {
            Some((cursor_account, cursor_outpoint)) => match account_type.cmp(cursor_account) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => Bound::Excluded(*cursor_outpoint),
                std::cmp::Ordering::Greater => Bound::Unbounded,
            },
            None => Bound::Unbounded,
        };
        for (outpoint, utxo) in funds.utxos.range((start, Bound::Unbounded)) {
            if rows.len() == limit {
                has_more = true;
                break 'accounts;
            }
            rows.push(WalletUtxoRow {
                account_type,
                outpoint: *outpoint,
                value_duffs: utxo.txout.value,
                script_pubkey: utxo.txout.script_pubkey.as_bytes().to_vec(),
                address: utxo.address.to_string(),
                height: utxo.height,
                is_confirmed: utxo.is_confirmed,
                is_instantlocked: utxo.is_instantlocked,
                is_coinbase: utxo.is_coinbase,
                is_locked: utxo.is_locked,
            });
        }
    }
    (rows, has_more)
}

/// Classify each query's outpoint for `wallet_id` — see [`OutpointClass`]
/// for the verdicts and the one a reconciler may act on. Positional:
/// `result[i]` answers `queries[i]`. An unknown wallet answers `Unknown`
/// for every query.
///
/// Cost is `queries × funds accounts`, never the size of the inventory,
/// except for a query left a candidate for [`OutpointClass::KnownUncredited`]
/// — an owned coin the engine does not hold, whose funding it knows. Those
/// need the wallet's history: one walk of it per call, looking only for
/// the call's own candidates and stopping once each has a spender, so the
/// memory it takes is bounded by the call, not the history. A reconciled
/// store offers no candidates, so a run over one walks no history.
pub fn classify_outpoints(
    wm: &key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
    wallet_id: &WalletId,
    queries: &[OutpointOwnershipQuery],
) -> Vec<OutpointClass> {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let Some(info) = wm.get_wallet_info(wallet_id) else {
        return vec![OutpointClass::Unknown; queries.len()];
    };
    let accounts: Vec<(
        AccountType,
        &key_wallet::managed_account::ManagedCoreFundsAccount,
    )> = info
        .core_wallet
        .accounts
        .all_accounts()
        .iter()
        .filter_map(|a| {
            a.as_funds()
                .map(|funds| (a.managed_account_type().to_account_type(), funds))
        })
        .collect();

    // The candidates for a spend verdict, by position; each is `Unknown`
    // until the history shows a final spender for it.
    let mut candidates = Vec::new();
    let mut classes: Vec<OutpointClass> = queries
        .iter()
        .enumerate()
        .map(|(position, query)| {
            // A contact's watch-only chain gets no verdict at all — not
            // even `Unspent`: its coins are the contact's to spend, never
            // this wallet's to flip or to count.
            if is_watch_only_contact(&query.account_type) {
                return OutpointClass::Unknown;
            }
            // Unspent wins outright: a coin the engine holds in one of the
            // WALLET's funds accounts is a coin, whichever of them the store
            // filed it under. A contact account holding the outpoint says
            // nothing about this wallet's row.
            if accounts
                .iter()
                .filter(|(account_type, _)| !is_watch_only_contact(account_type))
                .any(|(_, funds)| funds.utxos.contains_key(&query.outpoint))
            {
                return OutpointClass::Unspent;
            }
            let Some((_, owner)) = accounts
                .iter()
                .find(|(account_type, _)| *account_type == query.account_type)
            else {
                return OutpointClass::Unknown;
            };
            let script = dashcore::ScriptBuf::from_bytes(query.script_pubkey.clone());
            if !owner.contains_script_pub_key(&script) {
                return OutpointClass::NotOwned;
            }
            let txid = &query.outpoint.txid;
            if owner.has_transaction(txid) || owner.transaction_is_finalized(txid) {
                candidates.push(position);
            }
            OutpointClass::Unknown
        })
        .collect();
    // A spender the ChainLock already dropped left its inputs behind
    // (`finalized_spends`); only the rest need the history.
    let (dropped, rest): (Vec<usize>, Vec<usize>) = candidates
        .into_iter()
        .partition(|&position| info.finalized_spends.contains(&queries[position].outpoint));
    for position in dropped {
        classes[position] = OutpointClass::KnownUncredited;
    }
    if rest.is_empty() {
        return classes;
    }
    let Some(chain_locked) = info.last_applied_chain_lock().map(|lock| lock.block_height) else {
        // No record is final before the wallet's first ChainLock.
        return classes;
    };
    let funds: Vec<_> = accounts.iter().map(|(_, funds)| *funds).collect();
    let spent = final_spends_among(
        &funds,
        rest.iter()
            .map(|&position| queries[position].outpoint)
            .collect(),
        chain_locked,
    );
    for position in rest {
        if spent.contains(&queries[position].outpoint) {
            classes[position] = OutpointClass::KnownUncredited;
        }
    }
    classes
}

/// Which of `wanted` an input of a record in `accounts` spends, where that
/// record's block is at or below `chain_locked` — the wallet's last applied
/// ChainLock. Records the ChainLock already dropped are not here: what
/// they spent is in `PlatformWalletInfo::finalized_spends`. Such a spend is
/// final: `truncate_above` refuses to drop a
/// block the wallet's ChainLock covers, so no fork can take the spender
/// away and give the coin back after the store has marked it spent (a
/// truncation reaches no persistence round, dashpay/platform#5380, so a
/// store row marked spent for a spender the fork dropped would never be
/// marked unspent again). A mempool spend, an IS-locked spend, a spend in
/// a block no ChainLock covers yet, and a released loser input all leave a
/// coin absent from `utxos` too, and none of those is a verdict; the last
/// but one earns it in a later run, once a ChainLock reaches its block.
///
/// One walk of the history, which ends once every wanted outpoint has a
/// spender.
fn final_spends_among(
    accounts: &[&key_wallet::managed_account::ManagedCoreFundsAccount],
    mut wanted: std::collections::HashSet<OutPoint>,
    chain_locked: u32,
) -> std::collections::HashSet<OutPoint> {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

    let mut spent = std::collections::HashSet::new();
    let final_records = accounts
        .iter()
        .flat_map(|funds| funds.transactions().values())
        .filter(|record| {
            record
                .context
                .block_info()
                .is_some_and(|block| block.height() <= chain_locked)
        });
    for record in final_records {
        for input in &record.transaction.input {
            if wanted.remove(&input.previous_output) {
                spent.insert(input.previous_output);
            }
        }
        if wanted.is_empty() {
            break;
        }
    }
    spent
}

/// Snapshot of one transaction row inside an account.
#[derive(Debug, Clone, Copy)]
pub struct AccountTransactionSnapshot {
    pub txid: Txid,
    pub height: u32,
    pub timestamp: u64,
    pub value_delta_duffs: i64,
    pub fee_duffs: u64,
    pub is_coinbase: bool,
}

/// One row of the wallet-bound identity list (registration index +
/// identity id) returned from
/// [`PlatformWalletManager::identity_manager_wallet_identities_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct WalletIdentityRowSnapshot {
    pub registration_index: u32,
    pub identity_id: [u8; 32],
}

/// One row of the DAPI address ban-list snapshot, returned from
/// [`PlatformWalletManager::address_ban_info_blocking`].
///
/// A platform-wallet-owned mirror of the SDK's `AddressBanInfo` with
/// `banned_until` already projected to a millisecond Unix timestamp so
/// the FFI layer can marshal it without depending on `chrono`.
#[derive(Debug, Clone)]
pub struct AddressBanInfoSnapshot {
    /// The DAPI node URI.
    pub uri: String,
    /// Whether the address is currently effectively banned (banned at
    /// least once and the ban period has not yet expired).
    pub banned: bool,
    /// Total number of times the address has been banned.
    pub ban_count: usize,
    /// Unix-epoch millisecond timestamp until which the address is
    /// banned, or `None` if there is no active ban window.
    pub banned_until_ms: Option<i64>,
    /// Human-readable reason for the most recent ban, if recorded.
    pub reason: Option<String>,
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Persistence contracts attested by this manager's configured backend.
    ///
    /// The value is safe to query before wallets are loaded or created and is
    /// immutable for the manager lifetime because the persistence backend is.
    pub fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.persister.persistence_capabilities()
    }

    /// The SDK instance.
    pub fn sdk(&self) -> &dash_sdk::Sdk {
        &self.sdk
    }

    /// Snapshot of every DAPI address' ban state, including the reason
    /// each address was banned (when recorded).
    ///
    /// Delegates to the SDK's `address_ban_info`, projecting the
    /// `chrono` timestamp into a Unix-epoch millisecond `i64` so the
    /// FFI layer can marshal it without a `chrono` dependency. This is
    /// a pure read — no async, no lock contention on the wallet manager.
    pub fn address_ban_info_blocking(&self) -> Vec<AddressBanInfoSnapshot> {
        self.sdk
            .address_ban_info()
            .into_iter()
            .map(|info| AddressBanInfoSnapshot {
                uri: info.uri,
                banned: info.banned,
                ban_count: info.ban_count,
                banned_until_ms: info.banned_until.map(|t| t.timestamp_millis()),
                reason: info.reason,
            })
            .collect()
    }

    /// Access the SPV runtime for sync control.
    pub fn spv(&self) -> &SpvRuntime {
        &self.spv_manager
    }

    /// Clone the `Arc<SpvRuntime>` so callers (e.g. FFI) can invoke
    /// [`SpvRuntime::spawn_run_loop`] which takes `&Arc<Self>`.
    /// Shared handle to the Platform SDK, for work that outlives a borrow
    /// of the manager (e.g. a locate run on a worker thread).
    pub fn sdk_arc(&self) -> Arc<dash_sdk::Sdk> {
        Arc::clone(&self.sdk)
    }

    pub fn spv_arc(&self) -> Arc<SpvRuntime> {
        Arc::clone(&self.spv_manager)
    }

    /// Access the platform-address sync coordinator.
    pub fn platform_address_sync(&self) -> &PlatformAddressSyncManager {
        &self.platform_address_sync_manager
    }

    /// Clone the `Arc<PlatformAddressSyncManager>` so callers (e.g. FFI)
    /// can invoke [`PlatformAddressSyncManager::start`] which takes
    /// `&Arc<Self>`.
    pub fn platform_address_sync_arc(&self) -> Arc<PlatformAddressSyncManager> {
        Arc::clone(&self.platform_address_sync_manager)
    }

    /// Access the per-identity token state sync coordinator.
    pub fn identity_sync(&self) -> &IdentitySyncManager<P> {
        &self.identity_sync_manager
    }

    /// Clone the `Arc<IdentitySyncManager<P>>` so callers (e.g. FFI)
    /// can invoke [`IdentitySyncManager::start`] which takes
    /// `&Arc<Self>`.
    pub fn identity_sync_arc(&self) -> Arc<IdentitySyncManager<P>> {
        Arc::clone(&self.identity_sync_manager)
    }

    /// Access the recurring DashPay (contact-request + profile) sync
    /// coordinator.
    pub fn dashpay_sync(&self) -> &DashPaySyncManager {
        &self.dashpay_sync_manager
    }

    /// Clone the `Arc<DashPaySyncManager>` so callers (e.g. FFI) can
    /// invoke [`DashPaySyncManager::start`] which takes `&Arc<Self>`.
    pub fn dashpay_sync_arc(&self) -> Arc<DashPaySyncManager> {
        Arc::clone(&self.dashpay_sync_manager)
    }

    /// Access the state transition stream that wakes the platform address
    /// and DashPay coordinators.
    pub fn state_transition_watch(&self) -> &StateTransitionWatch {
        &self.state_transition_watch
    }

    /// Access the recurring DPNS username-marketplace sync coordinator.
    pub fn dpns_sync(&self) -> &DpnsSyncManager {
        &self.dpns_sync_manager
    }

    /// Clone the `Arc<DpnsSyncManager>` so callers (e.g. FFI) can invoke
    /// [`DpnsSyncManager::start`] which takes `&Arc<Self>`.
    pub fn dpns_sync_arc(&self) -> Arc<DpnsSyncManager> {
        Arc::clone(&self.dpns_sync_manager)
    }

    /// Access the shielded sync coordinator.
    #[cfg(feature = "shielded")]
    pub fn shielded_sync(&self) -> &ShieldedSyncManager {
        &self.shielded_sync_manager
    }

    /// Clone the `Arc<ShieldedSyncManager>` so callers (e.g. FFI)
    /// can invoke [`ShieldedSyncManager::start`] which takes
    /// `&Arc<Self>`.
    #[cfg(feature = "shielded")]
    pub fn shielded_sync_arc(&self) -> Arc<ShieldedSyncManager> {
        Arc::clone(&self.shielded_sync_manager)
    }

    /// Get a clone of a wallet by its ID.
    ///
    /// The lookup is wait-free since the map became an `ArcSwap`, so this
    /// suspends at no point; it delegates to the synchronous twin and keeps
    /// its `async` signature for source compatibility with existing callers.
    pub async fn get_wallet(&self, wallet_id: &WalletId) -> Option<Arc<PlatformWallet>> {
        self.get_wallet_blocking(wallet_id)
    }

    /// Synchronous twin of [`Self::get_wallet`] for FFI entry points that
    /// need to clone the `Arc<PlatformWallet>` out before doing network work
    /// outside the handle-storage guard.
    ///
    /// Named `_blocking` for the callers it serves, not for what it does: the
    /// wallets map is an `ArcSwap`, so this load is wait-free and cannot block
    /// or panic inside a runtime the way the previous `blocking_read` could.
    pub fn get_wallet_blocking(&self, wallet_id: &WalletId) -> Option<Arc<PlatformWallet>> {
        self.wallets.load().get(wallet_id).cloned()
    }

    /// List all wallet IDs.
    ///
    /// Wait-free like [`Self::get_wallet`]; delegates to the synchronous
    /// twin and keeps its `async` signature for source compatibility.
    pub async fn wallet_ids(&self) -> Vec<WalletId> {
        self.list_wallet_ids_blocking()
    }

    /// Read per-account balance + key-usage snapshots for a wallet.
    ///
    /// Returns one [`AccountBalanceRow`] per managed account: the
    /// wallet's `AccountType`, the live `WalletCoreBalance` (zero on
    /// keys-only variants by construction, and zero on a contact's
    /// watch-only `DashpayExternalAccount`, whose coins are the
    /// contact's), and (`keys_used`,
    /// `keys_total`) totals across the account's address pools.
    /// Funds variants and keys variants both expose pools the same
    /// way, so the count is meaningful in both directions — the
    /// explorer surfaces it as the headline number on keys-only rows
    /// where balance has no semantic content.
    ///
    /// Uses `blocking_read` on the wallet manager lock; safe from
    /// non-async FFI context but must NOT be called from within a
    /// tokio async task.
    pub fn account_balances_blocking(&self, wallet_id: &WalletId) -> Vec<AccountBalanceRow> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        let last_processed_height = info.core_wallet.metadata.last_processed_height;
        info.core_wallet
            .accounts
            .all_accounts()
            .iter()
            .map(|account| {
                // Balance lives on the funds-bearing variant only;
                // keys-only accounts (identity, asset-lock, provider)
                // never carry UTXOs.
                //
                // Computed FRESH from the account's UTXO set — NOT the cached
                // `a.balance` field. The cache refreshes only when transaction
                // processing runs `update_balance()`, and a self-authored
                // asset-lock spend can leave it stale long after the UTXO set
                // (which coin selection reads) has moved on. Deriving from the
                // same source selection uses makes disagreement impossible;
                // the fold is bounded by the account's UTXO count.
                //
                // A contact's watch-only chain (`DashpayExternalAccount`)
                // reports zero: its addresses derive from the CONTACT's
                // xpub, so the outputs it observes are what this wallet paid
                // to the contact, not coins it can spend. Hosts sum these
                // rows into the wallet's Core balance, so counting them there
                // inflated it by every payment to a contact. Same rule as
                // `ManagedAccountCollection::all_funding_accounts`
                // (rust-dashcore#926), which the wallet's own balance and
                // coin selection use. The row stays, with its key counts.
                let account_type = account.managed_account_type().to_account_type();
                let balance = account
                    .as_funds()
                    .filter(|_| !account_type.is_contact_owned())
                    .map(|a| computed_core_balance(a, last_processed_height))
                    .unwrap_or_default();
                // Walk every pool on the account, sum
                // `used` + total entries. Cheap — pools are bounded by
                // the gap limit.
                let (keys_used, keys_total) = account
                    .managed_account_type()
                    .address_pools()
                    .iter()
                    .fold((0u32, 0u32), |(used, total), pool| {
                        // "used" counts only funded addresses; a `Reserved`
                        // address is handed out but not yet used.
                        let pool_used = pool
                            .addresses()
                            .values()
                            .filter(|info| matches!(info.state, AddressState::Used))
                            .count() as u32;
                        let pool_total = pool.addresses().len() as u32;
                        (used + pool_used, total + pool_total)
                    });
                AccountBalanceRow {
                    account_type,
                    balance,
                    keys_used,
                    keys_total,
                }
            })
            .collect()
    }

    // -----------------------------------------------------------------
    // Phase 2 — Manager-level diagnostic snapshots
    // -----------------------------------------------------------------

    /// Atomic snapshot of every wallet id currently registered on the
    /// manager. Cheap (wait-free `ArcSwap` load + `BTreeMap` key clone).
    pub fn list_wallet_ids_blocking(&self) -> Vec<WalletId> {
        self.wallets.load().keys().copied().collect()
    }

    /// Network a registered wallet belongs to, or `None` when the id is
    /// unknown.
    ///
    /// Exists for FFI callers that hold a manager handle and a wallet id but
    /// no wallet handle, and need the network before they can build the
    /// per-call key material a wallet operation requires (resolving a master
    /// xpriv, constructing a contact-crypto provider). Blocking and cheap: one
    /// `RwLock` read, no I/O.
    pub fn wallet_network_blocking(&self, wallet_id: &WalletId) -> Option<key_wallet::Network> {
        let wm = self.wallet_manager.blocking_read();
        Some(wm.get_wallet_info(wallet_id)?.core_wallet.network())
    }

    /// Snapshot of [`PlatformAddressSyncManager`] tunables and last-
    /// pass timestamp. `watch_list_size` is `wallets.len()` — every
    /// registered wallet participates in each pass since the sync
    /// manager doesn't keep a separate watch list.
    pub fn platform_address_sync_config_blocking(&self) -> PlatformAddressSyncConfigSnapshot {
        let count = self.wallets.load().len();
        let interval = self.platform_address_sync_manager.interval();
        let last = self
            .platform_address_sync_manager
            .last_sync_unix_seconds()
            .unwrap_or(0);
        PlatformAddressSyncConfigSnapshot {
            interval_seconds: interval.as_secs().max(1),
            watch_list_size: count,
            last_event_unix_seconds: last,
        }
    }

    /// Snapshot of [`IdentitySyncManager`] tunables and queue depth.
    /// `queue_depth` reports the number of identities currently in the
    /// per-identity registry (i.e. the number of identities the next
    /// pass would touch). The manager doesn't expose a sync method to
    /// read the registry without an `await`, so we use the
    /// `interval_secs` getter and a coarse "is_running" probe.
    pub fn identity_sync_config_blocking(&self) -> IdentitySyncConfigSnapshot {
        let interval = self.identity_sync_manager.interval();
        // The registry behind `IdentitySyncManager.state` is async-only
        // (`tokio::sync::RwLock`). Use `blocking_read` on the registry
        // through a helper on the manager — since the registry itself
        // isn't exposed, fall back to "0" until a sync getter is
        // added. This is intentionally a TODO surface, not a guess.
        let queue_depth = self
            .identity_sync_manager
            .try_queue_depth()
            .unwrap_or_default();
        IdentitySyncConfigSnapshot {
            interval_seconds: interval.as_secs().max(1),
            queue_depth,
        }
    }

    // -----------------------------------------------------------------
    // Phase 3 — Per-wallet state
    // -----------------------------------------------------------------

    /// Snapshot of the core wallet's SPV bookkeeping for a single
    /// wallet.
    pub fn core_wallet_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<CoreWalletStateSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(wallet_id)?;
        Some(CoreWalletStateSnapshot {
            synced_height: info.core_wallet.metadata.synced_height,
            last_processed_height: info.core_wallet.metadata.last_processed_height,
        })
    }

    /// Rewind a single wallet's SPV filter-scan checkpoint
    /// (`synced_height`) to `from_height`, arming an organic filter
    /// rescan.
    ///
    /// This is the write half of the same mechanism `reconcile_dashpay_rescan`
    /// uses for historical-contact backfill. It mutates the *shared*
    /// `wallet_manager` (`Arc<RwLock<..>>`) that the running `DashSpvClient`
    /// holds a clone of — so the change is observed by the live filter-sync
    /// loop: on its next tick `FiltersManager` sees this wallet in
    /// `wallets_behind(committed_height)`, calls `reset_for_rescan()`, rewinds
    /// its committed height to this wallet's `synced_height`, and re-downloads /
    /// re-matches compact filters from there.
    ///
    /// Unlike the `WalletInterface::update_wallet_synced_height` trait method
    /// (which is forward-only and silently ignores a lower value), this calls
    /// the core wallet's unconditional setter only after verifying that
    /// `from_height` is strictly below the current checkpoint. Equal/forward
    /// requests leave the checkpoint untouched; this API can never advance it.
    ///
    /// `synced_height` may regress here: that is safe because it is the
    /// filter-scan checkpoint, decoupled from the monotonic
    /// `last_processed_height`, so a transient rewind cannot corrupt state.
    ///
    /// The rewound checkpoint lives only in the in-memory `WalletManager`; this
    /// call does not persist it — though the host will persist every height
    /// the rescan then climbs through, so a relaunch resumes the climb from
    /// wherever it got to rather than from the high-water. If the process dies
    /// before the rescan finishes and the host wants it restarted from
    /// `from_height`, it must issue this request again after restart. Requires SPV
    /// running for an immediate effect; otherwise it takes effect when SPV next
    /// starts in the same process and its filter loop first ticks.
    ///
    /// Returns `false` when no wallet matches `wallet_id`.
    pub fn spv_rescan_filters_blocking(&self, wallet_id: &WalletId, from_height: u32) -> bool {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let mut wm = self.wallet_manager.blocking_write();
        let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
            return false;
        };
        let current_height = info.core_wallet.metadata.synced_height;
        if from_height >= current_height {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                from_height,
                current_height,
                "SPV rescan: ignored non-rewind checkpoint request"
            );
            return true;
        }
        info.core_wallet.update_synced_height(from_height);
        // Advances the engine emitted before this reset must not be stored
        // after it.
        info.rewind_barrier.arm();
        // Not persisted here, so remember it as owed: the next DashPay
        // backfill record round carries it as that round's cursor, and no
        // coverage reaches disk beside a durable cursor this reset retracted
        // in memory only (dashpay/platform#4302 review).
        let epoch = info.rewind_barrier.epoch();
        info.dashpay_backfill.owe_cursor(from_height, epoch);
        tracing::info!(
            wallet_id = %hex::encode(wallet_id),
            from_height,
            "SPV rescan: rewound wallet synced_height to arm a filter rescan"
        );
        true
    }

    /// Snapshot of identity-wallet scan state for a single wallet.
    /// See [`IdentityWalletStateSnapshot`] for the field doc and the
    /// upstream renaming history (the legacy `last_scanned_index`
    /// watermark was replaced with `highest_registration_index`).
    pub fn identity_wallet_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<IdentityWalletStateSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(wallet_id)?;
        let last_scanned_index = info
            .identity_manager
            .highest_registration_index(wallet_id)
            .unwrap_or(0);
        Some(IdentityWalletStateSnapshot {
            last_scanned_index,
            // TODO(diagnostic): plumb a real `scan_pending` flag from
            // the discovery scan once the gap-limit walker carries
            // one. The watermark-only model can't express it.
            scan_pending: false,
        })
    }

    /// Snapshot of the unified [`PlatformPaymentAddressProvider`]
    /// state for a single wallet. Returns
    /// `initialized = false` (with zeroed counters) if the provider
    /// hasn't been built yet.
    ///
    /// `accounts_watched` counts platform payment accounts on this
    /// wallet that the provider tracks; `found_count` and
    /// `known_balances_count` aggregate across those accounts. The
    /// provider stores `found` / `addresses` per account, so both are
    /// summed.
    ///
    /// Acquires the provider's `RwLock` via `blocking_read` — must
    /// not be called from inside a tokio async task.
    pub fn platform_address_provider_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<PlatformAddressProviderStateSnapshot> {
        let wallet = self.wallets.load().get(wallet_id)?.clone();
        let provider_lock = wallet.platform().provider_for_diagnostics();
        let guard = provider_lock.blocking_read();
        let Some(provider) = guard.as_ref() else {
            return Some(PlatformAddressProviderStateSnapshot {
                initialized: false,
                accounts_watched: 0,
                found_count: 0,
                known_balances_count: 0,
                watermark_height: 0,
            });
        };
        let (accounts_watched, found_count, known_balances_count) =
            provider.diagnostic_counts(wallet_id);
        Some(PlatformAddressProviderStateSnapshot {
            initialized: true,
            accounts_watched,
            found_count,
            known_balances_count,
            watermark_height: provider.diagnostic_sync_height_u32(),
        })
    }

    // -----------------------------------------------------------------
    // Phase 4 — Wallet metadata + floating state
    // -----------------------------------------------------------------

    /// Snapshot of the wallet's tracked-asset-lock list. Reads the
    /// `info.tracked_asset_locks` map once under the lock.
    pub fn tracked_asset_locks_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<TrackedAssetLockSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        info.tracked_asset_locks
            .values()
            .map(|lock| {
                use crate::wallet::asset_lock::tracked::AssetLockStatus;
                let status: u8 = match &lock.status {
                    AssetLockStatus::Built => 0,
                    AssetLockStatus::Broadcast => 1,
                    AssetLockStatus::InstantSendLocked => 2,
                    AssetLockStatus::ChainLocked => 3,
                    AssetLockStatus::Consumed => 4,
                    AssetLockStatus::DrainCompleted => 6,
                    AssetLockStatus::RecoveredFromChain => 5,
                };
                let (instant_lock_present, chain_lock_height) = match &lock.proof {
                    Some(dpp::prelude::AssetLockProof::Instant(_)) => (true, 0u32),
                    Some(dpp::prelude::AssetLockProof::Chain(c)) => {
                        (false, c.core_chain_locked_height)
                    }
                    None => (false, 0u32),
                };
                TrackedAssetLockSnapshot {
                    outpoint: lock.out_point,
                    lock_type: asset_lock_funding_type_to_u8(&lock.funding_type),
                    status,
                    registration_index: lock.identity_index,
                    instant_lock_present,
                    chain_lock_height,
                    identity_recipient: lock.identity_recipient,
                    identity_recipient_unassigned: lock.is_unassigned_identity_top_up(),
                    has_platform_address_recipients: lock.platform_address_recipients.is_some(),
                }
            })
            .collect()
    }

    /// Snapshot of the wallet's InstantSend lock txid set. Returns
    /// the txids in `HashSet` iteration order (non-deterministic
    /// between runs, deterministic within a run while the set is
    /// untouched).
    pub fn instant_send_locks_blocking(&self, wallet_id: &WalletId) -> Vec<Txid> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        info.core_wallet
            .instant_send_locks()
            .iter()
            .copied()
            .collect()
    }

    // -----------------------------------------------------------------
    // Phase 5 — Per-account drill-down
    // -----------------------------------------------------------------

    /// Snapshot of the per-account metadata for one account.
    ///
    /// `target` is matched against the canonical `AccountType` projected
    /// from each `ManagedCoreAccount.managed_account_type` — same
    /// equality the changeset / persistence path uses.
    pub fn account_metadata_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Option<AccountMetadataSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(wallet_id)?;
        let accounts = info.core_wallet.accounts.all_accounts();
        let account = accounts
            .iter()
            .find(|a| &a.managed_account_type().to_account_type() == target)?;
        // Funds-only fields (`utxos`) live on the funds variant; the
        // ref-enum delegates the rest. `transactions()` returns an
        // empty map when `keep-finalized-transactions` is off (the
        // default — tx history is event-driven), so
        // `total_transactions` reads 0 in production builds. Both
        // behaviors are intentional.
        let funds = account.as_funds();
        Some(AccountMetadataSnapshot {
            // `transactions()` is empty when
            // `keep-finalized-transactions` is off (the default — tx
            // history is event-driven), so `total_transactions` reads
            // 0 in production builds.
            total_transactions: account.transactions().len() as u64,
            total_utxos: funds.map(|a| a.utxos.len() as u64).unwrap_or(0),
        })
    }

    /// Snapshot of the address pools for one account. Each pool
    /// carries every derived address; pools are returned in the
    /// order [`crate`]: `address_pools()` exposes them, which is
    /// `[external, internal]` for `Standard` and a single pool for
    /// every other variant.
    pub fn account_address_pools_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Vec<AccountAddressPoolSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        let accounts = info.core_wallet.accounts.all_accounts();
        let Some(account) = accounts
            .iter()
            .find(|a| &a.managed_account_type().to_account_type() == target)
        else {
            return Vec::new();
        };
        account
            .managed_account_type()
            .address_pools()
            .iter()
            .map(|pool| pool_snapshot(pool))
            .collect()
    }

    /// The shared wallet-manager lock, for callers that must take the
    /// read lock OUTSIDE another guard — an FFI entry point holds the
    /// handle registry's read guard only for the duration of its closure,
    /// and waiting on this lock inside that closure would stall
    /// `platform_wallet_manager_destroy` (a registry write) and, through
    /// parking_lot's writer preference, every other registry reader.
    pub fn wallet_manager_arc(
        &self,
    ) -> Arc<
        tokio::sync::RwLock<
            key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
        >,
    > {
        Arc::clone(&self.wallet_manager)
    }

    /// [`wallet_utxos_page`] under this manager's read lock. Blocking;
    /// call from a thread that may park, never from a runtime worker.
    pub fn wallet_utxos_page_blocking(
        &self,
        wallet_id: &WalletId,
        after: Option<&WalletUtxoCursor>,
        limit: usize,
    ) -> (Vec<WalletUtxoRow>, bool) {
        let wm = self.wallet_manager.blocking_read();
        wallet_utxos_page(&wm, wallet_id, after, limit)
    }

    /// [`classify_outpoints`] under this manager's read lock. Blocking;
    /// call from a thread that may park, never from a runtime worker.
    pub fn classify_outpoints_blocking(
        &self,
        wallet_id: &WalletId,
        queries: &[OutpointOwnershipQuery],
    ) -> Vec<OutpointClass> {
        let wm = self.wallet_manager.blocking_read();
        classify_outpoints(&wm, wallet_id, queries)
    }

    /// Snapshot of every UTXO row on one account.
    pub fn account_utxos_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Vec<AccountUtxoSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        let accounts = info.core_wallet.accounts.all_accounts();
        let Some(account) = accounts
            .iter()
            .find(|a| &a.managed_account_type().to_account_type() == target)
        else {
            return Vec::new();
        };
        // UTXOs only exist on the funds variant. Keys-only accounts
        // (identity / asset-lock / provider) never carry UTXOs by
        // construction, so an empty list is the correct snapshot.
        let Some(funds) = account.as_funds() else {
            return Vec::new();
        };
        funds
            .utxos
            .values()
            .map(|utxo: &Utxo| AccountUtxoSnapshot {
                outpoint: utxo.outpoint,
                value_duffs: utxo.txout.value,
                script_pubkey: utxo.txout.script_pubkey.as_bytes().to_vec(),
                height: utxo.height,
                is_locked: utxo.is_locked,
            })
            .collect()
    }

    // -----------------------------------------------------------------
    // Phase 6 — Per-account transactions
    // -----------------------------------------------------------------

    /// Paginated snapshot of an account's transaction list.
    ///
    /// `page_offset` skips the first `page_offset` records;
    /// `page_limit == 0` means "no limit", any other value caps the
    /// returned slice at `page_limit` rows. Records iterate in
    /// `BTreeMap<Txid, _>` order — deterministic but not
    /// chronological.
    pub fn account_transactions_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
        page_offset: usize,
        page_limit: usize,
    ) -> Vec<AccountTransactionSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        let accounts = info.core_wallet.accounts.all_accounts();
        let Some(account) = accounts
            .iter()
            .find(|a| &a.managed_account_type().to_account_type() == target)
        else {
            return Vec::new();
        };
        // `transactions()` returns an empty map when
        // `keep-finalized-transactions` is disabled — the default. Tx
        // history is delivered through the event channel, not stored
        // in-memory, so a paged readout here is effectively a debug
        // surface for builds that flip the feature on. The snapshot
        // type carries the txid as a field of its own, so we walk
        // values only.
        let iter = account.transactions().values().skip(page_offset);
        let take = if page_limit == 0 {
            usize::MAX
        } else {
            page_limit
        };
        iter.take(take).map(tx_record_snapshot).collect()
    }

    /// Provider special transactions (ProRegTx / ProUpServTx / ProUpRegTx
    /// / ProUpRevTx) across all of a wallet's accounts, deduplicated by
    /// txid, each paired with its confirmation height (0 when
    /// unconfirmed). The source for masternode aggregation.
    ///
    /// rust-dashcore #876 retains provider-payload records on the
    /// provider-key accounts (owner / voting / operator / platform) past
    /// chainlock finalization even with `keep-finalized-transactions` off
    /// (the mobile default), so — unlike `account_transactions_blocking`
    /// above — this is populated in every feature configuration. Deduped
    /// by txid because one ProRegTx matches both the owner- and
    /// voting-key accounts, so its record is retained on each.
    ///
    /// Caveat: records evicted *before* the #876 bump aren't resident
    /// until a filter rescan re-matches them, so on an existing install
    /// the set fills in after a Rescan.
    ///
    /// Returns `None` only when the wallet id isn't managed (an empty vec
    /// means "no provider txs yet"). The wallet's `Network` rides along so
    /// the FFI can encode owner / voting key hashes to base58 addresses,
    /// plus a DML snapshot (`proTxHash -> is_valid`, `None` when the list
    /// isn't available yet) so the FFI can derive Active / Inactive /
    /// Retired / Unknown status.
    pub fn provider_masternode_txs_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<ProviderMasternodeTxs> {
        use crate::wallet::provider_key_at_index::PROVIDER_KEY_WINDOW;
        use key_wallet::managed_account::address_pool::PublicKeyType;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        // Scope the wallet-manager read lock so it's released before we
        // acquire the SPV client / engine locks for the DML snapshot — the
        // two never nest. Inside this scope we also read the managed
        // provider pools (`info.core_wallet` is a `ManagedWalletInfo`).
        let (network, txs, operator_scan_max, platform_index) = {
            let wm = self.wallet_manager.blocking_read();
            let info = wm.get_wallet_info(wallet_id)?;
            let network = info.core_wallet.network();

            let mut by_txid: std::collections::BTreeMap<
                dashcore::Txid,
                (u32, u32, dashcore::Transaction),
            > = std::collections::BTreeMap::new();

            for account in info.core_wallet.accounts.all_accounts().iter() {
                for record in account.transactions().values() {
                    if record.transaction.special_transaction_payload.is_none() {
                        continue;
                    }
                    let height = record.context.block_info().map(|b| b.height()).unwrap_or(0);
                    // In-block position for same-height tie-breaking in the
                    // aggregation (Core resolves same-block provider updates in
                    // `block.vtx` order). Stamped by block processing since
                    // rust-dashcore#891 and round-tripped through persistence;
                    // `None` only for legacy rows persisted before the field
                    // existed, which fall back to 0 (feed order).
                    let position = record
                        .context
                        .block_info()
                        .and_then(|b| b.position())
                        .unwrap_or(0);
                    by_txid
                        .entry(record.txid)
                        .or_insert_with(|| (height, position, record.transaction.clone()));
                }
            }

            // How far the operator (BLS) pool extends — its
            // `highest_generated` watermark, which #882 gap-extension and
            // the pool restore can push past the default window — so the
            // seedless derive-and-compare scan below covers beyond-window
            // keys, not a hardcoded 20. Floored at the default window.
            let operator_scan_max = info
                .core_wallet
                .accounts
                .provider_operator_keys
                .as_ref()
                .and_then(|acct| {
                    acct.managed_account_type()
                        .address_pools()
                        .iter()
                        .filter_map(|p| p.highest_generated())
                        .max()
                })
                .map(|h| h.saturating_add(1))
                .unwrap_or(PROVIDER_KEY_WINDOW)
                .max(PROVIDER_KEY_WINDOW);

            // Platform-node ownership: Ed25519/SLIP-10 is hardened-only, so
            // these keys can't be re-derived seedlessly. Read the wallet's
            // own platform-node public keys straight from the managed
            // pool's typed entries (populated at registration and rehydrated
            // from the persisted batch on restore) and recompute the
            // Tenderdash node id (SHA256[..20], rust-dashcore #884) — never
            // trusting a persisted hash160-era id.
            let mut platform_index: std::collections::HashMap<[u8; 20], u32> =
                std::collections::HashMap::new();
            if let Some(acct) = info.core_wallet.accounts.provider_platform_keys.as_ref() {
                for pool in acct.managed_account_type().address_pools() {
                    for entry in pool.addresses().values() {
                        if let Some(PublicKeyType::EdDSA(pk)) = &entry.public_key {
                            if let Ok(pk32) = <[u8; 32]>::try_from(pk.as_slice()) {
                                let node_id = EddsaPkHash::from(EddsaPkBytes::from_bytes(pk32))
                                    .to_canonical_bytes();
                                platform_index.insert(node_id, entry.index);
                            }
                        }
                    }
                }
            }

            (
                network,
                by_txid.into_values().collect::<Vec<_>>(),
                operator_scan_max,
                platform_index,
            )
        };

        let dml = self.spv().masternode_validity_snapshot_blocking();

        // Operator (BLS) ownership: derive both serializations for every
        // index the pool covers (`0..operator_scan_max`). Operator public
        // keys derive from the account xpub with no seed, so this works for
        // resident and restored external-signable wallets alike. A v1
        // ProRegTx carries the key in LEGACY serialization and a v2 in
        // MODERN, so both forms are indexed under the same index (distinct
        // byte strings for the same G1 point — no collision).
        let mut operator_index: std::collections::HashMap<[u8; 48], u32> =
            std::collections::HashMap::new();
        // Clone the `Arc<PlatformWallet>` out of the map snapshot before
        // deriving (the derive calls take the wallet's own state lock).
        let platform_wallet = self.wallets.load().get(wallet_id).cloned();
        if let Some(platform_wallet) = platform_wallet {
            use crate::wallet::provider_key_at_index::ProviderKeyKind;
            for index in 0..operator_scan_max {
                match platform_wallet.derive_provider_key_at_index(
                    ProviderKeyKind::Operator,
                    index,
                    None,
                    false,
                ) {
                    Ok(key) => {
                        if let Some((basic, legacy)) = key.operator_key_forms() {
                            operator_index.insert(basic, index);
                            if let Some(legacy) = legacy {
                                operator_index.insert(legacy, index);
                            }
                        }
                    }
                    // First failure ⇒ no operator account (or unavailable) ⇒ stop.
                    Err(_) => break,
                }
            }
        }

        Some((network, txs, dml, operator_index, platform_index))
    }

    // -----------------------------------------------------------------
    // Phase 7 — Identity manager structure
    // -----------------------------------------------------------------

    /// Snapshot of the wallet's `out_of_wallet_identities` keys
    /// (i.e. observed but un-owned identities the manager tracks).
    /// Reading the per-identity drill-down still goes through the
    /// existing `get_managed_identity` FFI.
    pub fn identity_manager_out_of_wallet_ids_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<Identifier> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        info.identity_manager
            .out_of_wallet_identities
            .keys()
            .copied()
            .collect()
    }

    /// Ordered list of `(registration_index, identity_id)` rows for
    /// a single wallet. `registration_index` is the inner-bucket key,
    /// so the rows come out in BIP-9 index order.
    pub fn identity_manager_wallet_identities_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<WalletIdentityRowSnapshot> {
        let wm = self.wallet_manager.blocking_read();
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            return Vec::new();
        };
        let Some(inner) = info.identity_manager.wallet_identities.get(wallet_id) else {
            return Vec::new();
        };
        inner
            .iter()
            .map(|(reg_idx, managed)| {
                use dpp::identity::accessors::IdentityGettersV0;
                WalletIdentityRowSnapshot {
                    registration_index: *reg_idx,
                    identity_id: managed.identity.id().to_buffer(),
                }
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Helper conversions used by the snapshot accessors.
// ---------------------------------------------------------------------------

/// Project upstream `AssetLockFundingType` into the diagnostic FFI's
/// stable `lock_type: u8`. Variant order pinned to upstream
/// declaration order.
fn asset_lock_funding_type_to_u8(
    ty: &key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
) -> u8 {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    match ty {
        AssetLockFundingType::IdentityRegistration => 0,
        AssetLockFundingType::IdentityTopUp => 1,
        AssetLockFundingType::IdentityTopUpNotBound => 2,
        AssetLockFundingType::IdentityInvitation => 3,
        AssetLockFundingType::AssetLockAddressTopUp => 4,
        AssetLockFundingType::AssetLockShieldedAddressTopUp => 5,
    }
}

fn pool_snapshot(pool: &AddressPool) -> AccountAddressPoolSnapshot {
    let pool_type: u8 = match pool.pool_type() {
        AddressPoolType::External => 0,
        AddressPoolType::Internal => 1,
        AddressPoolType::Absent => 2,
        AddressPoolType::AbsentHardened => 3,
    };
    let last_used_index: i64 = pool.highest_used().map(|i| i as i64).unwrap_or(-1);
    let addresses = pool.addresses().values().map(addr_info_snapshot).collect();
    AccountAddressPoolSnapshot {
        pool_type,
        gap_limit: pool.gap_limit(),
        last_used_index,
        addresses,
    }
}

fn addr_info_snapshot(info: &AddressInfo) -> AccountAddressInfoSnapshot {
    // The pool derives P2PKH addresses. P2PKH is the
    // dominant shape here, so pull the 20-byte HASH160 out via
    // `p2pkh_public_key_hash_bytes`. Non-P2PKH script types simply
    // surface zeroed bytes — the diagnostic surface stays a flat
    // `[u8; 20]` either way.
    let mut pubkey_hash = [0u8; 20];
    if let Some(bytes) = info.address.script_pubkey().p2pkh_public_key_hash_bytes() {
        if bytes.len() == 20 {
            pubkey_hash.copy_from_slice(bytes);
        }
    }
    // Pull the encoded address + raw public-key bytes for the explorer
    // to display. `info.public_key` is `None` on pools that store only
    // the script_pubkey without retaining the derivation source, so an
    // empty `Vec` is the correct shape there.
    let address = info.address.to_string();
    let public_key_bytes = match &info.public_key {
        Some(key_wallet::managed_account::address_pool::PublicKeyType::ECDSA(b))
        | Some(key_wallet::managed_account::address_pool::PublicKeyType::EdDSA(b))
        | Some(key_wallet::managed_account::address_pool::PublicKeyType::BLS(b)) => b.clone(),
        None => Vec::new(),
    };
    AccountAddressInfoSnapshot {
        pubkey_hash,
        address_index: info.index,
        is_used: matches!(info.state, AddressState::Used),
        address,
        public_key_bytes,
    }
}

fn tx_record_snapshot(rec: &TransactionRecord) -> AccountTransactionSnapshot {
    use key_wallet::transaction_checking::TransactionContext;
    let (height, timestamp) = match &rec.context {
        TransactionContext::Mempool | TransactionContext::InstantSend(_) => (0u32, 0u64),
        TransactionContext::InBlock(bi) => (bi.height(), bi.timestamp() as u64),
        TransactionContext::InChainLockedBlock(bi) => (bi.height(), bi.timestamp() as u64),
    };
    AccountTransactionSnapshot {
        txid: rec.txid,
        height,
        timestamp,
        value_delta_duffs: rec.net_amount,
        fee_duffs: rec.fee.unwrap_or(0),
        is_coinbase: rec.transaction.is_coin_base(),
    }
}

#[cfg(test)]
mod spv_rescan_tests {
    use std::sync::Arc;

    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWalletManager;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    pub(super) struct NoopPersister;

    impl PlatformWalletPersistence for NoopPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    pub(super) struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    #[tokio::test]
    async fn spv_rescan_only_rewinds_known_wallets() {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(NoopPersister),
            event_handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &mnemonic.to_seed(""),
                WalletAccountCreationOptions::Default,
                Some(100),
            )
            .await
            .expect("wallet registration");
        let wallet_id = wallet.wallet_id();

        tokio::task::spawn_blocking(move || {
            let initial_height = manager
                .core_wallet_state_blocking(&wallet_id)
                .expect("known wallet")
                .synced_height;
            let rewound_height = initial_height - 20;
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, rewound_height));
            assert_eq!(
                manager
                    .core_wallet_state_blocking(&wallet_id)
                    .expect("known wallet")
                    .synced_height,
                rewound_height
            );

            // Equal and forward requests are successful no-ops; neither may
            // advance the filter checkpoint.
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, rewound_height));
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, initial_height + 20));
            assert_eq!(
                manager
                    .core_wallet_state_blocking(&wallet_id)
                    .expect("known wallet")
                    .synced_height,
                rewound_height
            );

            assert!(!manager.spv_rescan_filters_blocking(&[0xFF; 32], 40));
        })
        .await
        .expect("blocking accessor task");
    }
}

/// Read-only [`WalletCoreBalance`] over an account's live UTXO set, with the
/// exact bucket rules of `ManagedCoreFundsAccount::update_balance` (which
/// requires `&mut self` and mutates the cache, so it cannot serve a
/// read-path): locked, else immature, else confirmed when in a block /
/// InstantSend-locked / trusted change, else unconfirmed.
fn computed_core_balance(
    account: &key_wallet::managed_account::ManagedCoreFundsAccount,
    last_processed_height: u32,
) -> key_wallet::wallet::balance::WalletCoreBalance {
    let mut confirmed = 0u64;
    let mut unconfirmed = 0u64;
    let mut immature = 0u64;
    let mut locked = 0u64;
    for utxo in account.utxos.values() {
        let value = utxo.txout.value;
        if utxo.is_locked {
            locked += value;
        } else if !utxo.is_mature(last_processed_height) {
            immature += value;
        } else if utxo.is_confirmed || utxo.is_instantlocked || utxo.is_trusted {
            confirmed += value;
        } else {
            unconfirmed += value;
        }
    }
    key_wallet::wallet::balance::WalletCoreBalance::new(confirmed, unconfirmed, immature, locked)
}

#[cfg(test)]
mod computed_balance_tests {
    use super::spv_rescan_tests::{NoopEventHandler, NoopPersister};
    use super::*;
    use key_wallet::account::StandardAccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use crate::events::PlatformEventHandler;
    use crate::wallet::platform_wallet::PlatformWalletInfo;

    /// Buckets of every account row the accessor returns, folded into one
    /// `(confirmed, unconfirmed, immature, locked)` tuple. Only the funded
    /// account carries UTXOs, so the fold IS that account's figure — and
    /// it stays meaningful once the account is drained to nothing.
    fn folded_buckets(rows: &[AccountBalanceRow]) -> (u64, u64, u64, u64) {
        rows.iter().fold((0, 0, 0, 0), |(c, u, i, l), row| {
            (
                c + row.balance.confirmed(),
                u + row.balance.unconfirmed(),
                i + row.balance.immature(),
                l + row.balance.locked(),
            )
        })
    }

    /// A manager whose wallet-manager IS the funded fixture's, so the
    /// production accessor reads the very account the test mutates.
    /// `account_balances_blocking` takes the manager, not a bare
    /// `WalletManager`, and there is no constructor that adopts one — so
    /// the fixture's value is moved into the freshly built manager's slot.
    async fn manager_over_funded_fixture(
        funded: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    ) -> Arc<PlatformWalletManager<NoopPersister>> {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(NoopPersister),
            event_handler,
        ));
        let adopted = std::mem::replace(
            &mut *funded.write().await,
            WalletManager::<PlatformWalletInfo>::new(key_wallet::Network::Testnet),
        );
        *manager.wallet_manager.write().await = adopted;
        manager
    }

    /// `account_balances_blocking` uses `blocking_read`, so it may only be
    /// called off the async runtime's worker.
    async fn account_buckets(
        manager: &Arc<PlatformWalletManager<NoopPersister>>,
        wallet_id: WalletId,
    ) -> (u64, u64, u64, u64) {
        let manager = Arc::clone(manager);
        tokio::task::spawn_blocking(move || {
            folded_buckets(&manager.account_balances_blocking(&wallet_id))
        })
        .await
        .expect("blocking accessor task")
    }

    /// The per-account figure the explorer/FFI reads must come from the
    /// LIVE UTXO set, not the cached `balance` field: a self-authored
    /// asset-lock spend can leave the cache stale long after selection —
    /// which reads the UTXO set — has moved on.
    ///
    /// Driven through `account_balances_blocking`, the accessor production
    /// actually calls, and in three steps because "reports the live truth"
    /// is more than "reports zero": it must first REPRODUCE a freshly
    /// updated non-empty balance bucket for bucket (an implementation
    /// returning `WalletCoreBalance::default()` passes an empty-set-only
    /// test), then track a live re-classification the cache has not seen,
    /// then track removal.
    #[tokio::test]
    async fn account_balances_blocking_ignores_the_stale_cache() {
        let (funded, wallet_id, _balance, _signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &[7_000_000, 3_000_000],
            )
            .await;
        let manager = manager_over_funded_fixture(funded).await;

        // 1. Agreement on a funded account. The accessor's fold and the
        //    cache are two implementations of the same bucket rules; if
        //    they disagree here, every later assertion is meaningless.
        let cached = {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
            let height = info.core_wallet.metadata.last_processed_height;
            let account = info
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("bip44 account 0");
            account.update_balance(height);
            account.balance
        };
        assert_eq!(cached.total(), 10_000_000, "fixture must be funded");
        assert_eq!(
            account_buckets(&manager, wallet_id).await,
            (
                cached.confirmed(),
                cached.unconfirmed(),
                cached.immature(),
                cached.locked()
            ),
            "the accessor must reproduce a freshly updated non-empty balance, bucket for bucket"
        );

        // 2. Re-classify one UTXO WITHOUT refreshing the cache. The
        //    accessor must move its value confirmed → locked live; a
        //    read of the cached `balance` field cannot.
        let locked_value = {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
            let account = info
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("bip44 account 0");
            let first = *account.utxos.keys().next().expect("funded utxo");
            let utxo = account.utxos.get_mut(&first).expect("funded utxo");
            utxo.is_locked = true;
            assert_eq!(
                account.balance, cached,
                "precondition: the cache must still hold the pre-lock figure"
            );
            utxo.txout.value
        };
        assert_eq!(
            account_buckets(&manager, wallet_id).await,
            (
                cached.confirmed() - locked_value,
                cached.unconfirmed(),
                cached.immature(),
                locked_value
            ),
            "the accessor must see the live lock: value out of confirmed, into locked"
        );

        // 3. Remove every UTXO — the shape an unprocessed self-spend
        //    (the asset-lock drain) leaves behind.
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
            let account = info
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("bip44 account 0");
            account.utxos.clear();
            assert_eq!(
                account.balance.total(),
                cached.total(),
                "precondition: the cache must still hold the stale figure"
            );
        }
        assert_eq!(
            account_buckets(&manager, wallet_id).await,
            (0, 0, 0, 0),
            "the accessor must see the live (empty) UTXO set"
        );
    }

    /// A wallet that paid a contact holds a watch-only `DashpayExternalAccount`
    /// whose UTXO set carries that payment: the address derives from the
    /// contact's xpub, so the coin is the contact's. Hosts sum the rows into
    /// the wallet's Core balance, so that row must report zero, while a
    /// `DashpayReceivingFunds` account (this wallet's own xpub) still counts.
    #[tokio::test]
    async fn should_leave_a_contacts_watch_only_account_out_of_the_account_balances() {
        use dashcore::{BlockHash, Transaction};
        use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::ManagedCoreFundsAccount;
        use key_wallet::transaction_checking::{
            BlockInfo, TransactionContext, WalletTransactionChecker,
        };
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        const BIP44: u64 = 9_000_000;
        const RECEIVED_FROM_CONTACT: u64 = 2_000_000;
        const PAID_TO_CONTACT: u64 = 100_000;

        let (funded, wallet_id, _generation, _signer, receiving_type) =
            crate::test_support::funded_wallet_manager_with_contact(
                &[BIP44],
                &[RECEIVED_FROM_CONTACT],
            )
            .await;

        // The contact's watch-only chain, built as
        // `register_external_contact_account` builds it, then paid into.
        let external_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [0xAA; 32],
            friend_identity_id: [0xBB; 32],
        };
        // The wallet's own Core balance (what `platform_wallet_get_balance`
        // reports), read after the payment lands.
        let wallet_balance = {
            let mut wm = funded.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            let contact_xpub = ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(key_wallet::Network::Testnet, &[7u8; 64])
                    .expect("contact master key"),
            );
            let mut managed = ManagedCoreFundsAccount::from_account(&key_wallet::Account {
                parent_wallet_id: Some(wallet_id),
                account_type: external_type,
                network: key_wallet::Network::Testnet,
                account_xpub: contact_xpub,
                is_watch_only: true,
            })
            .expect("managed contact account");
            let contact_address = managed
                .next_address_with_info(Some(&contact_xpub))
                .expect("contact address")
                .address;
            wallet
                .add_account(external_type, Some(contact_xpub))
                .expect("add external account");
            info.core_wallet
                .accounts
                .insert_funds_bearing_account(managed)
                .expect("insert external account");

            let payment = Transaction::dummy(&contact_address, 2..3, &[PAID_TO_CONTACT]);
            let context = TransactionContext::InChainLockedBlock(BlockInfo::new(
                2,
                BlockHash::all_zeros(),
                1_700_000_100,
            ));
            assert!(
                info.check_core_transaction(&payment, context, wallet, true, true)
                    .await
                    .is_relevant,
                "the contact's chain must be monitored"
            );
            let held: u64 = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .values()
                .flat_map(|account| account.utxos.values())
                .map(|utxo| utxo.txout.value)
                .sum();
            assert_eq!(
                held, PAID_TO_CONTACT,
                "precondition: the external account's UTXO set holds the payment"
            );
            info.core_wallet.update_balance();
            info.core_wallet.balance().total()
        };

        let manager = manager_over_funded_fixture(funded).await;
        let rows = {
            let manager = Arc::clone(&manager);
            tokio::task::spawn_blocking(move || manager.account_balances_blocking(&wallet_id))
                .await
                .expect("blocking accessor task")
        };

        let external = rows
            .iter()
            .find(|row| row.account_type == external_type)
            .expect("the external account keeps its row");
        assert_eq!(
            external.balance.total(),
            0,
            "a contact's coins are not this wallet's balance"
        );
        assert!(
            external.keys_total > 0,
            "the row still reports the account's keys"
        );

        let receiving = rows
            .iter()
            .find(|row| row.account_type == receiving_type)
            .expect("the receiving account has a row");
        assert_eq!(
            receiving.balance.total(),
            RECEIVED_FROM_CONTACT,
            "coins a contact sent to this wallet are this wallet's"
        );

        let total: u64 = rows.iter().map(|row| row.balance.total()).sum();
        assert_eq!(
            total,
            BIP44 + RECEIVED_FROM_CONTACT,
            "the rows sum to the wallet's own coins"
        );
        assert_eq!(
            total, wallet_balance,
            "the rows sum to the wallet balance, which already leaves contacts' coins out"
        );
    }

    /// Bucket-policy companion to
    /// [`account_balances_blocking_ignores_the_stale_cache`], asserted
    /// directly on the fold: `computed_core_balance` duplicates
    /// `ManagedCoreFundsAccount::update_balance`'s classification rules,
    /// and nothing in the type system keeps the two in step.
    #[tokio::test]
    async fn computed_core_balance_matches_update_balance_bucket_for_bucket() {
        let (wallet_manager, wallet_id, _balance, _signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &[7_000_000, 3_000_000],
            )
            .await;

        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let height = info.core_wallet.metadata.last_processed_height;
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account 0");

        account.update_balance(height);
        let funded = account.balance;
        assert_eq!(funded.total(), 10_000_000, "fixture must be funded");
        assert_eq!(
            computed_core_balance(account, height),
            funded,
            "the fold must reproduce a freshly updated non-empty balance, bucket for bucket"
        );

        let first = *account.utxos.keys().next().expect("funded utxo");
        let locked_value = {
            let utxo = account.utxos.get_mut(&first).expect("funded utxo");
            utxo.is_locked = true;
            utxo.txout.value
        };
        let live = computed_core_balance(account, height);
        assert_eq!(
            live.locked(),
            locked_value,
            "the locked UTXO must be bucketed as locked"
        );
        assert_eq!(
            live.confirmed(),
            funded.confirmed() - locked_value,
            "and must have left the confirmed bucket"
        );
        assert_eq!(
            live.total(),
            funded.total(),
            "locking moves value between buckets, it does not destroy it"
        );

        account.utxos.clear();
        assert_eq!(
            computed_core_balance(account, height).total(),
            0,
            "the fold must see the live (empty) UTXO set"
        );
    }
}

#[cfg(test)]
pub(crate) mod txo_inventory_tests {
    //! Coverage for [`wallet_utxos_page`] and [`classify_outpoints`] — the
    //! two engine reads a store reconcile is built on. Drives a real
    //! `ManagedWalletInfo` through `check_core_transaction` in the exact
    //! arrival orders that produce each classification.

    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dashcore::{BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid, Witness};
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet_manager::WalletManager;

    use super::{
        classify_outpoints, wallet_utxos_page, OutpointClass, OutpointOwnershipQuery,
        WALLET_UTXO_PAGE_MAX,
    };
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

    pub(crate) fn bip44_account_0() -> AccountType {
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        }
    }

    pub(crate) fn in_block(height: u32) -> TransactionContext {
        TransactionContext::InBlock(BlockInfo::new(
            height,
            BlockHash::from_slice(&[6u8; 32]).expect("valid block hash"),
            1_234_567_890,
        ))
    }

    fn input(previous_output: OutPoint) -> TxIn {
        TxIn {
            previous_output,
            script_sig: ScriptBuf::new(),
            sequence: 0xffffffff,
            witness: Witness::new(),
        }
    }

    pub(crate) fn funding(script_pubkey: ScriptBuf, seed: u8, value: u64) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![input(OutPoint {
                txid: Txid::from_slice(&[seed; 32]).expect("valid txid"),
                vout: 0,
            })],
            output: vec![TxOut {
                value,
                script_pubkey,
            }],
            special_transaction_payload: None,
        }
    }

    /// The rust-dashcore#992 shape: one input, one zero-value `OP_RETURN`.
    pub(crate) fn collateral_burn(coin: OutPoint) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![input(coin)],
            output: vec![TxOut {
                value: 0,
                script_pubkey: dashcore::blockdata::script::Builder::new()
                    .push_opcode(dashcore::opcodes::all::OP_RETURN)
                    .into_script(),
            }],
            special_transaction_payload: None,
        }
    }

    fn foreign_script() -> ScriptBuf {
        const TEST_PUBKEY_G: [u8; 33] = [
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ];
        let pubkey =
            dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
        dashcore::Address::p2pkh(&pubkey, key_wallet::Network::Testnet).script_pubkey()
    }

    pub(crate) fn manager_with(
        ctx: TestWalletContext,
    ) -> (WalletManager<PlatformWalletInfo>, WalletId) {
        let info = PlatformWalletInfo {
            core_wallet: ctx.managed_wallet,
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
        };
        let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
        let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
        (wm, wallet_id)
    }

    pub(crate) fn query(
        account_type: AccountType,
        outpoint: OutPoint,
        script: &ScriptBuf,
    ) -> OutpointOwnershipQuery {
        OutpointOwnershipQuery {
            account_type,
            outpoint,
            script_pubkey: script.as_bytes().to_vec(),
        }
    }

    #[tokio::test]
    async fn pages_walk_every_coin_once_in_order_and_terminate() {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let address = ctx.receive_address.to_string();
        let mut coins = Vec::new();
        for (seed, value) in [(11u8, 1_000u64), (12, 2_000), (13, 3_000)] {
            let tx = funding(script.clone(), seed, value);
            assert!(
                ctx.check_transaction(&tx, in_block(100_000 + seed as u32))
                    .await
                    .is_relevant
            );
            coins.push(OutPoint {
                txid: tx.txid(),
                vout: 0,
            });
        }
        let (wm, wallet_id) = manager_with(ctx);

        let mut walked = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let (rows, has_more) = wallet_utxos_page(&wm, &wallet_id, cursor.as_ref(), 2);
            pages += 1;
            for row in &rows {
                assert_eq!(row.account_type, bip44_account_0());
                assert_eq!(row.address, address);
                assert_eq!(row.script_pubkey, script.as_bytes());
                assert!(row.is_confirmed);
                assert!(row.height >= 100_011);
                walked.push(row.outpoint);
            }
            match rows.last() {
                Some(last) if has_more => cursor = Some((last.account_type, last.outpoint)),
                _ => break,
            }
        }
        assert_eq!(pages, 2, "three coins at two per page");
        let mut expected = coins.clone();
        expected.sort();
        assert_eq!(walked, expected, "every coin once, in outpoint order");

        // Limit 0 means the default page; an oversized limit is clamped.
        let (all, more) = wallet_utxos_page(&wm, &wallet_id, None, 0);
        assert_eq!(all.len(), 3);
        assert!(!more);
        let (all, _) = wallet_utxos_page(&wm, &wallet_id, None, WALLET_UTXO_PAGE_MAX * 4);
        assert_eq!(all.len(), 3);
        // An unknown wallet is an empty terminal page.
        let (none, more) = wallet_utxos_page(&wm, &[0xEEu8; 32], None, 10);
        assert!(none.is_empty());
        assert!(!more);
    }

    /// The four answers, each from the arrival order that produces it.
    /// `KnownUncredited` needs a spender on record in a block the wallet's
    /// ChainLock covers: a coin funded and then burned while held. The field case — a collateral burn processed
    /// before its funding is never recorded, the funding is, the coin is
    /// absent — is `Unknown` here: no record spends it, so absence is not
    /// durable evidence (the emit-time verdict covers that shape). A coin
    /// spent only in the mempool is `Unknown` too: `update_utxos` removed
    /// it, but the spend may never confirm and the store keeps it
    /// restorable.
    #[tokio::test]
    async fn classifies_unspent_known_uncredited_not_owned_and_unknown() {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();

        // A coin the engine holds.
        let held = funding(script.clone(), 21, 5_000);
        assert!(
            ctx.check_transaction(&held, in_block(100_000))
                .await
                .is_relevant
        );
        let held_coin = OutPoint {
            txid: held.txid(),
            vout: 0,
        };

        // The #992 shape: burn first (irrelevant, unrecorded), funding after.
        let burned = funding(script.clone(), 22, 19_549);
        let burned_coin = OutPoint {
            txid: burned.txid(),
            vout: 0,
        };
        assert!(
            !ctx.check_transaction(&collateral_burn(burned_coin), in_block(100_002))
                .await
                .is_relevant
        );
        assert!(
            ctx.check_transaction(&burned, in_block(100_001))
                .await
                .is_relevant
        );

        // A coin spent the ordinary way: funded, then burned while held.
        let spent = funding(script.clone(), 23, 7_000);
        let spent_coin = OutPoint {
            txid: spent.txid(),
            vout: 0,
        };
        assert!(
            ctx.check_transaction(&spent, in_block(100_003))
                .await
                .is_relevant
        );
        assert!(
            ctx.check_transaction(&collateral_burn(spent_coin), in_block(100_004))
                .await
                .is_relevant
        );

        // A coin spent only in the mempool: absent from `utxos`, funding
        // known, spender unconfirmed.
        let mempool_spent = funding(script.clone(), 24, 9_000);
        let mempool_spent_coin = OutPoint {
            txid: mempool_spent.txid(),
            vout: 0,
        };
        assert!(
            ctx.check_transaction(&mempool_spent, in_block(100_005))
                .await
                .is_relevant
        );
        assert!(
            ctx.check_transaction(
                &collateral_burn(mempool_spent_coin),
                key_wallet::transaction_checking::TransactionContext::Mempool
            )
            .await
            .is_relevant
        );
        // A ChainLock over the ordinary spend's block: the spend is final.
        ctx.managed_wallet.metadata.last_applied_chain_lock = Some(
            dashcore::ephemerealdata::chain_lock::ChainLock::dummy(100_005),
        );
        let (wm, wallet_id) = manager_with(ctx);
        let never_seen = OutPoint {
            txid: Txid::from_slice(&[0x99u8; 32]).expect("valid txid"),
            vout: 0,
        };
        let queries = vec![
            query(bip44_account_0(), held_coin, &script),
            query(bip44_account_0(), burned_coin, &script),
            query(bip44_account_0(), spent_coin, &script),
            query(bip44_account_0(), mempool_spent_coin, &script),
            query(bip44_account_0(), burned_coin, &foreign_script()),
            query(bip44_account_0(), never_seen, &script),
            // The right coin filed under the wrong account: the CoinJoin
            // account exists but its pools never monitored a BIP44 script,
            // so ownership fails before the txid is even consulted.
            query(
                AccountType::CoinJoin {
                    index: ChildIndex::ZERO,
                },
                burned_coin,
                &script,
            ),
            // A coin filed under an account the wallet does not have at all.
            query(
                AccountType::CoinJoin {
                    index: ChildIndex::new_const(7),
                },
                burned_coin,
                &script,
            ),
            // A held coin filed under a contact's watch-only chain: the
            // guard answers before the unspent search does.
            query(
                AccountType::DashpayExternalAccount {
                    index: ChildIndex::ZERO,
                    user_identity_id: [0x11u8; 32],
                    friend_identity_id: [0x22u8; 32],
                },
                held_coin,
                &script,
            ),
        ];
        let classes = classify_outpoints(&wm, &wallet_id, &queries);
        assert_eq!(
            classes,
            vec![
                OutpointClass::Unspent,
                OutpointClass::Unknown,
                OutpointClass::KnownUncredited,
                OutpointClass::Unknown,
                OutpointClass::NotOwned,
                OutpointClass::Unknown,
                OutpointClass::NotOwned,
                OutpointClass::Unknown,
                OutpointClass::Unknown,
            ]
        );
        // An unknown wallet has no opinion about anything.
        assert_eq!(
            classify_outpoints(&wm, &[0xEEu8; 32], &queries[..2]),
            vec![OutpointClass::Unknown, OutpointClass::Unknown]
        );
        assert!(classify_outpoints(&wm, &wallet_id, &[]).is_empty());
    }

    /// A funded and spent coin: the funding and the spend both mined, the
    /// spend not yet covered by a ChainLock.
    async fn wallet_with_a_spent_coin() -> (
        WalletManager<PlatformWalletInfo>,
        WalletId,
        OutpointOwnershipQuery,
        Transaction,
    ) {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let funded = funding(script.clone(), 41, 6_000);
        assert!(
            ctx.check_transaction(&funded, in_block(100_000))
                .await
                .is_relevant
        );
        let coin = OutPoint {
            txid: funded.txid(),
            vout: 0,
        };
        let spend = collateral_burn(coin);
        let (wm, wallet_id) = manager_with(ctx);
        (
            wm,
            wallet_id,
            query(bip44_account_0(), coin, &script),
            spend,
        )
    }

    fn spend_record_kept(
        wm: &WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
        spend: &Transaction,
    ) -> bool {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        wm.get_wallet_info(wallet_id)
            .expect("wallet")
            .core_wallet
            .accounts
            .all_accounts()
            .into_iter()
            .filter_map(|account| account.as_funds())
            .any(|funds| funds.transactions().contains_key(&spend.txid()))
    }

    /// The ChainLock promotion drops the spender's record (with
    /// `keep-finalized-transactions` off), and the spend still counts: the
    /// wallet kept what the record spent.
    #[tokio::test]
    async fn a_spend_counts_after_the_chain_lock_drops_its_record() {
        use key_wallet::transaction_checking::WalletTransactionChecker;
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let (mut wm, wallet_id, coin, spend) = wallet_with_a_spent_coin().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
        assert!(
            info.check_core_transaction(&spend, in_block(100_001), wallet, true, true)
                .await
                .is_relevant
        );
        info.apply_chain_lock(dashcore::ephemerealdata::chain_lock::ChainLock::dummy(
            100_001,
        ));

        #[cfg(not(feature = "keep-finalized-transactions"))]
        assert!(
            !spend_record_kept(&wm, &wallet_id, &spend),
            "the promotion dropped the spender"
        );
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, std::slice::from_ref(&coin)),
            vec![OutpointClass::KnownUncredited]
        );
    }

    /// A spend first seen in a ChainLocked block is dropped as it is
    /// recorded, before any ChainLock reaches the wallet's metadata. The
    /// engine can no longer give that coin back, so the spend counts too.
    #[tokio::test]
    async fn a_spend_first_seen_chain_locked_counts() {
        use key_wallet::transaction_checking::WalletTransactionChecker;

        let (mut wm, wallet_id, coin, spend) = wallet_with_a_spent_coin().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
        let block = in_block(100_001).block_info().copied().expect("mined");
        assert!(
            info.check_core_transaction(
                &spend,
                TransactionContext::InChainLockedBlock(block),
                wallet,
                true,
                true
            )
            .await
            .is_relevant
        );

        // With `keep-finalized-transactions` on the record stays, and no
        // ChainLock in the wallet's metadata covers its block yet:
        // `truncate_above` could still drop it, so it is no verdict.
        let expected = if cfg!(feature = "keep-finalized-transactions") {
            OutpointClass::Unknown
        } else {
            assert!(!spend_record_kept(&wm, &wallet_id, &spend));
            OutpointClass::KnownUncredited
        };
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, std::slice::from_ref(&coin)),
            vec![expected]
        );
    }
}
