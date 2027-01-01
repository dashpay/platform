//! FFI callback-based implementation of PlatformWalletPersistence.
//!
//! Changesets are kept in-memory as Rust objects. When specific sub-changeset
//! data is available (e.g., address balances), it is sent across FFI in
//! C-compatible structs so the caller can persist it incrementally (e.g., via
//! SwiftData on iOS).
//!
//! The negative callback return codes defined here are unrelated to
//! `rs-unified-sdk-jni`'s `RESOLVE_*` mnemonic-resolver codes, which reuse the
//! same integers on a different callback family.

use bincode::config;
use key_wallet::account::account_collection::AccountCollection;
use key_wallet::account::{Account, AccountType, StandardAccountType};
use key_wallet::bip32::DerivationPath;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::derivation_bls_bip32::ExtendedBLSPubKey;
use key_wallet::derivation_slip10::ExtendedEd25519PubKey;
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::AddressInfo;
use parking_lot::Mutex;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::{FFINetwork, Network};
use platform_wallet::changeset::provider_key_account::{
    rebuild_provider_key_account, ProviderAccountRebuildError,
};
use platform_wallet::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, ChainTruncation, ClientStartState,
    ClientWalletStartState, ContactChangeSet, ListedCoreTxid, PersistenceCapabilities,
    PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
    PrivateContactRequestsPosition, ProviderKeyAccountEntry, ProviderKeyExtendedPubKey,
    StoredPendingBroadcasts, UnaccountedHistory, WalletAccounting,
    PERSISTENCE_CAPABILITIES_VERSION,
};
use platform_wallet::manager::{restore_account_address_pools, AddressPoolRestoreStats};
use platform_wallet::wallet::asset_lock::restored_record::held_output_details;
use platform_wallet::wallet::core::stored_coin::{reconcile_with_parent, StoredParentState};
use platform_wallet::wallet::core::stored_send::{
    leave_out_transactions_that_cannot_confirm, StoredInputCoin,
};
use platform_wallet::wallet::platform_wallet::WalletId;
#[cfg(feature = "shielded")]
use platform_wallet::wallet::shielded::ShieldedActivityStatus;
use platform_wallet::wallet::{PerAccountPlatformAddressState, PerWalletPlatformAddressState};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::CString;
use std::os::raw::c_char;
use std::os::raw::c_void;
use std::slice;

use crate::asset_lock_persistence::{
    build_asset_lock_entries, decode_lock_recovery, outpoint_to_bytes, AssetLockEntryFFI,
};
use crate::chain_fork::{ChainForkPlannerFFI, ChainTruncationFFI};
use crate::contact_persistence::{
    free_contact_requests_ffi, ContactIgnoredSenderFFI, ContactRequestFFI,
    ContactRequestRemovalFFI, PrivateContactRequestsPositionFFI, PrivateShieldedAddressFFI,
};
use crate::core_address_types::{AddressPoolTypeTagFFI, CoreAddressEntryFFI, KeyTypeTagFFI};
use crate::core_wallet_types::{
    account_type_to_tags, build_account_balances_for_callback,
    build_dashpay_backfill_covered_for_callback, build_instant_locks_for_callback,
    build_outpoint_locks_for_callback, build_sweep_batches_for_callback,
    build_utxo_credit_verdicts_for_callback, free_wallet_changeset_ffi, AccountBalanceChangeFFI,
    CoreHistoryTransactionFFI, DashPayBackfillCoveredContactFFI, OutPointFFI, OutpointLockFFI,
    SweepBatchFFI, TransactionAccountingFFI, UtxoCreditVerdictFFI, WalletChangeSetFFI,
};
use crate::dashpay_payment::{
    build_payment_persist_entries, DashpayPaymentDirectionFFI, DashpayPaymentPersistEntryFFI,
    DashpayPaymentStatusFFI,
};
use crate::dpns_name_state_persistence::{
    build_dpns_name_state_entries, free_dpns_name_state_entries, DpnsNameStateFFI,
    DpnsNameStateKeyFFI,
};
use crate::identity_persistence::{
    free_identity_entry_ffi, free_identity_key_entry_ffi, platform_address_from_buffer,
    IdentityEntryFFI, IdentityKeyEntryFFI, IdentityKeyRemovalFFI,
};
use crate::invitation_persistence::{build_invitation_entries, InvitationEntryFFI};
use crate::pending_broadcast_persistence::{
    read_pending_broadcasts, FreeWalletPendingBroadcastsFn, LoadWalletPendingBroadcastsFn,
    PendingBroadcastFFI, PendingBroadcastRows, PersistWalletChangesetPendingBroadcastsFn,
};
use crate::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use crate::platform_address_types::AddressBalanceEntryFFI;
use crate::token_persistence::{TokenBalanceRemovalFFI, TokenBalanceUpsertFFI};
use crate::wallet_registration_persistence::AccountAddressPoolFFI;
use crate::wallet_restore_types::{
    AccountSpecFFI, AccountTypeTagFFI, ContactProfileRestoreEntryFFI, IdentityKeyRestoreFFI,
    IdentityRestoreEntryFFI, LoadWalletListFreeFn, PaymentRestoreEntryFFI,
    ProviderSpecialTxRestoreEntryFFI, StandardAccountTypeTagFFI, UnconfirmedInputCoinFFI,
    UnconfirmedOutgoingTxRecordFFI, UnresolvedAssetLockTxRecordFFI, UtxoRestoreEntryFFI,
    WalletRestoreEntryFFI,
};
use dashcore::OutPoint;
use dpp::address_funds::PlatformAddress;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use platform_wallet::{
    normalize_persisted_profile, validated_shielded_address, ContactProfileEntry, DashPayProfile,
    DpnsNameInfo, IdentityManagerStartState, IdentityStatus, ManagedIdentity, P2pqkhAddressBook,
};
use std::ffi::CStr;

/// The persisted `TransactionContext` discriminant values shared with the
/// host mirrors (`PersistentTransaction.context` on Swift): `0` mempool,
/// `1` InstantSend, `2` in a block, `3` in a chain-locked block. Every u32
/// `context_raw` decoder in this crate matches the confirmed contexts
/// against these constants — a new context value must be added here first,
/// so a grep for the constant names finds every decoder that has to learn
/// it. The sites deliberately differ in their defensive defaults (miss vs
/// `Mempool` vs no-evidence); see each match's comment.
pub(crate) const TX_CONTEXT_RAW_IN_BLOCK: u32 = 2;
pub(crate) const TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK: u32 = 3;
/// The InstantSend discriminant of the same encoding.
pub(crate) const TX_CONTEXT_RAW_INSTANT_SEND: u32 = 1;
/// The mempool discriminant of the same encoding.
pub(crate) const TX_CONTEXT_RAW_MEMPOOL: u32 = 0;

/// Byte budget for decoding a host-supplied account extended public key.
///
/// The upstream `key-wallet` xpub decoders do not implement
/// `DecodeUntrusted`, so every decode of persisted `account_xpub_bytes`
/// (ECDSA, BLS, EdDSA) runs under this explicit limit instead; a complete
/// xpub of any of the three kinds is under 200 bytes.
pub(crate) const ACCOUNT_XPUB_DECODE_LIMIT_BYTES: usize = 1024;

/// Versioned C projection of [`PersistenceCapabilities`].
///
/// `version` identifies the stable bit assignment. `reserved` must be ignored
/// and is zero in version 1. Unknown bits in `bits` must be preserved/ignored
/// by callers rather than treated as an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct PersistenceCapabilitiesFFI {
    pub version: u32,
    pub reserved: u32,
    pub bits: u64,
}

impl From<PersistenceCapabilities> for PersistenceCapabilitiesFFI {
    fn from(value: PersistenceCapabilities) -> Self {
        Self {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: value.bits(),
        }
    }
}

/// Stable version-1 C bit values. These mirror
/// [`PersistenceCapabilities`] and are append-only.
// Keep these as C-bindgen-friendly literals. Rust tests pin them to the
// shared `PersistenceCapabilities` values so neither projection can drift.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION: u32 = 1;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS: u64 = 1 << 0;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_INVITATIONS: u64 = 1 << 1;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_FUNDING_INDICES: u64 = 1 << 2;
/// Source-compatible alias for the original capability name.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ACCOUNT_ADDRESS_POOLS: u64 =
    PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_FUNDING_INDICES;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_SHIELDED_VIEWING_KEYS: u64 = 1 << 3;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PROVIDER_TRANSACTIONS: u64 = 1 << 4;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_UNSIGNED_TOKEN_STORAGE: u64 = 1 << 5;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_CONTACT_CRYPTO: u64 = 1 << 6;
/// Source-compatible alias for the original capability name.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DEFERRED_CONTACT_CRYPTO: u64 =
    PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_CONTACT_CRYPTO;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE: u64 = 1 << 7;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DPNS_NAME_STATES: u64 = 1 << 8;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS: u64 = 1 << 9;
/// Tracked (wallet-independent) masternodes are persisted AND restored
/// across restarts. Requires the extension trio
/// `on_persist_tracked_masternodes_fn` + `on_load_tracked_masternodes_fn`
/// + `on_load_tracked_masternodes_free_fn`, and the host declaring the bit.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_MASTERNODES: u64 = 1 << 10;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_CORE_SWEEP_REMOVAL: u64 = 1 << 11;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DASHPAY_PAYMENTS: u64 = 1 << 12;
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_OPERATION_IDS: u64 = 1 << 13;
/// The Orchard recipient of a shielded asset-lock funding survives store and
/// load with its row (so a resume after restart pays the confirmed recipient).
/// Attested when the host wires both `on_persist_asset_lock_shielded_recipient_fn`
/// and `on_load_asset_lock_shielded_recipient_fn` next to the legacy asset-lock
/// persist/load callbacks. Reported, never required: a host without the slots
/// loads such rows with no recipient and a resume accepts the caller's.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS: u64 = 1 << 14;
/// The private contact request sync's scan state (each identity's read
/// position and its private contacts' shielded addresses) is persisted AND
/// restored across restarts. Requires the extension slots
/// `on_persist_private_contact_scan_state_fn` +
/// `on_load_private_contact_scan_state_fn` +
/// `on_load_private_contact_scan_state_free_fn` +
/// `on_load_private_contact_scan_state_wallets_fn` +
/// `on_load_private_contact_scan_state_wallets_free_fn`, the wallet-list
/// restore callbacks, `on_persist_contacts_fn` (a read position vouches for
/// the contact requests read before it), and the host declaring the bit.
///
/// A host declaring it keeps a position record whose
/// `private_payments_unresolved` is set through the removal of its wallet
/// and any purge of that wallet's rows, until a record stored cleared for
/// the same wallet and owner replaces it, and lists that wallet's id from
/// `on_load_private_contact_scan_state_wallets_fn`. The marker stands for a
/// private payment that may still execute: the load hands such records
/// (those of a wallet it does not return, or of an identity it does not
/// restore) to the wallet as `ClientStartState::retained_private_contact_scan_states`,
/// and a wallet registered or loaded under the id holds the identity they
/// name. The
/// wallet keeps the state only together with
/// [`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS`]
/// (`PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART`), which
/// needs the declaration and the changeset begin and end callbacks: an
/// un-ignore stores the sender's removal and the read-position rewind it
/// brings in one changeset.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE: u64 = 1 << 15;
/// The identity an unbound identity top-up was built (or assigned) to pay
/// survives store and load with its row, so a resume after restart pays that
/// identity and refuses another. Attested when the host wires both
/// `on_persist_asset_lock_identity_recipient_fn` and
/// `on_load_asset_lock_identity_recipient_fn` next to the legacy asset-lock
/// persist/load callbacks and the wallet-list restore pair, and read back on
/// load only for a host that declares it. Required, together with
/// `ATOMIC_CHANGESETS` (the row and its recipient arrive in separate
/// callbacks, so only the changeset brackets keep a crash from committing one
/// without the other) and `ASSET_LOCK_FUNDING_INDICES` (the stored address
/// pool is the only record of the key a resume signs the top-up with): the
/// wallet builds no unbound top-up lock, and assigns no recipient, for a host
/// that does not declare all three.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS: u64 = 1 << 18;
/// The Platform addresses an external Platform-address funding was built to
/// pay survive store and load with its row, so after a restart the lock
/// still reads as built to pay those recipients, not as an owned top-up.
/// Attested when the host wires both
/// `on_persist_asset_lock_platform_address_recipients_fn` and
/// `on_load_asset_lock_platform_address_recipients_fn` next to the legacy
/// asset-lock persist callback, the wallet-list restore pair and the
/// begin/end pair, and also declares `ATOMIC_CHANGESETS`: the row and its
/// recipients arrive in separate callbacks, and only an atomic round commits
/// them as one unit. The wallet builds an external Platform-address funding
/// only for a host attested this bit with `ATOMIC_CHANGESETS`,
/// `ASSET_LOCK_FUNDING_INDICES`, `WALLET_RESTORE` and `TRACKED_ASSET_LOCKS`
/// (`EXTERNAL_PLATFORM_ADDRESS_FUNDING`), so a host allowed to fund one can
/// also restore it and record its completion. A host that
/// declares the bit must wire the loader: `load` refuses it otherwise, since
/// its recorded locks would come back without their payees. A host not
/// attested the bit is sent no recipients, and `load` refuses any it hands
/// back.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS: u64 =
    1 << 19;
/// Capacity of the buffer `on_load_asset_lock_platform_address_recipients_fn`
/// writes into: the largest record the wallet ever hands to
/// `on_persist_asset_lock_platform_address_recipients_fn`. A literal so
/// cbindgen emits it; pinned to the wallet's bound below.
pub const PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN: usize = 8192;
const _: () = assert!(
    PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN
        == platform_wallet::changeset::PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE
);

/// Locked outpoints (masternode collateral, and outpoints locked by hand)
/// are persisted AND restored. Requires the extension trio
/// `on_persist_wallet_changeset_outpoint_locks_fn` +
/// `on_load_wallet_locked_outpoints_fn` +
/// `on_load_wallet_locked_outpoints_free_fn`, the wallet list load pair
/// (`on_load_wallet_list_fn` + `on_load_wallet_list_free_fn`) that brings
/// the stored locks back, and the host declaring the bit.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_OUTPOINT_LOCKS: u64 = 1 << 16;

/// The wallet's own `P2pqkh` platform addresses are persisted AND restored
/// (`PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`). Requires the
/// extension trio `on_persist_p2pqkh_addresses_fn` +
/// `on_load_wallet_p2pqkh_addresses_fn` +
/// `on_load_wallet_p2pqkh_addresses_free_fn`, the wallet list load pair
/// (`on_load_wallet_list_fn` + `on_load_wallet_list_free_fn`) that brings
/// the stored addresses back, the callbacks that store a new wallet with
/// its first addresses in one round (`on_changeset_begin_fn` +
/// `on_changeset_end_fn`, `on_persist_wallet_metadata_fn`,
/// `on_persist_account_registrations_fn`), and the host declaring the bit
/// together with `ATOMIC_CHANGESETS`.
/// A host that declares it without all of these fails its wallet load.
///
/// A platform address reset reaches no callback (dashpay/platform#6640).
/// As it does for its `P2pkh` balance rows, the host clears the proven
/// state of these rows itself once the reset returns: balance, nonce and
/// height, keeping each row and its used marker.
///
/// Declaring it is what makes a wallet hold such addresses at all: it then
/// derives them when a wallet is registered, looks for what they hold in
/// every platform address sync, and counts it in the wallet's credits. A
/// host that does not declare it keeps the wallet as it was before these
/// addresses existed.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES: u64 = 1 << 17;

/// Signed transactions are stored before they are sent
/// (`PersistenceCapabilities::PENDING_BROADCASTS`). Requires the extension
/// trio `on_persist_wallet_changeset_pending_broadcasts_fn` +
/// `on_load_wallet_pending_broadcasts_fn` +
/// `on_load_wallet_pending_broadcasts_free_fn`,
/// `on_persist_wallet_changeset_fn`, the wallet list load pair
/// (`on_load_wallet_list_fn` + `on_load_wallet_list_free_fn`), the round pair
/// (`on_changeset_begin_fn` + `on_changeset_end_fn`), and the host declaring
/// the bit together with `ATOMIC_CHANGESETS` and `WALLET_RESTORE`. A payment of a
/// host without them that is killed during the send is forgotten, as before.
pub const PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_BROADCASTS: u64 = 1 << 20;

/// Version of [`PersistenceCallbacksExtension`]. The extension is deliberately
/// separate from [`PersistenceCallbacks`]: existing hosts pass the latter by
/// pointer without a size field, so growing it would make Rust read beyond an
/// older allocation.
pub const PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION: u32 = 1;

pub type PersistDpnsNameStatesFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    rows: *const DpnsNameStateFFI,
    rows_count: usize,
    removed_ptr: *const DpnsNameStateKeyFFI,
    removed_count: usize,
) -> i32;

/// One tracked (wallet-independent) masternode row crossing the
/// persistence boundary. PUBLIC material only: the snapshot document is
/// produced by `platform_wallet::masternode::snapshot_to_json` and hosts
/// store it opaquely.
#[repr(C)]
pub struct TrackedMasternodeFFI {
    /// proTxHash, 32 wire-order bytes.
    pub pro_tx_hash: [u8; 32],
    /// User label, or null.
    pub label: *const c_char,
    /// Unix seconds when the user tracked it.
    pub added_at: u64,
    /// Versioned snapshot JSON (never null).
    pub snapshot_json: *const c_char,
}

pub type PersistTrackedMasternodesFn = unsafe extern "C" fn(
    context: *mut c_void,
    network: *const c_char,
    rows: *const TrackedMasternodeFFI,
    rows_count: usize,
) -> i32;

pub type LoadTrackedMasternodesFn = unsafe extern "C" fn(
    context: *mut c_void,
    network: *const c_char,
    out_rows: *mut *const TrackedMasternodeFFI,
    out_count: *mut usize,
) -> i32;

pub type FreeTrackedMasternodesFn =
    unsafe extern "C" fn(context: *mut c_void, rows: *const TrackedMasternodeFFI, count: usize);

/// Carries a round's sweep batches — the removals of transactions a later,
/// final transaction provably beat to an input. Fired between the same
/// begin/end pair as the round's other per-kind callbacks, immediately
/// after `on_persist_wallet_changeset_fn`, so the additive half of the
/// round (including a wallet-relevant winner's own record) is already
/// staged when the removal decides which links point at a dead
/// transaction. Batches arrive in emission order and must be applied in
/// sequence; see [`SweepBatchFFI`]. A non-zero return fails the round like
/// any other per-kind callback — a deletion silently skipped would let
/// Rust clear the sweep while the dead row survives.
pub type PersistWalletChangesetSweepsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    sweeps: *const SweepBatchFFI,
    sweeps_count: usize,
) -> i32;

/// Carries the NUMERIC block height of the round's applied chainlock —
/// the same watermark whose bincode blob rides
/// `WalletChangeSetFFI::last_applied_chain_lock_bytes`, which is opaque to
/// a non-Rust host. The height is one half of the sweep-tombstone
/// collection boundary `min(chainlock_height, synced_height)` (see
/// [`SweepBatchFFI::winner_mined_height`]); without it a host either
/// cannot collect at all or has to guess from the synced height alone,
/// which is not finality. Fired inside the round's begin/end bracket,
/// after `on_persist_wallet_changeset_fn`, on every round whose changeset
/// carries a chainlock — including a re-application at a height already
/// stored, since Rust does not track what the host has. Monotonic-max
/// semantics at the host are what make that harmless: chain locks only
/// move forward, so store `max(stored, incoming)`. A non-zero
/// return fails the round like any other per-kind callback.
pub type PersistWalletChangesetChainLockHeightFn =
    unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, chain_lock_height: u32) -> i32;

/// Carries the engine's credit verdicts for the round — every `Received` /
/// `Change` output of the round's records that the engine did NOT credit
/// to the owning account, with the reason (see [`UtxoCreditVerdictFFI`]).
/// Fired inside the round's begin/end bracket, BEFORE
/// `on_persist_wallet_changeset_fn`, so a persister that derives its UTXO
/// rows from record roles can consult the verdicts while it applies the
/// round's `utxos_added` entries — after the changeset callback would be
/// too late, the row would already be staged as unspent. Fired only on
/// rounds that carry at least one verdict; a round where every output was
/// credited never fires it, so ignoring the slot is exactly today's
/// behaviour. A non-zero return fails the round like any other per-kind
/// callback: a verdict silently dropped leaves a phantom coin the store
/// hands back to the engine at the next load.
pub type PersistWalletChangesetUtxoVerdictsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    verdicts: *const UtxoCreditVerdictFFI,
    verdicts_count: usize,
) -> i32;

/// Persist one identity's optional balance freshness stamp in the same
/// transaction as its legacy identity row. A null stamp means no watermark.
pub type PersistIdentityBalanceBlockTimeFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    identity_id: *const u8,
    block_time: *const crate::types::BlockTime,
) -> i32;

/// Load the stamp without allocating a host-owned array. `out_found` separates
/// an absent legacy stamp from a valid all-zero block time.
pub type LoadIdentityBalanceBlockTimeFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    identity_id: *const u8,
    out_found: *mut bool,
    out_block_time: *mut crate::types::BlockTime,
) -> i32;

/// Carries the wallet's DashPay coreHeight backfill record
/// ([`DashPayBackfillRecord`](platform_wallet::changeset::DashPayBackfillRecord))
/// whenever a round writes one: the rescan sweep stores it on the same round
/// as the lowered `synced_height` it belongs with, so a host that stores
/// both has a record that vouches only for a cursor it also stored. Fired
/// inside the round's begin/end bracket, after the core changeset callback.
/// Every write is the whole record — `floor`, `rewound_from`, and every
/// covered contact — so the host replaces, never merges. A host without
/// the slot keeps today's behaviour: the backfill re-fires on every launch,
/// slow but never lossy (dashpay/platform#4302).
pub type PersistWalletDashPayBackfillFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    floor: u32,
    rewound_from: u32,
    covered: *const DashPayBackfillCoveredContactFFI,
    covered_count: usize,
) -> i32;

/// Associate an immutable 16-byte operation UUID with a 36-byte raw outpoint.
/// Runs after the legacy asset-lock upsert, inside the same atomic changeset.
/// All three byte pointers are readable for the duration of the callback.
pub type PersistAssetLockOperationIdFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    operation_id: *const u8,
) -> i32;

/// Read the optional UUID for a restored outpoint, including consumed rows.
/// `out_operation_id` points to 16 writable bytes. An unreadable or missing
/// asset-lock row must return an error, not a successful `out_found = false`.
pub type LoadAssetLockOperationIdFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_operation_id: *mut u8,
) -> i32;

/// Associate the immutable raw 43-byte Orchard recipient of a shielded asset-lock
/// funding with a 36-byte raw outpoint. Runs after the legacy asset-lock upsert
/// (and the UUID sidecar), inside the same atomic changeset. All three byte
/// pointers are readable for the duration of the callback.
pub type PersistAssetLockShieldedRecipientFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    recipient_raw_43: *const u8,
) -> i32;

/// Read the optional recipient for a restored outpoint, including consumed rows.
/// `out_recipient_raw_43` points to 43 writable bytes. An unreadable or missing
/// asset-lock row must return an error, not a successful `out_found = false`.
pub type LoadAssetLockShieldedRecipientFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_recipient_raw_43: *mut u8,
) -> i32;

/// Store a round's private contact request scan state for `wallet_id`
/// (see [`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE`]),
/// inside the round's begin/end bracket, after the contacts callback:
///
/// - `positions`: replace the identity's stored read position.
/// - `addresses`: replace the stored address for `(owner_id, contact_id)`.
/// - `removed_addresses`: delete the stored address for `(owner_id,
///   contact_id)` (`ContactRequestRemovalFFI::contact_id` names the contact).
/// - `cleared_identities`: 32-byte ids of identities the round removed from
///   the wallet. Delete each one's position and every address it owns, so
///   an identity added back later reads the store from its start.
///
/// Every pointer is null when its count is 0 and valid only for the
/// duration of the call. A host without the slot never has the state
/// written, and each launch reads the store from its start.
pub type PersistPrivateContactScanStateFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    positions: *const PrivateContactRequestsPositionFFI,
    positions_count: usize,
    addresses: *const PrivateShieldedAddressFFI,
    addresses_count: usize,
    removed_addresses: *const ContactRequestRemovalFFI,
    removed_addresses_count: usize,
    cleared_identities: *const [u8; 32],
    cleared_identities_count: usize,
) -> i32;

/// Return every stored private contact request read position and shielded
/// address for `wallet_id`. The host allocates both arrays and keeps them
/// valid until Rust hands them back through
/// [`FreePrivateContactScanStateFn`]; a null array with a zero count is an
/// empty one. An unreadable store must return an error, not empty arrays.
pub type LoadPrivateContactScanStateFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_positions: *mut *const PrivateContactRequestsPositionFFI,
    out_positions_count: *mut usize,
    out_addresses: *mut *const PrivateShieldedAddressFFI,
    out_addresses_count: *mut usize,
) -> i32;

/// Release the arrays a [`LoadPrivateContactScanStateFn`] returned.
pub type FreePrivateContactScanStateFn = unsafe extern "C" fn(
    context: *mut c_void,
    positions: *const PrivateContactRequestsPositionFFI,
    positions_count: usize,
    addresses: *const PrivateShieldedAddressFFI,
    addresses_count: usize,
);

/// Return the ids of every wallet the host keeps private contact request
/// scan state for, those of wallets it no longer holds included: a removed
/// wallet whose position records it kept marked (see
/// [`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE`]).
/// Rust reads each id the wallet-list load does not return through
/// [`LoadPrivateContactScanStateFn`]. The host allocates the array and keeps
/// it valid until Rust hands it back through
/// [`FreePrivateContactScanStateWalletsFn`]; a null array with a zero count is
/// an empty one. An unreadable store must return an error, not an empty
/// array.
pub type LoadPrivateContactScanStateWalletsFn = unsafe extern "C" fn(
    context: *mut c_void,
    out_wallet_ids: *mut *const [u8; 32],
    out_wallet_ids_count: *mut usize,
) -> i32;

/// Release the array a [`LoadPrivateContactScanStateWalletsFn`] returned.
pub type FreePrivateContactScanStateWalletsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_ids: *const [u8; 32],
    wallet_ids_count: usize,
);

/// Carries a round's changes to the wallet's locked outpoints (see
/// [`OutpointLockFFI`]): store a row per `locked` entry, keyed by
/// `(wallet_id, outpoint)`, and delete the row of every other entry. A lock
/// needs no coin behind it, so the row lives apart from the UTXO rows and
/// survives the coin being spent. Fired inside the round's begin/end bracket,
/// after the round's other core callbacks, only on rounds that carry a lock
/// change. A non-zero return fails the round like any other per-kind
/// callback.
pub type PersistWalletChangesetOutpointLocksFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    locks: *const OutpointLockFFI,
    locks_count: usize,
) -> i32;

/// Return every outpoint the host keeps locked for `wallet_id`, whether or
/// not it holds the coin. The host allocates the array and keeps it valid
/// until Rust hands it back through the matching free callback. Called once
/// per restored wallet during load.
pub type LoadWalletLockedOutpointsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_outpoints: *mut *const OutPointFFI,
    out_count: *mut usize,
) -> i32;

/// Release an array previously returned by a [`LoadWalletLockedOutpointsFn`].
pub type FreeWalletLockedOutpointsFn =
    unsafe extern "C" fn(context: *mut c_void, outpoints: *const OutPointFFI, count: usize);

/// Reset the stored address pools of the `count` accounts in `specs`: once
/// the round commits, each account's pool holds only the rows this round's
/// later pool callbacks write, and every other stored row of it is gone.
/// The account rows themselves stay. Each account is registered in the same
/// round, and an account registered again under another xpub derives other
/// addresses at the same pool indices. A host may write a row the round
/// carries again in place. Nothing the host deletes together with an address
/// row may stay attached to a dropped one (a coin, in a store that links
/// coins to their address row). Each spec names its account only: the xpub
/// pointer is null and its length zero. A host that keeps a highest-used
/// index per pool beside the rows resets it with them. Fired inside the
/// round's begin/end bracket, after the account registrations and before
/// the pool snapshots, only on rounds that carry a reset. An account with
/// no stored rows is not an error. A non-zero return fails the round like
/// any other per-kind callback.
///
/// The reset deletes, so it is asked only of a host whose rounds commit or
/// roll back whole: one that wires the begin/end pair and attests
/// [`PersistenceCapabilities::ATOMIC_CHANGESETS`]. Any other host could not
/// take the deletion back when a later callback of the round fails, and is
/// not asked.
pub type ResetAccountAddressPoolsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    specs: *const AccountSpecFFI,
    count: usize,
) -> i32;

/// Associate the immutable 32-byte identity id an unbound identity top-up pays
/// with a 36-byte raw outpoint. In a store round it runs after the legacy
/// asset-lock upsert (and the other sidecars), inside the same atomic
/// changeset. An assignment sends it in a round of its own, with no upsert of
/// the outpoint's row: the host applies it to the row it already stores and
/// must refuse it (non-zero, or by failing the round's commit) when it stores
/// no row for the outpoint, or the row is consumed and records no recipient,
/// and must not change anything else on the row: a standalone assignment
/// fills a missing recipient only on an existing, unconsumed row. Repeating
/// the identity a row already records succeeds and changes nothing, on a
/// consumed row too. (A store round's ordinary
/// upsert of a consumed row may still carry the recipient it already records.)
/// All three byte pointers are readable for the duration of the callback. A
/// host must refuse (non-zero) a different identity for an outpoint that
/// already records one.
pub type PersistAssetLockIdentityRecipientFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    identity_id_32: *const u8,
) -> i32;

/// Read the optional identity recipient for a restored outpoint.
/// `out_identity_id_32` points to 32 writable bytes. An unreadable or missing
/// asset-lock row must return an error, not a successful `out_found = false`.
pub type LoadAssetLockIdentityRecipientFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_identity_id_32: *mut u8,
) -> i32;

/// Associate the immutable Platform-address recipients of an external
/// Platform-address funding with a 36-byte raw outpoint. `recipients` is
/// `recipients_len` (1..=`PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN`)
/// opaque bytes the host stores as given and hands back on load; only the
/// wallet reads them (`platform_wallet_get_asset_lock_platform_address_recipients`
/// shows a tracked lock's recipients). Runs after the legacy asset-lock
/// upsert and the other sidecars, inside the same atomic changeset. Every
/// pointer is readable for the duration of the callback. A host holding
/// different bytes for the outpoint returns an error: the recipients never
/// change once stored.
pub type PersistAssetLockPlatformAddressRecipientsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    recipients: *const u8,
    recipients_len: usize,
) -> i32;

/// Read the optional Platform-address recipients for a restored outpoint,
/// including consumed rows. `out_recipients` points to `recipients_capacity`
/// (`PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN`) writable
/// bytes; the host copies the stored bytes there and their length to
/// `out_recipients_len`. An unreadable or missing asset-lock row must return
/// an error, not a successful `out_found = false`.
pub type LoadAssetLockPlatformAddressRecipientsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_recipients: *mut u8,
    recipients_capacity: usize,
    out_recipients_len: *mut usize,
) -> i32;

/// Follow a chain fork: take the blocks above `truncation->height` out of
/// what the host stores of `wallet_id`. The contract is the one of
/// [`PlatformWalletPersistence::store_chain_truncation`]. The host
///
/// 1. reads its rows and passes them to
///    [`platform_wallet_plan_chain_fork`](crate::chain_fork::platform_wallet_plan_chain_fork)
///    with `planner`, exactly once,
/// 2. writes the plan it gets back. A hold a sweep left goes when its winner
///    is removed or its coin becomes unspent; other holds stay. Where wallets
///    share a transaction's row, only this wallet's part goes, and
///    [`platform_wallet_shared_transaction_keeps_block`](crate::chain_fork::platform_wallet_shared_transaction_keeps_block)
///    says whether the row keeps its block for the others,
/// 3. gives a DashPay payment it stores for a removed transaction the status
///    of `platform_wallet_dashpay_payment_status_after_fork`,
/// 4. lowers the stored sync heights to `truncation->height`, never raising
///    one.
///
/// Rust takes what the host removed from the plan, so a host that returns 0
/// without having asked for one fails the round.
///
/// The call is alone between its begin and end callbacks, so the round is the
/// fork and nothing else. `truncation`, `planner` and the plan are valid until
/// it returns.
///
/// A non-zero return rolls the round back.
/// [`PLATFORM_WALLET_PERSIST_RC_TRANSIENT`] has the fork offered again every
/// second, with every later wallet event waiting for it, so a host returns it
/// only for a failure that can pass.
pub type PersistChainTruncationFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    truncation: *const ChainTruncationFFI,
    planner: *mut ChainForkPlannerFFI,
) -> i32;

/// Carries the transactions whose InstantSend lock the round brings, as raw
/// 32-byte txids. Fired inside the round's begin/end bracket, after
/// `on_persist_wallet_changeset_fn`, so the rows of the round are there, and
/// only when there is a lock.
///
/// A lock is a fact about the transaction beside its context: a mined one
/// keeps its block. The host remembers it, because a locked transaction whose
/// block a chain fork drops is mined again and stays
/// ([`ReplacedTransactionFFI::has_instant_lock`](crate::chain_fork::ReplacedTransactionFFI::has_instant_lock)).
/// A non-zero return fails the round.
pub type PersistWalletChangesetInstantLocksFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    txids: *const [u8; 32],
    txids_count: usize,
) -> i32;

/// Carries a round's `P2pqkh` platform addresses (see
/// [`P2pqkhAddressEntryFFI`]): newly derived addresses, new proven states,
/// or both. The host keeps one row per `(wallet_id, account_index,
/// key_class, key_type, address_index)` and applies each entry to it:
///
/// - the hash is written with a new row, and an entry whose hash differs
///   from the one stored at its slot fails the call (a non-zero return);
/// - `balance`, `nonce` and `as_of_height` replace what is stored only when
///   `has_funds` is set, otherwise the stored state stays;
/// - `used` only ever sets the stored marker.
///
/// Fired inside the round's begin/end bracket, after the `P2pkh` address
/// balances, only on rounds that carry such an address. A non-zero return
/// fails the round like any other per-kind callback. `entries` is valid
/// only until the callback returns: a host that stages the round copies
/// what it keeps.
pub type PersistP2pqkhAddressesFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const P2pqkhAddressEntryFFI,
    entries_count: usize,
) -> i32;

/// Return every `P2pqkh` address row the host stores for `wallet_id`, each
/// as it was stored. The host allocates the array and keeps it valid until
/// Rust hands it back through the matching free callback; a null array with
/// a zero count is an empty one, and is not handed to the free callback. An
/// unreadable store must return an error, not an empty array; a load that
/// returns an error releases what it allocated itself, and the free
/// callback is not called for it. Called once per restored wallet during
/// load.
pub type LoadWalletP2pqkhAddressesFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_entries: *mut *const P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) -> i32;

/// Release an array previously returned by a [`LoadWalletP2pqkhAddressesFn`].
pub type FreeWalletP2pqkhAddressesFn =
    unsafe extern "C" fn(context: *mut c_void, entries: *const P2pqkhAddressEntryFFI, count: usize);

/// Carries the wallet's Core balance in each account that holds its own
/// coins (see [`AccountBalanceChangeFFI`]), for the host's stored account
/// rows: the host sets each named row's stored balance to the values given.
/// Every value is the account's whole balance, not a delta, and a round
/// names every such account whether or not its balance moved, so a host
/// stores what it receives. A row the host does not store is skipped, not
/// an error. Fired inside the round's begin/end bracket, right after
/// `on_persist_wallet_changeset_fn`, so an account row that callback
/// upserts in the same round already exists; only on rounds that carry
/// balances. A host without the slot keeps its stored account balances at
/// zero; the live per-account read
/// (`platform_wallet_manager_get_account_balances`) does not depend on it.
/// A non-zero return fails the round like any other per-kind callback.
/// `balances` is valid only until the callback returns.
pub type PersistWalletChangesetAccountBalancesFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    balances: *const AccountBalanceChangeFFI,
    balances_count: usize,
) -> i32;

/// Carries one wallet's accounting rows (see [`TransactionAccountingFFI`]).
/// The host upserts each keyed by `(txid, wallet_id)`. Always fired inside a
/// begin/end round: right after `on_persist_wallet_changeset_fn`, so the
/// transaction rows the accounting belongs to already exist, when the round
/// has a record with accounting evidence; and in the load-time backfill's
/// own round, before [`PersistCoreHistoryAccountedFn`]. A non-zero return
/// fails the round like any other per-kind callback.
pub type PersistTransactionAccountingFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    rows: *const TransactionAccountingFFI,
    rows_count: usize,
) -> i32;

/// The load-time accounting backfill's read. Sets `*out_backfilled = true`
/// (and returns no rows) once [`PersistCoreHistoryAccountedFn`] has been
/// stored for this wallet. Otherwise returns the wallet's stored
/// transactions that have no accounting row for it; any subset is safe,
/// since Rust fetches the funding transactions it needs itself
/// (`on_get_core_tx_record_fn`, where a hit in any context is used and a
/// non-zero return fails the backfill) and a transaction left out only
/// stays without a row. A null array with a non-zero count is an error. The
/// host keeps the array valid until [`FreeCoreHistoryForAccountingFn`].
pub type LoadCoreHistoryForAccountingFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_backfilled: *mut bool,
    out_rows: *mut *const CoreHistoryTransactionFFI,
    out_count: *mut usize,
) -> i32;

/// Release an array returned by [`LoadCoreHistoryForAccountingFn`].
pub type FreeCoreHistoryForAccountingFn = unsafe extern "C" fn(
    context: *mut c_void,
    rows: *const CoreHistoryTransactionFFI,
    count: usize,
);

/// Record that this wallet's history backfill is complete, so the next
/// [`LoadCoreHistoryForAccountingFn`] reports it backfilled. Fired in the
/// backfill's round after its rows, and committed with them, only when every
/// transaction got its row. A round that had to leave a transaction
/// unaccounted (a wallet-signed input whose funding transaction is not
/// available yet) commits its rows without it, so the next load reads the
/// rest again.
pub type PersistCoreHistoryAccountedFn =
    unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8) -> i32;

/// Size- and version-tagged additive persistence callbacks.
///
/// `context` is the context in the accompanying [`PersistenceCallbacks`]
/// vtable and has the same lifetime. The extension owns no additional context,
/// so the legacy vtable's `release_fn` remains the single release hook.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PersistenceCallbacksExtension {
    /// Total bytes supplied by the caller, including this header. Rust reads a
    /// callback only when its complete field fits within this size.
    pub struct_size: usize,
    pub version: u32,
    pub reserved: u32,
    /// Declared INLINE rather than as `Option<PersistDpnsNameStatesFn>`,
    /// even though that alias exists and is ABI-identical: cbindgen does
    /// not expand a named fn-pointer alias inside `Option`, emitting an
    /// opaque `struct Option_PersistDpnsNameStatesFn` forward
    /// declaration and then using it by value — an incomplete type that
    /// makes the generated header unbuildable as a clang module. Every
    /// sibling callback on [`PersistenceCallbacks`] is inline for the
    /// same reason; keep new ones that way.
    pub on_persist_dpns_name_states_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            rows: *const DpnsNameStateFFI,
            rows_count: usize,
            removed_ptr: *const DpnsNameStateKeyFFI,
            removed_count: usize,
        ) -> i32,
    >,
    /// Replace the persisted tracked-masternode set for `network` with
    /// `rows` (whole-set write; the set is user-curated and small). The
    /// pointers are valid only for the duration of the callback. Wired
    /// together with the load + free pair below — the
    /// `TRACKED_MASTERNODES` capability is attested only when all three
    /// are present (and declared). Same additive size-gating as every
    /// extension field: older hosts with a smaller `struct_size` simply
    /// don't have it.
    pub on_persist_tracked_masternodes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            network: *const c_char,
            rows: *const TrackedMasternodeFFI,
            rows_count: usize,
        ) -> i32,
    >,
    /// Return the persisted tracked-masternode rows for `network`. The
    /// host allocates the array + strings and keeps them valid until Rust
    /// hands them back through `on_load_tracked_masternodes_free_fn`.
    pub on_load_tracked_masternodes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            network: *const c_char,
            out_rows: *mut *const TrackedMasternodeFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// Release an array previously returned by
    /// `on_load_tracked_masternodes_fn`.
    pub on_load_tracked_masternodes_free_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, rows: *const TrackedMasternodeFFI, count: usize),
    >,
    /// The round's sweep batches (see [`PersistWalletChangesetSweepsFn`]).
    /// Lives here rather than on [`WalletChangeSetFFI`] because that struct
    /// crosses by bare pointer with no size field: appending the batches
    /// there would let a newer callback dereference fields an older native
    /// producer never allocated. Appended under the same version — the
    /// version names the stable field ordering, and `struct_size` is what
    /// proves how much of it a given host actually supplied: Rust reads
    /// this slot only when the host's declared size covers it, so an older
    /// extension simply never has its sweeps read rather than being
    /// rejected outright (which a version bump would do, taking its DPNS
    /// callback down with it).
    pub on_persist_wallet_changeset_sweeps_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            sweeps: *const SweepBatchFFI,
            sweeps_count: usize,
        ) -> i32,
    >,
    /// The round's numeric chainlock height (see
    /// [`PersistWalletChangesetChainLockHeightFn`]). Appended under the
    /// same version for the same reason as the sweeps slot above:
    /// `struct_size` proves whether a host allocated it, and a host that
    /// did not simply never has it read. Purely additive — a host without
    /// it keeps working, it just cannot compute the tombstone-collection
    /// finality boundary and must hold its tombstones instead.
    pub on_persist_wallet_changeset_chain_lock_height_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            chain_lock_height: u32,
        ) -> i32,
    >,
    /// The round's credit verdicts (see
    /// [`PersistWalletChangesetUtxoVerdictsFn`]). Appended under the same
    /// version for the same reason as the two slots above: `struct_size`
    /// proves whether a host allocated it, and a host that did not simply
    /// never has it read — which is exactly today's behaviour, since a
    /// verdict only ever refines what the changeset callback would have
    /// written on its own.
    pub on_persist_wallet_changeset_utxo_verdicts_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            verdicts: *const UtxoCreditVerdictFFI,
            verdicts_count: usize,
        ) -> i32,
    >,
    /// Additive sidecar: a host without it keeps working, its balances just
    /// come back without their block time.
    pub on_persist_identity_balance_block_time_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            identity_id: *const u8,
            block_time: *const crate::types::BlockTime,
        ) -> i32,
    >,
    pub on_load_identity_balance_block_time_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            identity_id: *const u8,
            out_found: *mut bool,
            out_block_time: *mut crate::types::BlockTime,
        ) -> i32,
    >,
    /// The wallet's DashPay backfill record (see
    /// [`PersistWalletDashPayBackfillFn`]). Appended under the same version
    /// for the same reason as the slots above: `struct_size` proves whether
    /// a host allocated it, and a host that did not simply never has it read
    /// — which is exactly today's behaviour, a backfill that re-fires on
    /// every launch.
    pub on_persist_wallet_dashpay_backfill_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            floor: u32,
            rewound_from: u32,
            covered: *const DashPayBackfillCoveredContactFFI,
            covered_count: usize,
        ) -> i32,
    >,
    /// Additive sidecar: the unversioned `AssetLockEntryFFI` stride is frozen.
    /// Both slots plus the legacy persist/load callbacks are required before
    /// the host can attest `ASSET_LOCK_OPERATION_IDS`.
    pub on_persist_asset_lock_operation_id_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            operation_id: *const u8,
        ) -> i32,
    >,
    pub on_load_asset_lock_operation_id_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            out_found: *mut bool,
            out_operation_id: *mut u8,
        ) -> i32,
    >,
    /// Additive sidecar for the Orchard recipient a shielded funding was built
    /// to pay (see [`PersistAssetLockShieldedRecipientFn`]). Both slots plus
    /// the legacy persist/load callbacks are required before the host can
    /// attest `ASSET_LOCK_SHIELDED_RECIPIENTS`. A host without them is never
    /// handed a recipient and loads rows with none, as every host did before
    /// the slot existed.
    pub on_persist_asset_lock_shielded_recipient_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            recipient_raw_43: *const u8,
        ) -> i32,
    >,
    pub on_load_asset_lock_shielded_recipient_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            out_found: *mut bool,
            out_recipient_raw_43: *mut u8,
        ) -> i32,
    >,
    /// The private contact request scan state a round writes (see
    /// [`PersistPrivateContactScanStateFn`]). Appended under the same
    /// version for the same reason as the slots above. Wired together with
    /// the load + free pair and the wallet-list pair below:
    /// `PRIVATE_CONTACT_REQUEST_SCAN_STATE` is attested only when all five
    /// are present (and declared).
    #[allow(clippy::type_complexity)]
    pub on_persist_private_contact_scan_state_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            positions: *const PrivateContactRequestsPositionFFI,
            positions_count: usize,
            addresses: *const PrivateShieldedAddressFFI,
            addresses_count: usize,
            removed_addresses: *const ContactRequestRemovalFFI,
            removed_addresses_count: usize,
            cleared_identities: *const [u8; 32],
            cleared_identities_count: usize,
        ) -> i32,
    >,
    /// Return the stored scan state for a wallet (see
    /// [`LoadPrivateContactScanStateFn`]).
    pub on_load_private_contact_scan_state_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_positions: *mut *const PrivateContactRequestsPositionFFI,
            out_positions_count: *mut usize,
            out_addresses: *mut *const PrivateShieldedAddressFFI,
            out_addresses_count: *mut usize,
        ) -> i32,
    >,
    /// Release the arrays `on_load_private_contact_scan_state_fn` returned.
    pub on_load_private_contact_scan_state_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            positions: *const PrivateContactRequestsPositionFFI,
            positions_count: usize,
            addresses: *const PrivateShieldedAddressFFI,
            addresses_count: usize,
        ),
    >,
    /// The ids of every wallet the host keeps scan state for (see
    /// [`LoadPrivateContactScanStateWalletsFn`]). Appended under the same
    /// version; wired with the free slot below and the three slots above,
    /// `PRIVATE_CONTACT_REQUEST_SCAN_STATE` is attested only when all five
    /// are present (and declared).
    pub on_load_private_contact_scan_state_wallets_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_wallet_ids: *mut *const [u8; 32],
            out_wallet_ids_count: *mut usize,
        ) -> i32,
    >,
    /// Release the array `on_load_private_contact_scan_state_wallets_fn`
    /// returned.
    pub on_load_private_contact_scan_state_wallets_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_ids: *const [u8; 32],
            wallet_ids_count: usize,
        ),
    >,
    /// The round's outpoint lock changes (see
    /// [`PersistWalletChangesetOutpointLocksFn`]). Wired together with the
    /// load + free pair below: the `OUTPOINT_LOCKS` capability is attested
    /// only when all three are present (and declared). Appended under the
    /// same version as every slot above; a host whose `struct_size` stops
    /// before it keeps locks for the session only.
    pub on_persist_wallet_changeset_outpoint_locks_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            locks: *const OutpointLockFFI,
            locks_count: usize,
        ) -> i32,
    >,
    /// See [`LoadWalletLockedOutpointsFn`].
    pub on_load_wallet_locked_outpoints_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_outpoints: *mut *const OutPointFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// See [`FreeWalletLockedOutpointsFn`].
    pub on_load_wallet_locked_outpoints_free_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, outpoints: *const OutPointFFI, count: usize),
    >,
    /// See [`ResetAccountAddressPoolsFn`]. Appended under the same version as
    /// every slot above. A host whose `struct_size` stops before it, that
    /// leaves it null, or whose rounds are not atomic, is not asked to reset
    /// anything and keeps the stored rows of a rebuilt outbound DashPay
    /// account: the next launch then finds a pool the account does not
    /// derive and rebuilds the account, as every host did before the slot
    /// existed.
    pub on_reset_account_address_pools_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            specs: *const AccountSpecFFI,
            count: usize,
        ) -> i32,
    >,
    /// The round's `P2pqkh` platform addresses (see
    /// [`PersistP2pqkhAddressesFn`]). Wired together with the load + free
    /// pair below: the `PLATFORM_P2PQKH_ADDRESSES` capability is attested
    /// only when all three are present (and declared). Appended under the
    /// same version as every slot above; a wallet whose host's
    /// `struct_size` stops before it holds no such address.
    ///
    /// `entries` is valid only until the callback returns: a host that
    /// stages the round copies what it keeps.
    pub on_persist_p2pqkh_addresses_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const P2pqkhAddressEntryFFI,
            entries_count: usize,
        ) -> i32,
    >,
    /// Every `P2pqkh` platform address stored for one wallet (see
    /// [`LoadWalletP2pqkhAddressesFn`]), called once per restored wallet.
    /// The host allocates the array and gets it back through the free slot
    /// below, except in two cases: a null array with a zero count is the
    /// empty answer and is not handed to the free slot, and a load that
    /// returns an error releases what it allocated itself. An unreadable
    /// store returns an error, not an empty array.
    pub on_load_wallet_p2pqkh_addresses_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_entries: *mut *const P2pqkhAddressEntryFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// Releases the non-null array a successful load returned (see
    /// [`FreeWalletP2pqkhAddressesFn`]), with the pointer and count the
    /// load gave.
    pub on_load_wallet_p2pqkh_addresses_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const P2pqkhAddressEntryFFI,
            count: usize,
        ),
    >,
    /// Additive sidecar for the identity an unbound identity top-up pays (see
    /// [`PersistAssetLockIdentityRecipientFn`]). Appended under the same
    /// version for the same reason as the slots above. Both slots, the legacy
    /// asset-lock persist callback and the wallet-list restore pair are
    /// required before the host can attest `ASSET_LOCK_IDENTITY_RECIPIENTS`.
    pub on_persist_asset_lock_identity_recipient_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            identity_id_32: *const u8,
        ) -> i32,
    >,
    pub on_load_asset_lock_identity_recipient_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            out_found: *mut bool,
            out_identity_id_32: *mut u8,
        ) -> i32,
    >,
    /// The round's account balances (see
    /// [`PersistWalletChangesetAccountBalancesFn`]). Appended under the same
    /// version for the same reason as the slots above: `struct_size` proves
    /// whether a host allocated it, and a host that did not simply never has
    /// it read and keeps its stored account balances at zero. No capability
    /// gates it: the balances are display data the wallet never reads back.
    pub on_persist_wallet_changeset_account_balances_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            balances: *const AccountBalanceChangeFFI,
            balances_count: usize,
        ) -> i32,
    >,
    /// Per-wallet transaction accounting (see
    /// [`PersistTransactionAccountingFn`]). Additive like the slots above: a
    /// host without it keeps reading `TransactionRecordFFI`'s own values.
    pub on_persist_transaction_accounting_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            rows: *const TransactionAccountingFFI,
            rows_count: usize,
        ) -> i32,
    >,
    /// Stored history for the load-time accounting backfill (see
    /// [`LoadCoreHistoryForAccountingFn`]). Read only together with the free
    /// slot below, the persist slot above and the completion slot.
    pub on_load_core_history_for_accounting_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_backfilled: *mut bool,
            out_rows: *mut *const CoreHistoryTransactionFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    pub on_load_core_history_for_accounting_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            rows: *const CoreHistoryTransactionFFI,
            count: usize,
        ),
    >,
    /// Backfill completion marker (see [`PersistCoreHistoryAccountedFn`]).
    /// The backfill runs only when all four accounting slots and the
    /// changeset begin/end pair are present.
    pub on_persist_core_history_accounted_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8) -> i32>,
    /// Additive sidecar for the Platform addresses an external
    /// Platform-address funding pays (see
    /// [`PersistAssetLockPlatformAddressRecipientsFn`]). Appended under the
    /// same version for the same reason as the slots above. Both slots, the
    /// legacy asset-lock persist callback, the wallet-list restore pair, the
    /// begin/end pair and a declared `ATOMIC_CHANGESETS` are required before
    /// the host can attest `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`.
    pub on_persist_asset_lock_platform_address_recipients_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            recipients: *const u8,
            recipients_len: usize,
        ) -> i32,
    >,
    pub on_load_asset_lock_platform_address_recipients_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_point: *const u8,
            out_found: *mut bool,
            out_recipients: *mut u8,
            recipients_capacity: usize,
            out_recipients_len: *mut usize,
        ) -> i32,
    >,
    /// Follow a chain fork (see [`PersistChainTruncationFn`]). Appended under
    /// the same version as every slot above. The host follows forks only with
    /// the begin/end pair and a declared `ATOMIC_CHANGESETS`: without them, or
    /// with a `struct_size` that stops before the slot, it is never called and
    /// the host keeps the replaced blocks until a rescan.
    pub on_persist_chain_truncation_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            truncation: *const ChainTruncationFFI,
            planner: *mut ChainForkPlannerFFI,
        ) -> i32,
    >,
    /// The round's InstantSend locks (see
    /// [`PersistWalletChangesetInstantLocksFn`]). Appended under the same
    /// version as every slot above. A host without it learns of a lock only
    /// from an unconfirmed record.
    pub on_persist_wallet_changeset_instant_locks_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            txids: *const [u8; 32],
            txids_count: usize,
        ) -> i32,
    >,
    /// The round's transactions stored before they are sent (see
    /// [`PersistWalletChangesetPendingBroadcastsFn`]). Wired together with the
    /// load + free pair below: the `PENDING_BROADCASTS` capability is attested
    /// only when all three are present (and declared). Appended under the same
    /// version as every slot above; a host whose `struct_size` stops before it
    /// is never given such a row, and its wallet sends as before.
    pub on_persist_wallet_changeset_pending_broadcasts_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            rows: *const PendingBroadcastFFI,
            rows_count: usize,
        ) -> i32,
    >,
    /// See [`LoadWalletPendingBroadcastsFn`].
    pub on_load_wallet_pending_broadcasts_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_rows: *mut *const PendingBroadcastFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// See [`FreeWalletPendingBroadcastsFn`].
    pub on_load_wallet_pending_broadcasts_free_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, rows: *const PendingBroadcastFFI, count: usize),
    >,
}

impl Default for PersistenceCallbacksExtension {
    fn default() -> Self {
        Self {
            struct_size: std::mem::size_of::<Self>(),
            version: PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_persist_dpns_name_states_fn: None,
            on_persist_tracked_masternodes_fn: None,
            on_load_tracked_masternodes_fn: None,
            on_load_tracked_masternodes_free_fn: None,
            on_persist_wallet_changeset_sweeps_fn: None,
            on_persist_wallet_changeset_chain_lock_height_fn: None,
            on_persist_wallet_changeset_utxo_verdicts_fn: None,
            on_persist_identity_balance_block_time_fn: None,
            on_load_identity_balance_block_time_fn: None,
            on_persist_wallet_dashpay_backfill_fn: None,
            on_persist_asset_lock_operation_id_fn: None,
            on_load_asset_lock_operation_id_fn: None,
            on_persist_asset_lock_shielded_recipient_fn: None,
            on_load_asset_lock_shielded_recipient_fn: None,
            on_persist_private_contact_scan_state_fn: None,
            on_load_private_contact_scan_state_fn: None,
            on_load_private_contact_scan_state_free_fn: None,
            on_load_private_contact_scan_state_wallets_fn: None,
            on_load_private_contact_scan_state_wallets_free_fn: None,
            on_persist_wallet_changeset_outpoint_locks_fn: None,
            on_load_wallet_locked_outpoints_fn: None,
            on_load_wallet_locked_outpoints_free_fn: None,
            on_reset_account_address_pools_fn: None,
            on_persist_p2pqkh_addresses_fn: None,
            on_load_wallet_p2pqkh_addresses_fn: None,
            on_load_wallet_p2pqkh_addresses_free_fn: None,
            on_persist_asset_lock_identity_recipient_fn: None,
            on_load_asset_lock_identity_recipient_fn: None,
            on_persist_wallet_changeset_account_balances_fn: None,
            on_persist_transaction_accounting_fn: None,
            on_load_core_history_for_accounting_fn: None,
            on_load_core_history_for_accounting_free_fn: None,
            on_persist_core_history_accounted_fn: None,
            on_persist_asset_lock_platform_address_recipients_fn: None,
            on_load_asset_lock_platform_address_recipients_fn: None,
            on_persist_chain_truncation_fn: None,
            on_persist_wallet_changeset_instant_locks_fn: None,
            on_persist_wallet_changeset_pending_broadcasts_fn: None,
            on_load_wallet_pending_broadcasts_fn: None,
            on_load_wallet_pending_broadcasts_free_fn: None,
        }
    }
}

/// The additive (extension-negotiated) callbacks in Rust-side form, read
/// out of a size-gated [`PersistenceCallbacksExtension`] by the manager
/// create path.
#[derive(Clone, Copy, Default)]
pub struct PersistenceExtensionCallbacks {
    pub dpns_name_states: Option<PersistDpnsNameStatesFn>,
    pub persist_tracked_masternodes: Option<PersistTrackedMasternodesFn>,
    pub load_tracked_masternodes: Option<LoadTrackedMasternodesFn>,
    pub load_tracked_masternodes_free: Option<FreeTrackedMasternodesFn>,
    pub wallet_changeset_sweeps: Option<PersistWalletChangesetSweepsFn>,
    pub wallet_changeset_chain_lock_height: Option<PersistWalletChangesetChainLockHeightFn>,
    pub wallet_changeset_utxo_verdicts: Option<PersistWalletChangesetUtxoVerdictsFn>,
    pub persist_identity_balance_block_time: Option<PersistIdentityBalanceBlockTimeFn>,
    pub load_identity_balance_block_time: Option<LoadIdentityBalanceBlockTimeFn>,
    pub wallet_dashpay_backfill: Option<PersistWalletDashPayBackfillFn>,
    pub persist_asset_lock_operation_id: Option<PersistAssetLockOperationIdFn>,
    pub load_asset_lock_operation_id: Option<LoadAssetLockOperationIdFn>,
    pub persist_asset_lock_shielded_recipient: Option<PersistAssetLockShieldedRecipientFn>,
    pub load_asset_lock_shielded_recipient: Option<LoadAssetLockShieldedRecipientFn>,
    pub persist_private_contact_scan_state: Option<PersistPrivateContactScanStateFn>,
    pub load_private_contact_scan_state: Option<LoadPrivateContactScanStateFn>,
    pub load_private_contact_scan_state_free: Option<FreePrivateContactScanStateFn>,
    pub load_private_contact_scan_state_wallets: Option<LoadPrivateContactScanStateWalletsFn>,
    pub load_private_contact_scan_state_wallets_free: Option<FreePrivateContactScanStateWalletsFn>,
    pub wallet_changeset_outpoint_locks: Option<PersistWalletChangesetOutpointLocksFn>,
    pub load_wallet_locked_outpoints: Option<LoadWalletLockedOutpointsFn>,
    pub load_wallet_locked_outpoints_free: Option<FreeWalletLockedOutpointsFn>,
    pub reset_account_address_pools: Option<ResetAccountAddressPoolsFn>,
    pub persist_p2pqkh_addresses: Option<PersistP2pqkhAddressesFn>,
    pub load_wallet_p2pqkh_addresses: Option<LoadWalletP2pqkhAddressesFn>,
    pub load_wallet_p2pqkh_addresses_free: Option<FreeWalletP2pqkhAddressesFn>,
    pub persist_asset_lock_identity_recipient: Option<PersistAssetLockIdentityRecipientFn>,
    pub load_asset_lock_identity_recipient: Option<LoadAssetLockIdentityRecipientFn>,
    pub wallet_changeset_account_balances: Option<PersistWalletChangesetAccountBalancesFn>,
    pub persist_transaction_accounting: Option<PersistTransactionAccountingFn>,
    pub load_core_history_for_accounting: Option<LoadCoreHistoryForAccountingFn>,
    pub load_core_history_for_accounting_free: Option<FreeCoreHistoryForAccountingFn>,
    pub persist_core_history_accounted: Option<PersistCoreHistoryAccountedFn>,
    pub persist_asset_lock_platform_address_recipients:
        Option<PersistAssetLockPlatformAddressRecipientsFn>,
    pub load_asset_lock_platform_address_recipients:
        Option<LoadAssetLockPlatformAddressRecipientsFn>,
    pub persist_chain_truncation: Option<PersistChainTruncationFn>,
    pub wallet_changeset_instant_locks: Option<PersistWalletChangesetInstantLocksFn>,
    pub wallet_changeset_pending_broadcasts: Option<PersistWalletChangesetPendingBroadcastsFn>,
    pub load_wallet_pending_broadcasts: Option<LoadWalletPendingBroadcastsFn>,
    pub load_wallet_pending_broadcasts_free: Option<FreeWalletPendingBroadcastsFn>,
}

/// Return value by which a persistence callback reports a **retryable**
/// failure after which nothing was applied (the host's own `SQLITE_BUSY` /
/// `SQLITE_FULL` class). An I/O error while committing is not one: a restart
/// may still find what was being saved.
///
/// The host holds the storage handle and is the only party that can see the
/// native status code, so this is the only channel through which a retry
/// classification reaches Rust. Surfaces to the caller as
/// [`PersistenceErrorKind::Transient`]; see [`PersistenceCallbacks`] for who
/// issues the write again.
///
/// Hosts use their binding's named constant rather than the literal:
/// `NativePersistenceBridge.PERSIST_RC_TRANSIENT` (Kotlin),
/// `PlatformWalletPersistRC.transient` (Swift).
pub const PLATFORM_WALLET_PERSIST_RC_TRANSIENT: i32 = -2;

/// Return value by which a persistence callback reports a constraint /
/// foreign-key / integrity violation, surfacing as
/// [`PersistenceErrorKind::Constraint`] — "the data is wrong", as opposed to
/// "the storage engine is unhappy". Not retryable.
///
/// Named on the host side as `NativePersistenceBridge.PERSIST_RC_CONSTRAINT`
/// (Kotlin) and `PlatformWalletPersistRC.constraint` (Swift).
pub const PLATFORM_WALLET_PERSIST_RC_CONSTRAINT: i32 = -3;

/// Classify a non-zero persistence-callback return value.
///
/// Only the two documented sentinels carry a classification; every other
/// non-zero value keeps the conservative [`PersistenceErrorKind::Fatal`]
/// reading, so hosts written against the plain `0` / non-zero contract
/// behave exactly as before.
fn persist_rc_kind(rc: i32) -> PersistenceErrorKind {
    match rc {
        PLATFORM_WALLET_PERSIST_RC_TRANSIENT => PersistenceErrorKind::Transient,
        PLATFORM_WALLET_PERSIST_RC_CONSTRAINT => PersistenceErrorKind::Constraint,
        _ => PersistenceErrorKind::Fatal,
    }
}

/// Build the error for a non-zero return from a **single-call** callback (a
/// load, a standalone persist), carrying the host's classification of
/// `rc`. Round callbacks instead accumulate into [`RoundOutcome`], which
/// classifies once for the whole round.
fn persist_callback_error(rc: i32, message: impl Into<String>) -> PersistenceError {
    PersistenceError::backend_with_kind(persist_rc_kind(rc), message.into())
}

/// The verdict of one `store` round's callbacks: fails if any callback failed,
/// reporting the MOST SEVERE kind any returned
/// (`Fatal` > `Constraint` > `Transient`) so one host-declared transient can
/// never mask a fatal sibling.
#[derive(Default)]
struct RoundOutcome {
    worst: Option<PersistenceErrorKind>,
}

impl RoundOutcome {
    /// Record a non-zero return `rc` from a round callback.
    fn record(&mut self, rc: i32) {
        self.escalate(persist_rc_kind(rc));
    }

    /// Record a failure that can never be transient: a Rust-side encoding
    /// failure (the same changeset will not encode later), or a rollback the
    /// host could not complete.
    fn record_fatal(&mut self) {
        self.escalate(PersistenceErrorKind::Fatal);
    }

    /// `PersistenceErrorKind` declares its variants in ascending severity and
    /// derives `Ord` accordingly, so the ranking lives on the type.
    fn escalate(&mut self, kind: PersistenceErrorKind) {
        if self.worst.is_none_or(|worst| kind > worst) {
            self.worst = Some(kind);
        }
    }

    /// `true` while every callback so far has succeeded — what
    /// `on_changeset_end_fn` receives as its `success` argument.
    fn is_success(&self) -> bool {
        self.worst.is_none()
    }

    /// The kind to report for the round, or `None` if it succeeded.
    fn failure_kind(&self) -> Option<PersistenceErrorKind> {
        self.worst
    }
}

/// C callback vtable for wallet persistence.
///
/// A general-purpose notification (`on_store_fn`) plus
/// typed callbacks that send incremental data across FFI for the caller
/// to persist in their preferred storage backend.
///
/// # Reentrancy contract (required of every callback)
///
/// A persistence callback runs **synchronously on the native thread that
/// polls the wallet operation**, which is frequently a wallet-manager task
/// **holding the manager's write lock**. That thread is not always the one
/// that called the export: it may be a runtime worker, or the
/// `pw-ffi-bigstack` thread an export runs its work on while its caller
/// stays blocked (wallet create, persistor load, shielded configure and
/// bind, wallet startup). So the callback context must be usable from any
/// native thread, and a callback must not dispatch synchronously to the
/// thread blocked in the export.
///
/// The manager's write lock is non-reentrant. Therefore a callback MUST NOT
/// call back into any wallet-manager / platform-wallet FFI (`dash_sdk_*` /
/// `platform_wallet_*` and friends), directly or indirectly — doing so
/// deadlocks. Write the changeset to your storage backend and return; do not
/// query live wallet state to enrich a row, and do not synchronously drive an
/// observer/UI reaction that re-enters native on the same thread. (A UI layer
/// reacting to the committed rows on a *later* turn — SwiftUI `@Query`, a Room
/// `Flow` collector on an async dispatcher — is fine: it runs after the
/// callback returns and the lock is released.) Keep the work bounded; the call
/// blocks every other wallet accessor while it runs. Mirrors the Rust-side
/// `PlatformWalletPersistence::store` reentrancy contract.
///
/// # Reporting a failure's retry classification
///
/// Every callback below returns `0` for success and non-zero for failure.
/// A plain non-zero value means "failed, do not retry" — the conservative
/// reading Rust has always applied, so a host written against the original
/// contract needs no change.
///
/// A host that can classify its own failure (it holds the storage handle and
/// sees the native status code) may instead return one of two sentinels,
/// which reach the Rust caller as a typed retry classification:
///
/// * [`PLATFORM_WALLET_PERSIST_RC_TRANSIENT`] — a retryable failure after
///   which **nothing was applied** (`SQLITE_BUSY` and friends).
/// * [`PLATFORM_WALLET_PERSIST_RC_CONSTRAINT`] — a constraint / integrity
///   violation: the data is wrong, and retrying it unchanged will not help.
///
/// A failed read or operation is never retried in-crate; the caller decides. A
/// round refused as transient whose change the wallet already holds in memory is
/// delivered again before that wallet's next round. Manager
/// hydration and wallet registration run synchronous loads on the blocking
/// pool. Direct trait reads run inline.
///
/// ## What a transient verdict promises, and who must honour it
///
/// A caller acting on "transient" re-issues the WHOLE changeset, and changeset
/// vectors merge by appending — so the verdict is only meaningful when the
/// failed round left nothing applied. That is exactly what
/// `ATOMIC_CHANGESETS` attests and what [`Self::on_changeset_end_fn`] with
/// `success = false` exists to drive, so a `store` round reports a transient
/// failure ONLY when both round brackets are wired AND the host declared
/// `ATOMIC_CHANGESETS`; otherwise Rust downgrades it to fatal, because a
/// partially applied round re-sent in full duplicates rows rather than
/// replacing them. **A host that does not roll a failed round back must not
/// return the transient sentinel from a round callback.** Single-call
/// callbacks (loads, the changeset-begin abort) have no such
/// precondition: each is one operation that either happened or did not.
///
/// ## Which slots can carry a sentinel at all
///
/// Only slots that return `i32`. A binding whose load slots hand back holder
/// objects rather than a status code — the Kotlin bridge — has nowhere to put
/// one, so every load failure there, thrown exceptions included, reaches Rust
/// as fatal and unclassified. `on_get_core_tx_record_fn` is a further
/// exception in this vtable: see its own doc.
#[repr(C)]
#[allow(clippy::type_complexity)]
pub struct PersistenceCallbacks {
    /// Opaque context pointer passed to all callbacks.
    pub context: *mut c_void,
    /// Fired once at the top of every [`FFIPersister::store`] call,
    /// before any per-kind sub-callback runs. Clients use this as a
    /// hook to open a transaction / begin a batch / snapshot context
    /// state; paired with `on_changeset_end_fn`. A non-zero result
    /// aborts the round before any per-kind callback runs.
    pub on_changeset_begin_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8) -> i32>,
    /// Fired once at the bottom of every [`FFIPersister::store`]
    /// call, after every per-kind sub-callback has run. `success`
    /// is `true` iff every per-kind callback returned 0; `false`
    /// otherwise. Clients use this to commit the round's
    /// accumulated writes (success → flush / save) or roll them
    /// back (failure → discard), making each Rust `store()` a
    /// single atomic transaction from the client's point of view.
    ///
    /// Returns 0 on success. A **non-zero** return means the commit
    /// itself failed (e.g. the atomic `save()` threw and the staged
    /// writes were rolled back); `store()` then returns `Err` so the
    /// caller does not advance state against data that never reached
    /// durable storage. Failing while `success` was `false` reports a
    /// failed ROLLBACK instead, leaving the round's disposition unknown:
    /// `store()` then reports fatal whatever this returns, because a
    /// changeset that may be half-applied must never be re-issued.
    pub on_changeset_end_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, success: bool) -> i32,
    >,
    /// Legacy notification fired after `on_changeset_end_fn` and the in-memory
    /// pending merge. When an end callback committed the round, this return is
    /// advisory because the durable write cannot be rolled back. Without that
    /// atomic boundary, a non-zero value retains the legacy `store()` error
    /// contract.
    pub on_store_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8) -> i32>,
    /// Never called: a round is committed by the time its `store` returns, so
    /// there is nothing to flush. The slot keeps the table's layout.
    pub on_flush_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8) -> i32>,
    /// Called with incremental address balance updates. The entries array
    /// contains only addresses whose balance changed. The pointer is valid
    /// only for the duration of the callback.
    pub on_persist_address_balances_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const AddressBalanceEntryFFI,
            count: usize,
        ) -> i32,
    >,
    /// Called with core wallet changeset (accounts, transactions, UTXOs,
    /// chain state, balance deltas). The pointer is valid only for the
    /// duration of the callback.
    pub on_persist_wallet_changeset_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            changeset: *const WalletChangeSetFFI,
        ) -> i32,
    >,
    /// Called with the wallet's updated sync state after each sync round.
    /// Allows the caller to persist the watermark so incremental
    /// sync resumes from this point on next app launch. The watermark is
    /// the wallet's own: store it per wallet and as given, zeros
    /// included, which make the next pass scan every address again.
    pub on_persist_sync_state_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            sync_height: u64,
            sync_timestamp: u64,
            last_known_recent_block: u64,
        ) -> i32,
    >,
    /// Called once per registration round with the array of accounts
    /// being persisted. Each entry is the same flat
    /// [`AccountSpecFFI`] shape the load callback returns, so the
    /// receiver matches by `(type_tag, index, registration_index,
    /// key_class, user_identity_id, friend_identity_id, standard_tag)`
    /// and writes one row per spec. The pointer + every nested
    /// `account_xpub_bytes` buffer are Rust-owned and live for the
    /// callback window only — Swift must copy the bytes before the
    /// call returns.
    ///
    /// Returns 0 on success. A non-zero return flips the round's
    /// `success` flag to `false` so [`Self::on_changeset_end_fn`]
    /// receives the rollback signal.
    pub on_persist_account_registrations_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            specs: *const AccountSpecFFI,
            count: usize,
        ) -> i32,
    >,
    /// Invoked on [`FFIPersister::load`] to pull the persisted wallet
    /// list back into Rust for external-signable reconstruction.
    /// (The function name still reads "watch-only" in older docs; the
    /// reconstructed `Wallet` is built via
    /// `Wallet::new_external_signable` so the signer surface routes
    /// back to the host's keychain.)
    ///
    /// Implementations must set `*out_entries` to a Swift-allocated
    /// array of `WalletRestoreEntryFFI` and `*out_count` to the
    /// length. The allocation is freed by the caller via
    /// `on_load_wallet_list_free_fn` once Rust has consumed it.
    /// Returns 0 on success, non-zero on failure; on failure Rust
    /// does not call the free callback.
    pub on_load_wallet_list_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const WalletRestoreEntryFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// Paired free callback for `on_load_wallet_list_fn`. See
    /// [`LoadWalletListFreeFn`] for the allocation / lifetime contract.
    pub on_load_wallet_list_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const WalletRestoreEntryFFI,
            count: usize,
        ),
    >,
    /// Called once per registration round with the wallet's
    /// network tag, network-independent group id + birth height.
    /// `network` uses the same discriminant as
    /// `WalletRestoreEntryFFI.network` (0 = Mainnet, 1 = Testnet,
    /// 2 = Devnet, 3 = Regtest). `wallet_group_id` points to 32
    /// readable bytes (same shape as `wallet_id`) — the
    /// NETWORK-INDEPENDENT id shared by every network's wallet derived
    /// from the same seed, so a consumer can group a seed's
    /// sibling-network rows by it (the per-network `wallet_id` differs
    /// per network for the same seed). For watch-only /
    /// external-signable wallets it equals `wallet_id` (a group of
    /// one). `birth_height` is the best estimate of the block at which
    /// the wallet started; zero means "scan from genesis / unknown".
    ///
    /// Returns 0 on success. A non-zero return flips the round's
    /// `success` flag to `false` so [`Self::on_changeset_end_fn`]
    /// receives the rollback signal.
    pub on_persist_wallet_metadata_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            network: FFINetwork,
            wallet_group_id: *const u8,
            birth_height: u32,
        ) -> i32,
    >,
    /// Called once per registration round with the array of address
    /// pool snapshots. Each [`AccountAddressPoolFFI`] entry carries
    /// the owning account spec (matched against the
    /// [`Self::on_persist_account_registrations_fn`] entry that wrote
    /// the row), the pool-type discriminant, and a contiguous slice
    /// of [`CoreAddressEntryFFI`] rows for the pool. All pointers
    /// (the entry array, every nested address slice, every nested
    /// c-string) are Rust-owned and valid only for the callback
    /// window — Swift must copy strings before returning.
    ///
    /// Returns 0 on success. A non-zero return flips the round's
    /// `success` flag to `false` so [`Self::on_changeset_end_fn`]
    /// receives the rollback signal.
    pub on_persist_account_address_pools_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            pools: *const AccountAddressPoolFFI,
            count: usize,
        ) -> i32,
    >,
    /// Called with an `IdentityChangeSet` slice — scalar-only
    /// identity upserts (id / balance / revision / status /
    /// wallet_id / identity_index) and identity-id removals. Swift
    /// handlers map upserts onto `PersistentIdentity` rows and
    /// removals onto tombstones.
    pub on_persist_identities_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const IdentityEntryFFI,
            upserts_count: usize,
            removed_ptr: *const [u8; 32],
            removed_count: usize,
        ) -> i32,
    >,
    /// Called with an `IdentityKeysChangeSet` slice — per-key
    /// upserts (public key + optional private-key material) and
    /// `(identity_id, key_id)` removals. Swift handlers map upserts
    /// onto `PersistentPublicKey` rows and removals onto row deletes.
    pub on_persist_identity_keys_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const IdentityKeyEntryFFI,
            upserts_count: usize,
            removed_ptr: *const IdentityKeyRemovalFFI,
            removed_count: usize,
        ) -> i32,
    >,
    /// Called with a `TokenBalanceChangeSet` slice — `(identity_id,
    /// token_id) -> balance` upserts and `(identity_id, token_id)`
    /// tombstones. Swift maps upserts onto `PersistentTokenBalance`
    /// rows keyed by `(tokenId, identityId)` and removes rows for
    /// every tombstone. The watch list itself is no longer
    /// changeset-replicated — it lives in the
    /// [`platform_wallet::IdentitySyncManager`] in-memory cache and
    /// is rehydrated from the SwiftData `PersistentTokenBalance`
    /// rows on app start.
    pub on_persist_token_balances_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const TokenBalanceUpsertFFI,
            upserts_count: usize,
            removed_ptr: *const TokenBalanceRemovalFFI,
            removed_count: usize,
        ) -> i32,
    >,
    /// Called with a flat `ContactChangeSet` projection — sent /
    /// incoming / established contact requests in `upserts`, parallel
    /// sent / incoming removal tombstone arrays, plus an `ignored`
    /// per-sender ignore-delta array keyed `(owner, sender)` (each row's
    /// `is_ignored` bit says persist vs delete — ignore vs un-ignore).
    ///
    /// `ContactChangeSet` is a top-level (not per-identity)
    /// changeset, but the callback is still wallet-scoped via
    /// `wallet_id` so the Swift handler can resolve the network for
    /// the rows it persists.
    ///
    /// The `established` map is projected as **two** rows per entry
    /// (one with `is_outgoing == true`, one with `is_outgoing ==
    /// false`) covering the underlying outgoing+incoming
    /// `ContactRequest` pair on `EstablishedContact`. The auto-
    /// establishment contract on the Rust side drops any matching
    /// pending entries when the contact is established (no separate
    /// tombstone is emitted), so the Swift unique constraint upserts
    /// these rows in place over any prior pending row for the same
    /// `(owner, contact, direction)`.
    pub on_persist_contacts_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const ContactRequestFFI,
            upserts_count: usize,
            removed_sent_ptr: *const ContactRequestRemovalFFI,
            removed_sent_count: usize,
            removed_incoming_ptr: *const ContactRequestRemovalFFI,
            removed_incoming_count: usize,
            ignored_ptr: *const ContactIgnoredSenderFFI,
            ignored_count: usize,
        ) -> i32,
    >,
    // ── Shielded (Orchard) persistence ─────────────────────────────────
    //
    // These four `on_persist_shielded_*` callbacks fire from
    // `FFIPersister::store` whenever a `ShieldedChangeSet` arrives
    // from `ShieldedWallet`. The matching `on_load_shielded_*`
    // callbacks fire once on `FFIPersister::load` to rehydrate the
    // in-memory `SubwalletState`s before the first sync pass. The
    // `wallet_id` carried inside each entry scopes the row by
    // wallet; the outer `wallet_id` argument on the `store`
    // callback identifies the wallet the changeset originated from
    // (always identical to every entry's nested `wallet_id`).
    /// Per-subwallet decrypted notes upserts. An upsert must keep an
    /// existing row's spent flag (see
    /// [`ShieldedNoteFFI`](crate::shielded_persistence::ShieldedNoteFFI)).
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_notes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedNoteFFI,
            count: usize,
        ) -> i32,
    >,
    /// Per-subwallet nullifier-spent observations.
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_nullifiers_spent_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedNullifierSpentFFI,
            count: usize,
        ) -> i32,
    >,
    /// Per-subwallet outgoing (sent) note upserts, recovered via OVK.
    /// Append-only send history keyed by `(wallet_id, account_index,
    /// cmx)`; no spend / nullifier state.
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_outgoing_notes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedOutgoingNoteFFI,
            count: usize,
        ) -> i32,
    >,
    /// Per-subwallet sync watermark advances.
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_synced_indices_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedSyncedIndexFFI,
            count: usize,
        ) -> i32,
    >,
    /// Persist a batch of derived activity-log entries. The host upserts
    /// each by `(wallet_id, account_index, entry_id)` — `entry_id` alone
    /// is not globally unique across accounts (see [`ShieldedActivityFFI`]).
    /// Pending→Confirmed/Failed flips and scan-kind refinements re-emit
    /// the same tuple. Mirrors the other `on_persist_shielded_*`
    /// callbacks.
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_activity_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedActivityFFI,
            count: usize,
        ) -> i32,
    >,
    /// Per-subwallet Orchard viewing-key upserts (raw 96-byte FVK
    /// encoding). Emitted once per seed-backed `bind_shielded` /
    /// `shielded_add_account`; the host upserts by
    /// `(wallet_id, account_index)` so later launches can rebind
    /// the shielded sub-wallet without a mnemonic resolve.
    #[cfg(feature = "shielded")]
    pub on_persist_shielded_viewing_keys_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const crate::shielded_persistence::ShieldedViewingKeyFFI,
            count: usize,
        ) -> i32,
    >,
    /// Restore-on-load: every persisted shielded note. Host
    /// allocates the array; Rust calls the matching free
    /// callback after copying. Same lifetime contract as
    /// `on_load_wallet_list_fn`. Inlined here (rather than via
    /// the `OnLoadShieldedNotesFn` type alias) so cbindgen sees
    /// the full signature and emits the referenced struct
    /// definitions in the generated header.
    #[cfg(feature = "shielded")]
    pub on_load_shielded_notes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const crate::shielded_persistence::ShieldedNoteRestoreFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    #[cfg(feature = "shielded")]
    pub on_load_shielded_notes_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const crate::shielded_persistence::ShieldedNoteRestoreFFI,
            count: usize,
        ),
    >,
    /// Restore-on-load: every persisted outgoing (sent) note. Same
    /// host-allocates / Rust-frees lifetime contract as
    /// `on_load_shielded_notes_fn`. Inlined (rather than via a type
    /// alias) so cbindgen emits the referenced struct in the header.
    #[cfg(feature = "shielded")]
    pub on_load_shielded_outgoing_notes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const crate::shielded_persistence::ShieldedOutgoingNoteRestoreFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    #[cfg(feature = "shielded")]
    pub on_load_shielded_outgoing_notes_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const crate::shielded_persistence::ShieldedOutgoingNoteRestoreFFI,
            count: usize,
        ),
    >,
    /// Restore-on-load: every per-subwallet sync state.
    #[cfg(feature = "shielded")]
    pub on_load_shielded_sync_states_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const crate::shielded_persistence::ShieldedSubwalletSyncStateFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    #[cfg(feature = "shielded")]
    pub on_load_shielded_sync_states_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const crate::shielded_persistence::ShieldedSubwalletSyncStateFFI,
            count: usize,
        ),
    >,
    /// Restore-on-load: every persisted activity-log entry. Same
    /// host-allocates / Rust-frees lifetime contract as
    /// `on_load_shielded_notes_fn`. Inlined so cbindgen emits the
    /// referenced struct in the header.
    #[cfg(feature = "shielded")]
    pub on_load_shielded_activity_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const crate::shielded_persistence::ShieldedActivityRestoreFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    #[cfg(feature = "shielded")]
    pub on_load_shielded_activity_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const crate::shielded_persistence::ShieldedActivityRestoreFFI,
            count: usize,
        ),
    >,
    /// Restore-on-load: every persisted Orchard viewing key. Same
    /// host-allocates / Rust-frees lifetime contract as
    /// `on_load_shielded_notes_fn`. Inlined so cbindgen emits the
    /// referenced struct in the header.
    #[cfg(feature = "shielded")]
    pub on_load_shielded_viewing_keys_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            out_entries: *mut *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
            out_count: *mut usize,
        ) -> i32,
    >,
    #[cfg(feature = "shielded")]
    pub on_load_shielded_viewing_keys_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            entries: *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
            count: usize,
        ),
    >,
    /// Look up a single core transaction record by `txid` for the
    /// asset-lock proof flow's persister fallback.
    ///
    /// With upstream's `keep-finalized-transactions` Cargo feature OFF
    /// (the default), chain-locked records are evicted from the
    /// in-memory `transactions()` map and only their txids retained in
    /// `finalized_txids` for dedup. The asset-lock proof flow needs to
    /// recover the chain-lock height to construct a
    /// `ChainAssetLockProof`; the persister has the record (it
    /// received it on the chain-lock-transition `store` call before
    /// eviction) and answers this lookup.
    ///
    /// Output contract:
    /// - Set `*out_found = true` when a row exists for `txid`. Set
    ///   `*out_context_kind` to the row's actual context (0=Mempool,
    ///   1=InstantSend, 2=InBlock, 3=InChainLockedBlock). For
    ///   context kinds 2 and 3, populate `out_block_height`,
    ///   `out_block_hash` (32 bytes), and `out_block_timestamp` from
    ///   the row's block info; the Rust side ignores those fields
    ///   for kinds 0 and 1.
    /// - Hand back the row's raw transaction bytes via
    ///   `*out_tx_bytes` + `*out_tx_bytes_len`. The buffer is
    ///   caller-allocated and must remain valid until the Rust side
    ///   invokes [`Self::on_get_core_tx_record_free_fn`]. Set
    ///   `*out_tx_bytes = null` + `*out_tx_bytes_len = 0` if the
    ///   row exists but the persister never stored the bytes (the
    ///   Rust side will surface `None` rather than synthesize a
    ///   placeholder).
    /// - Set `*out_found = false` when no row exists for `txid`.
    /// - Return `0` on a successful lookup (whether found or not).
    ///   Non-zero values are treated as a transient backend failure
    ///   by the Rust side and surfaced as `None` (no error
    ///   propagation through the proof flow).
    ///
    /// The Rust side faithfully reconstructs the
    /// [`TransactionContext`](key_wallet::transaction_checking::TransactionContext)
    /// from `*out_context_kind` and decodes the tx bytes into a real
    /// [`dashcore::Transaction`]. InstantSend rows are reported back
    /// with the kind tag but not currently consumed (the persister
    /// doesn't store the IS-lock blob), so for an IS hit the Rust
    /// side surfaces `None` to the proof flow — same outcome as a
    /// miss. The proof flow then falls through to its existing
    /// SPV-event-driven wait path, which is what would have happened
    /// without the fallback at all.
    pub on_get_core_tx_record_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            txid: *const u8,
            out_context_kind: *mut u8,
            out_block_height: *mut u32,
            out_block_hash: *mut u8,
            out_block_timestamp: *mut u32,
            out_tx_bytes: *mut *const u8,
            out_tx_bytes_len: *mut usize,
            out_found: *mut bool,
        ) -> i32,
    >,
    /// Paired free callback for the tx-bytes buffer returned by
    /// [`Self::on_get_core_tx_record_fn`]. The Rust side invokes
    /// this with the same `(tx_bytes, tx_bytes_len)` pair the lookup
    /// callback wrote into the output pointers, exactly once per
    /// hit. Implementations should release the buffer (e.g.
    /// `UnsafeMutablePointer<UInt8>.deallocate()` on the Swift
    /// side).
    pub on_get_core_tx_record_free_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, tx_bytes: *const u8, tx_bytes_len: usize),
    >,
    /// Called with an `AssetLockChangeSet` slice — upserts on the
    /// tracked-asset-lock store and outpoint tombstones. Swift maps
    /// upserts onto `PersistentAssetLock` rows keyed by the 36-byte
    /// outpoint (`txid || vout_le`) and deletes rows for every
    /// removal. The `transaction_bytes` / `proof_bytes` slices inside
    /// each [`AssetLockEntryFFI`] are Rust-owned and valid only for
    /// the callback window — Swift must copy them before returning.
    ///
    /// Returns 0 on success. A non-zero return flips the round's
    /// `success` flag to `false` so [`Self::on_changeset_end_fn`]
    /// receives the rollback signal.
    pub on_persist_asset_locks_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const AssetLockEntryFFI,
            upserts_count: usize,
            removed_ptr: *const [u8; 36],
            removed_count: usize,
        ) -> i32,
    >,
    /// Forwards `InvitationChangeSet` (DIP-13 sent-invitation records) to the
    /// host. Appended at the END so the struct layout stays stable. Same
    /// upserts + `[u8;36]` removal shape as `on_persist_asset_locks_fn`; the
    /// entries are all-POD so there is no owned-buffer lifetime to manage.
    pub on_persist_invitations_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            upserts_ptr: *const InvitationEntryFFI,
            upserts_count: usize,
            removed_ptr: *const [u8; 36],
            removed_count: usize,
        ) -> i32,
    >,
    /// Destructor for `context`, called by Rust **exactly once** when the
    /// last internal reference to this vtable drops — that is, when the
    /// manager *and every background worker that cloned its persister*
    /// have finished. Appended at the END so the struct layout stays
    /// stable.
    ///
    /// Setting this transfers ownership of `context` to Rust: the host
    /// hands over a strong reference (Swift `Unmanaged.passRetained`, JNI
    /// a boxed `GlobalRef`) and must NOT free the context itself. The
    /// callback may fire on any thread.
    ///
    /// **Required whenever `context` is non-null** —
    /// `platform_wallet_manager_create` rejects a context-carrying vtable
    /// without a destructor, because `destroy` returns without proving
    /// every worker joined and only ownership keeps a straggler's
    /// callbacks memory-safe. A context needing no cleanup takes a no-op
    /// `release_fn`; `None` is valid only alongside a null `context`.
    pub release_fn: Option<unsafe extern "C" fn(context: *mut c_void)>,
    /// Enumerate the persisted Core txids that belong to `wallet_id`,
    /// each tagged with whether the wallet funded the transaction.
    ///
    /// Appended at the END so the struct layout stays stable — a host
    /// built against the previous vtable keeps working, it simply never
    /// sets these two slots.
    ///
    /// Used by DashPay sent-payment reconstruction to walk the local
    /// transaction history without requiring the optional in-memory
    /// `transactions()` map to retain finalized records.
    ///
    /// Output contract:
    /// - Set `*out_txids` to a contiguous buffer of `32 * *out_count`
    ///   bytes, one raw-wire txid per 32-byte chunk, and `*out_count`
    ///   to the number of txids returned.
    /// - Set `*out_flags` to a buffer of `*out_count` bytes, one per
    ///   txid in the same order. Bit `0x01` means the transaction
    ///   spends at least one input funded by this wallet's own
    ///   spendable accounts. Inputs tracked only through a watch-only
    ///   DashPay external (contact) account do NOT count — those are
    ///   the contact's coins, and flagging them fabricates `Sent`
    ///   history for third-party transactions. Remaining bits are
    ///   reserved and must be zero.
    /// - Set `*out_txids = null`, `*out_flags = null` and
    ///   `*out_count = 0` when no rows exist for the wallet.
    /// - Return `0` on success; non-zero values are treated as backend
    ///   failures by the Rust side.
    pub on_list_wallet_core_txids_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_txids: *mut *const u8,
            out_flags: *mut *const u8,
            out_count: *mut usize,
        ) -> i32,
    >,
    /// Paired free callback for the txid + flags buffers returned by
    /// [`Self::on_list_wallet_core_txids_fn`]. Rust invokes this with
    /// the same pointers and txid count, exactly once per successful
    /// hit.
    ///
    /// Ownership transfers on success ONLY: when the enumeration callback
    /// returns non-zero, Rust does not call this and the host keeps
    /// whatever it allocated (same contract as
    /// [`Self::on_load_wallet_list_free_fn`]). On success it is called
    /// whenever either output pointer is non-null, so a host that emits
    /// only one of the two buffers still gets it released.
    pub on_list_wallet_core_txids_free_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            txids: *const u8,
            flags: *const u8,
            count: usize,
        ),
    >,
    /// Forwards DashPay payment-history rows — the changeset's
    /// `dashpay_payments_overlay`, which `record_dashpay_payment` (the
    /// single writer for every payment mutation) populates with exactly
    /// the changed `(owner, txid)` row(s) — to the host. Per-call work
    /// is therefore bounded by the delta, never the identity's
    /// accumulated history; the full-map snapshots riding
    /// `changeset.identities` are deliberately not projected. Appended
    /// at the END so the struct layout stays stable — a host built
    /// against the previous vtable keeps working, it simply never sets
    /// this slot.
    ///
    /// Rows are upserts only: the Rust-side map is append-only history
    /// keyed by txid, so status flips (Pending → Confirmed / Failed)
    /// re-emit the same `(owner, txid)` row and there is never a
    /// tombstone array. Pointers inside each entry are Rust-owned for
    /// the callback window; no paired free function (Rust drops the
    /// backing strings after the call).
    ///
    /// Returns 0 on success. A non-zero return flips the round's
    /// `success` flag to `false` so [`Self::on_changeset_end_fn`]
    /// receives the rollback signal — load-bearing here, because a
    /// dropped Sent entry + memo has no on-chain recovery (see
    /// `record_dashpay_payment`'s rollback contract).
    pub on_persist_dashpay_payments_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            entries: *const DashpayPaymentPersistEntryFFI,
            count: usize,
        ) -> i32,
    >,
}

// SAFETY: The context pointer is managed by the FFI caller who must ensure
// thread safety.
unsafe impl Send for PersistenceCallbacks {}
unsafe impl Sync for PersistenceCallbacks {}

impl Default for PersistenceCallbacks {
    fn default() -> Self {
        Self {
            context: std::ptr::null_mut(),
            on_changeset_begin_fn: None,
            on_changeset_end_fn: None,
            on_store_fn: None,
            on_flush_fn: None,
            on_persist_address_balances_fn: None,
            on_persist_wallet_changeset_fn: None,
            on_persist_asset_locks_fn: None,
            on_persist_invitations_fn: None,
            on_persist_sync_state_fn: None,
            on_persist_account_registrations_fn: None,
            on_load_wallet_list_fn: None,
            on_load_wallet_list_free_fn: None,
            on_persist_wallet_metadata_fn: None,
            on_persist_account_address_pools_fn: None,
            on_persist_identities_fn: None,
            on_persist_identity_keys_fn: None,
            on_persist_token_balances_fn: None,
            on_persist_contacts_fn: None,
            on_get_core_tx_record_fn: None,
            on_get_core_tx_record_free_fn: None,
            on_list_wallet_core_txids_fn: None,
            on_list_wallet_core_txids_free_fn: None,
            on_persist_dashpay_payments_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_notes_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_nullifiers_spent_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_outgoing_notes_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_synced_indices_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_activity_fn: None,
            #[cfg(feature = "shielded")]
            on_persist_shielded_viewing_keys_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_notes_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_notes_free_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_outgoing_notes_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_outgoing_notes_free_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_sync_states_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_sync_states_free_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_activity_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_activity_free_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_viewing_keys_fn: None,
            #[cfg(feature = "shielded")]
            on_load_shielded_viewing_keys_free_fn: None,
            release_fn: None,
        }
    }
}

/// Defensive state machine for the begin→end FFI callback round, guarded
/// by [`FFIPersister::round_lock`]. `in_round` is set when a round opens
/// and cleared once it closes, so a nested begin (or an `end` with no
/// matching `begin`) is detectable and rejected — as an error, never a
/// panic — instead of silently corrupting the client's single in-flight
/// transaction state.
#[derive(Default)]
struct RoundGuardState {
    in_round: bool,
}

impl RoundGuardState {
    /// Open a round. Rejects (does not panic) if one is already open —
    /// a nested begin, or an unclean round left open by a prior call
    /// that unwound between its begin and end.
    fn begin_round(&mut self) -> Result<(), PersistenceError> {
        if self.in_round {
            return Err(PersistenceError::backend(
                "FFIPersister: changeset round already open (nested begin); \
                 refusing to start a new round",
            ));
        }
        self.in_round = true;
        Ok(())
    }

    /// Close the current round. Rejects (does not panic) if no round is
    /// open — an unmatched end.
    fn end_round(&mut self) -> Result<(), PersistenceError> {
        if !self.in_round {
            return Err(PersistenceError::backend(
                "FFIPersister: changeset round is not open (unmatched end)",
            ));
        }
        self.in_round = false;
        Ok(())
    }
}

/// In-memory persister that accumulates changesets and notifies via callbacks.
pub struct FFIPersister {
    callbacks: PersistenceCallbacks,
    /// Additive callbacks negotiated outside the legacy unsized vtable.
    dpns_name_states_callback: Option<PersistDpnsNameStatesFn>,
    /// `Some` only when the host's extension `struct_size` proved the slot
    /// was allocated — read by `persistence_extension_callbacks` in
    /// `manager.rs` through the `negotiated_extension_slot!` macro, which
    /// is the single gate authority for every negotiated slot. That proof
    /// is also what makes this a real structural attestation of
    /// `CORE_SWEEP_REMOVAL`, unlike the legacy changeset callback whose
    /// unchanged signature proves nothing.
    wallet_changeset_sweeps_callback: Option<PersistWalletChangesetSweepsFn>,
    /// `Some` only when the host's extension `struct_size` proved the slot
    /// was allocated. Carries the numeric chainlock height a non-Rust host
    /// cannot read out of the bincode blob on the changeset struct; a host
    /// without it simply never collects sweep tombstones (safe — held, not
    /// leaked to the unspent set).
    wallet_changeset_chain_lock_height_callback: Option<PersistWalletChangesetChainLockHeightFn>,
    /// `Some` only when the host's extension `struct_size` proved the slot
    /// was allocated. Carries the engine's credit verdicts for the round's
    /// `Received` / `Change` outputs it did not credit; a host without it
    /// materialises those rows unspent, as every host did before the slot
    /// existed.
    wallet_changeset_utxo_verdicts_callback: Option<PersistWalletChangesetUtxoVerdictsFn>,
    /// `Some` only when the host's extension `struct_size` proved the slot
    /// was allocated. Carries the DashPay backfill record a round writes; a
    /// host without it re-runs the backfill on every launch, as every host
    /// did before the slot existed (dashpay/platform#4302).
    wallet_dashpay_backfill_callback: Option<PersistWalletDashPayBackfillFn>,
    /// Additive tracked-masternode persistence trio (persist / load /
    /// free), likewise extension-negotiated.
    tracked_masternodes_callbacks: PersistenceExtensionCallbacks,
    persist_identity_balance_block_time_callback: Option<PersistIdentityBalanceBlockTimeFn>,
    load_identity_balance_block_time_callback: Option<LoadIdentityBalanceBlockTimeFn>,
    /// Extension-negotiated outpoint-lock trio (persist / load / free). A
    /// host without it keeps locks for the session only.
    wallet_changeset_outpoint_locks_callback: Option<PersistWalletChangesetOutpointLocksFn>,
    load_wallet_locked_outpoints_callback: Option<LoadWalletLockedOutpointsFn>,
    load_wallet_locked_outpoints_free_callback: Option<FreeWalletLockedOutpointsFn>,
    /// Extension-negotiated reset of an account's stored address pool. A
    /// host without it keeps the rows of a rebuilt outbound DashPay account.
    reset_account_address_pools_callback: Option<ResetAccountAddressPoolsFn>,
    /// Extension-negotiated `P2pqkh` platform address trio (persist / load /
    /// free). A wallet whose host lacks it holds no such address.
    persist_p2pqkh_addresses_callback: Option<PersistP2pqkhAddressesFn>,
    load_wallet_p2pqkh_addresses_callback: Option<LoadWalletP2pqkhAddressesFn>,
    load_wallet_p2pqkh_addresses_free_callback: Option<FreeWalletP2pqkhAddressesFn>,
    /// `Some` only when the host's extension `struct_size` proved the slot
    /// was allocated. Carries each account's whole balance for the host's
    /// stored account rows; a host without it keeps those balances at zero.
    wallet_changeset_account_balances_callback: Option<PersistWalletChangesetAccountBalancesFn>,
    /// Per-wallet accounting rows, fired after each round's changeset and by
    /// the load-time backfill. `None` keeps a host on `TransactionRecordFFI`'s
    /// values, as before the slot existed.
    persist_transaction_accounting_callback: Option<PersistTransactionAccountingFn>,
    /// The load-time backfill's read, free and completion slots; the
    /// backfill runs only when all of them and the persist slot are wired.
    load_core_history_for_accounting_callback: Option<LoadCoreHistoryForAccountingFn>,
    load_core_history_for_accounting_free_callback: Option<FreeCoreHistoryForAccountingFn>,
    persist_core_history_accounted_callback: Option<PersistCoreHistoryAccountedFn>,
    /// Extension-negotiated fork slot. A host without it keeps replaced
    /// blocks until a rescan.
    persist_chain_truncation_callback: Option<PersistChainTruncationFn>,
    /// Extension-negotiated InstantSend lock slot. A host without it does not
    /// learn of the lock of a mined transaction.
    wallet_changeset_instant_locks_callback: Option<PersistWalletChangesetInstantLocksFn>,
    /// Extension-negotiated trio (persist / load / free) of the transactions
    /// stored before they are sent. A host without it is given none.
    wallet_changeset_pending_broadcasts_callback: Option<PersistWalletChangesetPendingBroadcastsFn>,
    load_wallet_pending_broadcasts_callback: Option<LoadWalletPendingBroadcastsFn>,
    load_wallet_pending_broadcasts_free_callback: Option<FreeWalletPendingBroadcastsFn>,
    /// Semantic capability declaration supplied separately from the callback
    /// vtable by the additive manager-create API. Keeping this out of
    /// `PersistenceCallbacks` preserves that established C struct's size.
    declared_capabilities: PersistenceCapabilities,
    /// Serializes the ENTIRE begin→per-kind→end callback round of
    /// [`Self::store`]. Every round producer (the core-changeset bridge,
    /// platform-address sync, shielded sync, spawned DashPay tasks) shares
    /// one `Arc<FFIPersister>` and calls `store()` concurrently; the host
    /// client keeps a single in-flight-round transaction state (Kotlin: one
    /// per-wallet buffer; Swift: one global `inChangeset` flag), so two
    /// overlapping rounds would let one round's writes land in — or roll
    /// back with — the other round's transaction. That drops core TXO /
    /// spent-marker rows while both `store()` calls still return `Ok`,
    /// bypassing the durable-watermark fault latch and recreating
    /// dashpay/platform#4069. Holding this lock for the whole round makes
    /// each round atomic with respect to every other round and the complete
    /// restore read (including additive sidecars).
    round_lock: Mutex<RoundGuardState>,
}

/// Releases the host callback context when the persister's last owner
/// drops. The persister is constructed exactly once per manager
/// ([`platform_wallet_manager_create`]) into an `Arc` that the manager and
/// every background worker clone — so this `Drop` runs exactly once, after
/// the manager AND all of its workers (including any straggler that
/// outlived a non-clean shutdown) are provably done calling back into the
/// host. That converts the old borrowed-context contract — where the host
/// had to keep the callback object alive past `destroy` "just in case" or
/// deliberately leak it — into plain ownership: the host hands Rust a
/// strong reference and Rust frees it when nothing can touch it anymore.
///
/// [`platform_wallet_manager_create`]: crate::manager::platform_wallet_manager_create
impl Drop for FFIPersister {
    fn drop(&mut self) {
        if let Some(release) = self.callbacks.release_fn {
            // SAFETY: `release_fn` was supplied together with `context` by
            // the host, which contracted for exactly one call on any
            // thread. This is the only call site and `Drop` runs once.
            unsafe { release(self.callbacks.context) };
        }
    }
}

impl FFIPersister {
    pub fn new(callbacks: PersistenceCallbacks) -> Self {
        Self::new_with_persistence_capabilities(callbacks, PersistenceCapabilities::NONE)
    }

    pub fn new_with_persistence_capabilities(
        callbacks: PersistenceCallbacks,
        declared_capabilities: PersistenceCapabilities,
    ) -> Self {
        Self::new_with_persistence_capabilities_and_dpns_callback(
            callbacks,
            declared_capabilities,
            None,
        )
    }

    pub fn new_with_persistence_capabilities_and_dpns_callback(
        callbacks: PersistenceCallbacks,
        declared_capabilities: PersistenceCapabilities,
        dpns_name_states_callback: Option<PersistDpnsNameStatesFn>,
    ) -> Self {
        Self::new_with_persistence_capabilities_and_extension_callbacks(
            callbacks,
            declared_capabilities,
            dpns_name_states_callback,
            None,
        )
    }

    pub fn new_with_persistence_capabilities_and_extension_callbacks(
        callbacks: PersistenceCallbacks,
        declared_capabilities: PersistenceCapabilities,
        dpns_name_states_callback: Option<PersistDpnsNameStatesFn>,
        wallet_changeset_sweeps_callback: Option<PersistWalletChangesetSweepsFn>,
    ) -> Self {
        Self::new_with_persistence_capabilities_and_all_extension_callbacks(
            callbacks,
            declared_capabilities,
            dpns_name_states_callback,
            wallet_changeset_sweeps_callback,
            None,
        )
    }

    pub fn new_with_persistence_capabilities_and_all_extension_callbacks(
        callbacks: PersistenceCallbacks,
        declared_capabilities: PersistenceCapabilities,
        dpns_name_states_callback: Option<PersistDpnsNameStatesFn>,
        wallet_changeset_sweeps_callback: Option<PersistWalletChangesetSweepsFn>,
        wallet_changeset_chain_lock_height_callback: Option<
            PersistWalletChangesetChainLockHeightFn,
        >,
    ) -> Self {
        Self::new_with_persistence_capabilities_and_extensions(
            callbacks,
            declared_capabilities,
            PersistenceExtensionCallbacks {
                dpns_name_states: dpns_name_states_callback,
                wallet_changeset_sweeps: wallet_changeset_sweeps_callback,
                wallet_changeset_chain_lock_height: wallet_changeset_chain_lock_height_callback,
                ..Default::default()
            },
        )
    }

    pub fn new_with_persistence_capabilities_and_extensions(
        callbacks: PersistenceCallbacks,
        declared_capabilities: PersistenceCapabilities,
        extensions: PersistenceExtensionCallbacks,
    ) -> Self {
        Self {
            callbacks,
            dpns_name_states_callback: extensions.dpns_name_states,
            wallet_changeset_sweeps_callback: extensions.wallet_changeset_sweeps,
            wallet_changeset_chain_lock_height_callback: extensions
                .wallet_changeset_chain_lock_height,
            wallet_changeset_utxo_verdicts_callback: extensions.wallet_changeset_utxo_verdicts,
            wallet_dashpay_backfill_callback: extensions.wallet_dashpay_backfill,
            tracked_masternodes_callbacks: extensions,
            persist_identity_balance_block_time_callback: extensions
                .persist_identity_balance_block_time,
            load_identity_balance_block_time_callback: extensions.load_identity_balance_block_time,
            wallet_changeset_outpoint_locks_callback: extensions.wallet_changeset_outpoint_locks,
            load_wallet_locked_outpoints_callback: extensions.load_wallet_locked_outpoints,
            load_wallet_locked_outpoints_free_callback: extensions
                .load_wallet_locked_outpoints_free,
            reset_account_address_pools_callback: extensions.reset_account_address_pools,
            persist_p2pqkh_addresses_callback: extensions.persist_p2pqkh_addresses,
            load_wallet_p2pqkh_addresses_callback: extensions.load_wallet_p2pqkh_addresses,
            load_wallet_p2pqkh_addresses_free_callback: extensions
                .load_wallet_p2pqkh_addresses_free,
            wallet_changeset_account_balances_callback: extensions
                .wallet_changeset_account_balances,
            persist_transaction_accounting_callback: extensions.persist_transaction_accounting,
            load_core_history_for_accounting_callback: extensions.load_core_history_for_accounting,
            load_core_history_for_accounting_free_callback: extensions
                .load_core_history_for_accounting_free,
            persist_core_history_accounted_callback: extensions.persist_core_history_accounted,
            persist_chain_truncation_callback: extensions.persist_chain_truncation,
            wallet_changeset_instant_locks_callback: extensions.wallet_changeset_instant_locks,
            wallet_changeset_pending_broadcasts_callback: extensions
                .wallet_changeset_pending_broadcasts,
            load_wallet_pending_broadcasts_callback: extensions.load_wallet_pending_broadcasts,
            load_wallet_pending_broadcasts_free_callback: extensions
                .load_wallet_pending_broadcasts_free,
            declared_capabilities,
            round_lock: Mutex::new(RoundGuardState::default()),
        }
    }

    /// Narrow a round's failure kind to what the caller may safely act on:
    /// `Transient` promises nothing of the round is kept, so it survives only
    /// from a host that attests `ATOMIC_CHANGESETS` and so rolls a round back
    /// whole: losing a retry opportunity costs less than the rows a re-sent
    /// partial round would duplicate. `Constraint` and `Fatal` invite no retry, so they pass
    /// through.
    fn reportable_round_kind(&self, reported: PersistenceErrorKind) -> PersistenceErrorKind {
        match reported {
            PersistenceErrorKind::Transient
                if !self
                    .persistence_capabilities()
                    .contains(PersistenceCapabilities::ATOMIC_CHANGESETS) =>
            {
                PersistenceErrorKind::Fatal
            }
            kind => kind,
        }
    }

    /// Run `write` as a round of its own, under `round_lock`: the begin
    /// callback, `write`, and the end callback, which commits it or, when
    /// `write` recorded a failure, rolls it back.
    ///
    /// `Ok` carries the outcome of the closed round, a failure included. `Err`
    /// means `write` did not run: the host refused the round, or lacks the
    /// begin/end pair without which nothing would make it one step. `action`
    /// names the round in that error.
    fn run_round(
        &self,
        wallet_id: &WalletId,
        action: &str,
        write: impl FnOnce(&mut RoundOutcome),
    ) -> Result<RoundOutcome, PersistenceError> {
        let (Some(begin), Some(end)) = (
            self.callbacks.on_changeset_begin_fn,
            self.callbacks.on_changeset_end_fn,
        ) else {
            return Err(PersistenceError::backend(format!(
                "{action} needs the changeset begin/end pair to commit atomically; nothing was \
                 written"
            )));
        };
        let mut round = self.round_lock.lock();
        round.begin_round()?;
        let result = unsafe { begin(self.callbacks.context, wallet_id.as_ptr()) };
        if result != 0 {
            let _ = round.end_round();
            return Err(persist_callback_error(
                result,
                format!(
                    "changeset-begin callback returned error code {result}; {action} aborted \
                     before any write"
                ),
            ));
        }
        let mut outcome = RoundOutcome::default();
        write(&mut outcome);
        let result = unsafe {
            end(
                self.callbacks.context,
                wallet_id.as_ptr(),
                outcome.is_success(),
            )
        };
        if result != 0 {
            // A failed commit applied nothing, so the host's classification
            // stands. After a failed rollback nobody knows what is applied,
            // which is never retryable.
            if outcome.is_success() {
                outcome.record(result);
            } else {
                outcome.record_fatal();
            }
        }
        round.end_round()?;
        Ok(outcome)
    }

    /// The fork slot, when the host follows a fork as one step: only with the
    /// begin/end pair and a declared atomic round.
    fn chain_truncation_callback(&self) -> Option<PersistChainTruncationFn> {
        self.persist_chain_truncation_callback.filter(|_| {
            self.persistence_capabilities()
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
        })
    }

    /// Hand every outpoint lock the host stored for `wallet_id` back to the
    /// wallet through `lock_outpoint`, which also moves a held coin into the
    /// locked balance. A host without the load slot restores none.
    fn restore_locked_outpoints(
        &self,
        wallet_id: &[u8; 32],
        wallet_info: &mut key_wallet::wallet::ManagedWalletInfo,
    ) -> Result<(), PersistenceError> {
        let Some(load) = self.load_wallet_locked_outpoints_callback else {
            return Ok(());
        };
        // Fail closed on a half-wired pair, like the tracked-masternode and
        // shielded loads: without the free callback every load would leak
        // the host's array.
        let Some(free) = self.load_wallet_locked_outpoints_free_callback else {
            return Err(PersistenceError::backend(
                "on_load_wallet_locked_outpoints_fn requires \
                 on_load_wallet_locked_outpoints_free_fn; wire both or neither",
            ));
        };
        let mut outpoints_ptr: *const OutPointFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe {
            load(
                self.callbacks.context,
                wallet_id.as_ptr(),
                &mut outpoints_ptr,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_wallet_locked_outpoints_fn returned error code {rc}"),
            ));
        }
        // Fail closed like the wallet list load: a count with no buffer is
        // not an empty lock set, and reading it as one would hand every
        // locked coin back to coin selection.
        if outpoints_ptr.is_null() && count != 0 {
            return Err(PersistenceError::backend(
                "on_load_wallet_locked_outpoints_fn returned a count with no buffer",
            ));
        }
        let outpoints: Vec<dashcore::OutPoint> = if count == 0 {
            Vec::new()
        } else {
            // SAFETY: the host guarantees `count` contiguous entries that stay
            // valid until the free callback below.
            let rows = unsafe { slice::from_raw_parts(outpoints_ptr, count) };
            rows.iter().map(dashcore::OutPoint::from).collect()
        };
        unsafe { free(self.callbacks.context, outpoints_ptr, count) };
        for outpoint in outpoints {
            wallet_info.lock_outpoint(outpoint);
        }
        Ok(())
    }

    /// Refuse a host that declares `PLATFORM_P2PQKH_ADDRESSES` and cannot
    /// be attested it. It says it stores these addresses, so a load that
    /// came back without them would hide them and what they hold. The
    /// error says which part is missing: the declaration that its rounds
    /// are atomic, or a callback.
    fn check_p2pqkh_address_declaration(&self) -> Result<(), PersistenceError> {
        if !self
            .declared_capabilities
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
            || self
                .persistence_capabilities()
                .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
        {
            return Ok(());
        }
        if !self
            .declared_capabilities
            .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
        {
            return Err(PersistenceError::backend(
                "the host declares PLATFORM_P2PQKH_ADDRESSES without ATOMIC_CHANGESETS; \
                 declare both or neither",
            ));
        }
        Err(PersistenceError::backend(
            "the host declares PLATFORM_P2PQKH_ADDRESSES without every callback the \
             capability needs; wire them all or do not declare it",
        ))
    }

    /// Refuse a host that declares `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`
    /// and wired no recipient loader. It says it stores the recipients, so a
    /// load without them would restore each recorded external funding as an
    /// owned top-up. A host that never declared the bit keeps the
    /// loader-less path: its locks carry no recipients.
    fn check_platform_address_recipients_declaration(&self) -> Result<(), PersistenceError> {
        if self
            .declared_capabilities
            .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS)
            && self
                .tracked_masternodes_callbacks
                .load_asset_lock_platform_address_recipients
                .is_none()
        {
            return Err(PersistenceError::backend(
                "the host declares ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS without its \
                 recipient loader; wire it or do not declare it",
            ));
        }
        Ok(())
    }

    /// Read every `P2pqkh` platform address the host stored for `wallet_id`
    /// into an address book.
    ///
    /// A host that did not declare `PLATFORM_P2PQKH_ADDRESSES` is not asked
    /// and the book is empty: its wallets hold no such address. A host that
    /// declared it and cannot be attested it fails the load (see
    /// [`Self::check_p2pqkh_address_declaration`]).
    fn load_p2pqkh_addresses(
        &self,
        wallet_id: &[u8; 32],
    ) -> Result<P2pqkhAddressBook, PersistenceError> {
        if !self
            .declared_capabilities
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
        {
            return Ok(P2pqkhAddressBook::default());
        }
        self.check_p2pqkh_address_declaration()?;
        let (Some(load), Some(free)) = (
            self.load_wallet_p2pqkh_addresses_callback,
            self.load_wallet_p2pqkh_addresses_free_callback,
        ) else {
            return Err(PersistenceError::backend(
                "PLATFORM_P2PQKH_ADDRESSES is attested without its load callbacks",
            ));
        };
        let mut entries_ptr: *const P2pqkhAddressEntryFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe {
            load(
                self.callbacks.context,
                wallet_id.as_ptr(),
                &mut entries_ptr,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_wallet_p2pqkh_addresses_fn returned error code {rc}"),
            ));
        }
        // A count with no buffer is not an empty set: read as one, it would
        // leave out addresses the wallet is paid at.
        if entries_ptr.is_null() && count != 0 {
            return Err(PersistenceError::backend(
                "on_load_wallet_p2pqkh_addresses_fn returned a count with no buffer",
            ));
        }
        let entries: Vec<P2pqkhAddressEntryFFI> = if count == 0 {
            Vec::new()
        } else {
            // SAFETY: the host guarantees `count` contiguous entries that stay
            // valid until the free callback below.
            unsafe { slice::from_raw_parts(entries_ptr, count) }.to_vec()
        };
        // A null array is the host's empty answer: there is nothing to release.
        if !entries_ptr.is_null() {
            unsafe { free(self.callbacks.context, entries_ptr, count) };
        }

        // A row that does not read, or that disagrees with another, fails
        // the load: these rows carry a balance, and a skipped one would
        // quietly lower what the wallet reports.
        let mut book = P2pqkhAddressBook::default();
        for entry in entries {
            let (slot, hash, funds, used) = entry.to_row().map_err(PersistenceError::backend)?;
            if !book.restore(slot, hash, funds, used) {
                return Err(PersistenceError::backend(
                    "on_load_wallet_p2pqkh_addresses_fn returned rows that disagree on an address",
                ));
            }
        }
        Ok(book)
    }

    /// Compute the callback contracts that are structurally complete in this
    /// vtable. This mask is only an upper bound: the host must separately attest
    /// the semantics it actually implements.
    fn callback_capabilities(&self) -> PersistenceCapabilities {
        let mut capabilities = PersistenceCapabilities::NONE;

        if self.callbacks.on_changeset_begin_fn.is_some()
            && self.callbacks.on_changeset_end_fn.is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::ATOMIC_CHANGESETS);
        }
        if self.callbacks.on_persist_invitations_fn.is_some() {
            capabilities = capabilities.union(PersistenceCapabilities::INVITATIONS);
        }
        if self.dpns_name_states_callback.is_some() {
            capabilities = capabilities.union(PersistenceCapabilities::DPNS_NAME_STATES);
        }
        let wallet_restore = self.callbacks.on_load_wallet_list_fn.is_some()
            && self.callbacks.on_load_wallet_list_free_fn.is_some();
        if self.callbacks.on_persist_account_registrations_fn.is_some()
            && self.callbacks.on_persist_account_address_pools_fn.is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES);
        }
        if wallet_restore {
            capabilities = capabilities.union(PersistenceCapabilities::WALLET_RESTORE);
        }
        if self.callbacks.on_persist_asset_locks_fn.is_some() {
            capabilities = capabilities.union(PersistenceCapabilities::TRACKED_ASSET_LOCKS);
        }
        if wallet_restore
            && self.callbacks.on_persist_asset_locks_fn.is_some()
            && self
                .tracked_masternodes_callbacks
                .persist_asset_lock_operation_id
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_asset_lock_operation_id
                .is_some()
        {
            // The declaration additionally attests UUID preservation, consumed
            // tombstones and fail-closed loads. Legacy hosts do not set this bit.
            capabilities = capabilities.union(PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS);
        }
        if wallet_restore
            && self.callbacks.on_persist_asset_locks_fn.is_some()
            && self
                .tracked_masternodes_callbacks
                .persist_asset_lock_shielded_recipient
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_asset_lock_shielded_recipient
                .is_some()
        {
            capabilities =
                capabilities.union(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS);
        }
        if wallet_restore
            && self.callbacks.on_persist_asset_locks_fn.is_some()
            && self
                .tracked_masternodes_callbacks
                .persist_asset_lock_identity_recipient
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_asset_lock_identity_recipient
                .is_some()
        {
            capabilities =
                capabilities.union(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS);
        }
        // The row and its recipients arrive in separate callbacks, so they
        // commit as one unit only in a round the host commits or rolls back
        // whole: a host that kept the row without its recipients would
        // reload an external funding as the wallet's own.
        if wallet_restore
            && self.callbacks.on_persist_asset_locks_fn.is_some()
            && self
                .tracked_masternodes_callbacks
                .persist_asset_lock_platform_address_recipients
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_asset_lock_platform_address_recipients
                .is_some()
            && self.callbacks.on_changeset_begin_fn.is_some()
            && self.callbacks.on_changeset_end_fn.is_some()
            && self
                .declared_capabilities
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
        {
            capabilities =
                capabilities.union(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS);
        }
        if self
            .tracked_masternodes_callbacks
            .persist_tracked_masternodes
            .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_tracked_masternodes
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_tracked_masternodes_free
                .is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::TRACKED_MASTERNODES);
        }
        // The stored locks come back while the wallet list is loaded, so
        // without that pair there is no restart to attest.
        if wallet_restore
            && self.wallet_changeset_outpoint_locks_callback.is_some()
            && self.load_wallet_locked_outpoints_callback.is_some()
            && self.load_wallet_locked_outpoints_free_callback.is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::OUTPOINT_LOCKS);
        }
        // A row goes in the round that brings the record of its transaction,
        // in a callback of its own, so the round has to commit whole. And
        // there is no restart to attest without the wallet list load.
        if wallet_restore
            && self.callbacks.on_persist_wallet_changeset_fn.is_some()
            && self.callbacks.on_changeset_begin_fn.is_some()
            && self.callbacks.on_changeset_end_fn.is_some()
            && self
                .declared_capabilities
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
            && self.wallet_changeset_pending_broadcasts_callback.is_some()
            && self.load_wallet_pending_broadcasts_callback.is_some()
            && self.load_wallet_pending_broadcasts_free_callback.is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::PENDING_BROADCASTS);
        }
        // The stored addresses come back while the wallet list is loaded, so
        // without that pair there is no restart to attest. A wallet derives
        // its first addresses when it is registered, and they are stored in
        // the registration's round: the round has to write the wallet too,
        // and to commit or roll back whole, or a restart could bring back
        // the wallet without the addresses, or the addresses of no wallet.
        // The begin/end pair alone does not say the host commits a round
        // whole, so the host has to declare that too.
        if wallet_restore
            && capabilities.contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
            && self
                .declared_capabilities
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
            && self.callbacks.on_persist_wallet_metadata_fn.is_some()
            && self.callbacks.on_persist_account_registrations_fn.is_some()
            && self.persist_p2pqkh_addresses_callback.is_some()
            && self.load_wallet_p2pqkh_addresses_callback.is_some()
            && self.load_wallet_p2pqkh_addresses_free_callback.is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES);
        }
        if self.callbacks.on_persist_wallet_changeset_fn.is_some()
            && wallet_restore
            && capabilities.contains(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
        {
            capabilities = capabilities.union(PersistenceCapabilities::PROVIDER_TRANSACTIONS);
        }
        if self.callbacks.on_persist_token_balances_fn.is_some() {
            capabilities = capabilities.union(PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE);
        }
        // The scan state is restored per wallet during the wallet-list load,
        // so that load is required alongside the extension slots. So is the
        // contacts callback: a read position vouches for the contact
        // requests read before it, and without that callback `store` skips
        // them, so a restored position would skip entries whose requests
        // were never kept.
        if wallet_restore
            && self.callbacks.on_persist_contacts_fn.is_some()
            && self
                .tracked_masternodes_callbacks
                .persist_private_contact_scan_state
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_private_contact_scan_state
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_private_contact_scan_state_free
                .is_some()
            // A host that keeps marked records past their wallet's removal
            // must also hand them back.
            && self
                .tracked_masternodes_callbacks
                .load_private_contact_scan_state_wallets
                .is_some()
            && self
                .tracked_masternodes_callbacks
                .load_private_contact_scan_state_wallets_free
                .is_some()
        {
            capabilities =
                capabilities.union(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE);
        }
        // The dashpay-payments slot is what the sweep's Failed flip rides
        // (`dashpay_payments_overlay` on the store round). A host that
        // never wired it — Android deliberately keeps payment recording
        // in-memory-only — must not read as payment-durable, or the
        // wallet-event adapter would couple the flip to a round that
        // silently drops it: the accepted-and-ignored shape the sweep
        // bit's own gating exists to prevent, reproduced one channel over.
        if self.callbacks.on_persist_dashpay_payments_fn.is_some() {
            capabilities = capabilities.union(PersistenceCapabilities::DASHPAY_PAYMENTS);
        }
        // Sweeps travel through the size-tagged extension callback, so —
        // unlike the legacy `on_persist_wallet_changeset_fn`, whose
        // unchanged C signature proves nothing about what a host actually
        // reads — this slot being `Some` is a genuine structural
        // attestation: it exists only when the host's declared extension
        // `struct_size` covered the field. The changeset callback is still
        // required alongside it because a sweep only corrects state that
        // callback persists; a sweeps slot with no changeset slot would
        // attest removals against rows the host never writes. The bit is
        // still additionally gated by `declared_capabilities` in
        // `persistence_capabilities()` below, like every other bit: the
        // host must attest the semantic contract, not just wire pointers.
        //
        // The begin/end pair and `ATOMIC_CHANGESETS` are required on top,
        // and only for this bit, because moving sweeps onto their own slot
        // split one logical `CoreChangeSet` across two calls. Without a
        // round that commits or rolls back as a unit, the changeset call
        // can make the watermark and the additive rows durable and the
        // process can stop before the sweep call applies the removal —
        // leaving a host that restarts past a deletion it never performed
        // and reloads the dead transaction. Nothing before sweeps could
        // fail this way: every core field arrived through one callback.
        if self.wallet_changeset_sweeps_callback.is_some()
            && self.callbacks.on_persist_wallet_changeset_fn.is_some()
            && self.callbacks.on_changeset_begin_fn.is_some()
            && self.callbacks.on_changeset_end_fn.is_some()
            && self
                .declared_capabilities
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
        {
            capabilities = capabilities.union(PersistenceCapabilities::CORE_SWEEP_REMOVAL);
        }
        #[cfg(feature = "shielded")]
        if self.callbacks.on_persist_shielded_viewing_keys_fn.is_some()
            && self.callbacks.on_load_shielded_viewing_keys_fn.is_some()
            && self
                .callbacks
                .on_load_shielded_viewing_keys_free_fn
                .is_some()
        {
            capabilities = capabilities.union(PersistenceCapabilities::SHIELDED_VIEWING_KEYS);
        }

        // Deliberately absent: PersistenceCallbacks has no deferred contact
        // crypto add/clear callback pair, so FFI hosts cannot attest it.
        capabilities
    }
}

impl FFIPersister {
    /// Hand the wallet the marked private contact request scan state records
    /// no restored identity took: `retained` holds those of the wallets the
    /// load returned, and the records of every other wallet the host keeps
    /// scan state for are read here
    /// (`ClientStartState::retained_private_contact_scan_states`). Read only
    /// for a host whose capabilities meet the wallet's rule for keeping the
    /// state; another host's records reach nothing.
    fn load_retained_private_contact_scan_states(
        &self,
        out: &mut ClientStartState,
        mut retained: BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
    ) -> Result<(), PersistenceError> {
        let callbacks = &self.tracked_masternodes_callbacks;
        if let (Some(list), Some(list_free), Some(load), Some(free)) = (
            callbacks.load_private_contact_scan_state_wallets,
            callbacks.load_private_contact_scan_state_wallets_free,
            callbacks.load_private_contact_scan_state,
            callbacks.load_private_contact_scan_state_free,
        ) {
            if self
                .persistence_capabilities()
                .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
            {
                let context = self.callbacks.context;
                for wallet_id in load_private_contact_scan_state_wallets(list, list_free, context)?
                {
                    if out.wallets.contains_key(&wallet_id) {
                        continue;
                    }
                    // A wallet the host no longer holds restores no
                    // identity: every marked record it kept is retained.
                    let mut none = IdentityManagerStartState::default();
                    let unapplied = load_private_contact_scan_state(
                        load, free, context, &wallet_id, &mut none,
                    )?;
                    if !unapplied.is_empty() {
                        retained.insert(wallet_id, unapplied);
                    }
                }
            }
        }
        out.retained_private_contact_scan_states = retained;
        Ok(())
    }
}

/// What `on_get_core_tx_record_fn` answered for one txid.
enum CoreTxRead {
    /// The callback is unset, or the host does not store the txid.
    Missing,
    /// The callback returned this non-zero code.
    Failed(i32),
    /// The host reported a hit but handed over no decodable body.
    Unreadable(&'static str),
    /// A hit: the host's raw context fields and the decoded body.
    Found {
        context_kind: u8,
        block_height: u32,
        block_hash: [u8; 32],
        block_timestamp: u32,
        transaction: dashcore::Transaction,
    },
}

impl FFIPersister {
    /// Call `on_get_core_tx_record_fn` for `txid` and decode its answer,
    /// handing the tx-bytes buffer back to the host on every path. Each
    /// caller applies its own policy to the outcome.
    fn read_core_tx(&self, wallet_id: WalletId, txid: &dashcore::Txid) -> CoreTxRead {
        use dashcore::consensus::Decodable;

        let Some(get_cb) = self.callbacks.on_get_core_tx_record_fn else {
            return CoreTxRead::Missing;
        };

        let txid_bytes: [u8; 32] = *txid.as_byte_array();
        let mut context_kind: u8 = 0;
        let mut block_height: u32 = 0;
        let mut block_hash: [u8; 32] = [0u8; 32];
        let mut block_timestamp: u32 = 0;
        let mut tx_bytes_ptr: *const u8 = std::ptr::null();
        let mut tx_bytes_len: usize = 0;
        let mut found: bool = false;

        // SAFETY: All output pointers reference Rust-owned stack
        // locals that outlive the callback invocation. `wallet_id`
        // and `txid` are fixed-size byte arrays.
        let rc = unsafe {
            get_cb(
                self.callbacks.context,
                wallet_id.as_ptr(),
                txid_bytes.as_ptr(),
                &mut context_kind,
                &mut block_height,
                block_hash.as_mut_ptr(),
                &mut block_timestamp,
                &mut tx_bytes_ptr,
                &mut tx_bytes_len,
                &mut found,
            )
        };

        // RAII guard so the tx-bytes free callback fires on every
        // exit path past this point, handing the buffer back to the host.
        struct TxBytesGuard {
            ptr: *const u8,
            len: usize,
            free_fn: Option<
                unsafe extern "C" fn(
                    context: *mut c_void,
                    tx_bytes: *const u8,
                    tx_bytes_len: usize,
                ),
            >,
            ctx: *mut c_void,
        }
        impl Drop for TxBytesGuard {
            fn drop(&mut self) {
                if let (Some(free), false) = (self.free_fn, self.ptr.is_null()) {
                    // SAFETY: ptr+len match the values the lookup
                    // callback wrote; the host owns the allocation
                    // until this free fires.
                    unsafe { free(self.ctx, self.ptr, self.len) };
                }
            }
        }
        let _bytes_guard = TxBytesGuard {
            ptr: tx_bytes_ptr,
            len: tx_bytes_len,
            free_fn: self.callbacks.on_get_core_tx_record_free_fn,
            ctx: self.callbacks.context,
        };

        if rc != 0 {
            return CoreTxRead::Failed(rc);
        }
        if !found {
            return CoreTxRead::Missing;
        }
        if tx_bytes_ptr.is_null() || tx_bytes_len == 0 {
            return CoreTxRead::Unreadable("handed over no transaction bytes");
        }
        // SAFETY: the host guarantees `tx_bytes_ptr` points to
        // `tx_bytes_len` valid bytes until the free callback —
        // `_bytes_guard` keeps that window open until this returns.
        let tx_slice = unsafe { slice::from_raw_parts(tx_bytes_ptr, tx_bytes_len) };
        match dashcore::Transaction::consensus_decode(&mut &tx_slice[..]) {
            Ok(transaction) => CoreTxRead::Found {
                context_kind,
                block_height,
                block_hash,
                block_timestamp,
                transaction,
            },
            Err(_) => CoreTxRead::Unreadable("its transaction bytes do not decode"),
        }
    }
}

impl PlatformWalletPersistence for FFIPersister {
    // Fan-out coverage note: `pending_contact_crypto_added` /
    // `pending_contact_crypto_cleared` have no vtable slots yet, so the
    // deferred contact-crypto queue is NOT durable on FFI hosts. A load
    // queues the account builds missing for the restored contacts again
    // (`DashPayView::queue_missing_contact_accounts`); the recurring sweep
    // re-enqueues the rest after a restart. Wire host callbacks before
    // relying on a restart-immediate drain of any other op.

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.declared_capabilities
            .intersection(self.callback_capabilities())
    }

    fn persist_tracked_masternodes(
        &self,
        network: dashcore::Network,
        records: &[platform_wallet::masternode::TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        // No callback ⇒ the honest default: a session-scoped no-op. The
        // TRACKED_MASTERNODES capability bit is not attested in that case,
        // so callers know the difference.
        let Some(persist) = self
            .tracked_masternodes_callbacks
            .persist_tracked_masternodes
        else {
            return Ok(());
        };
        let network_c =
            CString::new(network.to_string()).expect("network names contain no interior NUL");
        // Own every string for the duration of the call.
        let storage: Vec<(Option<CString>, CString)> = records
            .iter()
            .map(|record| {
                let label = record.label.as_deref().and_then(|l| CString::new(l).ok());
                let snapshot = CString::new(platform_wallet::masternode::snapshot_to_json(
                    &record.snapshot,
                ))
                .expect("snapshot JSON contains no interior NUL");
                (label, snapshot)
            })
            .collect();
        let rows: Vec<TrackedMasternodeFFI> = records
            .iter()
            .zip(storage.iter())
            .map(|(record, (label, snapshot))| TrackedMasternodeFFI {
                pro_tx_hash: record.pro_tx_hash,
                label: label
                    .as_ref()
                    .map(|l| l.as_ptr())
                    .unwrap_or(std::ptr::null()),
                added_at: record.added_at,
                snapshot_json: snapshot.as_ptr(),
            })
            .collect();
        let rc = unsafe {
            persist(
                self.callbacks.context,
                network_c.as_ptr(),
                if rows.is_empty() {
                    std::ptr::null()
                } else {
                    rows.as_ptr()
                },
                rows.len(),
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_persist_tracked_masternodes_fn returned error code {rc}"),
            ));
        }
        Ok(())
    }

    fn load_pending_broadcasts(
        &self,
        wallet_id: WalletId,
    ) -> Result<StoredPendingBroadcasts, PersistenceError> {
        let (Some(load), Some(free)) = (
            self.load_wallet_pending_broadcasts_callback,
            self.load_wallet_pending_broadcasts_free_callback,
        ) else {
            return Ok(StoredPendingBroadcasts::default());
        };
        let mut rows: *const PendingBroadcastFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe {
            load(
                self.callbacks.context,
                wallet_id.as_ptr(),
                &mut rows,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_wallet_pending_broadcasts_fn returned error code {rc}"),
            ));
        }
        // A count with no array is not an empty answer: a transaction would
        // be forgotten.
        if rows.is_null() && count != 0 {
            return Err(PersistenceError::backend(
                "on_load_wallet_pending_broadcasts_fn returned a count with no buffer",
            ));
        }
        // SAFETY: the host lends `count` entries and their bytes until `free`.
        let stored = unsafe { read_pending_broadcasts(rows, count) };
        unsafe { free(self.callbacks.context, rows, count) };
        Ok(stored)
    }

    fn load_core_history_for_accounting(
        &self,
        wallet_id: WalletId,
    ) -> Result<Option<UnaccountedHistory>, PersistenceError> {
        // A backfill that could not be stored or completed, or not as one
        // round, is not worth reading.
        let (Some(load), Some(free), Some(_), Some(_), Some(_), Some(_)) = (
            self.load_core_history_for_accounting_callback,
            self.load_core_history_for_accounting_free_callback,
            self.persist_transaction_accounting_callback,
            self.persist_core_history_accounted_callback,
            self.callbacks.on_changeset_begin_fn,
            self.callbacks.on_changeset_end_fn,
        ) else {
            return Ok(None);
        };
        let mut backfilled = false;
        let mut rows_ptr: *const CoreHistoryTransactionFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe {
            load(
                self.callbacks.context,
                wallet_id.as_ptr(),
                &mut backfilled,
                &mut rows_ptr,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_core_history_for_accounting_fn returned error code {rc}"),
            ));
        }
        if rows_ptr.is_null() && count > 0 {
            unsafe { free(self.callbacks.context, rows_ptr, count) };
            return Err(PersistenceError::backend(format!(
                "on_load_core_history_for_accounting_fn reported {count} transactions \
                 but handed over no array"
            )));
        }
        // `from_raw_parts` requires the array's byte length to fit in
        // `isize::MAX`; an implausible host count is a broken answer, not
        // something to slice (or to preallocate for).
        let fits = count
            .checked_mul(std::mem::size_of::<CoreHistoryTransactionFFI>())
            .is_some_and(|byte_len| byte_len <= isize::MAX as usize);
        if !fits {
            unsafe { free(self.callbacks.context, rows_ptr, count) };
            return Err(PersistenceError::backend(format!(
                "on_load_core_history_for_accounting_fn reported {count} transactions, \
                 more than an array can hold"
            )));
        }
        let mut unaccounted = UnaccountedHistory::default();
        if !rows_ptr.is_null() && count > 0 {
            // SAFETY: the host lends `count` rows at `rows_ptr` until `free`
            // below, and `count` is checked above to be a valid slice length.
            let rows = unsafe { slice::from_raw_parts(rows_ptr, count) };
            for row in rows {
                let bytes = unsafe { slice_from_raw(row.tx_bytes, row.tx_bytes_len) };
                match dashcore::consensus::encode::deserialize::<dashcore::Transaction>(bytes) {
                    Ok(transaction) => unaccounted.transactions.push(transaction),
                    // Counted, so the backfill stays open until the body
                    // decodes (a stub can receive its body later).
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "load: an undecodable stored transaction keeps the accounting backfill open"
                        );
                        unaccounted.undecodable += 1;
                    }
                }
            }
        }
        unsafe { free(self.callbacks.context, rows_ptr, count) };
        Ok((!backfilled).then_some(unaccounted))
    }

    /// The backfill's rows and, when `complete`, its completion marker, as
    /// one round under `round_lock`: they commit together or not at all, and
    /// never land in another wallet's open round.
    fn store_history_accounting(
        &self,
        wallet_id: WalletId,
        rows: &[WalletAccounting],
        complete: bool,
    ) -> Result<(), PersistenceError> {
        let (Some(persist_rows), Some(accounted)) = (
            self.persist_transaction_accounting_callback,
            self.persist_core_history_accounted_callback,
        ) else {
            return Ok(());
        };
        let outcome = self.run_round(&wallet_id, "the accounting backfill", |outcome| {
            if !rows.is_empty() {
                let rows: Vec<TransactionAccountingFFI> =
                    rows.iter().map(TransactionAccountingFFI::from).collect();
                let result = unsafe {
                    persist_rows(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        rows.as_ptr(),
                        rows.len(),
                    )
                };
                if result != 0 {
                    outcome.record(result);
                }
            }
            if complete && outcome.is_success() {
                let result = unsafe { accounted(self.callbacks.context, wallet_id.as_ptr()) };
                if result != 0 {
                    outcome.record(result);
                }
            }
        })?;
        match outcome.failure_kind() {
            Some(kind) => Err(PersistenceError::backend_with_kind(
                self.reportable_round_kind(kind),
                "the accounting backfill round failed and was rolled back",
            )),
            None => Ok(()),
        }
    }

    fn load_tracked_masternodes(
        &self,
        network: dashcore::Network,
    ) -> Result<Vec<platform_wallet::masternode::TrackedMasternode>, PersistenceError> {
        let Some(load) = self.tracked_masternodes_callbacks.load_tracked_masternodes else {
            return Ok(Vec::new());
        };
        // Fail closed on a half-wired pair: without the free callback the
        // host-allocated rows could never be returned, so every load would
        // leak. Same rule as the shielded load/free arms.
        let Some(free) = self
            .tracked_masternodes_callbacks
            .load_tracked_masternodes_free
        else {
            return Err(PersistenceError::backend(
                "on_load_tracked_masternodes_fn requires on_load_tracked_masternodes_free_fn; \
                 wire both or neither",
            ));
        };
        let network_c =
            CString::new(network.to_string()).expect("network names contain no interior NUL");
        let mut rows_ptr: *const TrackedMasternodeFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe {
            load(
                self.callbacks.context,
                network_c.as_ptr(),
                &mut rows_ptr,
                &mut count,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_tracked_masternodes_fn returned error code {rc}"),
            ));
        }
        if rows_ptr.is_null() && count > 0 {
            unsafe { free(self.callbacks.context, rows_ptr, count) };
            return Err(PersistenceError::backend(format!(
                "on_load_tracked_masternodes_fn reported {count} tracked masternodes \
                 but handed over no array"
            )));
        }
        let mut out = Vec::with_capacity(count);
        if !rows_ptr.is_null() && count > 0 {
            let rows = unsafe { slice::from_raw_parts(rows_ptr, count) };
            for row in rows {
                let label = if row.label.is_null() {
                    None
                } else {
                    unsafe { CStr::from_ptr(row.label) }
                        .to_str()
                        .ok()
                        .map(str::to_string)
                };
                let snapshot = if row.snapshot_json.is_null() {
                    platform_wallet::masternode::TrackedMasternodeSnapshot::default()
                } else {
                    platform_wallet::masternode::snapshot_from_json(
                        unsafe { CStr::from_ptr(row.snapshot_json) }
                            .to_str()
                            .unwrap_or(""),
                    )
                };
                out.push(platform_wallet::masternode::TrackedMasternode {
                    pro_tx_hash: row.pro_tx_hash,
                    label,
                    added_at: row.added_at,
                    snapshot,
                });
            }
        }
        unsafe { free(self.callbacks.context, rows_ptr, count) };
        Ok(out)
    }

    fn stores_dashpay_backfill(&self) -> bool {
        // The record reaches the host only through its extension slot; a
        // host without it cannot store one, nor replace one it holds. And
        // coverage vouches for the cursor it rides with, which reaches the
        // host only through the changeset callback: `store` withholds every
        // covering record from a host without one, so claiming the record
        // here would let the owning layer count coverage as stored that the
        // host never received. Such a host is treated like any other that
        // cannot keep coverage durably, which still sends it the empty
        // record that clears coverage it holds.
        self.wallet_dashpay_backfill_callback.is_some()
            && self.callbacks.on_persist_wallet_changeset_fn.is_some()
    }

    /// A round of its own that carries the recipient alone: the begin
    /// callback, `on_persist_asset_lock_identity_recipient_fn` for the
    /// outpoint (with no upsert of its row before it), and the end callback,
    /// which commits it or rolls it back. The host applies the recipient to
    /// the row it stores and refuses (non-zero) when it stores none or the
    /// row records another identity. The round writes nothing else, so a
    /// failed one applied nothing. Needs the round brackets
    /// (`ATOMIC_CHANGESETS`) and the recipient slot.
    fn assign_asset_lock_identity_recipient(
        &self,
        wallet_id: WalletId,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        let Some(persist_recipient) = self
            .tracked_masternodes_callbacks
            .persist_asset_lock_identity_recipient
        else {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "assigning an asset-lock identity recipient needs the identity-recipient slot",
            ));
        };
        let out_point_bytes = outpoint_to_bytes(&out_point);
        let identity_bytes = identity.to_buffer();
        let outcome = self.run_round(
            &wallet_id,
            "assigning an asset-lock identity recipient",
            |outcome| {
                let result = unsafe {
                    persist_recipient(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        out_point_bytes.as_ptr(),
                        identity_bytes.as_ptr(),
                    )
                };
                if result != 0 {
                    outcome.record(result);
                }
            },
        )?;
        match outcome.failure_kind() {
            Some(kind) => Err(PersistenceError::backend_with_kind(
                kind,
                format!("the identity recipient at {out_point} was not assigned"),
            )),
            None => Ok(()),
        }
    }

    /// A round of its own that carries the fork alone, so what the host stored
    /// before it belongs to the replaced blocks and what it stores after it to
    /// the new ones.
    fn store_chain_truncation(
        &self,
        wallet_id: WalletId,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<dashcore::Txid>>, PersistenceError> {
        let Some(follow) = self.chain_truncation_callback() else {
            return Ok(None);
        };
        let mut planner = ChainForkPlannerFFI::new(truncation);
        let host_truncation = planner.truncation();
        let planner_ptr = std::ptr::addr_of_mut!(planner);
        let outcome = self.run_round(&wallet_id, "following a chain fork", |outcome| {
            let result = unsafe {
                follow(
                    self.callbacks.context,
                    wallet_id.as_ptr(),
                    &host_truncation,
                    planner_ptr,
                )
            };
            if result != 0 {
                outcome.record(result);
            } else if unsafe { !(*planner_ptr).is_planned() } {
                // Nobody knows what such a host removed, if anything.
                tracing::error!("the host followed a chain fork without asking for a plan");
                outcome.record_fatal();
            }
        })?;
        match (outcome.failure_kind(), planner.into_plan()) {
            (None, Some(plan)) => Ok(Some(plan.removed.into_iter().collect())),
            (kind, _) => Err(PersistenceError::backend_with_kind(
                kind.unwrap_or(PersistenceErrorKind::Fatal),
                format!(
                    "the host did not follow the chain fork at height {}",
                    truncation.height
                ),
            )),
        }
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        // Serialize the ENTIRE begin→per-kind→end round against every
        // other round producer (see `round_lock`'s field doc and
        // dashpay/platform#4069). The lock is a synchronous
        // `parking_lot::Mutex`, NOT a `tokio::sync::Mutex`: `store()`
        // is a synchronous trait method invoked directly (blocking) from
        // both async tasks and blocking FFI entry points, so an async
        // mutex cannot be `.await`ed here and `blocking_lock()` panics
        // inside a runtime. Serialization — not async yielding — is the
        // requirement; callers already block for the round's duration, so
        // the sync mutex only adds waiting under genuine round contention.
        let mut round = self.round_lock.lock();

        // An empty backfill record is an invalidation: Rust sends one to
        // clear coverage the host handed back on load, before publishing a
        // wallet that will scan without it. A host without the backfill slot
        // can still hand coverage back — its load path decodes the record
        // whether or not the write slot is wired — but it cannot replace it.
        // Acknowledging the round would leave that coverage on disk beside
        // cursors scanned without its accounts, for a later session with the
        // slot to trust. So the round fails before anything is applied, and
        // the publication with it (dashpay/platform#4302 review).
        if self.wallet_dashpay_backfill_callback.is_none()
            && changeset
                .dashpay_backfill
                .as_ref()
                .is_some_and(|record| record.is_empty())
        {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "the host holds a DashPay backfill record but registered no backfill \
                 callback to invalidate it",
            ));
        }

        // Recipients reach only a host that attests
        // `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`: both slots, the row writer
        // and a declared atomic round, which commits the row and its
        // recipients or neither. The wallet records recipients for no other
        // host, and `load` refuses any such host that hands some back, so an
        // upsert carrying them for one is refused here, before its first
        // write: a host that commits each callback on its own would otherwise
        // keep the writes sent ahead of it, or the row without its payees.
        if !self
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS)
            && changeset.asset_locks.as_ref().is_some_and(|al_cs| {
                al_cs
                    .asset_locks
                    .values()
                    .any(|entry| entry.platform_address_recipients.is_some())
            })
        {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "an asset-lock upsert carries Platform-address recipients the host \
                 cannot record; the round was refused before any write",
            ));
        }

        // Open the round on the Rust side (rejects a nested begin / an
        // unclean round left open by a prior unwind — error, never
        // panic). Matched 1:1 with the `round.end_round()` below.
        round.begin_round()?;

        // Bracket the whole per-kind callback sequence with a
        // begin/end pair so clients (Swift, etc.) can treat the
        // round as a single atomic transaction: begin opens a
        // batch, each per-kind callback mutates staged state, and
        // end either commits (`success == true`) or rolls back
        // (`success == false`). `success` flips to false on any
        // sub-callback returning non-zero; the result is advisory
        // for clients (Swift uses it to decide save vs rollback).
        if let Some(cb) = self.callbacks.on_changeset_begin_fn {
            let result = unsafe { cb(self.callbacks.context, wallet_id.as_ptr()) };
            if result != 0 {
                // A nonzero begin means the client could NOT open its
                // transaction. Proceeding would run every per-kind
                // callback against no batch and then fire an unmatched
                // `end`. Close the Rust-side round (so `in_round` doesn't
                // wedge) and fail now, before any per-kind write — nothing
                // was applied, so the host's own classification of `result`
                // is reported as-is.
                let _ = round.end_round();
                return Err(persist_callback_error(
                    result,
                    format!(
                        "changeset-begin callback returned error code {result}; \
                     round aborted before any write"
                    ),
                ));
            }
        }
        let mut outcome = RoundOutcome::default();
        // Whether this round's `synced_height` reached the host. A backfill
        // record rides the round that lowers the cursor it vouches for, and
        // must not reach the host when that cursor did not: a host without
        // atomic rounds would keep the coverage over its old cursor, and no
        // rollback on this side can take it back (dashpay/platform#4302
        // review).
        let mut cursor_delivered = false;

        // Wallet-registration metadata. Fires at most once per round
        // (registration emits the entry; subsequent rounds carry
        // `wallet_metadata: None` so no callback fires).
        if let Some(meta) = changeset.wallet_metadata.as_ref() {
            if let Some(cb) = self.callbacks.on_persist_wallet_metadata_fn {
                let result = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        meta.network.into(),
                        meta.wallet_group_id.as_ptr(),
                        meta.birth_height,
                    )
                };
                if result != 0 {
                    eprintln!(
                        "Wallet metadata persistence callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                }
            }
        }

        // Per-account registration entries. The `_xpub_bytes_storage`
        // Vec keeps the bincoded xpub buffers alive for the callback
        // window — `AccountSpecFFI.account_xpub_bytes` borrows into
        // it. Same lifetime discipline the prior dedicated callback
        // used.
        if !changeset.account_registrations.is_empty()
            || !changeset.provider_key_account_registrations.is_empty()
        {
            if let Some(cb) = self.callbacks.on_persist_account_registrations_fn {
                match build_account_specs_for_callback(
                    &changeset.account_registrations,
                    &changeset.provider_key_account_registrations,
                ) {
                    Ok((specs, _xpub_bytes_storage)) => {
                        let result = unsafe {
                            cb(
                                self.callbacks.context,
                                wallet_id.as_ptr(),
                                specs.as_ptr(),
                                specs.len(),
                            )
                        };
                        // Force the spec / byte buffers to live until after
                        // the callback even though their drop happens on
                        // scope exit anyway.
                        drop(specs);
                        drop(_xpub_bytes_storage);
                        if result != 0 {
                            eprintln!(
                                "Account registrations persistence callback returned error code {}",
                                result
                            );
                            outcome.record(result);
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to encode account registration specs: {}", e);
                        outcome.record_fatal();
                    }
                }
            }
        }

        // Accounts registered again in this round drop their stored pool
        // rows after their registration and before the round's snapshots:
        // rebuilt under another xpub, an account derives other addresses at
        // the same indices. The slot is size-negotiated; a host without it
        // is not asked and keeps the old rows, as before the slot existed.
        // Neither is a host whose rounds are not atomic: it could not take
        // the deletion back when a later callback of this round fails.
        if !changeset.account_pool_resets.is_empty()
            && self
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS)
        {
            if let Some(cb) = self.reset_account_address_pools_callback {
                let specs = build_account_pool_reset_specs(&changeset.account_pool_resets);
                let result = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        specs.as_ptr(),
                        specs.len(),
                    )
                };
                if result != 0 {
                    eprintln!(
                        "Account address pool reset callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                }
            }
        }

        // Per-account address-pool snapshots. The `_string_storage`
        // Vec keeps every owned `CString` alive for the callback
        // window; `_address_storage` keeps every per-pool
        // `Vec<CoreAddressEntryFFI>` alive (each pool holds pointers
        // into a sibling string buffer); `_pools` is the heap-array
        // the callback iterates over.
        if !changeset.account_address_pools.is_empty() {
            if let Some(cb) = self.callbacks.on_persist_account_address_pools_fn {
                match build_address_pools_for_callback(&changeset.account_address_pools) {
                    Ok((pools, _address_storage, _string_storage)) => {
                        let result = unsafe {
                            cb(
                                self.callbacks.context,
                                wallet_id.as_ptr(),
                                pools.as_ptr(),
                                pools.len(),
                            )
                        };
                        drop(pools);
                        drop(_address_storage);
                        drop(_string_storage);
                        if result != 0 {
                            eprintln!(
                                "Account address pools persistence callback returned error code {}",
                                result
                            );
                            outcome.record(result);
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to encode account address pool entries: {}", e);
                        outcome.record_fatal();
                    }
                }
            }
        }

        // Send incremental address balance updates before merging.
        if let Some(ref addr_cs) = changeset.platform_addresses {
            if let Some(cb) = self.callbacks.on_persist_address_balances_fn {
                let entries: Vec<AddressBalanceEntryFFI> = addr_cs
                    .addresses
                    .iter()
                    .map(|entry| AddressBalanceEntryFFI {
                        address: entry.address.into(),
                        balance: entry.funds.balance,
                        nonce: entry.funds.nonce,
                        account_index: entry.account_index,
                        address_index: entry.address_index,
                        as_of_height: entry.funds.as_of_height,
                    })
                    .collect();
                if !entries.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Address balance persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // The `P2pqkh` addresses ride their own size-negotiated extension
            // slot: the entry above holds a 20-byte hash and no key type. A
            // wallet whose host lacks the slot holds no such address, so it
            // has none to send.
            if !addr_cs.p2pqkh_addresses.is_empty() {
                if let Some(cb) = self.persist_p2pqkh_addresses_callback {
                    let entries: Vec<P2pqkhAddressEntryFFI> = addr_cs
                        .p2pqkh_addresses
                        .iter()
                        .map(P2pqkhAddressEntryFFI::from)
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "P2PQKH address persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Send core wallet changeset (accounts, transactions, UTXOs).
        if let Some(ref core_cs) = changeset.core {
            // Fan out gap-limit-extension addresses BEFORE the wallet
            // changeset itself: the changeset's UTXOs reference these
            // addresses, and the Swift-side `upsertUtxo`'s
            // `coreAddress` link lookup is keyed on the address row
            // existing. Emitting the pool snapshot first means a
            // brand-new TXO landing on a freshly-derived address
            // finds the matching `PersistentCoreAddress` in the same
            // changeset round and the cascade-delete chain stays
            // intact. Reuses `on_persist_account_address_pools_fn`
            // so the Swift side handles both registration-time emit
            // and event-time emit through `persistAccountAddresses`
            // — single Swift code path covers both.
            if !core_cs.addresses_derived.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_account_address_pools_fn {
                    match build_address_pools_from_derived(&core_cs.addresses_derived) {
                        Ok((pools, _address_storage, _string_storage)) => {
                            let result = unsafe {
                                cb(
                                    self.callbacks.context,
                                    wallet_id.as_ptr(),
                                    pools.as_ptr(),
                                    pools.len(),
                                )
                            };
                            drop(pools);
                            drop(_address_storage);
                            drop(_string_storage);
                            if result != 0 {
                                eprintln!(
                                    "Derived-address persistence callback returned error code {}",
                                    result
                                );
                                outcome.record(result);
                            }
                        }
                        Err(e) => {
                            eprintln!("Failed to encode derived address pool entries: {}", e);
                            outcome.record_fatal();
                        }
                    }
                }
            }

            // Fan out used-flag flips AFTER the derived-address emit:
            // a tx can land on a freshly-derived address in the same
            // round, and the Swift-side `persistAccountAddresses`
            // overwrites `isUsed` with whatever the latest emit says —
            // derived-first (`is_used: false`) then marked-used
            // (`is_used: true`) leaves the row correctly flipped.
            // These entries carry the authoritative post-mark
            // `AddressInfo` from the wallet's pools (see
            // `CoreChangeSet::addresses_marked_used`), so reusing the
            // whole-pool snapshot encoder is exact, not approximate.
            if !core_cs.addresses_marked_used.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_account_address_pools_fn {
                    let entries =
                        group_marked_used_into_pool_entries(&core_cs.addresses_marked_used);
                    match build_address_pools_for_callback(&entries) {
                        Ok((pools, _address_storage, _string_storage)) => {
                            let result = unsafe {
                                cb(
                                    self.callbacks.context,
                                    wallet_id.as_ptr(),
                                    pools.as_ptr(),
                                    pools.len(),
                                )
                            };
                            drop(pools);
                            drop(_address_storage);
                            drop(_string_storage);
                            if result != 0 {
                                eprintln!(
                                    "Marked-used address persistence callback returned error code {}",
                                    result
                                );
                                outcome.record(result);
                            }
                        }
                        Err(e) => {
                            eprintln!("Failed to encode marked-used address pool entries: {}", e);
                            outcome.record_fatal();
                        }
                    }
                }
            }

            // The engine's credit verdicts ride their own size-negotiated
            // extension slot (see the layout note on `WalletChangeSetFFI`)
            // and are fired BEFORE the changeset callback: a persister that
            // derives its UTXO rows from record roles needs the verdicts in
            // hand while it materialises this round's `utxos_added`
            // entries, or it stages the very phantom row the verdict exists
            // to prevent. Fired only when the round carries a verdict, so a
            // host without the slot — or a round where every output was
            // credited — behaves exactly as before.
            if !core_cs.utxo_credit_verdicts.is_empty() {
                if let Some(cb) = self.wallet_changeset_utxo_verdicts_callback {
                    let verdicts = build_utxo_credit_verdicts_for_callback(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            verdicts.as_ptr(),
                            verdicts.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Wallet changeset credit-verdict persistence callback returned error \
                             code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            if let Some(cb) = self.callbacks.on_persist_wallet_changeset_fn {
                let ffi_cs = WalletChangeSetFFI::from_changeset(core_cs);
                let result = unsafe { cb(self.callbacks.context, wallet_id.as_ptr(), &ffi_cs) };
                unsafe { free_wallet_changeset_ffi(&ffi_cs) };
                if result != 0 {
                    eprintln!(
                        "Wallet changeset persistence callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                } else if core_cs.synced_height.is_some() {
                    cursor_delivered = true;
                }
            }

            // After the changeset callback, so the coins the round brings are
            // there to be marked. A mined record does not show its lock.
            if !core_cs.instant_locks_for_non_final_records.is_empty() {
                if let Some(cb) = self.wallet_changeset_instant_locks_callback {
                    let txids = build_instant_locks_for_callback(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            txids.as_ptr(),
                            txids.len(),
                        )
                    };
                    if result != 0 {
                        tracing::error!(
                            result,
                            "the host did not store the round's InstantSend locks"
                        );
                        outcome.record(result);
                    }
                }
            }

            // Per-wallet accounting rides its own size-negotiated slot: the
            // frozen `TransactionRecordFFI` stride cannot say "this record
            // carries no accounting", and this row can, by being absent.
            // Fired after the changeset callback so the host already holds
            // the transaction rows these belong to.
            if let Some(cb) = self.persist_transaction_accounting_callback {
                let rows: Vec<TransactionAccountingFFI> = core_cs
                    .accounting()
                    .map(|row| TransactionAccountingFFI::from(&row))
                    .collect();
                if !rows.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            rows.as_ptr(),
                            rows.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Transaction accounting persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // Account balances ride their own size-negotiated extension
            // slot: the frozen `AccountChangeSetFFI` cannot grow balance
            // fields (see the layout note on `WalletChangeSetFFI`). Fired
            // right after the changeset callback, so an account row that
            // callback upserts in this round already exists when its balance
            // arrives, and only when the round carries balances. A host
            // without the slot keeps its stored account balances at zero.
            if !core_cs.account_balances.is_empty() {
                if let Some(cb) = self.wallet_changeset_account_balances_callback {
                    let balances = build_account_balances_for_callback(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            balances.as_ptr(),
                            balances.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Wallet changeset account-balance persistence callback returned \
                             error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // The numeric chainlock height rides its own size-negotiated
            // extension slot for the same layout reason the sweeps below do:
            // the bincode blob on the changeset struct is opaque to a
            // non-Rust host, and the frozen `WalletChangeSetFFI` cannot grow
            // a numeric field. Fired before the sweeps so a round carrying
            // both has the boundary stored before any tombstone the sweep
            // writes could be measured against it.
            if let Some(cl) = core_cs.last_applied_chain_lock.as_ref() {
                if let Some(cb) = self.wallet_changeset_chain_lock_height_callback {
                    let result =
                        unsafe { cb(self.callbacks.context, wallet_id.as_ptr(), cl.block_height) };
                    if result != 0 {
                        eprintln!(
                            "Wallet changeset chainlock-height persistence callback returned \
                             error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // The round's sweeps ride their own size-negotiated extension
            // callback rather than the changeset struct (see the layout note
            // on `WalletChangeSetFFI`), fired after the changeset callback
            // and after the chainlock-height slot, still inside the same
            // begin/end bracket — so the additive half of the round, a
            // wallet-relevant winner's own record included, is already
            // staged when the removal decides which links point at a dead
            // transaction.
            //
            // A host without the slot simply never sees them, and this block
            // stays silent about that on purpose: such a host can never
            // attest `CORE_SWEEP_REMOVAL` (the derivation below requires the
            // slot structurally), so the round is refused one layer up
            // instead. NOTE: that refusal is the watermark-strip gate in the
            // core bridge, beside the producer that fills `sweeps` — nothing
            // in THIS crate consults `CORE_SWEEP_REMOVAL`.
            if !core_cs.sweeps.is_empty() {
                if let Some(cb) = self.wallet_changeset_sweeps_callback {
                    let (batches, _batch_storage) = build_sweep_batches_for_callback(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            batches.as_ptr(),
                            batches.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Wallet changeset sweeps persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // Outpoint locks ride their own size-negotiated extension slot:
            // a lock needs no coin behind it, so it has no place among the
            // per-account UTXO rows of the frozen changeset struct. Fired
            // last in the core block, only when the round changes a lock. A
            // host without the slot keeps locks for the session only and
            // cannot attest `OUTPOINT_LOCKS`.
            if !core_cs.outpoint_locks.is_empty() {
                if let Some(cb) = self.wallet_changeset_outpoint_locks_callback {
                    let locks = build_outpoint_locks_for_callback(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            locks.as_ptr(),
                            locks.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Wallet changeset outpoint-lock persistence callback returned error \
                             code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // After the records of the round, whose transactions' rows it
            // deletes.
            if !core_cs.pending_broadcasts.is_empty() {
                if let Some(cb) = self.wallet_changeset_pending_broadcasts_callback {
                    let pending = PendingBroadcastRows::of(core_cs);
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            pending.rows.as_ptr(),
                            pending.rows.len(),
                        )
                    };
                    if result != 0 {
                        tracing::error!(
                            code = result,
                            "the host refused the round's pending broadcasts"
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // The DashPay backfill record rides its own size-negotiated slot,
        // after the core changeset callback so the lowered cursor a rescan
        // round carries is staged before the record that vouches for it.
        // Whole-record semantics: the host replaces what it holds.
        //
        // A host that registered no changeset callback stores no cursor at
        // all, so no record can vouch for one it holds: it never receives
        // the record, not even on a record-only round. Withholding only the
        // cursor-bearing round is not enough — that round still returns
        // `Ok`, the reconcile records its cursor as durable, and a later
        // record-only round would then deliver coverage beside a host cursor
        // that never moved.
        //
        // Nor does a host whose rounds are not atomic: callbacks that run
        // after this one (identities, payments, tokens, shielded) can still
        // fail the round, and such a host would keep the cursor and the
        // coverage from a round Rust reports as failed — coverage that then
        // suppresses the rescan on the next launch. Only a host attesting
        // `ATOMIC_CHANGESETS` rolls the whole round back, record included.
        //
        // Both gates guard COVERAGE. An empty record covers no contact, so it
        // vouches for no cursor and is safe beside any, on any host. It is
        // how Rust invalidates coverage a host already holds:
        // `settle_published_backfill` sends one before publishing a wallet to
        // a host that cannot keep coverage durably, so the host cannot
        // restore an earlier run's coverage beside cursors this run scanned
        // without it. Withholding it here would let `store` return `Ok` with
        // the old coverage still on disk. So an empty record goes to every
        // host with the slot, and a failing callback fails the round, which
        // fails the publication. A host without the slot never received a
        // record, so it holds none to invalidate.
        let host_stores_cursors = self.callbacks.on_persist_wallet_changeset_fn.is_some()
            && self
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS);
        let backfill_cursor_owed = changeset
            .core
            .as_ref()
            .is_some_and(|core| core.synced_height.is_some());
        if let Some(record) = changeset.dashpay_backfill.as_ref().filter(|record| {
            record.is_empty()
                || (host_stores_cursors && (!backfill_cursor_owed || cursor_delivered))
        }) {
            if let Some(cb) = self.wallet_dashpay_backfill_callback {
                let covered = build_dashpay_backfill_covered_for_callback(record);
                let result = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        record.floor,
                        record.rewound_from,
                        if covered.is_empty() {
                            std::ptr::null()
                        } else {
                            covered.as_ptr()
                        },
                        covered.len(),
                    )
                };
                if result != 0 {
                    eprintln!(
                        "Wallet DashPay backfill persistence callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                }
            }
        }

        // Send identity scalar changeset — upserts and removals.
        // Swift handler maps these onto `PersistentIdentity` row
        // upserts / tombstones.
        if let Some(ref id_cs) = changeset.identities {
            if let Some(cb) = self.callbacks.on_persist_identities_fn {
                // Build heap-allocated mirrors. Scoped so the Vec
                // drops only after the free-loop runs even if the
                // callback invocation panics.
                let mut upserts: Vec<IdentityEntryFFI> = id_cs
                    .identities
                    .values()
                    .map(|entry| {
                        IdentityEntryFFI::from_entry_with_profiles(
                            entry,
                            changeset.dashpay_profiles.as_ref(),
                        )
                    })
                    .collect();
                let removed: Vec<[u8; 32]> =
                    id_cs.removed.iter().map(|id| id.to_buffer()).collect();
                let result = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        upserts.as_ptr(),
                        upserts.len(),
                        if removed.is_empty() {
                            std::ptr::null()
                        } else {
                            removed.as_ptr()
                        },
                        removed.len(),
                    )
                };
                // Release every heap-allocated field on the FFI
                // entries before the Vec drops its storage.
                for entry in upserts.iter_mut() {
                    unsafe { free_identity_entry_ffi(entry) };
                }
                if result != 0 {
                    eprintln!(
                        "Identity changeset persistence callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                }
            }
        }

        // Stamp sidecars share the begin/end transaction with identity scalars.
        // Run after the legacy callback has staged any new identity rows.
        if let (Some(id_cs), Some(cb)) = (
            changeset.identities.as_ref(),
            self.persist_identity_balance_block_time_callback,
        ) {
            for entry in id_cs.identities.values() {
                // The restore ABI carries only identities owned by this wallet.
                // Clear any previous sidecar when ownership is absent or changed;
                // observed identities must not leave an unrestorable watermark.
                let stamp = entry
                    .last_updated_balance_block_time
                    .filter(|_| entry.wallet_id == Some(wallet_id))
                    .map(crate::types::BlockTime::from);
                let rc = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        entry.id.as_bytes().as_ptr(),
                        stamp.as_ref().map_or(std::ptr::null(), |stamp| stamp),
                    )
                };
                if rc != 0 {
                    outcome.record(rc);
                }
            }
            for identity_id in &id_cs.removed {
                let rc = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        identity_id.as_bytes().as_ptr(),
                        std::ptr::null(),
                    )
                };
                if rc != 0 {
                    outcome.record(rc);
                }
            }
        }

        // Send DashPay payment-history rows — the `dashpay_payments_overlay`
        // ONLY. `record_dashpay_payment`, the single writer for every
        // payment mutation (live sends, confirm-sweep flips, reconstruction
        // upserts), emits exactly the changed `(owner, txid)` row on the
        // overlay, so per-round work here is bounded by the delta. The
        // full-map `IdentityEntry.dashpay_payments` snapshots riding
        // `changeset.identities` are deliberately NOT projected: replaying
        // an identity's complete history on every snapshot (including
        // unrelated scalar mutations) is unbounded per-call work as history
        // grows, against the persistence trait's bounded-work guidance —
        // history bootstrap is the host restore buffer's job, and the
        // getter-backed reconciler covers gaps. Fires AFTER the identities
        // callback so a brand-new owner's `PersistentIdentity` row is
        // already staged in the same round when the host resolves the
        // payment's owner link.
        if let Some(ref overlay) = changeset.dashpay_payments_overlay {
            if let Some(cb) = self.callbacks.on_persist_dashpay_payments_fn {
                let (entries, _string_storage) = build_payment_persist_entries(overlay);
                if !entries.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    drop(entries);
                    drop(_string_storage);
                    if result != 0 {
                        eprintln!(
                            "DashPay payment persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Send identity-keys changeset — per-key upserts +
        // `(identity_id, key_id)` removals. Maps onto Swift's
        // `PersistentPublicKey` rows.
        if let Some(ref keys_cs) = changeset.identity_keys {
            if let Some(cb) = self.callbacks.on_persist_identity_keys_fn {
                let mut upserts: Vec<IdentityKeyEntryFFI> = keys_cs
                    .upserts
                    .values()
                    .map(IdentityKeyEntryFFI::from_entry)
                    .collect();
                let removed: Vec<IdentityKeyRemovalFFI> = keys_cs
                    .removed
                    .iter()
                    .map(|(id, key_id)| IdentityKeyRemovalFFI {
                        identity_id: id.to_buffer(),
                        key_id: *key_id,
                    })
                    .collect();
                let result = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        upserts.as_ptr(),
                        upserts.len(),
                        if removed.is_empty() {
                            std::ptr::null()
                        } else {
                            removed.as_ptr()
                        },
                        removed.len(),
                    )
                };
                for entry in upserts.iter_mut() {
                    unsafe { free_identity_key_entry_ffi(entry) };
                }
                if result != 0 {
                    eprintln!(
                        "Identity keys changeset persistence callback returned error code {}",
                        result
                    );
                    outcome.record(result);
                }
            }
        }

        // Send token-balance changeset — `(identity_id, token_id) ->
        // balance` upserts and `(identity_id, token_id)` tombstones.
        // Maps onto Swift's `PersistentTokenBalance` rows.
        if let Some(ref tb_cs) = changeset.token_balances {
            if let Some(cb) = self.callbacks.on_persist_token_balances_fn {
                let upserts: Vec<TokenBalanceUpsertFFI> = tb_cs
                    .balances
                    .iter()
                    .map(|((iid, tid), amount)| TokenBalanceUpsertFFI {
                        identity_id: iid.to_buffer(),
                        token_id: tid.to_buffer(),
                        balance: *amount,
                    })
                    .collect();
                let removals: Vec<TokenBalanceRemovalFFI> = tb_cs
                    .removed_balances
                    .iter()
                    .map(|(iid, tid)| TokenBalanceRemovalFFI {
                        identity_id: iid.to_buffer(),
                        token_id: tid.to_buffer(),
                    })
                    .collect();
                if !upserts.is_empty() || !removals.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            if upserts.is_empty() {
                                std::ptr::null()
                            } else {
                                upserts.as_ptr()
                            },
                            upserts.len(),
                            if removals.is_empty() {
                                std::ptr::null()
                            } else {
                                removals.as_ptr()
                            },
                            removals.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Token balance persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Send asset-lock changeset — tracked-lock upserts (one row
        // per credit output, addressed by outpoint) and outpoint
        // tombstones (consumed-by-registration removals). Maps onto
        // Swift's `PersistentAssetLock` rows.
        //
        // A host with no row writer keeps no tracked-lock rows: `load`
        // refuses any it hands back. So a row write or removal for it is a
        // no-op with nothing on disk to disagree with, as it is for an
        // in-memory host (an empty callback table) cleaning up a lock SPV
        // refused to send.
        if let Some(ref al_cs) = changeset.asset_locks {
            // Every upsert here may be sent: the check before the round
            // refused any carrying recipients the host cannot record.
            let recipients_writer = self
                .tracked_masternodes_callbacks
                .persist_asset_lock_platform_address_recipients;
            let rows: Vec<&platform_wallet::changeset::AssetLockEntry> =
                al_cs.asset_locks.values().collect();
            if let Some(cb) = self.callbacks.on_persist_asset_locks_fn {
                let (upserts, _storage) = build_asset_lock_entries(&rows);
                let removed: Vec<[u8; 36]> = al_cs.removed.iter().map(outpoint_to_bytes).collect();
                if !upserts.is_empty() || !removed.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            if upserts.is_empty() {
                                std::ptr::null()
                            } else {
                                upserts.as_ptr()
                            },
                            upserts.len(),
                            if removed.is_empty() {
                                std::ptr::null()
                            } else {
                                removed.as_ptr()
                            },
                            removed.len(),
                        )
                    };
                    // Pin both byte-buffer storage (`_storage`) and
                    // the FFI Vec until after the callback so the
                    // pointers stay valid through the C call.
                    drop(upserts);
                    drop(_storage);
                    if result != 0 {
                        eprintln!(
                            "Asset lock persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
            // Preserve the legacy row stride. UUIDs are an additive sidecar,
            // written only after their base rows in the same atomic round.
            for entry in rows.iter().copied() {
                if let Some(operation_id) = entry.operation_id {
                    let Some(cb) = self
                        .tracked_masternodes_callbacks
                        .persist_asset_lock_operation_id
                    else {
                        outcome.record(1);
                        continue;
                    };
                    let out_point = outpoint_to_bytes(&entry.out_point);
                    let rc = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            out_point.as_ptr(),
                            operation_id.as_ptr(),
                        )
                    };
                    if rc != 0 {
                        outcome.record(rc);
                    }
                }
            }
            // The shielded recipient is a second additive sidecar. Unlike the
            // UUID, a host without the slot is not failed: every Type 18
            // funding now carries a recipient, and a host that cannot keep it
            // simply resumes as it always did (the caller names the recipient).
            if let Some(cb) = self
                .tracked_masternodes_callbacks
                .persist_asset_lock_shielded_recipient
            {
                for entry in rows.iter().copied() {
                    let Some(recipient) = entry.shielded_recipient else {
                        continue;
                    };
                    let out_point = outpoint_to_bytes(&entry.out_point);
                    let rc = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            out_point.as_ptr(),
                            recipient.as_ptr(),
                        )
                    };
                    if rc != 0 {
                        outcome.record(rc);
                    }
                }
            } else if rows.iter().any(|entry| entry.shielded_recipient.is_some()) {
                tracing::debug!(
                    "host has no shielded-recipient persistence slot; the recipient of a \
                     shielded asset-lock funding is not persisted with its row"
                );
            }
            // The identity recipient is a third sidecar. The wallet records one
            // only for a host that attests `ASSET_LOCK_IDENTITY_RECIPIENTS`,
            // which needs this slot, so a recipient with no slot to take it
            // fails the round, as a UUID does, rather than being dropped.
            for entry in rows.iter().copied() {
                let Some(identity) = entry.identity_recipient else {
                    continue;
                };
                let Some(cb) = self
                    .tracked_masternodes_callbacks
                    .persist_asset_lock_identity_recipient
                else {
                    outcome.record(1);
                    continue;
                };
                let out_point = outpoint_to_bytes(&entry.out_point);
                let identity = identity.to_buffer();
                let rc = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        out_point.as_ptr(),
                        identity.as_ptr(),
                    )
                };
                if rc != 0 {
                    outcome.record(rc);
                }
            }
            // The Platform-address recipients are a fourth sidecar, with the
            // identity recipient's rule: the wallet records them only for a
            // host that attests `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`, so
            // recipients with no slot to take them fail the round.
            for entry in rows.iter().copied() {
                let Some(recipients) = entry.platform_address_recipients.as_ref() else {
                    continue;
                };
                // The check before the round let recipients through only for
                // an attested host, and attestation needs this slot; should
                // one still arrive without it, the round fails rather than
                // committing the row without its payees.
                let Some(cb) = recipients_writer else {
                    outcome.record(1);
                    continue;
                };
                let bytes = recipients.to_bytes();
                let out_point = outpoint_to_bytes(&entry.out_point);
                let rc = unsafe {
                    cb(
                        self.callbacks.context,
                        wallet_id.as_ptr(),
                        out_point.as_ptr(),
                        bytes.as_ptr(),
                        bytes.len(),
                    )
                };
                if rc != 0 {
                    outcome.record(rc);
                }
            }
        }

        // Send invitation changeset — DIP-13 sent-invitation records, one
        // upsert row per funded voucher (keyed by outpoint) plus outpoint
        // tombstones. All-POD entries, so no owned-buffer storage to pin.
        // Maps onto Swift's `PersistentInvitation` rows.
        if let Some(ref inv_cs) = changeset.invitations {
            if let Some(cb) = self.callbacks.on_persist_invitations_fn {
                let upsert_refs: Vec<&platform_wallet::changeset::InvitationEntry> =
                    inv_cs.invitations.values().collect();
                let upserts = build_invitation_entries(&upsert_refs);
                let removed: Vec<[u8; 36]> = inv_cs.removed.iter().map(outpoint_to_bytes).collect();
                if !upserts.is_empty() || !removed.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            if upserts.is_empty() {
                                std::ptr::null()
                            } else {
                                upserts.as_ptr()
                            },
                            upserts.len(),
                            if removed.is_empty() {
                                std::ptr::null()
                            } else {
                                removed.as_ptr()
                            },
                            removed.len(),
                        )
                    };
                    drop(upserts);
                    if result != 0 {
                        eprintln!(
                            "Invitation persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Send the DPNS username-marketplace changeset — one upsert row
        // per wallet identity and tracked `domain` document, plus
        // tombstones naming both. Maps onto the host's DPNS-name rows,
        // whose marketplace columns (price, sale status, counterparty)
        // these rows own.
        //
        // Fires AFTER the identities callback so a brand-new identity's
        // row is already staged in the same round when the host resolves
        // a marketplace row's owning identity.
        if let Some(ref dpns_cs) = changeset.dpns_name_states {
            if let Some(cb) = self.dpns_name_states_callback {
                let upsert_refs: Vec<&platform_wallet::changeset::DpnsNameStateEntry> =
                    dpns_cs.names.values().collect();
                let mut upserts = build_dpns_name_state_entries(&upsert_refs);
                let removed: Vec<DpnsNameStateKeyFFI> = dpns_cs
                    .removed
                    .iter()
                    .map(DpnsNameStateKeyFFI::from)
                    .collect();
                if !upserts.is_empty() || !removed.is_empty() {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            if upserts.is_empty() {
                                std::ptr::null()
                            } else {
                                upserts.as_ptr()
                            },
                            upserts.len(),
                            if removed.is_empty() {
                                std::ptr::null()
                            } else {
                                removed.as_ptr()
                            },
                            removed.len(),
                        )
                    };
                    // Release the per-row label strings on EVERY path,
                    // including the callback-reported-failure one, before
                    // the Vec drops its storage.
                    unsafe { free_dpns_name_state_entries(&mut upserts) };
                    if result != 0 {
                        eprintln!(
                            "DPNS name state persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Send DashPay contact-request changeset.
        //
        // The flat upsert array is built by walking every source
        // bucket on the changeset:
        //   - `sent_requests`     ⇒ one outgoing row per entry
        //   - `incoming_requests` ⇒ one incoming row per entry
        //   - `established`       ⇒ two rows per entry (the underlying
        //     outgoing + incoming `ContactRequest` on
        //     `EstablishedContact`) so the Swift uniqueness key
        //     `(network, owner, contact, is_outgoing)` upserts both
        //     directions cleanly. The auto-establishment contract on
        //     the Rust side drops any matching `sent_requests` /
        //     `incoming_requests` entry when promoting to established,
        //     so this projection never produces a duplicate row in a
        //     single round.
        //
        // Removal arrays mirror the changeset's two tombstone fields
        // 1:1 — Swift deletes rows by `(owner, contact, is_outgoing)`
        // with the direction implied by which bucket they came from.
        if let Some(ref contacts_cs) = changeset.contacts {
            if let Some(cb) = self.callbacks.on_persist_contacts_fn {
                let mut upserts: Vec<ContactRequestFFI> = Vec::with_capacity(
                    contacts_cs.sent_requests.len()
                        + contacts_cs.incoming_requests.len()
                        + contacts_cs.established.len() * 2,
                );
                for (key, entry) in &contacts_cs.sent_requests {
                    upserts.push(ContactRequestFFI::from_outgoing(
                        key.owner_id.to_buffer(),
                        key.recipient_id.to_buffer(),
                        &entry.request,
                    ));
                }
                for (key, entry) in &contacts_cs.incoming_requests {
                    upserts.push(ContactRequestFFI::from_incoming(
                        key.owner_id.to_buffer(),
                        key.sender_id.to_buffer(),
                        &entry.request,
                    ));
                }
                for (key, established) in &contacts_cs.established {
                    // Replicate the relationship's broken-channel flag
                    // and owner-private metadata (alias/note/hidden —
                    // contactInfo, M3) onto BOTH the outgoing and
                    // incoming row — they are properties of the
                    // established pair, not of one direction, so the
                    // Swift handler persists them on each
                    // `(owner, contact, is_outgoing)` row.
                    upserts.push(ContactRequestFFI::from_established_outgoing(
                        key.owner_id.to_buffer(),
                        key.recipient_id.to_buffer(),
                        &established.outgoing_request,
                        established.payment_channel_broken,
                        established.alias.as_deref(),
                        established.note.as_deref(),
                        established.is_hidden,
                        &established.accepted_accounts,
                        established.external_account_reference,
                    ));
                    upserts.push(ContactRequestFFI::from_established_incoming(
                        key.owner_id.to_buffer(),
                        key.recipient_id.to_buffer(),
                        &established.incoming_request,
                        established.payment_channel_broken,
                        established.alias.as_deref(),
                        established.note.as_deref(),
                        established.is_hidden,
                        // Direction-specific: the contact's account label
                        // rides only the incoming row.
                        established.contact_account_label.as_deref(),
                        &established.accepted_accounts,
                        established.external_account_reference,
                        established.contact_shielded_address,
                    ));
                }
                let removed_sent: Vec<ContactRequestRemovalFFI> = contacts_cs
                    .removed_sent
                    .iter()
                    .map(|key| ContactRequestRemovalFFI {
                        owner_id: key.owner_id.to_buffer(),
                        contact_id: key.recipient_id.to_buffer(),
                    })
                    .collect();
                let removed_incoming: Vec<ContactRequestRemovalFFI> = contacts_cs
                    .removed_incoming
                    .iter()
                    .map(|key| ContactRequestRemovalFFI {
                        owner_id: key.owner_id.to_buffer(),
                        contact_id: key.sender_id.to_buffer(),
                    })
                    .collect();
                // Per-sender ignore deltas, keyed `(owner, sender)`. The
                // `ignored` set projects to rows with `is_ignored == true`
                // (persist the ignored-sender row); the `unignored` set to
                // rows with `is_ignored == false` (delete it). Both ride a
                // single array so the host applies a mixed delta in one
                // callback.
                let ignored: Vec<ContactIgnoredSenderFFI> =
                    contacts_cs
                        .ignored
                        .iter()
                        .map(|(owner, sender)| ContactIgnoredSenderFFI::new(owner, sender, true))
                        .chain(contacts_cs.unignored.iter().map(|(owner, sender)| {
                            ContactIgnoredSenderFFI::new(owner, sender, false)
                        }))
                        .collect();
                if !upserts.is_empty()
                    || !removed_sent.is_empty()
                    || !removed_incoming.is_empty()
                    || !ignored.is_empty()
                {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            if upserts.is_empty() {
                                std::ptr::null()
                            } else {
                                upserts.as_ptr()
                            },
                            upserts.len(),
                            if removed_sent.is_empty() {
                                std::ptr::null()
                            } else {
                                removed_sent.as_ptr()
                            },
                            removed_sent.len(),
                            if removed_incoming.is_empty() {
                                std::ptr::null()
                            } else {
                                removed_incoming.as_ptr()
                            },
                            removed_incoming.len(),
                            if ignored.is_empty() {
                                std::ptr::null()
                            } else {
                                ignored.as_ptr()
                            },
                            ignored.len(),
                        )
                    };
                    // Release every heap-allocated payload before the
                    // outer Vec drops its storage.
                    if !upserts.is_empty() {
                        unsafe { free_contact_requests_ffi(upserts.as_mut_ptr(), upserts.len()) };
                    }
                    if result != 0 {
                        eprintln!(
                            "Contact persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // The private contact request scan state, after the contacts it was
        // read with. Identities the round removed take theirs with them.
        if let Some(cb) = self
            .tracked_masternodes_callbacks
            .persist_private_contact_scan_state
        {
            let rows = PrivateContactScanStateRows::new(
                changeset.contacts.as_ref(),
                changeset.identities.as_ref().map(|id_cs| &id_cs.removed),
            );
            if !rows.is_empty() {
                let rc = unsafe { rows.persist(cb, self.callbacks.context, &wallet_id) };
                if rc != 0 {
                    eprintln!(
                        "Private contact request scan state persistence callback returned error code {}",
                        rc
                    );
                    outcome.record(rc);
                }
            }
        }

        // Send sync state updates.
        if let Some(ref addr_cs) = changeset.platform_addresses {
            if let Some(cb) = self.callbacks.on_persist_sync_state_fn {
                let height = addr_cs.sync_height.unwrap_or(0);
                let timestamp = addr_cs.sync_timestamp.unwrap_or(0);
                let recent = addr_cs.last_known_recent_block.unwrap_or(0);
                if addr_cs.sync_height.is_some()
                    || addr_cs.sync_timestamp.is_some()
                    || addr_cs.last_known_recent_block.is_some()
                {
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            height,
                            timestamp,
                            recent,
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Sync state persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }
        }

        // Shielded changeset (Orchard): four flat callback batches
        // mirroring the four `ShieldedChangeSet` fields. Notes
        // first so a follow-up `mark_spent` for the same nullifier
        // upserts onto an existing row instead of falling on
        // missing-row floor.
        #[cfg(feature = "shielded")]
        if let Some(ref shielded_cs) = changeset.shielded {
            use crate::shielded_persistence::*;

            // 1) notes_saved
            if !shielded_cs.notes_saved.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_notes_fn {
                    // Flatten the per-subwallet map into a single
                    // contiguous Vec so the callback gets one
                    // `entries: *const ShieldedNoteFFI` slice. The
                    // host copies `note_data` bytes during the call.
                    let entries: Vec<ShieldedNoteFFI> = shielded_cs
                        .notes_saved
                        .iter()
                        .flat_map(|(id, notes)| {
                            notes.iter().map(|n| ShieldedNoteFFI {
                                wallet_id: id.wallet_id,
                                account_index: id.account_index,
                                position: n.position,
                                cmx: n.cmx,
                                nullifier: n.nullifier,
                                block_height: n.block_height,
                                is_spent: u8::from(n.is_spent),
                                value: n.value,
                                note_data_ptr: n.note_data.as_ptr(),
                                note_data_len: n.note_data.len(),
                            })
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded notes persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // 2) nullifiers_spent
            if !shielded_cs.nullifiers_spent.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_nullifiers_spent_fn {
                    let entries: Vec<ShieldedNullifierSpentFFI> = shielded_cs
                        .nullifiers_spent
                        .iter()
                        .flat_map(|(id, nfs)| {
                            nfs.iter().map(|nf| ShieldedNullifierSpentFFI {
                                wallet_id: id.wallet_id,
                                account_index: id.account_index,
                                nullifier: *nf,
                            })
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded nullifier-spent persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // 3) outgoing_notes (OVK-recovered send history). Each
            //    `memo_ptr` borrows into the changeset's owned `memo`
            //    Vec, which lives for the whole `store()` call, so the
            //    pointer stays valid for the callback window (same
            //    discipline as `note_data_ptr` above).
            if !shielded_cs.outgoing_notes.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_outgoing_notes_fn {
                    let entries: Vec<ShieldedOutgoingNoteFFI> = shielded_cs
                        .outgoing_notes
                        .iter()
                        .flat_map(|(id, notes)| {
                            notes.iter().filter_map(|n| {
                                // `recipient` is a 43-byte raw Orchard address
                                // stored as a `Vec` (serde-derive only covers
                                // arrays <= 32). It is always exactly 43 bytes
                                // from OVK recovery; reject (skip + warn) a
                                // malformed row rather than silently zero-padding
                                // it into a wrong address.
                                let recipient: [u8; 43] = match n.recipient.as_slice().try_into() {
                                    Ok(r) => r,
                                    Err(_) => {
                                        tracing::warn!(
                                            recipient_len = n.recipient.len(),
                                            "skipping outgoing-note persist row: \
                                                 recipient is not the expected 43 bytes"
                                        );
                                        return None;
                                    }
                                };
                                Some(ShieldedOutgoingNoteFFI {
                                    wallet_id: id.wallet_id,
                                    account_index: id.account_index,
                                    cmx: n.cmx,
                                    recipient,
                                    value: n.value,
                                    block_height: n.block_height,
                                    memo_ptr: n.memo.as_ptr(),
                                    memo_len: n.memo.len(),
                                })
                            })
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded outgoing-notes persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // 4) synced_indices
            if !shielded_cs.synced_indices.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_synced_indices_fn {
                    let entries: Vec<ShieldedSyncedIndexFFI> = shielded_cs
                        .synced_indices
                        .iter()
                        .map(|(id, &idx)| ShieldedSyncedIndexFFI {
                            wallet_id: id.wallet_id,
                            account_index: id.account_index,
                            last_synced_index: idx,
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded synced-index persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // 5) viewing keys (raw 96-byte FVK encodings). Fixed-size
            //    rows, no borrowed pointers. A malformed length can
            //    only come from a corrupted changeset; skip + warn so
            //    one bad row doesn't sink the flush.
            if !shielded_cs.viewing_keys.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_viewing_keys_fn {
                    let entries: Vec<ShieldedViewingKeyFFI> = shielded_cs
                        .viewing_keys
                        .iter()
                        .filter_map(|(id, fvk)| {
                            let fvk_bytes: [u8; 96] = match fvk.as_slice().try_into() {
                                Ok(b) => b,
                                Err(_) => {
                                    tracing::warn!(
                                        fvk_len = fvk.len(),
                                        "skipping viewing-key persist row: \
                                             FVK is not the expected 96 bytes"
                                    );
                                    return None;
                                }
                            };
                            Some(ShieldedViewingKeyFFI {
                                wallet_id: id.wallet_id,
                                account_index: id.account_index,
                                fvk_bytes,
                            })
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded viewing-key persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                }
            }

            // 6) activity entries (derived activity log). The variable-
            //    length fields (counterparty / memo / cmx + nullifier
            //    arrays) borrow into `backing`, a Vec of owned byte
            //    buffers that outlives the callback — same pointer-validity
            //    discipline as `note_data_ptr` / `memo_ptr` above. The
            //    host upserts by `(wallet_id, account_index, entry_id)`.
            if !shielded_cs.activity_entries.is_empty() {
                if let Some(cb) = self.callbacks.on_persist_shielded_activity_fn {
                    // One pass pairs each entry with its owned cmx /
                    // nullifier buffers STRUCTURALLY (same tuple), so the
                    // pointer-into-backing invariant can't silently
                    // mis-pair if either side is ever filtered or
                    // reordered. The buffers live in `rows` (immutable
                    // once built) for the whole callback window; an inner
                    // `Vec<u8>`'s heap allocation is stable even as the
                    // outer Vec grows.
                    let rows: Vec<(
                        &platform_wallet::wallet::shielded::SubwalletId,
                        &platform_wallet::wallet::shielded::ShieldedActivityEntry,
                        Vec<u8>,
                        Vec<u8>,
                    )> = shielded_cs
                        .activity_entries
                        .iter()
                        .flat_map(|(id, entries)| entries.iter().map(move |e| (id, e)))
                        .map(|(id, e)| {
                            let mut cmx_buf = Vec::with_capacity(e.note_cmxs.len() * 32);
                            for c in &e.note_cmxs {
                                cmx_buf.extend_from_slice(c);
                            }
                            let mut nf_buf = Vec::with_capacity(e.spent_nullifiers.len() * 32);
                            for n in &e.spent_nullifiers {
                                nf_buf.extend_from_slice(n);
                            }
                            (id, e, cmx_buf, nf_buf)
                        })
                        .collect();
                    let entries: Vec<ShieldedActivityFFI> = rows
                        .iter()
                        .map(|(id, e, cmx_buf, nf_buf)| {
                            let (identity_id, has_identity_id) = match &e.kind {
                                platform_wallet::wallet::shielded::ShieldedActivityKind::IdentityCreate {
                                    identity_id,
                                }
                                | platform_wallet::wallet::shielded::ShieldedActivityKind::ShieldFromIdentity {
                                    identity_id,
                                }
                                | platform_wallet::wallet::shielded::ShieldedActivityKind::IdentityTopUp {
                                    identity_id,
                                }
                                | platform_wallet::wallet::shielded::ShieldedActivityKind::TokenUnshield {
                                    identity_id: Some(identity_id),
                                } => (*identity_id, 1u8),
                                _ => ([0u8; 32], 0u8),
                            };
                            let (counterparty_ptr, counterparty_len) = match &e.counterparty {
                                Some(c) if !c.is_empty() => (c.as_ptr(), c.len()),
                                _ => (std::ptr::null(), 0),
                            };
                            let (memo_ptr, memo_len) = match &e.memo {
                                Some(m) if !m.is_empty() => (m.as_ptr(), m.len()),
                                _ => (std::ptr::null(), 0),
                            };
                            ShieldedActivityFFI {
                                wallet_id: id.wallet_id,
                                account_index: id.account_index,
                                entry_id: e.id,
                                kind_tag: e.kind.tag(),
                                direction: activity_direction_tag(&e.direction),
                                status: activity_status_tag(&e.status),
                                amount: e.amount,
                                fee: e.fee.unwrap_or(0),
                                has_fee: u8::from(e.fee.is_some()),
                                block_height: e.block_height.unwrap_or(0),
                                has_block_height: u8::from(e.block_height.is_some()),
                                created_at_ms: e.created_at_ms,
                                min_note_position: e.min_note_position.unwrap_or(0),
                                has_min_note_position: u8::from(e.min_note_position.is_some()),
                                identity_id,
                                has_identity_id,
                                counterparty_ptr,
                                counterparty_len,
                                memo_ptr,
                                memo_len,
                                // Match the documented "valid or null"
                                // contract (and the counterparty/memo
                                // siblings): an empty Vec's `as_ptr()` is
                                // a dangling non-null sentinel, so emit a
                                // real null when there's nothing to point
                                // at.
                                note_cmxs_ptr: if cmx_buf.is_empty() {
                                    std::ptr::null()
                                } else {
                                    cmx_buf.as_ptr()
                                },
                                note_cmxs_count: cmx_buf.len() / 32,
                                spent_nullifiers_ptr: if nf_buf.is_empty() {
                                    std::ptr::null()
                                } else {
                                    nf_buf.as_ptr()
                                },
                                spent_nullifiers_count: nf_buf.len() / 32,
                            }
                        })
                        .collect();
                    let result = unsafe {
                        cb(
                            self.callbacks.context,
                            wallet_id.as_ptr(),
                            entries.as_ptr(),
                            entries.len(),
                        )
                    };
                    if result != 0 {
                        eprintln!(
                            "Shielded activity persistence callback returned error code {}",
                            result
                        );
                        outcome.record(result);
                    }
                    // `rows` and `entries` drop here, after the callback
                    // has copied everything it needs.
                    drop(rows);
                }
            }
        }

        // Close the round. Clients use this to commit (if the round
        // succeeded) or roll back (otherwise) the
        // staged writes accumulated across the per-kind callbacks
        // above, making the whole store() call a single atomic
        // transaction from their perspective.
        if let Some(cb) = self.callbacks.on_changeset_end_fn {
            let result = unsafe {
                cb(
                    self.callbacks.context,
                    wallet_id.as_ptr(),
                    outcome.is_success(),
                )
            };
            if result != 0 {
                eprintln!("Changeset-end callback returned error code {}", result);
                // Either way `store()` must return `Err`, so the caller does
                // NOT advance / clear its in-memory state (pending queues,
                // cleared drain entries, ignored-sender deltas) against data
                // that never reached durable storage. What differs is what the
                // caller may then do about it.
                if outcome.is_success() {
                    // A clean round: `end` is the COMMIT (the SwiftData atomic
                    // `save()`), and its failure applied nothing. The host's
                    // classification of that is legitimate.
                    outcome.record(result);
                } else {
                    // A failing round: `end` fired with `success = false` to
                    // drive the ROLLBACK, and it failed. The round's
                    // disposition is now unknown, whatever the host classifies
                    // it as — and unknown is never retryable, because a
                    // re-issued changeset merges by appending.
                    outcome.record_fatal();
                }
            }
        }

        // Close the round: its `end` callback has fired (committing or
        // rolling back the client transaction), or there was no end
        // callback wired. Clear the state-machine flag now — BEFORE any
        // early return below — so a rejected round doesn't wedge the
        // persister into permanent "round already open" rejection on the
        // next `store()`. (`end_round` only errors on an unmatched end,
        // which cannot happen here since `begin_round` succeeded above.)
        round.end_round()?;

        if let Some(kind) = outcome.failure_kind() {
            return Err(PersistenceError::backend_with_kind(
                self.reportable_round_kind(kind),
                "one or more persistence callbacks failed; changeset was rolled back",
            ));
        }

        // Preserve the legacy notification phase. With an end callback, the
        // host transaction is already committed and a notification failure is
        // advisory. Without that atomic boundary, preserve the established
        // `store()` error contract for legacy hosts that use this callback as
        // their durable-write boundary.
        if let Some(cb) = self.callbacks.on_store_fn {
            let result = unsafe { cb(self.callbacks.context, wallet_id.as_ptr()) };
            if result != 0 {
                if self.callbacks.on_changeset_end_fn.is_some() {
                    eprintln!(
                        "Persistence store callback returned post-commit error code {result}; \
                         ignored"
                    );
                } else {
                    // No end callback, so the per-kind writes already landed
                    // individually and the round is not all-or-nothing —
                    // `reportable_round_kind` withholds a retryable verdict.
                    return Err(PersistenceError::backend_with_kind(
                        self.reportable_round_kind(persist_rc_kind(result)),
                        format!("Persistence store callback returned error code {result}"),
                    ));
                }
            }
        }

        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        // Host loaders may read the same context that store() stages into.
        // Keep base rows and every sidecar in one committed snapshot: a load
        // between per-kind callbacks and end must never expose a Consumed row
        // whose commit can still fail. Callbacks must not re-enter this API.
        let round = self.round_lock.lock();
        if round.in_round {
            return Err(PersistenceError::backend(
                "FFIPersister: cannot restore from an unclosed changeset round",
            ));
        }
        // Checked before any path that returns a start state: without the
        // wallet list callback, or with no wallet in the list, no wallet's
        // addresses are asked for, and the load would succeed without them.
        self.check_p2pqkh_address_declaration()?;
        // Likewise before any row is restored: a declared recipient store
        // without its loader would hand recorded payments back as owned.
        self.check_platform_address_recipients_declaration()?;
        // If Swift hasn't wired up `on_load_wallet_list_fn` there's
        // nothing to restore — treat as a fresh client.
        let Some(load_cb) = self.callbacks.on_load_wallet_list_fn else {
            return Ok(ClientStartState::default());
        };

        // Swift allocates the entries array (and every nested byte
        // buffer); we read it under a `Guard` that calls the matching
        // free callback on drop, so failures inside the loop don't
        // leak.
        let mut entries_ptr: *const WalletRestoreEntryFFI = std::ptr::null();
        let mut count: usize = 0;
        let rc = unsafe { load_cb(self.callbacks.context, &mut entries_ptr, &mut count) };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_load_wallet_list_fn returned error code {}", rc),
            ));
        }
        let _guard = LoadGuard {
            context: self.callbacks.context,
            free_fn: self.callbacks.on_load_wallet_list_free_fn,
            entries: entries_ptr,
            count,
        };

        let mut out = ClientStartState::default();
        if entries_ptr.is_null() && count != 0 {
            return Err(PersistenceError::backend(
                "wallet restore: missing row buffer",
            ));
        }
        // The marked scan state records no restored identity takes, by wallet:
        // a wallet the host no longer holds keeps them too.
        let mut retained = BTreeMap::new();
        if count == 0 {
            self.load_retained_private_contact_scan_states(&mut out, retained)?;
            return Ok(out);
        }

        // SAFETY: Swift guarantees `entries_ptr` points to `count`
        // contiguous `WalletRestoreEntryFFI` values for the lifetime
        // of the callback window. `_guard` ensures the free callback
        // fires before we leave this function.
        let entries = unsafe { slice::from_raw_parts(entries_ptr, count) };
        for entry in entries {
            if out.wallets.contains_key(&entry.wallet_id) {
                return Err(PersistenceError::backend(
                    "wallet restore: duplicate wallet ID",
                ));
            }
            // A tracked-lock row the host cannot rewrite or delete would
            // outlive the `Consumed` status and the sweep that end it, and
            // reload as pending. Such a host stores no row writes (see
            // `store`), so it may restore none.
            if entry.tracked_asset_locks_count > 0
                && self.callbacks.on_persist_asset_locks_fn.is_none()
            {
                return Err(PersistenceError::backend(
                    "wallet restore: tracked asset locks restored without an asset-lock row writer",
                ));
            }
            let (mut wallet_state, platform_address_state) = build_wallet_start_state(entry)?;
            if let Some(cb) = self
                .tracked_masternodes_callbacks
                .load_asset_lock_operation_id
            {
                load_asset_lock_operation_ids(
                    cb,
                    self.callbacks.context,
                    &entry.wallet_id,
                    &mut wallet_state.unused_asset_locks,
                )?;
            }
            if let Some(cb) = self
                .tracked_masternodes_callbacks
                .load_asset_lock_shielded_recipient
            {
                load_asset_lock_shielded_recipients(
                    cb,
                    self.callbacks.context,
                    &entry.wallet_id,
                    &mut wallet_state.unused_asset_locks,
                )?;
            }
            // Read only for a host that attests the recipient contract, not
            // one that merely wires the slot: an undeclared loader may run
            // before its schema exists, and its error would abort the whole
            // load. A host that attests it keeps read errors fatal.
            if let Some(cb) = self
                .tracked_masternodes_callbacks
                .load_asset_lock_identity_recipient
                .filter(|_| {
                    self.persistence_capabilities()
                        .contains(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS)
                })
            {
                load_asset_lock_identity_recipients(
                    cb,
                    self.callbacks.context,
                    &entry.wallet_id,
                    &mut wallet_state.unused_asset_locks,
                )?;
            }
            // Read whenever the slot is wired, whatever the host may write now:
            // unlike the identity sidecar, whose missing recipient refuses a
            // resume, a record not read here would leave the row recording
            // none, and an owned resume would consume someone else's payment.
            // A failing loader therefore fails the load, and so do recipients
            // handed back by a host not attested the recipient store: the
            // wallet records them for no such host (see `store`), so this one
            // stopped attesting it, and its rounds could not keep them.
            if let Some(cb) = self
                .tracked_masternodes_callbacks
                .load_asset_lock_platform_address_recipients
            {
                load_asset_lock_platform_address_recipients(
                    cb,
                    self.callbacks.context,
                    &entry.wallet_id,
                    &mut wallet_state.unused_asset_locks,
                )?;
                if !self
                    .persistence_capabilities()
                    .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS)
                    && wallet_state
                        .unused_asset_locks
                        .values()
                        .flat_map(|locks| locks.values())
                        .any(|lock| lock.platform_address_recipients.is_some())
                {
                    return Err(PersistenceError::backend(
                        "wallet restore: Platform-address recipients restored by a host \
                         not attested ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS",
                    ));
                }
            }
            if let (Some(load), Some(free)) = (
                self.tracked_masternodes_callbacks
                    .load_private_contact_scan_state,
                self.tracked_masternodes_callbacks
                    .load_private_contact_scan_state_free,
            ) {
                // Read only for a host whose capabilities meet the wallet's
                // rule for keeping the state (`PRIVATE_CONTACT_SCAN_STATE_RESTART`:
                // the state with atomic changesets); the manager drops any
                // other host's copy at load.
                if self
                    .persistence_capabilities()
                    .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
                {
                    let unapplied = load_private_contact_scan_state(
                        load,
                        free,
                        self.callbacks.context,
                        &entry.wallet_id,
                        &mut wallet_state.identity_manager,
                    )?;
                    if !unapplied.is_empty() {
                        retained.insert(entry.wallet_id, unapplied);
                    }
                }
            }
            self.restore_locked_outpoints(&entry.wallet_id, &mut wallet_state.wallet_info)?;
            let platform_address_state = with_p2pqkh_addresses(
                platform_address_state,
                self.load_p2pqkh_addresses(&entry.wallet_id)?,
            );
            if let Some(cb) = self.load_identity_balance_block_time_callback {
                for identities in wallet_state.identity_manager.wallet_identities.values_mut() {
                    for managed in identities.values_mut() {
                        let mut found = false;
                        let mut stamp = crate::types::BlockTime {
                            height: 0,
                            core_height: 0,
                            timestamp: 0,
                        };
                        let rc = unsafe {
                            cb(
                                self.callbacks.context,
                                entry.wallet_id.as_ptr(),
                                managed.id().as_bytes().as_ptr(),
                                &mut found,
                                &mut stamp,
                            )
                        };
                        if rc != 0 {
                            return Err(persist_callback_error(
                                rc,
                                "Loading identity balance block time failed".to_string(),
                            ));
                        }
                        managed.last_updated_balance_block_time = found.then(|| stamp.into());
                    }
                }
            }
            out.wallets.insert(entry.wallet_id, wallet_state);
            if let Some(platform_address_state) = platform_address_state {
                out.platform_addresses
                    .insert(entry.wallet_id, platform_address_state);
            }
        }
        self.load_retained_private_contact_scan_states(&mut out, retained)?;

        // Restore shielded sub-wallet state if the host has wired
        // up the optional callbacks. Notes and per-subwallet sync
        // states travel separately so the host can populate them
        // from independent SwiftData fetch descriptors. Both arms
        // walk the same `(wallet_id, account_index)` key space and
        // funnel into a single `SubwalletId` map on
        // `ClientStartState.shielded`.
        #[cfg(feature = "shielded")]
        {
            use crate::shielded_persistence::*;
            use platform_wallet::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
            use platform_wallet::wallet::shielded::{
                ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection, ShieldedNote,
                ShieldedOutgoingNote, SubwalletId,
            };

            let mut shielded_state = ShieldedSyncStartState::default();

            // Fail fast on a half-wired callback pair: a loader without
            // its matching free callback leaks the host-allocated buffer
            // on every successful load (the guard's `Drop` is a no-op
            // when `free_fn` is `None`).
            if self.callbacks.on_load_shielded_notes_fn.is_some()
                != self.callbacks.on_load_shielded_notes_free_fn.is_some()
            {
                return Err(PersistenceError::backend(
                    "on_load_shielded_notes_fn and on_load_shielded_notes_free_fn must be \
                     provided together",
                ));
            }
            if self.callbacks.on_load_shielded_sync_states_fn.is_some()
                != self
                    .callbacks
                    .on_load_shielded_sync_states_free_fn
                    .is_some()
            {
                return Err(PersistenceError::backend(
                    "on_load_shielded_sync_states_fn and on_load_shielded_sync_states_free_fn \
                     must be provided together",
                ));
            }
            if self.callbacks.on_load_shielded_outgoing_notes_fn.is_some()
                != self
                    .callbacks
                    .on_load_shielded_outgoing_notes_free_fn
                    .is_some()
            {
                return Err(PersistenceError::backend(
                    "on_load_shielded_outgoing_notes_fn and \
                     on_load_shielded_outgoing_notes_free_fn must be provided together",
                ));
            }

            // 1) notes
            if let Some(load_notes) = self.callbacks.on_load_shielded_notes_fn {
                let mut notes_ptr: *const ShieldedNoteRestoreFFI = std::ptr::null();
                let mut notes_count: usize = 0;
                let rc =
                    unsafe { load_notes(self.callbacks.context, &mut notes_ptr, &mut notes_count) };
                if rc != 0 {
                    return Err(persist_callback_error(
                        rc,
                        format!("on_load_shielded_notes_fn returned error code {}", rc),
                    ));
                }
                struct NotesGuard {
                    context: *mut c_void,
                    free_fn: Option<
                        unsafe extern "C" fn(
                            context: *mut c_void,
                            entries: *const ShieldedNoteRestoreFFI,
                            count: usize,
                        ),
                    >,
                    entries: *const ShieldedNoteRestoreFFI,
                    count: usize,
                }
                impl Drop for NotesGuard {
                    fn drop(&mut self) {
                        if let Some(free_fn) = self.free_fn {
                            unsafe { free_fn(self.context, self.entries, self.count) };
                        }
                    }
                }
                let _notes_guard = NotesGuard {
                    context: self.callbacks.context,
                    free_fn: self.callbacks.on_load_shielded_notes_free_fn,
                    entries: notes_ptr,
                    count: notes_count,
                };
                if !notes_ptr.is_null() && notes_count > 0 {
                    let slice = unsafe { slice::from_raw_parts(notes_ptr, notes_count) };
                    for ffi in slice {
                        if ffi.note_data_ptr.is_null() || ffi.note_data_len == 0 {
                            continue;
                        }
                        let note_data = unsafe {
                            std::slice::from_raw_parts(ffi.note_data_ptr, ffi.note_data_len)
                                .to_vec()
                        };
                        let id = SubwalletId::new(ffi.wallet_id, ffi.account_index);
                        let entry = shielded_state
                            .per_subwallet
                            .entry(id)
                            .or_insert_with(ShieldedSubwalletStartState::default);
                        entry.notes.push(ShieldedNote {
                            position: ffi.position,
                            cmx: ffi.cmx,
                            nullifier: ffi.nullifier,
                            block_height: ffi.block_height,
                            is_spent: ffi.is_spent != 0,
                            value: ffi.value,
                            note_data,
                        });
                    }
                }
            }

            // 2) outgoing (sent) notes recovered via OVK
            if let Some(load_outgoing) = self.callbacks.on_load_shielded_outgoing_notes_fn {
                let mut out_ptr: *const ShieldedOutgoingNoteRestoreFFI = std::ptr::null();
                let mut out_count: usize = 0;
                let rc =
                    unsafe { load_outgoing(self.callbacks.context, &mut out_ptr, &mut out_count) };
                if rc != 0 {
                    return Err(persist_callback_error(
                        rc,
                        format!(
                            "on_load_shielded_outgoing_notes_fn returned error code {}",
                            rc
                        ),
                    ));
                }
                struct OutgoingGuard {
                    context: *mut c_void,
                    free_fn: Option<
                        unsafe extern "C" fn(
                            context: *mut c_void,
                            entries: *const ShieldedOutgoingNoteRestoreFFI,
                            count: usize,
                        ),
                    >,
                    entries: *const ShieldedOutgoingNoteRestoreFFI,
                    count: usize,
                }
                impl Drop for OutgoingGuard {
                    fn drop(&mut self) {
                        if let Some(free_fn) = self.free_fn {
                            unsafe { free_fn(self.context, self.entries, self.count) };
                        }
                    }
                }
                let _outgoing_guard = OutgoingGuard {
                    context: self.callbacks.context,
                    free_fn: self.callbacks.on_load_shielded_outgoing_notes_free_fn,
                    entries: out_ptr,
                    count: out_count,
                };
                if !out_ptr.is_null() && out_count > 0 {
                    let slice = unsafe { slice::from_raw_parts(out_ptr, out_count) };
                    for ffi in slice {
                        let memo = if ffi.memo_ptr.is_null() || ffi.memo_len == 0 {
                            Vec::new()
                        } else {
                            unsafe {
                                std::slice::from_raw_parts(ffi.memo_ptr, ffi.memo_len).to_vec()
                            }
                        };
                        let id = SubwalletId::new(ffi.wallet_id, ffi.account_index);
                        let entry = shielded_state
                            .per_subwallet
                            .entry(id)
                            .or_insert_with(ShieldedSubwalletStartState::default);
                        entry.outgoing_notes.push(ShieldedOutgoingNote {
                            cmx: ffi.cmx,
                            recipient: ffi.recipient.to_vec(),
                            value: ffi.value,
                            memo,
                            block_height: ffi.block_height,
                        });
                    }
                }
            }

            // 3) per-subwallet sync states
            if let Some(load_states) = self.callbacks.on_load_shielded_sync_states_fn {
                let mut states_ptr: *const ShieldedSubwalletSyncStateFFI = std::ptr::null();
                let mut states_count: usize = 0;
                let rc = unsafe {
                    load_states(self.callbacks.context, &mut states_ptr, &mut states_count)
                };
                if rc != 0 {
                    return Err(persist_callback_error(
                        rc,
                        format!("on_load_shielded_sync_states_fn returned error code {}", rc),
                    ));
                }
                struct StatesGuard {
                    context: *mut c_void,
                    free_fn: Option<
                        unsafe extern "C" fn(
                            context: *mut c_void,
                            entries: *const ShieldedSubwalletSyncStateFFI,
                            count: usize,
                        ),
                    >,
                    entries: *const ShieldedSubwalletSyncStateFFI,
                    count: usize,
                }
                impl Drop for StatesGuard {
                    fn drop(&mut self) {
                        if let Some(free_fn) = self.free_fn {
                            unsafe { free_fn(self.context, self.entries, self.count) };
                        }
                    }
                }
                let _states_guard = StatesGuard {
                    context: self.callbacks.context,
                    free_fn: self.callbacks.on_load_shielded_sync_states_free_fn,
                    entries: states_ptr,
                    count: states_count,
                };
                if !states_ptr.is_null() && states_count > 0 {
                    let slice = unsafe { slice::from_raw_parts(states_ptr, states_count) };
                    for ffi in slice {
                        let id = SubwalletId::new(ffi.wallet_id, ffi.account_index);
                        let entry = shielded_state
                            .per_subwallet
                            .entry(id)
                            .or_insert_with(ShieldedSubwalletStartState::default);
                        entry.last_synced_index = ffi.last_synced_index;
                        entry.has_sync_state = true;
                    }
                }
            }

            // 4) derived activity entries
            if self.callbacks.on_load_shielded_activity_fn.is_some()
                != self.callbacks.on_load_shielded_activity_free_fn.is_some()
            {
                return Err(PersistenceError::backend(
                    "on_load_shielded_activity_fn and on_load_shielded_activity_free_fn must be \
                     provided together",
                ));
            }
            if let Some(load_activity) = self.callbacks.on_load_shielded_activity_fn {
                let mut act_ptr: *const ShieldedActivityRestoreFFI = std::ptr::null();
                let mut act_count: usize = 0;
                let rc =
                    unsafe { load_activity(self.callbacks.context, &mut act_ptr, &mut act_count) };
                if rc != 0 {
                    return Err(persist_callback_error(
                        rc,
                        format!("on_load_shielded_activity_fn returned error code {}", rc),
                    ));
                }
                struct ActivityGuard {
                    context: *mut c_void,
                    free_fn: Option<
                        unsafe extern "C" fn(
                            context: *mut c_void,
                            entries: *const ShieldedActivityRestoreFFI,
                            count: usize,
                        ),
                    >,
                    entries: *const ShieldedActivityRestoreFFI,
                    count: usize,
                }
                impl Drop for ActivityGuard {
                    fn drop(&mut self) {
                        if let Some(free_fn) = self.free_fn {
                            unsafe { free_fn(self.context, self.entries, self.count) };
                        }
                    }
                }
                let _activity_guard = ActivityGuard {
                    context: self.callbacks.context,
                    free_fn: self.callbacks.on_load_shielded_activity_free_fn,
                    entries: act_ptr,
                    count: act_count,
                };
                if !act_ptr.is_null() && act_count > 0 {
                    let slice = unsafe { slice::from_raw_parts(act_ptr, act_count) };
                    for ffi in slice {
                        // The wallet owns the tag table and its inverse: a
                        // tag it does not know loads as the residual spend.
                        let kind = ShieldedActivityKind::from_tag(
                            ffi.kind_tag,
                            ffi.identity_id,
                            ffi.has_identity_id != 0,
                        );
                        let direction = match ffi.direction {
                            0 => ShieldedDirection::In,
                            1 => ShieldedDirection::Out,
                            2 => ShieldedDirection::SelfTransfer,
                            other => {
                                // Unlike kind_tag (whose residual
                                // `ShieldedSpend` variant is a designed
                                // forward-compat catch-all), direction has
                                // no "unknown" bucket — make a corrupted /
                                // future byte loud instead of silently
                                // reading as a real classification.
                                tracing::warn!(
                                    direction = other,
                                    "unknown shielded-activity direction byte on load; folding to SelfTransfer"
                                );
                                ShieldedDirection::SelfTransfer
                            }
                        };
                        let status = activity_status_from_tag(ffi.status);
                        let counterparty = if ffi.counterparty_ptr.is_null()
                            || ffi.counterparty_len == 0
                        {
                            None
                        } else {
                            Some(unsafe {
                                slice::from_raw_parts(ffi.counterparty_ptr, ffi.counterparty_len)
                                    .to_vec()
                            })
                        };
                        let memo = if ffi.memo_ptr.is_null() || ffi.memo_len == 0 {
                            None
                        } else {
                            Some(unsafe {
                                slice::from_raw_parts(ffi.memo_ptr, ffi.memo_len).to_vec()
                            })
                        };
                        let note_cmxs =
                            unsafe { decode_cmx_array(ffi.note_cmxs_ptr, ffi.note_cmxs_count) };
                        let spent_nullifiers = unsafe {
                            decode_cmx_array(ffi.spent_nullifiers_ptr, ffi.spent_nullifiers_count)
                        };

                        let id = SubwalletId::new(ffi.wallet_id, ffi.account_index);
                        let entry = shielded_state
                            .per_subwallet
                            .entry(id)
                            .or_insert_with(ShieldedSubwalletStartState::default);
                        entry.activity.push(ShieldedActivityEntry {
                            id: ffi.entry_id,
                            kind,
                            direction,
                            amount: ffi.amount,
                            fee: if ffi.has_fee != 0 {
                                Some(ffi.fee)
                            } else {
                                None
                            },
                            counterparty,
                            memo,
                            block_height: if ffi.has_block_height != 0 {
                                Some(ffi.block_height)
                            } else {
                                None
                            },
                            status,
                            created_at_ms: ffi.created_at_ms,
                            min_note_position: if ffi.has_min_note_position != 0 {
                                Some(ffi.min_note_position)
                            } else {
                                None
                            },
                            note_cmxs,
                            spent_nullifiers,
                        });
                    }
                }
            }

            // 5) persisted Orchard viewing keys (raw 96-byte FVK
            //    encodings), consumed by
            //    `PlatformWallet::bind_shielded_from_persisted` so a
            //    launch-time rebind needs no mnemonic resolve.
            if self.callbacks.on_load_shielded_viewing_keys_fn.is_some()
                != self
                    .callbacks
                    .on_load_shielded_viewing_keys_free_fn
                    .is_some()
            {
                return Err(PersistenceError::backend(
                    "on_load_shielded_viewing_keys_fn and \
                     on_load_shielded_viewing_keys_free_fn must be provided together",
                ));
            }
            if let Some(load_viewing_keys) = self.callbacks.on_load_shielded_viewing_keys_fn {
                let mut vk_ptr: *const ShieldedViewingKeyRestoreFFI = std::ptr::null();
                let mut vk_count: usize = 0;
                let rc = unsafe {
                    load_viewing_keys(self.callbacks.context, &mut vk_ptr, &mut vk_count)
                };
                if rc != 0 {
                    return Err(persist_callback_error(
                        rc,
                        format!(
                            "on_load_shielded_viewing_keys_fn returned error code {}",
                            rc
                        ),
                    ));
                }
                struct ViewingKeysGuard {
                    context: *mut c_void,
                    free_fn: Option<
                        unsafe extern "C" fn(
                            context: *mut c_void,
                            entries: *const ShieldedViewingKeyRestoreFFI,
                            count: usize,
                        ),
                    >,
                    entries: *const ShieldedViewingKeyRestoreFFI,
                    count: usize,
                }
                impl Drop for ViewingKeysGuard {
                    fn drop(&mut self) {
                        if let Some(free_fn) = self.free_fn {
                            unsafe { free_fn(self.context, self.entries, self.count) };
                        }
                    }
                }
                let _viewing_keys_guard = ViewingKeysGuard {
                    context: self.callbacks.context,
                    free_fn: self.callbacks.on_load_shielded_viewing_keys_free_fn,
                    entries: vk_ptr,
                    count: vk_count,
                };
                if !vk_ptr.is_null() && vk_count > 0 {
                    let slice = unsafe { slice::from_raw_parts(vk_ptr, vk_count) };
                    for ffi in slice {
                        let id = SubwalletId::new(ffi.wallet_id, ffi.account_index);
                        shielded_state
                            .viewing_keys
                            .insert(id, ffi.fvk_bytes.to_vec());
                    }
                }
            }

            out.shielded = shielded_state;
        }

        Ok(out)
    }

    /// Look up a transaction record by `txid` via the
    /// `on_get_core_tx_record_fn` callback and reconstruct the
    /// [`TransactionRecord`] for the asset-lock proof flow.
    ///
    /// The proof-flow callers in
    /// `platform-wallet/src/wallet/asset_lock/sync/` only read
    /// `record.context`, `record.height()`, and (for site 4)
    /// `record.transaction.txid`. The Swift side hands back the
    /// row's actual context kind plus the raw transaction bytes, so
    /// `txid` / `context` / `transaction` are all reliable. Other
    /// fields (`account_type`, `transaction_type`, `direction`,
    /// `input_details`, `output_details`, `net_amount`, `fee`,
    /// `label`) are best-effort placeholders per the trait field
    /// contract; see
    /// [`PlatformWalletPersistence::get_core_tx_record`].
    ///
    /// The InstantSend variant requires an
    /// [`InstantLock`](dashcore::ephemerealdata::instant_lock::InstantLock)
    /// blob that the persister doesn't currently store, so for an IS
    /// hit we surface `None` (treat as miss) and let the proof
    /// flow's existing SPV-event-driven wait path complete the
    /// proof.
    ///
    /// Returns `Ok(None)` when the callback is unset, when the
    /// callback reports `out_found = false`, when the callback
    /// returns a non-zero result code (treated as a transient backend
    /// failure per the trait contract — surfaced as `None` rather
    /// than propagating), when the callback hands back a null /
    /// empty tx-bytes buffer, when the bytes don't decode as a
    /// `dashcore::Transaction`, or for an IS hit (see above).
    fn get_core_tx_record(
        &self,
        wallet_id: WalletId,
        txid: &dashcore::Txid,
    ) -> Result<
        Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        PersistenceError,
    > {
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

        let (context_kind, block_height, block_hash, block_timestamp, transaction) =
            match self.read_core_tx(wallet_id, txid) {
                CoreTxRead::Missing => return Ok(None),
                CoreTxRead::Failed(rc) => {
                    // TODO(tx-record-read-sentinels): `on_get_core_tx_record_fn`
                    // collapses every non-zero return, sentinels included, into a
                    // miss, so the transient-vs-permanent read distinction is
                    // unreachable from FFI hosts. Deferred deliberately: converting it
                    // to `persist_callback_error` and letting
                    // `get_core_tx_record_or_transient_miss` do the collapsing is a
                    // behaviour change for every host on the current contract.
                    // `get_core_transaction` already reports it.
                    tracing::debug!(
                        txid = %txid,
                        rc,
                        "on_get_core_tx_record_fn returned a non-zero result; \
                         treating as miss"
                    );
                    return Ok(None);
                }
                CoreTxRead::Unreadable(reason) => {
                    tracing::debug!(
                        txid = %txid,
                        reason,
                        "on_get_core_tx_record_fn reported a hit it could not hand \
                         over; treating as miss"
                    );
                    return Ok(None);
                }
                CoreTxRead::Found {
                    context_kind,
                    block_height,
                    block_hash,
                    block_timestamp,
                    transaction,
                } => (
                    context_kind,
                    block_height,
                    block_hash,
                    block_timestamp,
                    transaction,
                ),
            };

        let context = match context_kind {
            0 => TransactionContext::Mempool,
            k if u32::from(k) == TX_CONTEXT_RAW_INSTANT_SEND => {
                // InstantSend requires the IS-lock blob, which the
                // persister doesn't currently store. Treat as miss
                // so the proof flow's SPV wait path completes the
                // proof from the live event stream.
                return Ok(None);
            }
            k if u32::from(k) == TX_CONTEXT_RAW_IN_BLOCK => {
                TransactionContext::InBlock(BlockInfo::new(
                    block_height,
                    dashcore::BlockHash::from_byte_array(block_hash),
                    block_timestamp,
                ))
            }
            k if u32::from(k) == TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK => {
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    block_height,
                    dashcore::BlockHash::from_byte_array(block_hash),
                    block_timestamp,
                ))
            }
            unknown => {
                tracing::debug!(
                    txid = %txid,
                    unknown,
                    "on_get_core_tx_record_fn returned an unknown \
                     context kind; treating as miss"
                );
                return Ok(None);
            }
        };

        Ok(Some(TransactionRecord {
            transaction,
            txid: *txid,
            account_type: AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            transaction_type: TransactionType::Standard,
            direction: TransactionDirection::Internal,
            input_details: Vec::new(),
            output_details: Vec::new(),
            net_amount: 0,
            fee: None,
            label: String::new(),
        }))
    }

    /// The body behind `on_get_core_tx_record_fn`, read strictly for the
    /// accounting backfill: a hit in any context (InstantSend included) is
    /// returned, and a host failure or a hit with no decodable body is an
    /// error, so the backfill fails its round instead of reading a wallet
    /// input as foreign. [`Self::get_core_tx_record`]'s miss policy is
    /// unchanged.
    fn get_core_transaction(
        &self,
        wallet_id: WalletId,
        txid: &dashcore::Txid,
    ) -> Result<Option<dashcore::Transaction>, PersistenceError> {
        match self.read_core_tx(wallet_id, txid) {
            CoreTxRead::Missing => Ok(None),
            CoreTxRead::Failed(rc) => Err(persist_callback_error(
                rc,
                format!("on_get_core_tx_record_fn returned error code {rc} for {txid}"),
            )),
            CoreTxRead::Unreadable(reason) => Err(PersistenceError::backend(format!(
                "on_get_core_tx_record_fn reported {txid} but {reason}"
            ))),
            CoreTxRead::Found { transaction, .. } => Ok(Some(transaction)),
        }
    }

    fn list_wallet_core_txids(
        &self,
        wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        // An unset callback means this host never wired wallet-scoped
        // transaction enumeration (the Android vtable leaves both slots
        // `None`). Report the capability as absent — NOT an empty table —
        // so sent-payment reconstruction skips instead of retrying forever.
        let Some(list_cb) = self.callbacks.on_list_wallet_core_txids_fn else {
            return Ok(None);
        };

        let mut txids_ptr: *const u8 = std::ptr::null();
        let mut flags_ptr: *const u8 = std::ptr::null();
        let mut count: usize = 0;

        let rc = unsafe {
            list_cb(
                self.callbacks.context,
                wallet_id.as_ptr(),
                &mut txids_ptr,
                &mut flags_ptr,
                &mut count,
            )
        };

        struct TxidBytesGuard {
            txids: *const u8,
            flags: *const u8,
            count: usize,
            free_fn: Option<
                unsafe extern "C" fn(
                    context: *mut c_void,
                    txids: *const u8,
                    flags: *const u8,
                    count: usize,
                ),
            >,
            ctx: *mut c_void,
        }
        impl Drop for TxidBytesGuard {
            fn drop(&mut self) {
                // Either output pointer being non-null means the host handed
                // over an allocation. Gating on `txids` alone would leak a
                // flags-only buffer from a malformed but successful callback.
                if let (Some(free), true) =
                    (self.free_fn, !self.txids.is_null() || !self.flags.is_null())
                {
                    unsafe { free(self.ctx, self.txids, self.flags, self.count) };
                }
            }
        }

        // Ownership transfers on success only — the same contract
        // `on_load_wallet_list_fn` documents and `load` implements by building
        // its guard after the status check. Installing the guard first would
        // free a buffer the host still owns on the failure path, which is a
        // double free for any host that cleans up its own failed allocation.
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                format!("on_list_wallet_core_txids_fn returned non-zero status {rc}"),
            ));
        }

        // Success: ownership is ours now, and every return below must release
        // it — including the error paths that reject a malformed buffer.
        let _txid_guard = TxidBytesGuard {
            txids: txids_ptr,
            flags: flags_ptr,
            count,
            free_fn: self.callbacks.on_list_wallet_core_txids_free_fn,
            ctx: self.callbacks.context,
        };

        if txids_ptr.is_null() || count == 0 {
            return Ok(Some(Vec::new()));
        }
        // The flags buffer is not optional once rows exist: without the
        // per-txid ownership verdict the reconstruction sweep cannot tell a
        // wallet-funded send from a third-party transaction that pays a
        // watched contact address. Failing loud beats guessing either way.
        if flags_ptr.is_null() {
            return Err(PersistenceError::backend(
                "on_list_wallet_core_txids_fn returned txids without a flags buffer",
            ));
        }

        // Validate the byte length BEFORE building the slice: `from_raw_parts`
        // requires it to fit in `isize::MAX`, and an implausible `count` from
        // the host would otherwise be silently clamped into a slice that
        // outruns the allocation.
        let Some(byte_len) = count.checked_mul(32) else {
            return Err(PersistenceError::backend(
                "on_list_wallet_core_txids_fn reported a txid count whose byte length overflows",
            ));
        };
        if byte_len > isize::MAX as usize {
            return Err(PersistenceError::backend(
                "on_list_wallet_core_txids_fn reported a txid buffer larger than isize::MAX",
            ));
        }

        // SAFETY: the host guarantees `txids_ptr` points to `byte_len` valid
        // bytes and `flags_ptr` to `count` valid bytes for the duration of
        // the callback window — `_txid_guard` keeps that window open until
        // this function returns — and both lengths are checked above to be
        // valid slice lengths (`count <= byte_len`).
        let raw = unsafe { slice::from_raw_parts(txids_ptr, byte_len) };
        let flags = unsafe { slice::from_raw_parts(flags_ptr, count) };

        let mut out = Vec::with_capacity(count);
        for (chunk, flag) in raw.as_chunks::<32>().0.iter().zip(flags) {
            out.push(ListedCoreTxid {
                txid: dashcore::Txid::from_byte_array(*chunk),
                spends_wallet_input: flag & 0x01 != 0,
            });
        }
        Ok(Some(out))
    }
}

/// Decode `count` contiguous 32-byte commitments / nullifiers from a
/// host buffer into `Vec<[u8; 32]>`. A null pointer, a zero count, or a
/// `count` whose byte length overflows / exceeds `isize::MAX` (the
/// `slice::from_raw_parts` bound) yields an empty vec — the buffer is
/// Rust-written on persist and host-round-tripped on load, so an
/// out-of-range count means a corrupt row, and the linkage is dropped
/// rather than read past the buffer.
///
/// # Safety
/// When non-null, `ptr` must point to at least `count * 32` valid
/// bytes for the duration of the call.
#[cfg(feature = "shielded")]
unsafe fn decode_cmx_array(ptr: *const u8, count: usize) -> Vec<[u8; 32]> {
    if ptr.is_null() || count == 0 {
        return Vec::new();
    }
    // `count` is host-supplied: guard the multiplication so a corrupt
    // row degrades to a dropped linkage instead of an overflowed length
    // handed to `from_raw_parts` (UB). Also enforce `from_raw_parts`'
    // documented bound that the slice length must not exceed
    // `isize::MAX` bytes.
    let Some(byte_len) = count
        .checked_mul(32)
        .filter(|&len| len <= isize::MAX as usize)
    else {
        tracing::warn!(
            count,
            "shielded activity linkage count overflows on load; dropping linkage bytes"
        );
        return Vec::new();
    };
    let bytes = slice::from_raw_parts(ptr, byte_len);
    bytes.as_chunks::<32>().0.to_vec()
}

/// Discriminant byte for a `ShieldedDirection` (FFI: 0 In, 1 Out, 2 Self).
#[cfg(feature = "shielded")]
fn activity_direction_tag(d: &platform_wallet::wallet::shielded::ShieldedDirection) -> u8 {
    use platform_wallet::wallet::shielded::ShieldedDirection::*;
    match d {
        In => 0,
        Out => 1,
        SelfTransfer => 2,
    }
}

/// Discriminant byte for a `ShieldedActivityStatus` (FFI: 0 Pending,
/// 1 Confirmed, 2 Failed, 3 Unknown).
#[cfg(feature = "shielded")]
fn activity_status_tag(s: &ShieldedActivityStatus) -> u8 {
    match s {
        ShieldedActivityStatus::Pending => 0,
        ShieldedActivityStatus::Confirmed => 1,
        ShieldedActivityStatus::Failed => 2,
        ShieldedActivityStatus::Unknown => 3,
    }
}

/// Decode the persisted status byte without treating an abandoned payment as failed.
///
/// A byte this build does not know (a status a later build wrote) loads as `Unknown`, never as
/// `Pending`: the sync pass fails a Pending note spend nothing resolves, and must not overwrite a
/// status it cannot read. A scan that sees the outputs of a live row with no height still confirms
/// it, as it does every row this build itself marks `Unknown`. A row with a height was seen on
/// chain already, and keeps its status.
#[cfg(feature = "shielded")]
fn activity_status_from_tag(tag: u8) -> ShieldedActivityStatus {
    match tag {
        0 => ShieldedActivityStatus::Pending,
        1 => ShieldedActivityStatus::Confirmed,
        2 => ShieldedActivityStatus::Failed,
        3 => ShieldedActivityStatus::Unknown,
        other => {
            tracing::warn!(
                status = other,
                "unknown shielded-activity status byte on load; folding to Unknown so nothing \
                 fails it"
            );
            ShieldedActivityStatus::Unknown
        }
    }
}

#[cfg(all(test, feature = "shielded"))]
mod activity_status_tests {
    use super::{activity_status_from_tag, activity_status_tag};
    use platform_wallet::wallet::shielded::ShieldedActivityStatus;

    #[test]
    fn should_roundtrip_abandoned_activity_as_unknown_and_preserve_existing_status_bytes() {
        for (status, tag) in [
            (ShieldedActivityStatus::Pending, 0),
            (ShieldedActivityStatus::Confirmed, 1),
            (ShieldedActivityStatus::Failed, 2),
            (ShieldedActivityStatus::Unknown, 3),
        ] {
            assert_eq!(activity_status_tag(&status), tag);
            assert_eq!(activity_status_from_tag(tag), status);
        }
    }

    #[test]
    fn should_load_a_status_byte_this_build_does_not_know_as_unknown_not_pending() {
        for tag in [4, 9, u8::MAX] {
            assert_eq!(
                activity_status_from_tag(tag),
                ShieldedActivityStatus::Unknown
            );
        }
    }
}

/// Build the [`AccountSpecFFI`] of an account: its name, made by
/// [`account_type_to_tags`], and its extended public key.
///
/// The returned struct borrows `xpub_bytes` — caller must keep the
/// slice alive for the duration of the FFI callback.
fn build_account_spec_ffi(account_type: &AccountType, xpub_bytes: &[u8]) -> AccountSpecFFI {
    let tags = account_type_to_tags(account_type);
    AccountSpecFFI {
        // Plain bytes here because a host also hands this struct back; the
        // reader validates them (see the field comments on `AccountSpecFFI`).
        type_tag: tags.type_tag as u8,
        standard_tag: tags.standard_tag as u8,
        index: tags.index,
        registration_index: tags.registration_index,
        key_class: tags.key_class,
        user_identity_id: tags.user_identity_id,
        friend_identity_id: tags.friend_identity_id,
        account_xpub_bytes: xpub_bytes.as_ptr(),
        account_xpub_bytes_len: xpub_bytes.len(),
    }
}

/// Build the `Vec<AccountSpecFFI>` array for
/// `on_persist_account_registrations_fn` plus the parallel `Vec<Vec<u8>>`
/// of bincoded xpub byte buffers each spec's `account_xpub_bytes` borrows
/// into.
///
/// Both share lifetime — the caller must keep them alive until after the
/// callback returns.
fn build_account_specs_for_callback(
    entries: &[AccountRegistrationEntry],
    provider_entries: &[ProviderKeyAccountEntry],
) -> Result<(Vec<AccountSpecFFI>, Vec<Vec<u8>>), String> {
    // Pre-encode every extended public key once so each spec slot can
    // borrow the pointer + length without a self-referential lifetime
    // trick. ECDSA accounts encode their secp256k1 `ExtendedPubKey`;
    // provider key accounts (BLS operator / EdDSA platform node)
    // encode their own-curve extended public key into the same slot —
    // the `type_tag` disambiguates the decode on the restore side.
    let mut xpub_buffers: Vec<Vec<u8>> = Vec::with_capacity(entries.len() + provider_entries.len());
    for entry in entries {
        let bytes = bincode::encode_to_vec(entry.account_xpub, config::standard())
            .map_err(|e| format!("failed to encode account xpub: {}", e))?;
        xpub_buffers.push(bytes);
    }
    for entry in provider_entries {
        let bytes = match &entry.extended_public_key {
            ProviderKeyExtendedPubKey::Bls(key) => bincode::encode_to_vec(key, config::standard())
                .map_err(|e| format!("failed to encode provider BLS xpub: {}", e))?,
            ProviderKeyExtendedPubKey::EdDSA(key) => {
                bincode::encode_to_vec(key, config::standard())
                    .map_err(|e| format!("failed to encode provider EdDSA xpub: {}", e))?
            }
        };
        xpub_buffers.push(bytes);
    }

    let mut specs: Vec<AccountSpecFFI> = Vec::with_capacity(xpub_buffers.len());
    let mut idx = 0;
    for entry in entries {
        specs.push(build_account_spec_ffi(
            &entry.account_type,
            &xpub_buffers[idx],
        ));
        idx += 1;
    }
    for entry in provider_entries {
        specs.push(build_account_spec_ffi(
            &entry.account_type,
            &xpub_buffers[idx],
        ));
        idx += 1;
    }
    Ok((specs, xpub_buffers))
}

/// Build the `Vec<AccountSpecFFI>` array for
/// `on_reset_account_address_pools_fn`: one spec per account, naming the
/// account only (null xpub pointer, zero length).
fn build_account_pool_reset_specs(accounts: &[AccountType]) -> Vec<AccountSpecFFI> {
    accounts
        .iter()
        .map(|account_type| {
            let mut spec = build_account_spec_ffi(account_type, &[]);
            spec.account_xpub_bytes = std::ptr::null();
            spec
        })
        .collect()
}

/// Build the `Vec<AccountAddressPoolFFI>` array for
/// `on_persist_account_address_pools_fn`.
///
/// Returns three parallel Vecs whose lifetimes are tied together:
/// 1. `Vec<AccountAddressPoolFFI>` — the heap-array the callback
///    iterates over. Each entry's `addresses_ptr` borrows into one
///    of the inner Vecs from (2).
/// 2. `Vec<Vec<CoreAddressEntryFFI>>` — one inner Vec per pool,
///    holding the pool's address entries. Each entry's c-string
///    pointers borrow into (3).
/// 3. `Vec<CString>` — owned c-string storage for every (address,
///    derivation_path) pair across all pools.
///
/// Caller must keep all three alive until after the FFI callback
/// returns. Mirrors the lifetime discipline the prior dedicated
/// `store_account_addresses` impl used; same forgiveness on
/// PlatformAddress conversion failures (falls back to base58check).
#[allow(clippy::type_complexity)]
fn build_address_pools_for_callback(
    entries: &[AccountAddressPoolEntry],
) -> Result<
    (
        Vec<AccountAddressPoolFFI>,
        Vec<Vec<CoreAddressEntryFFI>>,
        Vec<CString>,
    ),
    String,
> {
    // Owned string pool — every (address, path) c-string borrowed by
    // every CoreAddressEntryFFI lives in this Vec until callback end.
    let mut owned_strings: Vec<CString> = Vec::new();
    // Per-pool address-entry storage. Indexed parallel to the
    // returned `pools` Vec; pool i's `addresses_ptr` points at
    // `address_storage[i].as_ptr()`.
    let mut address_storage: Vec<Vec<CoreAddressEntryFFI>> = Vec::with_capacity(entries.len());
    let mut pools: Vec<AccountAddressPoolFFI> = Vec::with_capacity(entries.len());

    for entry in entries {
        let pool_tag = match entry.pool_type {
            AddressPoolType::External => AddressPoolTypeTagFFI::External,
            AddressPoolType::Internal => AddressPoolTypeTagFFI::Internal,
            AddressPoolType::Absent => AddressPoolTypeTagFFI::Absent,
            AddressPoolType::AbsentHardened => AddressPoolTypeTagFFI::AbsentHardened,
        } as u8;

        let is_platform_payment = matches!(entry.account_type, AccountType::PlatformPayment { .. });

        let mut pool_entries: Vec<CoreAddressEntryFFI> = Vec::with_capacity(entry.addresses.len());
        for info in &entry.addresses {
            let entry_ffi = build_core_address_entry_ffi(
                info,
                pool_tag,
                is_platform_payment,
                &mut owned_strings,
            )?;
            pool_entries.push(entry_ffi);
        }

        // Account spec borrows an empty xpub slice — the
        // address-pool callback receiver does not need the xpub
        // (it matches by the same identifier subset
        // `on_persist_account_registrations_fn` uses).
        let empty_xpub: &[u8] = &[];
        let spec = build_account_spec_ffi(&entry.account_type, empty_xpub);

        // Build the FFI struct after the inner Vec is finalized so
        // the pointer is stable.
        let addresses_ptr = pool_entries.as_ptr();
        let addresses_count = pool_entries.len();
        address_storage.push(pool_entries);

        pools.push(AccountAddressPoolFFI {
            account: spec,
            pool_type_tag: pool_tag,
            addresses_ptr,
            addresses_count,
        });
    }

    Ok((pools, address_storage, owned_strings))
}

/// Build a single `CoreAddressEntryFFI` from an `AddressInfo`,
/// pushing the owned (address, path) c-strings into `owned_strings`
/// so they outlive the callback window.
///
/// Recover the network an `Address` renders for. `Address` no longer exposes its network
/// directly (the prefix is shared across testnet/devnet and legacy-regtest), but for the
/// bech32m platform-payment addresses rendered here the prefix is decisive, so probing
/// yields the correct HRP (mainnet `ds`, testnet/devnet `tb`, regtest `dsrt`).
fn address_display_network(address: &dashcore::Address) -> dashcore::Network {
    let unchecked = address.as_unchecked();
    if unchecked.is_valid_for_network(dashcore::Network::Mainnet) {
        dashcore::Network::Mainnet
    } else if unchecked.is_valid_for_network(dashcore::Network::Testnet) {
        dashcore::Network::Testnet
    } else {
        dashcore::Network::Regtest
    }
}

fn build_core_address_entry_ffi(
    info: &AddressInfo,
    pool_type_tag: u8,
    is_platform_payment: bool,
    owned_strings: &mut Vec<CString>,
) -> Result<CoreAddressEntryFFI, String> {
    // Pick the right display encoding. PlatformPayment pools render
    // as DIP-0018 bech32m; everything else uses base58check. If the
    // PlatformAddress conversion fails (only P2PKH / P2SH supported)
    // fall back to base58check so the address still surfaces.
    let rendered_address = if is_platform_payment {
        let network = address_display_network(&info.address);
        let converted: Result<PlatformAddress, _> = PlatformAddress::try_from(info.address.clone());
        converted
            .map(|p| p.to_bech32m_string(network))
            .unwrap_or_else(|_| info.address.to_string())
    } else {
        info.address.to_string()
    };
    let address_c =
        CString::new(rendered_address).map_err(|e| format!("address contained NUL byte: {}", e))?;
    let path_c = CString::new(info.path.to_string())
        .map_err(|e| format!("derivation path contained NUL byte: {}", e))?;
    let address_ptr = address_c.as_ptr();
    let path_ptr = path_c.as_ptr();
    owned_strings.push(address_c);
    owned_strings.push(path_c);

    // Marshal whichever typed key the pool entry carries into the fixed
    // 48-byte slot. Each variant is length-validated against its curve's
    // fixed width (ECDSA 33 / BLS 48 / EdDSA 32); a wrong-length key is
    // emitted as "no key" (`public_key_len == 0`) rather than aborting the
    // row — the address + derivation-path still surface for the Storage
    // Explorer, and a malformed key would only mislead the provider-key
    // matcher on restore.
    let mut public_key = [0u8; 48];
    let (public_key_len, key_type_tag) = match &info.public_key {
        None => (0u8, 0u8),
        Some(PublicKeyType::ECDSA(bytes)) if bytes.len() == 33 => {
            public_key[..33].copy_from_slice(bytes);
            (33u8, KeyTypeTagFFI::ECDSA as u8)
        }
        Some(PublicKeyType::BLS(bytes)) if bytes.len() == 48 => {
            public_key[..48].copy_from_slice(bytes);
            (48u8, KeyTypeTagFFI::BLS as u8)
        }
        Some(PublicKeyType::EdDSA(bytes)) if bytes.len() == 32 => {
            public_key[..32].copy_from_slice(bytes);
            (32u8, KeyTypeTagFFI::EdDSA as u8)
        }
        Some(_) => {
            tracing::warn!(
                index = info.index,
                "persist: address pool entry carries a typed public key with an \
                 unexpected length for its curve; emitting the row with no key"
            );
            (0u8, 0u8)
        }
    };

    Ok(CoreAddressEntryFFI {
        public_key,
        public_key_len,
        key_type_tag,
        pool_type_tag,
        address_index: info.index,
        // `CoreAddressEntryFFI` carries a single `is_used` bool with no
        // slot for a reservation. The row is a reuse guard, so `Reserved`
        // flattens to `true`: a handed-out address must not be handed out
        // again after a reload. Its release is a later `Available` row,
        // stored as `false`, which the host applies as written. The
        // reserving callers are the DashPay contact sends — `send_payment`
        // and the two-step `send_prepared_payment` — which reserve the
        // contact address for the length of their broadcast.
        is_used: match info.state {
            AddressState::Used | AddressState::Reserved { .. } => true,
            AddressState::Available => false,
        },
        address_base58: address_ptr,
        derivation_path: path_ptr,
    })
}

/// Reverse of [`build_core_address_entry_ffi`]: rebuild an
/// `AddressInfo` from a Swift-supplied `CoreAddressEntryFFI` on the
/// wallet-load path.
///
/// # Safety
/// `entry.address_base58` / `entry.derivation_path` must be valid
/// NUL-terminated C strings for the duration of the call.
unsafe fn address_info_from_ffi(
    entry: &CoreAddressEntryFFI,
    network: Network,
) -> Result<AddressInfo, String> {
    if entry.address_base58.is_null() {
        return Err("CoreAddressEntryFFI.address_base58 is null".to_string());
    }
    if entry.derivation_path.is_null() {
        return Err("CoreAddressEntryFFI.derivation_path is null".to_string());
    }
    let address_str = CStr::from_ptr(entry.address_base58)
        .to_str()
        .map_err(|e| format!("address_base58 not UTF-8: {}", e))?;
    let parsed = dashcore::Address::from_str(address_str)
        .map_err(|e| format!("failed to parse address '{}': {}", address_str, e))?
        .require_network(network)
        .map_err(|e| format!("address '{}' not on {:?}: {}", address_str, network, e))?;
    let script_pubkey = parsed.script_pubkey();
    // Re-tag with the wallet's exact network. Devnet (and regtest)
    // share testnet's base58 prefixes, so `require_network` only
    // VALIDATES the parse — the returned value keeps the as-parsed
    // (Testnet) tag. `Address` equality and hashing include the
    // network, and every runtime lookup key is built via
    // `Address::from_script(script, wallet_network)`, so a
    // Testnet-tagged restored key silently misses the pool's
    // address-keyed maps (`get_address_info`) on a devnet wallet.
    // The observable failure: outputs paying restored addresses are
    // counted (`contains_script_pub_key` is script-keyed and hits)
    // but never credited as UTXOs — a restored wallet permanently
    // loses change returned by its own transactions. Rebuild from
    // the script so the restored key is identical to runtime keys.
    let address = dashcore::Address::from_script(&script_pubkey, network).map_err(|e| {
        format!(
            "failed to rebuild address '{}' from its script for {:?}: {}",
            address_str, network, e
        )
    })?;
    let path_str = CStr::from_ptr(entry.derivation_path)
        .to_str()
        .map_err(|e| format!("derivation_path not UTF-8: {}", e))?;
    let path = DerivationPath::from_str(path_str)
        .map_err(|e| format!("failed to parse derivation path '{}': {}", path_str, e))?;
    // Rebuild the typed key from the (len, tag) pair. A tag that doesn't
    // validate, or a len that disagrees with its curve's fixed width (or
    // overruns the 48-byte slot), yields `None` + a warn rather than an
    // error — forgiving, matching the rest of this row's decode posture:
    // the address still restores, only its provider-key match is lost.
    let public_key = if entry.public_key_len == 0 {
        None
    } else {
        let len = entry.public_key_len as usize;
        if len > entry.public_key.len() {
            tracing::warn!(
                len,
                "load: persisted address row public_key_len exceeds the key slot; \
                 dropping the key"
            );
            None
        } else {
            let bytes = entry.public_key[..len].to_vec();
            match (KeyTypeTagFFI::try_from_u8(entry.key_type_tag), len) {
                (Some(KeyTypeTagFFI::ECDSA), 33) => Some(PublicKeyType::ECDSA(bytes)),
                (Some(KeyTypeTagFFI::BLS), 48) => Some(PublicKeyType::BLS(bytes)),
                (Some(KeyTypeTagFFI::EdDSA), 32) => Some(PublicKeyType::EdDSA(bytes)),
                _ => {
                    tracing::warn!(
                        key_type_tag = entry.key_type_tag,
                        len,
                        "load: persisted address row has an invalid key-type/length \
                         combination; dropping the key"
                    );
                    None
                }
            }
        }
    };
    Ok(AddressInfo {
        address,
        public_key,
        index: entry.address_index,
        path,
        // The persisted entry only carries `is_used`, so state round-trips
        // to `Used`/`Available`; a `Reserved` entry is stored as used and
        // reloads `Used` — see `build_core_address_entry_ffi`.
        state: if entry.is_used {
            AddressState::Used
        } else {
            AddressState::Available
        },
    })
}

/// Decode persisted core address pools and restore them onto the matching
/// managed accounts through [`restore_account_address_pools`]. Rows this
/// layer cannot decode (a removed legacy account tag, an invalid pool-type
/// tag, an un-decodable row) count as dropped on top of the restore's own.
///
/// # Safety
/// Each `AccountAddressPoolFFI`'s `addresses_ptr` must point to
/// `addresses_count` valid `CoreAddressEntryFFI` rows (Swift-owned, valid
/// for the call), matching the load-callback contract.
///
/// # Errors
/// Propagates a real (non-legacy-tag) `account_type_from_spec` decode
/// failure — a corrupt persisted row — so it surfaces rather than
/// silently under-restoring.
unsafe fn restore_core_address_pools(
    wallet: &Wallet,
    wallet_info: &mut ManagedWalletInfo,
    pool_entries: &[AccountAddressPoolFFI],
    network: Network,
    wallet_id: &[u8; 32],
) -> Result<AddressPoolRestoreStats, PersistenceError> {
    let mut undecodable = 0usize;
    let mut entries = Vec::with_capacity(pool_entries.len());
    for pool_ffi in pool_entries {
        let account_type = match account_type_from_spec(&pool_ffi.account) {
            Ok(t) => t,
            Err(e) => {
                if is_legacy_removed_account_tag(pool_ffi.account.type_tag) {
                    undecodable += 1;
                    continue;
                }
                return Err(e);
            }
        };
        let pool_type = match pool_ffi.pool_type_tag {
            0 => AddressPoolType::External,
            1 => AddressPoolType::Internal,
            2 => AddressPoolType::Absent,
            3 => AddressPoolType::AbsentHardened,
            other => {
                undecodable += 1;
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    pool_type_tag = other,
                    "load: skipping persisted address pool with invalid pool_type_tag"
                );
                continue;
            }
        };
        let rows: &[CoreAddressEntryFFI] =
            if pool_ffi.addresses_ptr.is_null() || pool_ffi.addresses_count == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(pool_ffi.addresses_ptr, pool_ffi.addresses_count) }
            };
        let mut addresses: Vec<AddressInfo> = Vec::with_capacity(rows.len());
        for row in rows {
            match unsafe { address_info_from_ffi(row, network) } {
                Ok(info) => addresses.push(info),
                Err(e) => {
                    undecodable += 1;
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %e,
                        "load: skipping un-decodable persisted address row"
                    );
                }
            }
        }
        entries.push(AccountAddressPoolEntry {
            account_type,
            pool_type,
            addresses,
        });
    }
    let mut stats = restore_account_address_pools(wallet, wallet_info, entries);
    stats.dropped += undecodable;
    Ok(stats)
}

/// Bucket a slice of upstream-emitted `DerivedAddress` entries into the
/// same `AccountAddressPoolFFI` shape `build_address_pools_for_callback`
/// produces, so the event-driven gap-limit-extension flow can fan out
/// through the existing `on_persist_account_address_pools_fn` pipeline
/// rather than introducing a parallel callback.
///
/// Each upstream entry already carries `(account_type, pool_type,
/// derivation_index, address, public_key)`; we group on
/// `(account_type, pool_type)` so a single block that pushed the
/// gap-limit boundary on multiple pools (e.g. an internal change
/// receive that extends Internal AND a separate external receive that
/// extends External) emits one pool snapshot per pool variant.
///
/// `derivation_path` is computed deterministically per-entry by
/// [`platform_wallet::derivation_path_string_for_derived_address`]
/// from the same `(account_type, pool_type, derivation_index)`
/// triple the pool itself uses at derive time. Falls back to an
/// empty string only when the account-level path can't be resolved
/// (`AccountType` variants whose `derivation_path` errors); the
/// address string remains the authoritative join key in that case.
#[allow(clippy::type_complexity)]
fn build_address_pools_from_derived(
    derived: &[platform_wallet::DerivedAddress],
) -> Result<
    (
        Vec<AccountAddressPoolFFI>,
        Vec<Vec<CoreAddressEntryFFI>>,
        Vec<CString>,
    ),
    String,
> {
    use std::collections::BTreeMap;
    if derived.is_empty() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }

    // Bucket key: (account_type, pool_type). Preserve arrival order
    // within a bucket — the upstream `project_derived_addresses`
    // already deduped by `(account_type, pool_type, derivation_index)`,
    // so two entries in the same bucket here always have distinct
    // indices.
    let mut buckets: BTreeMap<(usize, AddressPoolType), Vec<&platform_wallet::DerivedAddress>> =
        BTreeMap::new();
    // We can't use AccountType as the BTreeMap key directly (no `Ord`
    // upstream), so keep an account-type index per bucket and look it
    // up by the discriminant order entries arrive in.
    let mut account_types: Vec<AccountType> = Vec::new();
    let mut account_type_to_idx: Vec<(AccountType, usize)> = Vec::new();
    for d in derived {
        let idx = account_type_to_idx
            .iter()
            .find(|(at, _)| *at == d.account_type)
            .map(|(_, i)| *i)
            .unwrap_or_else(|| {
                let i = account_types.len();
                account_types.push(d.account_type);
                account_type_to_idx.push((d.account_type, i));
                i
            });
        buckets.entry((idx, d.pool_type)).or_default().push(d);
    }

    let mut owned_strings: Vec<CString> = Vec::new();
    let mut address_storage: Vec<Vec<CoreAddressEntryFFI>> = Vec::with_capacity(buckets.len());
    let mut pools: Vec<AccountAddressPoolFFI> = Vec::with_capacity(buckets.len());

    for ((account_idx, pool_type), bucket) in buckets {
        let account_type = account_types[account_idx];
        let pool_tag = match pool_type {
            AddressPoolType::External => AddressPoolTypeTagFFI::External,
            AddressPoolType::Internal => AddressPoolTypeTagFFI::Internal,
            AddressPoolType::Absent => AddressPoolTypeTagFFI::Absent,
            AddressPoolType::AbsentHardened => AddressPoolTypeTagFFI::AbsentHardened,
        } as u8;
        let is_platform_payment = matches!(account_type, AccountType::PlatformPayment { .. });

        let mut pool_entries: Vec<CoreAddressEntryFFI> = Vec::with_capacity(bucket.len());
        for d in bucket {
            // Re-render the address. PlatformPayment uses DIP-0018
            // bech32m; everything else base58check (matching
            // `build_core_address_entry_ffi`'s logic).
            let rendered_address = if is_platform_payment {
                let network = address_display_network(&d.address);
                let converted: Result<PlatformAddress, _> =
                    PlatformAddress::try_from(d.address.clone());
                converted
                    .map(|p| p.to_bech32m_string(network))
                    .unwrap_or_else(|_| d.address.to_string())
            } else {
                d.address.to_string()
            };
            let address_c = CString::new(rendered_address)
                .map_err(|e| format!("derived address contained NUL byte: {}", e))?;
            // Render the BIP32 derivation path via the
            // platform-wallet helper. Path-shape decisions are
            // protocol-aware and live next to other key-derivation
            // logic in the non-FFI crate; the FFI shim's job is
            // only to marshal the resulting string into the C ABI.
            // Falls back to an empty string only when the
            // derivation index is not a valid `ChildIndex` — the
            // address string remains the authoritative join key
            // on the persister side regardless.
            let path_str =
                platform_wallet::derivation_path_string_for_derived_address(d).unwrap_or_default();
            let path_c = CString::new(path_str)
                .map_err(|e| format!("derivation path contained NUL byte: {}", e))?;
            let address_ptr = address_c.as_ptr();
            let path_ptr = path_c.as_ptr();
            owned_strings.push(address_c);
            owned_strings.push(path_c);

            // Upstream `DerivedAddress::public_key` is a
            // `dashcore::PublicKey`; its compressed serialization is the
            // 33-byte ECDSA form, left-aligned in the 48-byte slot.
            let mut public_key = [0u8; 48];
            public_key[..33].copy_from_slice(&d.public_key.inner.to_compressed());
            pool_entries.push(CoreAddressEntryFFI {
                public_key,
                public_key_len: 33,
                key_type_tag: KeyTypeTagFFI::ECDSA as u8,
                pool_type_tag: pool_tag,
                address_index: d.derivation_index,
                // Newly-derived addresses haven't been seen in any
                // tx yet (they came from gap-limit extension,
                // not from observing the address as used). The
                // upstream `mark_address_used` flow that triggered
                // this derivation marks the OLD address that got
                // matched, not these new ones; their `is_used`
                // stays false until SPV later observes a tx paying
                // to one of them.
                is_used: false,
                address_base58: address_ptr,
                derivation_path: path_ptr,
            });
        }

        let empty_xpub: &[u8] = &[];
        let spec = build_account_spec_ffi(&account_type, empty_xpub);
        let addresses_ptr = pool_entries.as_ptr();
        let addresses_count = pool_entries.len();
        address_storage.push(pool_entries);

        pools.push(AccountAddressPoolFFI {
            account: spec,
            pool_type_tag: pool_tag,
            addresses_ptr,
            addresses_count,
        });
    }

    Ok((pools, address_storage, owned_strings))
}

/// Bucket the changeset's marked-used address entries into
/// [`AccountAddressPoolEntry`] values so the used-flag flip rides the
/// same `build_address_pools_for_callback` →
/// `on_persist_account_address_pools_fn` pipeline the registration
/// snapshot and derived-address emits already use — one Swift code
/// path (`persistAccountAddresses`) covers all three.
///
/// Grouping key is `(account_type, pool_type)`, mirroring
/// `build_address_pools_from_derived`. Each entry's `AddressInfo` is
/// the authoritative post-mark pool snapshot the bridge captured
/// (`used == true`), so no field synthesis happens here.
fn group_marked_used_into_pool_entries(
    marked: &[key_wallet::transaction_checking::DerivedAddressInfo],
) -> Vec<AccountAddressPoolEntry> {
    let mut entries: Vec<AccountAddressPoolEntry> = Vec::new();
    for d in marked {
        if let Some(bucket) = entries
            .iter_mut()
            .find(|e| e.account_type == d.account_type && e.pool_type == d.pool_type)
        {
            bucket.addresses.push(d.info.clone());
        } else {
            entries.push(AccountAddressPoolEntry {
                account_type: d.account_type,
                pool_type: d.pool_type,
                addresses: vec![d.info.clone()],
            });
        }
    }
    entries
}

/// RAII drop-guard that invokes the paired free callback on exit, so
/// any error path through `FFIPersister::load` still returns memory
/// to Swift.
struct LoadGuard {
    context: *mut c_void,
    free_fn: Option<LoadWalletListFreeFn>,
    entries: *const WalletRestoreEntryFFI,
    count: usize,
}

impl Drop for LoadGuard {
    fn drop(&mut self) {
        if self.entries.is_null() || self.count == 0 {
            return;
        }
        if let Some(free_fn) = self.free_fn {
            unsafe { free_fn(self.context, self.entries, self.count) };
        }
    }
}

/// Decode the unconfirmed outgoing sends the host staged for replay.
fn decode_unconfirmed_outgoing(
    entry: &WalletRestoreEntryFFI,
) -> Vec<dashcore::blockdata::transaction::Transaction> {
    // SAFETY: the host keeps the array valid for the callback window.
    let recs = unsafe {
        slice_from_raw(
            entry.unconfirmed_outgoing_tx_records,
            entry.unconfirmed_outgoing_tx_records_count,
        )
    };
    order_unconfirmed_outgoing(decode_unconfirmed_records(entry, recs))
}

/// Decode what the host's store says about the wallet's unconfirmed
/// transactions, have those that can never confirm left out of `state`, and
/// log the counts.
///
/// Only the host's coin rows can show such a transaction: in the loaded wallet
/// a coin another transaction took is missing, like one that never was the
/// wallet's.
fn leave_out_dead_transactions(entry: &WalletRestoreEntryFFI, state: &mut ClientWalletStartState) {
    // SAFETY: the host keeps all three arrays valid for the callback window.
    let (sends, related, coins) = unsafe {
        (
            slice_from_raw(
                entry.unconfirmed_outgoing_tx_records,
                entry.unconfirmed_outgoing_tx_records_count,
            ),
            slice_from_raw(
                entry.unconfirmed_related_tx_records,
                entry.unconfirmed_related_tx_records_count,
            ),
            slice_from_raw(
                entry.unconfirmed_input_coins,
                entry.unconfirmed_input_coins_count,
            ),
        )
    };
    let related: Vec<_> = decode_unconfirmed_records(entry, related)
        .into_iter()
        .map(|(_, tx)| tx)
        .collect();
    let coins: Vec<StoredInputCoin> = coins.iter().map(stored_input_coin).collect();
    let first_seen = sends
        .iter()
        .map(|send| (dashcore::Txid::from_byte_array(send.txid), send.first_seen))
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());

    let offered = sends.len();
    let unreadable = offered - state.unconfirmed_outgoing_txs.len();
    let left_out =
        leave_out_transactions_that_cannot_confirm(state, &related, &coins, &first_seen, now);
    let cannot_confirm = left_out.cannot_confirm.len();
    if offered == 0 && cannot_confirm == 0 {
        return;
    }
    tracing::info!(
        wallet_id = %hex::encode(entry.wallet_id),
        offered,
        unreadable,
        left_off_cannot_confirm = left_out.sends,
        left_off_too_old = left_out.too_old,
        cannot_confirm,
        coins_left_out = left_out.coins,
        "load: unconfirmed sends"
    );
    // Also through `log`, because `tracing` does not reach logcat. The counts
    // come with every read of the store, several in a session.
    log::info!(
        "load: unconfirmed sends offered={offered} unreadable={unreadable} \
         left_off_cannot_confirm={} left_off_too_old={} cannot_confirm={cannot_confirm} \
         coins_left_out={}",
        left_out.sends,
        left_out.too_old,
        left_out.coins
    );
    tracing::debug!(?left_out, "load: what can never confirm, and why");
}

/// A host's row for a coin an unconfirmed transaction spends.
fn stored_input_coin(row: &UnconfirmedInputCoinFFI) -> StoredInputCoin {
    let (mut creating_txid, mut vout) = ([0; 32], [0; 4]);
    creating_txid.copy_from_slice(&row.outpoint[..32]);
    vout.copy_from_slice(&row.outpoint[32..]);
    StoredInputCoin {
        outpoint: OutPoint {
            txid: dashcore::Txid::from_byte_array(creating_txid),
            vout: u32::from_le_bytes(vout),
        },
        spender: dashcore::Txid::from_byte_array(row.spending_txid),
        spender_state: stored_parent_state(row.spender_context, row.spender_block_height),
    }
}

/// Decode the unconfirmed transactions the host staged, each with its
/// `first_seen`.
///
/// Fail-closed on identity: a record must decode AND hash to the txid of the
/// row it was selected from. The replay applies each transaction through the
/// ordinary state-update path, so bytes that do not belong to that row would
/// move accounting for inputs and outputs unrelated to the send — a stale or
/// partially-written `transactionData` must drop out rather than be applied.
fn decode_unconfirmed_records(
    entry: &WalletRestoreEntryFFI,
    recs: &[UnconfirmedOutgoingTxRecordFFI],
) -> Vec<(u64, dashcore::blockdata::transaction::Transaction)> {
    use dashcore::consensus::Decodable;
    let mut decoded: Vec<(u64, dashcore::blockdata::transaction::Transaction)> =
        Vec::with_capacity(recs.len());
    let mut dropped_decode = 0usize;
    let mut dropped_identity = 0usize;
    for rec in recs {
        if rec.tx_bytes.is_null() || rec.tx_bytes_len == 0 {
            dropped_decode += 1;
            continue;
        }
        let bytes = unsafe { slice::from_raw_parts(rec.tx_bytes, rec.tx_bytes_len) };
        match dashcore::blockdata::transaction::Transaction::consensus_decode(&mut &bytes[..]) {
            // The bytes must be the row they were selected from. The
            // replay runs through the ordinary state-update path, so a
            // stale or partially-written `transactionData` would apply a
            // different transaction and move accounting for inputs and
            // outputs unrelated to this send.
            Ok(tx) if *tx.txid().as_byte_array() == rec.txid => decoded.push((rec.first_seen, tx)),
            Ok(tx) => {
                tracing::warn!(
                    wallet_id = %hex::encode(entry.wallet_id),
                    expected = %hex::encode(rec.txid),
                    decoded = %tx.txid(),
                    "load: unconfirmed tx record does not hash to its row; dropped"
                );
                dropped_identity += 1;
            }
            Err(_) => dropped_decode += 1,
        }
    }
    if dropped_decode > 0 || dropped_identity > 0 {
        tracing::warn!(
            wallet_id = %hex::encode(entry.wallet_id),
            dropped_decode,
            dropped_identity,
            "load: unconfirmed tx records were dropped"
        );
    }
    decoded
}

/// Put a batch of unconfirmed outgoing sends into replay order.
///
/// `first_seen` establishes the baseline, but the host records it in whole
/// seconds, so two sends a moment apart share one and their relative order is
/// undefined. A dependency pass then moves any send that spends another send
/// in the same batch behind it — replaying a child first leaves it with no
/// input to spend, so it is discarded as irrelevant and that send's replay is
/// silently lost.
fn order_unconfirmed_outgoing(
    mut decoded: Vec<(u64, dashcore::blockdata::transaction::Transaction)>,
) -> Vec<dashcore::blockdata::transaction::Transaction> {
    decoded.sort_by_key(|(first_seen, _)| *first_seen);

    let in_batch: std::collections::HashSet<_> = decoded.iter().map(|(_, tx)| tx.txid()).collect();
    let mut emitted: std::collections::HashSet<_> = std::collections::HashSet::new();
    let mut ordered = Vec::with_capacity(decoded.len());
    let mut queue: std::collections::VecDeque<_> = decoded.into_iter().collect();
    // Bounded: a full lap with nothing emitted means the remainder depends on
    // itself, which valid transactions cannot do. Emit in `first_seen` order
    // rather than spin.
    let mut passed_over = 0usize;
    while let Some((first_seen, tx)) = queue.pop_front() {
        let waits_on_batch_peer = tx.input.iter().any(|input| {
            let parent = input.previous_output.txid;
            in_batch.contains(&parent) && !emitted.contains(&parent)
        });
        if waits_on_batch_peer && passed_over <= queue.len() {
            queue.push_back((first_seen, tx));
            passed_over += 1;
            continue;
        }
        emitted.insert(tx.txid());
        ordered.push(tx);
        passed_over = 0;
    }
    ordered
}

/// Map a provider-account rebuild failure to a load error naming the
/// curve-specific constructor or `AccountCollection` insert that failed.
fn provider_rebuild_error(
    constructor: &str,
    insert: &str,
    error: ProviderAccountRebuildError,
) -> PersistenceError {
    match error {
        ProviderAccountRebuildError::Invalid(e) => {
            PersistenceError::backend(format!("{constructor} failed: {e:?}"))
        }
        ProviderAccountRebuildError::Rejected(e) => {
            PersistenceError::backend(format!("AccountCollection::{insert} failed: {e}"))
        }
    }
}

/// Reconstruct an external-signable [`Wallet`] + matching start-state
/// bucket from a single `WalletRestoreEntryFFI`. The mnemonic / seed
/// stays in the host's keychain; signing requests route back through
/// the configured signer surface (see
/// `Wallet::new_external_signable`). Earlier revisions of this code
/// path produced a `WatchOnly` wallet — that has been replaced.
/// The persisted DashPay backfill record on a wallet-restore entry, or the
/// empty record when the host holds none.
///
/// Empty is the fail-safe reading: a contact absent from the record is
/// re-armed by the next rescan sweep (one redundant rewind), whereas a
/// contact wrongly present would never be backfilled again. So a host that
/// reports the flag with a null cover set gets a record that covers no one,
/// and every entry is taken as the host stored it.
fn decode_dashpay_backfill(
    entry: &WalletRestoreEntryFFI,
) -> platform_wallet::changeset::DashPayBackfillRecord {
    use platform_wallet::changeset::{DashPayBackfillCoveredContact, DashPayBackfillRecord};

    if !entry.has_dashpay_backfill {
        return DashPayBackfillRecord::default();
    }
    let covered: &[DashPayBackfillCoveredContactFFI] =
        if entry.dashpay_backfill_covered.is_null() || entry.dashpay_backfill_covered_count == 0 {
            &[]
        } else {
            // SAFETY: host-owned array of `count` entries, valid for the load
            // callback window (the same contract as every sibling array).
            unsafe {
                slice::from_raw_parts(
                    entry.dashpay_backfill_covered,
                    entry.dashpay_backfill_covered_count,
                )
            }
        };
    // `from_entries` puts the cover set in canonical form whatever the host
    // stored: one entry per account, a duplicate keeping its HIGHEST
    // `covered_from`, so an ambiguous record fails closed.
    DashPayBackfillRecord::from_entries(
        entry.dashpay_backfill_floor,
        entry.dashpay_backfill_rewound_from,
        covered
            .iter()
            .map(|c| DashPayBackfillCoveredContact {
                owner: Identifier::from(c.owner_identity_id),
                contact: Identifier::from(c.contact_identity_id),
                account_index: c.account_index,
                covered_from: c.covered_from,
            })
            .collect(),
    )
}

/// Build wallet state, skipping address rows refused during pool restoration.
/// UTXOs and the sync cursor still restore, so the balance may include coins
/// whose signing paths are unavailable until their address rows are recovered.
fn build_wallet_start_state(
    entry: &WalletRestoreEntryFFI,
) -> Result<
    (
        ClientWalletStartState,
        Option<platform_wallet::PlatformAddressSyncStartState>,
    ),
    PersistenceError,
> {
    let network: Network = entry.network.into();

    // Build the per-account collection from the typed spec array.
    let mut accounts = AccountCollection::new();
    let specs: &[AccountSpecFFI] = if entry.accounts.is_null() || entry.accounts_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(entry.accounts, entry.accounts_count) }
    };
    for spec in specs {
        // Skip-and-continue on legacy `IdentityAuthentication{Ecdsa,Bls}`
        // rows — those `AccountTypeTagFFI` discriminants are still ABI-
        // valid but their upstream `AccountType` variants were removed,
        // so `account_type_from_spec` deliberately returns `Err` for
        // them. Propagating that with `?` would abort the entire
        // `load()` (every wallet, every launch) the moment a single
        // such row exists in SwiftData. Treating it as recoverable
        // snapshot drift matches how the UTXO loop a few lines below
        // handles the same failure mode.
        //
        // Only the *legacy* tag bytes (15 / 16) are skip-and-continue;
        // real validation errors (out-of-range bytes from a corrupt
        // SwiftData row) propagate so the corruption surfaces rather
        // than silently under-restoring accounts.
        let account_type = match account_type_from_spec(spec) {
            Ok(t) => t,
            Err(e) => {
                if is_legacy_removed_account_tag(spec.type_tag) {
                    tracing::warn!(
                        wallet_id = %hex::encode(entry.wallet_id),
                        type_tag = spec.type_tag,
                        "load: skipping legacy IdentityAuthentication account tag"
                    );
                    continue;
                }
                return Err(e);
            }
        };
        let xpub_bytes =
            unsafe { slice_from_raw(spec.account_xpub_bytes, spec.account_xpub_bytes_len) };

        // Provider key-material accounts (BLS operator keys / EdDSA
        // platform node keys) live in dedicated `Option` fields on the
        // collection and carry a non-secp256k1 extended public key in
        // the same `account_xpub_bytes` slot. Rebuild them watch-only
        // via the shared `rebuild_provider_key_account` rather than the
        // ECDSA `Account::from_xpub` / `insert` path (which would fail
        // to decode the bytes and reject the provider `AccountType`).
        // Provider xpubs are stored raw (`bincode(xpub)`), exactly like the
        // ECDSA accounts. The derivation scheme is NOT versioned here: this
        // app is pre-release and the pre-#879 (secp256k1-hybrid) derivation
        // never shipped to production. A wallet whose provider accounts were
        // persisted by a pre-#879 dev build will restore those (stale) xpubs
        // and show stale operator / platform-node keys until it's deleted
        // and re-imported — an accepted, transient dev-only state.
        //
        // The three account-xpub decodes below run upstream `key-wallet`
        // decoders that do not implement `DecodeUntrusted` over host-supplied
        // bytes, so each one carries the explicit
        // `ACCOUNT_XPUB_DECODE_LIMIT_BYTES` budget. Trailing bytes are still
        // ignored, the same deferral as the `flush` decode boundary.
        match account_type {
            AccountType::ProviderOperatorKeys => {
                // The BLS decoder reads a Vec<u8> before validating the public
                // key, so the budget is what bounds its allocation.
                let (bls_pubkey, _): (ExtendedBLSPubKey, usize) = bincode::decode_from_slice(
                    xpub_bytes,
                    config::standard().with_limit::<ACCOUNT_XPUB_DECODE_LIMIT_BYTES>(),
                )
                .map_err(|e| {
                    PersistenceError::backend(format!("failed to decode provider BLS xpub: {}", e))
                })?;
                rebuild_provider_key_account(
                    &mut accounts,
                    entry.wallet_id,
                    network,
                    account_type,
                    &ProviderKeyExtendedPubKey::Bls(bls_pubkey),
                )
                .map_err(|e| provider_rebuild_error("BLSAccount::new", "insert_bls_account", e))?;
                continue;
            }
            AccountType::ProviderPlatformKeys => {
                let (ed_pubkey, _): (ExtendedEd25519PubKey, usize) = bincode::decode_from_slice(
                    xpub_bytes,
                    config::standard().with_limit::<ACCOUNT_XPUB_DECODE_LIMIT_BYTES>(),
                )
                .map_err(|e| {
                    PersistenceError::backend(format!(
                        "failed to decode provider EdDSA xpub: {}",
                        e
                    ))
                })?;
                rebuild_provider_key_account(
                    &mut accounts,
                    entry.wallet_id,
                    network,
                    account_type,
                    &ProviderKeyExtendedPubKey::EdDSA(ed_pubkey),
                )
                .map_err(|e| {
                    provider_rebuild_error("EdDSAAccount::new", "insert_eddsa_account", e)
                })?;
                // The platform-node (Ed25519) pool is rehydrated from the
                // persisted core-address rows like every other pool — see
                // `restore_core_address_pools`. Those rows now carry the
                // typed EdDSA key + `KeyTypeTagFFI::EdDSA`, so no dedicated
                // batch side-channel is needed here.
                continue;
            }
            _ => {}
        }

        let (account_xpub, _): (ExtendedPubKey, usize) = bincode::decode_from_slice(
            xpub_bytes,
            config::standard().with_limit::<ACCOUNT_XPUB_DECODE_LIMIT_BYTES>(),
        )
        .map_err(|e| PersistenceError::backend(format!("failed to decode account xpub: {}", e)))?;
        let account =
            Account::from_xpub(Some(entry.wallet_id), account_type, account_xpub, network)
                .map_err(|e| {
                    PersistenceError::backend(format!("Account::from_xpub failed: {:?}", e))
                })?;
        accounts.insert(account).map_err(|e| {
            PersistenceError::backend(format!("AccountCollection::insert failed: {}", e))
        })?;
    }

    // External-signable wallet — the mnemonic / seed lives in the
    // iOS Keychain, not in this Rust handle. Signing requests route
    // back to the host through the configured signer surface; the
    // host fetches the mnemonic from the Keychain on demand. The
    // wallet_id is passed in directly (no recomputation from a root
    // xpub the snapshot doesn't carry).
    let wallet = Wallet::new_external_signable(network, entry.wallet_id, accounts);

    // Stamp the persisted core-chain sync metadata onto the rebuilt
    // managed-info. `from_wallet` seeds `synced_height` and
    // `last_processed_height` to `birth_height - 1`; we then override
    // with the values Swift actually persisted, treating zero as
    // "unknown" so we don't clobber the seeded default for fresh /
    // never-synced wallets.
    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, entry.birth_height);
    if entry.synced_height > 0 {
        wallet_info.metadata.synced_height = entry.synced_height;
    }
    if entry.last_processed_height > 0 {
        wallet_info.metadata.last_processed_height = entry.last_processed_height;
    }
    if entry.last_synced > 0 {
        wallet_info.metadata.last_synced = Some(entry.last_synced);
    }

    // Persisted `last_applied_chain_lock` — bincode-decoded from the
    // bytes Swift handed back. Restoring this before the wallet
    // enters the manager means the asset-lock-resume CL-from-metadata
    // fallback (`proof.rs`) can fire immediately at app launch on
    // any tracked lock whose funding block height is `<= cl.block_height`,
    // without waiting for SPV to re-apply a fresh CL. SPV persists
    // its own `best_chainlock` independently; this is the symmetric
    // wallet-side restore.
    //
    // Decode failure is treated as miss: malformed bytes here are
    // either a serialisation-shape regression in upstream `ChainLock`
    // or a corrupted SwiftData row — neither is recoverable in-flight,
    // so log at `warn` (so the operator sees it) and continue with
    // `metadata.last_applied_chain_lock = None`. The next fresh
    // chainlock arrival will overwrite the field with a valid value
    // and the failure window for the metadata fallback is the SPV
    // catch-up latency, same as if the column had been empty.
    if !entry.last_applied_chain_lock_bytes.is_null() && entry.last_applied_chain_lock_bytes_len > 0
    {
        let cl_slice = unsafe {
            slice::from_raw_parts(
                entry.last_applied_chain_lock_bytes,
                entry.last_applied_chain_lock_bytes_len,
            )
        };
        match dpp::bincode::decode_from_slice::<dashcore::ephemerealdata::chain_lock::ChainLock, _>(
            cl_slice,
            dpp::bincode::config::standard(),
        ) {
            Ok((cl, _)) => {
                wallet_info.metadata.last_applied_chain_lock = Some(cl);
            }
            Err(e) => {
                tracing::warn!(
                    wallet_id = %hex::encode(entry.wallet_id),
                    error = %e,
                    "load: failed to decode persisted last_applied_chain_lock; \
                     metadata.last_applied_chain_lock left as None — the \
                     next fresh CLSig will repopulate"
                );
            }
        }
    }

    // Persisted core address pools → funds-bearing managed accounts.
    // `ManagedWalletInfo::from_wallet` only pre-derives the gap-limit
    // window from each account xpub; addresses past that window — and
    // every `used` flag — come from this snapshot. Without it a
    // restored wallet can hold a UTXO whose address the signer can't
    // map back to a derivation path, breaking core-to-core spends.
    let funding_issuance_floors = {
        let pool_entries: &[AccountAddressPoolFFI] =
            if entry.core_address_pools.is_null() || entry.core_address_pools_count == 0 {
                &[]
            } else {
                unsafe {
                    slice::from_raw_parts(entry.core_address_pools, entry.core_address_pools_count)
                }
            };
        // SAFETY: `pool_entries` is a valid slice (checked above) and each
        // row's `addresses_ptr` follows the load-callback contract.
        unsafe {
            restore_core_address_pools(
                &wallet,
                &mut wallet_info,
                pool_entries,
                network,
                &entry.wallet_id,
            )?
        }
        .funding_issuance_floors
    };

    // The platform-node (Ed25519) pool rehydrates through the same
    // `restore_core_address_pools` path above as every other pool: its
    // rows now carry the typed 32-byte Ed25519 key + `KeyTypeTagFFI::EdDSA`
    // in the widened `CoreAddressEntryFFI`, so the masternode-ownership
    // scan finds the wallet's platform-node keys with no dedicated batch.

    // Persisted unspent UTXOs → funds-bearing accounts. Keys-only and
    // PlatformPayment variants are skipped: the former never carry
    // UTXOs, the latter route through `PlatformAddressSyncStartState`.
    // Each row is mapped from `(prev_txid, vout, script_pubkey,
    // value, height, flags)` into the target account's `utxos` map.
    let utxo_entries: &[UtxoRestoreEntryFFI] = if entry.utxos.is_null() || entry.utxos_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(entry.utxos, entry.utxos_count) }
    };
    // Track each skip reason separately so a non-zero `dropped` value
    // is debuggable without a native trace. The four categories have
    // very different operational meanings — corruption (bad txid /
    // unrenderable script), legitimate drift (no matching account),
    // and ABI-only-present-tag (unmappable type for keys-only / legacy
    // identity-auth rows). Each emits a `tracing::warn!` so a host
    // running a subscriber sees the breakdown in real time.
    let mut routed = 0usize;
    let mut dropped_account_type = 0usize;
    let mut dropped_bad_txid = 0usize;
    let mut dropped_bad_script = 0usize;
    let mut dropped_no_account = 0usize;
    for u in utxo_entries {
        let script_bytes = unsafe { slice_from_raw(u.script_pubkey, u.script_pubkey_len) };
        // Build the AccountType via the same helper the per-spec path
        // uses, repackaged as an `AccountSpecFFI` so we can reuse
        // `account_type_from_spec` (it ignores `account_xpub_bytes`).
        let spec = AccountSpecFFI {
            type_tag: u.type_tag,
            standard_tag: u.standard_tag,
            index: u.account_index,
            registration_index: u.registration_index,
            key_class: u.key_class,
            user_identity_id: u.user_identity_id,
            friend_identity_id: u.friend_identity_id,
            account_xpub_bytes: std::ptr::null(),
            account_xpub_bytes_len: 0,
        };
        // Skip-and-continue is correct ONLY for the legacy
        // `IdentityAuthentication{Ecdsa,Bls}` tag bytes (15 / 16)
        // whose upstream `AccountType` variants were removed. Real
        // validation errors (out-of-range bytes from a corrupt
        // SwiftData row, etc.) propagate so the corruption surfaces
        // rather than silently under-restoring the UTXO set.
        let account_type = match account_type_from_spec(&spec) {
            Ok(t) => t,
            Err(e) => {
                if is_legacy_removed_account_tag(u.type_tag) {
                    dropped_account_type += 1;
                    tracing::warn!(
                        wallet_id = %hex::encode(entry.wallet_id),
                        type_tag = u.type_tag,
                        "load: skipping persisted UTXO on legacy IdentityAuthentication tag"
                    );
                    continue;
                }
                return Err(e);
            }
        };
        let Ok(txid) = dashcore::Txid::from_slice(&u.prev_txid) else {
            dropped_bad_txid += 1;
            tracing::warn!(
                wallet_id = %hex::encode(entry.wallet_id),
                "load: skipping persisted UTXO with malformed txid bytes"
            );
            continue;
        };
        let outpoint = dashcore::OutPoint { txid, vout: u.vout };
        let script_pubkey = dashcore::ScriptBuf::from_bytes(script_bytes.to_vec());
        let Ok(address) = dashcore::Address::from_script(&script_pubkey, network) else {
            dropped_bad_script += 1;
            tracing::warn!(
                wallet_id = %hex::encode(entry.wallet_id),
                txid = %txid,
                vout = u.vout,
                "load: skipping persisted UTXO with un-decodable script_pubkey"
            );
            continue;
        };
        let txout = dashcore::TxOut {
            value: u.value_duffs,
            script_pubkey,
        };
        let mut utxo = key_wallet::Utxo {
            outpoint,
            txout,
            address,
            height: u.height,
            is_coinbase: u.is_coinbase,
            is_confirmed: u.is_confirmed,
            is_instantlocked: u.is_instantlocked,
            is_locked: u.is_locked,
            // `is_trusted` is a runtime-only flag derived from the
            // tx graph (we created it ourselves and it pays back to
            // us). Recompute on the next SPV pass; default to false.
            is_trusted: false,
        };
        // The coin row can lag its own transaction's row: the transaction
        // was confirmed or locked through a record that named none of its
        // coins, so only the transaction row was rewritten. Raise the coin
        // to what its transaction's row says.
        reconcile_with_parent(
            &mut utxo,
            stored_parent_state(u.parent_context, u.parent_block_height),
            wallet_info.metadata.last_processed_height,
        );
        // Route into the target funds-bearing account. Match on the
        // resolved `AccountType` and look up the right map field. Keys
        // and Platform variants are intentionally no-ops.
        let target_funds = match account_type {
            AccountType::Standard {
                index,
                standard_account_type: StandardAccountType::BIP44Account,
            } => wallet_info.accounts.standard_bip44_accounts.get_mut(&index),
            AccountType::Standard {
                index,
                standard_account_type: StandardAccountType::BIP32Account,
            } => wallet_info.accounts.standard_bip32_accounts.get_mut(&index),
            AccountType::CoinJoin { index } => {
                wallet_info.accounts.coinjoin_accounts.get_mut(&index)
            }
            AccountType::DashpayReceivingFunds {
                index,
                user_identity_id,
                friend_identity_id,
            } => wallet_info.accounts.dashpay_receival_accounts.get_mut(
                &key_wallet::account::account_collection::DashpayAccountKey {
                    index,
                    user_identity_id,
                    friend_identity_id,
                },
            ),
            AccountType::DashpayExternalAccount {
                index,
                user_identity_id,
                friend_identity_id,
            } => wallet_info.accounts.dashpay_external_accounts.get_mut(
                &key_wallet::account::account_collection::DashpayAccountKey {
                    index,
                    user_identity_id,
                    friend_identity_id,
                },
            ),
            _ => None,
        };
        if let Some(funds_account) = target_funds {
            funds_account.utxos.insert(utxo.outpoint, utxo);
            routed += 1;
        } else {
            dropped_no_account += 1;
            tracing::warn!(
                wallet_id = %hex::encode(entry.wallet_id),
                ?account_type,
                "load: skipping persisted UTXO with no matching funds account in snapshot"
            );
        }
    }
    let dropped = dropped_account_type + dropped_bad_txid + dropped_bad_script + dropped_no_account;
    if dropped > 0 {
        // Surface a single rollup line so operators see the totals
        // even with `tracing` set to ERROR-only (the per-row warns
        // above are the breakdown).
        tracing::warn!(
            wallet_id = %hex::encode(entry.wallet_id),
            routed,
            dropped,
            dropped_account_type,
            dropped_bad_txid,
            dropped_bad_script,
            dropped_no_account,
            "load: persisted UTXO restore completed with skipped rows"
        );
    }

    // Recompute balances from the freshly-loaded UTXO set. Raw
    // `account.utxos.insert` bypasses the normal `record_transaction`
    // path that keeps the per-account `balance` field in sync, so
    // the per-account confirmed/unconfirmed/immature/locked totals
    // and the wallet-level rollup stay zero unless we tell the info
    // to reread them. `update_balance` walks every funds account
    // and recomputes from `utxos` against the wallet's
    // `metadata.synced_height` (passed through to
    // `ManagedCoreFundsAccount::update_balance` as the
    // `last_processed_height` parameter — that's the maturity
    // baseline upstream uses; the parameter naming is historical),
    // then sums into `wallet_info.balance`. The lock-free
    // `Arc<WalletBalance>` the UI reads is mirrored in
    // `manager::load::load_from_persistor` (`WalletBalance::set` is
    // `pub(crate)` to platform-wallet).
    if routed > 0 {
        wallet_info.update_balance();
    }

    // Selectively repopulate the in-memory `transactions()` map with
    // the funding-tx records of any tracked asset locks still at
    // `statusRaw < 2` (Built / Broadcast). The wallet's load path
    // otherwise leaves `transactions()` empty for these accounts —
    // most tx history is consumed reactively from SwiftData rather
    // than the in-memory map, so the bulk-restore cost isn't
    // justified. But asset locks waiting on a proof are the one
    // exception: `WalletManager::apply_chain_lock` walks the in-
    // memory `transactions()` map looking for records to promote
    // from `InBlock` to `InChainLockedBlock`. If the funding tx
    // isn't present at the moment the next CLSig fires, the
    // promotion silently drops on the floor and the asset lock
    // stays stuck at `Broadcast` indefinitely.
    //
    // Re-injecting these specific records is the minimum surface
    // that lets the existing event-driven cascade do its job: at
    // the next chain-lock event the bridge's Fix-1
    // `chain_lock_promotions` projection picks them up, Swift
    // flips their `PersistentTransaction.context` to `3`, and the
    // `AssetLockManager::resolve_status_with_in_memory` path
    // builds a `ChainAssetLockProof` from the row's block info.
    //
    // Each restored record is synthetic: `input_details` are empty,
    // `net_amount` is zero and the direction is `Internal`, so a
    // re-emit of the record writes the transaction row as a
    // zero-amount internal transfer. The asset-lock proof path reads
    // only `context` and `height()`. `output_details` carry the coins
    // this account still holds from the transaction and can classify
    // (`held_output_details`, built from the UTXOs restored above; a held
    // coin it cannot classify is left out and logged as `load: account
    // holds …`):
    // when the InstantSend lock or block arrives, key-wallet re-emits
    // this record and the store takes those coins' new flags from it.
    // Without them the change would stay unconfirmed in the store.
    //
    // An unconfirmed record put back here has no spend behind it, so the
    // lock's inputs still count as coins. The load replaces it with one
    // that spends them (`replay_unsettled_lock_spends` in platform-wallet).
    let unresolved_recs: &[UnresolvedAssetLockTxRecordFFI] =
        if entry.unresolved_asset_lock_tx_records.is_null()
            || entry.unresolved_asset_lock_tx_records_count == 0
        {
            &[]
        } else {
            unsafe {
                slice::from_raw_parts(
                    entry.unresolved_asset_lock_tx_records,
                    entry.unresolved_asset_lock_tx_records_count,
                )
            }
        };
    if !unresolved_recs.is_empty() {
        let stats = restore_unresolved_asset_lock_tx_records(&mut wallet_info, unresolved_recs)?;
        if stats.restored > 0 || stats.dropped() > 0 {
            tracing::info!(
                wallet_id = %hex::encode(entry.wallet_id),
                restored = stats.restored,
                dropped_decode = stats.dropped_decode,
                dropped_no_account = stats.dropped_no_account,
                "load: unresolved-asset-lock tx-record restore complete"
            );
        }
    }

    // Re-stage provider special transactions onto the provider-key
    // accounts so #876 retention keeps them and the masternode list
    // survives a restart (mirrors the asset-lock tx-record restore above).
    let provider_special_recs: &[ProviderSpecialTxRestoreEntryFFI] =
        if entry.provider_special_txs.is_null() || entry.provider_special_txs_count == 0 {
            &[]
        } else {
            unsafe {
                slice::from_raw_parts(entry.provider_special_txs, entry.provider_special_txs_count)
            }
        };
    if !provider_special_recs.is_empty() {
        let stats = restore_provider_special_txs(&mut wallet_info, provider_special_recs)?;
        if stats.restored > 0 || stats.dropped() > 0 {
            tracing::info!(
                wallet_id = %hex::encode(entry.wallet_id),
                restored = stats.restored,
                dropped_decode = stats.dropped_decode,
                dropped_no_account = stats.dropped_no_account,
                "load: provider special-tx restore complete"
            );
        }
    }

    // TODO: this per-account reconstruction mirrors the SQLite backend's
    // `platform_addrs::build_per_account`. Deferred dedup — once a shared
    // helper crate hosts the reconstruction, both backends should call it
    // instead of keeping parallel copies.
    let mut per_account = PerWalletPlatformAddressState::new();
    for (&account_key, account) in &wallet.accounts.platform_payment_accounts {
        per_account
            .entry(account_key.account.get())
            .or_insert_with(|| {
                PerAccountPlatformAddressState::from_persisted(
                    account.account_xpub,
                    Default::default(),
                    Default::default(),
                )
            });
    }

    let platform_balance_entries: &[AddressBalanceEntryFFI] = if entry
        .platform_address_balances
        .is_null()
        || entry.platform_address_balances_count == 0
    {
        &[]
    } else {
        unsafe {
            slice::from_raw_parts(
                entry.platform_address_balances,
                entry.platform_address_balances_count,
            )
        }
    };
    let mut dropped_unknown_account = 0usize;
    let mut dropped_unsupported_address_type = 0usize;
    for persisted in platform_balance_entries {
        if persisted.address.address_type != 0 {
            // Non-P2PKH rows aren't supported on the persistence path
            // yet. Skip rather than abort the whole load — the next
            // platform-address sync will repopulate from authoritative
            // state.
            dropped_unsupported_address_type += 1;
            tracing::warn!(
                wallet_id = %hex::encode(entry.wallet_id),
                address_type = persisted.address.address_type,
                account_index = persisted.account_index,
                "load: skipping persisted platform-address row with unsupported address_type"
            );
            continue;
        }

        // `per_account` is built only from the reconstructed wallet's
        // platform-payment account map; the cached
        // `platform_address_balances` slice can include rows whose
        // referenced account didn't make it into the snapshot
        // (deleted, not-yet-hydrated, stale cache). Skip-and-warn so
        // a single drift row doesn't abort the whole `load()` — the
        // sync coordinator will recompute on the next pass.
        let Some(account_state) = per_account.get_mut(&persisted.account_index) else {
            dropped_unknown_account += 1;
            tracing::warn!(
                wallet_id = %hex::encode(entry.wallet_id),
                account_index = persisted.account_index,
                address_index = persisted.address_index,
                "load: skipping persisted platform-address row referencing unknown account"
            );
            continue;
        };
        let p2pkh = key_wallet::PlatformP2PKHAddress::new(persisted.address.hash);
        account_state.insert_persisted_entry(
            persisted.address_index,
            p2pkh,
            dash_sdk::platform::address_sync::AddressFunds {
                nonce: persisted.nonce,
                balance: persisted.balance,
                // Height pin round-trip: rows persisted before the pin
                // existed load as 0 ("unknown provenance") and yield to
                // the first pinned absolute — the self-healing path.
                as_of_height: persisted.as_of_height,
            },
        );
    }
    if dropped_unknown_account > 0 || dropped_unsupported_address_type > 0 {
        tracing::warn!(
            wallet_id = %hex::encode(entry.wallet_id),
            dropped_unknown_account,
            dropped_unsupported_address_type,
            "load: persisted platform-address rows skipped during restore"
        );
    }

    // Per-wallet identities go straight into the wallet_identities
    // sub-map keyed by registration index. Out-of-wallet identities
    // are not surfaced by this restore ABI: Swift supplies only identities
    // linked to the wallet row. Observed SwiftData rows remain unlinked, so
    // the out-of-wallet bucket starts empty and is populated only via
    // runtime DPNS resolution / observation. Balance sidecars are likewise
    // persisted only for wallet-owned identities.
    let bucket = build_wallet_identity_bucket(entry)?;
    let mut wallet_identities = BTreeMap::new();
    if !bucket.is_empty() {
        wallet_identities.insert(entry.wallet_id, bucket);
    }
    let identity_manager = IdentityManagerStartState {
        out_of_wallet_identities: BTreeMap::new(),
        wallet_identities,
        // No vtable slot carries the identity-scan verdict yet, so nothing is
        // restored here. Empty reads as "unknown", which preserves the
        // warm-launch shortcut rather than forcing a scan every launch — see
        // `IdentityManagerStartState::scan_states`.
        scan_states: BTreeMap::new(),
    };

    // Rehydrate tracked asset-locks (built / broadcast / IS-locked
    // / chain-locked credit outputs awaiting registration). These
    // rows are persisted by `on_persist_asset_locks_fn` whenever the
    // asset-lock manager flushes a status change, and the Swift load
    // path hands them back here so an in-flight registration that
    // was interrupted by an app kill can resume from the latest
    // status without rebroadcasting.
    let unused_asset_locks = build_unused_asset_locks(entry)?;

    // Decode the sends the host still holds as unconfirmed. Decode
    // only: applying the spend needs `check_core_transaction`, which is
    // async and wants the `Wallet` and the `ManagedWalletInfo`
    // together, so the replay happens at the async boundary in
    // `manager::load::load_from_persistor`. See
    // `ClientWalletStartState::unconfirmed_outgoing_txs`.
    //
    // Ordered so a parent send is replayed before a child that spends its
    // change — a child applied first finds its input absent and is dropped
    // as irrelevant, silently losing that send's replay.
    //
    // `first_seen` alone cannot express this: the host stores it in whole
    // seconds, and two sends a moment apart share one. So the `first_seen`
    // sort only establishes a stable starting order, and a dependency pass
    // then moves any send that spends another send in the same batch behind
    // it.
    let unconfirmed_outgoing_txs = decode_unconfirmed_outgoing(entry);

    let dashpay_backfill = decode_dashpay_backfill(entry);

    let mut wallet_state = ClientWalletStartState {
        wallet,
        wallet_info,
        identity_manager,
        unused_asset_locks,
        unconfirmed_outgoing_txs,
        dashpay_backfill,
        funding_issuance_floors,
    };
    leave_out_dead_transactions(entry, &mut wallet_state);

    let platform_address_state = if per_account.is_empty()
        && entry.platform_sync_height == 0
        && entry.platform_sync_timestamp == 0
        && entry.platform_last_known_recent_block == 0
    {
        None
    } else {
        Some(platform_wallet::PlatformAddressSyncStartState {
            per_account,
            // Read apart from this entry, through the extension's own load
            // slot (`FFIPersister::load_p2pqkh_addresses`).
            p2pqkh: Default::default(),
            sync_height: entry.platform_sync_height,
            sync_timestamp: entry.platform_sync_timestamp,
            last_known_recent_block: entry.platform_last_known_recent_block,
        })
    };

    Ok((wallet_state, platform_address_state))
}

/// Put a wallet's stored `P2pqkh` addresses into its platform address start
/// state. A wallet that holds such addresses has state to restore even
/// before its first sync wrote a watermark.
fn with_p2pqkh_addresses(
    state: Option<platform_wallet::PlatformAddressSyncStartState>,
    p2pqkh: P2pqkhAddressBook,
) -> Option<platform_wallet::PlatformAddressSyncStartState> {
    match state {
        Some(state) => Some(platform_wallet::PlatformAddressSyncStartState { p2pqkh, ..state }),
        None if p2pqkh.is_empty() => None,
        None => Some(platform_wallet::PlatformAddressSyncStartState {
            p2pqkh,
            ..Default::default()
        }),
    }
}

/// Rehydrate immutable UUID sidecars after decoding the frozen legacy rows.
/// A failed sidecar read or ambiguous association invalidates the whole load.
fn load_asset_lock_operation_ids(
    callback: LoadAssetLockOperationIdFn,
    context: *mut c_void,
    wallet_id: &WalletId,
    locks: &mut BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
) -> Result<(), PersistenceError> {
    let mut operation_ids = BTreeSet::new();
    for lock in locks.values_mut().flat_map(|locks| locks.values_mut()) {
        let out_point = outpoint_to_bytes(&lock.out_point);
        let mut found = false;
        let mut operation_id = [0; 16];
        let rc = unsafe {
            callback(
                context,
                wallet_id.as_ptr(),
                out_point.as_ptr(),
                &mut found,
                operation_id.as_mut_ptr(),
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                "Loading asset-lock operation ID failed",
            ));
        }
        if found && !operation_ids.insert(operation_id) {
            return Err(PersistenceError::backend(
                "tracked asset locks: duplicate operation ID",
            ));
        }
        lock.operation_id = found.then_some(operation_id);
    }
    Ok(())
}

/// Rehydrate the shielded-recipient sidecar after decoding the frozen legacy
/// rows. A failed read invalidates the whole load: a row that silently lost
/// its recipient would let a resume pay whatever the caller names. The bytes
/// are carried raw; whether they are a payable address is the wallet's call.
fn load_asset_lock_shielded_recipients(
    callback: LoadAssetLockShieldedRecipientFn,
    context: *mut c_void,
    wallet_id: &WalletId,
    locks: &mut BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
) -> Result<(), PersistenceError> {
    load_asset_lock_recipient_sidecar::<{ platform_wallet::changeset::SHIELDED_RECIPIENT_SIZE }>(
        callback,
        context,
        wallet_id,
        locks,
        "Loading asset-lock shielded recipient failed",
        |lock, raw| lock.shielded_recipient = raw,
    )
}

/// Rehydrate the identity-recipient sidecar after decoding the frozen legacy
/// rows. A failed read invalidates the whole load: a row that silently lost
/// its recipient would reload as an unassigned lock.
fn load_asset_lock_identity_recipients(
    callback: LoadAssetLockIdentityRecipientFn,
    context: *mut c_void,
    wallet_id: &WalletId,
    locks: &mut BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
) -> Result<(), PersistenceError> {
    load_asset_lock_recipient_sidecar::<32>(
        callback,
        context,
        wallet_id,
        locks,
        "Loading asset-lock identity recipient failed",
        |lock, raw| lock.identity_recipient = raw.map(Identifier::from),
    )
}

/// Rehydrate the Platform-address recipient sidecar after decoding the frozen
/// legacy rows. A failed read, an over-long length or bytes the wallet cannot
/// read invalidate the whole load: a row that silently lost its recipients
/// would let a resume consume a third-party payment into the wallet.
fn load_asset_lock_platform_address_recipients(
    callback: LoadAssetLockPlatformAddressRecipientsFn,
    context: *mut c_void,
    wallet_id: &WalletId,
    locks: &mut BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
) -> Result<(), PersistenceError> {
    for lock in locks.values_mut().flat_map(|locks| locks.values_mut()) {
        let out_point = outpoint_to_bytes(&lock.out_point);
        let mut found = false;
        let mut buffer = vec![0u8; PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN];
        let mut len = 0usize;
        let rc = unsafe {
            callback(
                context,
                wallet_id.as_ptr(),
                out_point.as_ptr(),
                &mut found,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(
                rc,
                "Loading asset-lock Platform-address recipients failed",
            ));
        }
        lock.platform_address_recipients = if found {
            let bytes = buffer.get(..len).ok_or_else(|| {
                PersistenceError::backend(
                    "tracked asset locks: Platform-address recipients too long",
                )
            })?;
            Some(
                platform_wallet::changeset::PlatformAddressRecipients::from_bytes(bytes).map_err(
                    |_| {
                        PersistenceError::backend(
                            "tracked asset locks: malformed Platform-address recipients",
                        )
                    },
                )?,
            )
        } else {
            None
        };
    }
    Ok(())
}

/// Ask the host for one `N`-byte recipient sidecar per restored lock and hand
/// each answer to `set`. The shielded and identity loaders share it; their
/// callback types have this same shape.
fn load_asset_lock_recipient_sidecar<const N: usize>(
    callback: unsafe extern "C" fn(
        context: *mut c_void,
        wallet_id: *const u8,
        out_point: *const u8,
        out_found: *mut bool,
        out_recipient: *mut u8,
    ) -> i32,
    context: *mut c_void,
    wallet_id: &WalletId,
    locks: &mut BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
    failure: &str,
    set: impl Fn(&mut platform_wallet::TrackedAssetLock, Option<[u8; N]>),
) -> Result<(), PersistenceError> {
    for lock in locks.values_mut().flat_map(|locks| locks.values_mut()) {
        let out_point = outpoint_to_bytes(&lock.out_point);
        let mut found = false;
        let mut raw = [0u8; N];
        let rc = unsafe {
            callback(
                context,
                wallet_id.as_ptr(),
                out_point.as_ptr(),
                &mut found,
                raw.as_mut_ptr(),
            )
        };
        if rc != 0 {
            return Err(persist_callback_error(rc, failure));
        }
        set(lock, found.then_some(raw));
    }
    Ok(())
}

/// One round's private contact request scan state in its FFI shape (see
/// [`PersistPrivateContactScanStateFn`]).
struct PrivateContactScanStateRows {
    positions: Vec<PrivateContactRequestsPositionFFI>,
    addresses: Vec<PrivateShieldedAddressFFI>,
    removed_addresses: Vec<ContactRequestRemovalFFI>,
    cleared_identities: Vec<[u8; 32]>,
}

impl PrivateContactScanStateRows {
    fn new(
        contacts: Option<&ContactChangeSet>,
        removed_identities: Option<&BTreeSet<Identifier>>,
    ) -> Self {
        let mut rows = Self {
            positions: Vec::new(),
            addresses: Vec::new(),
            removed_addresses: Vec::new(),
            cleared_identities: removed_identities
                .into_iter()
                .flatten()
                .map(|id| id.to_buffer())
                .collect(),
        };
        if let Some(contacts) = contacts {
            rows.positions = contacts
                .private_contact_requests_positions
                .iter()
                .map(
                    |(identity_id, position)| PrivateContactRequestsPositionFFI {
                        identity_id: identity_id.to_buffer(),
                        position: position.position,
                        key_fingerprint: position.key_fingerprint,
                        private_payments_unresolved: position.private_payments_unresolved,
                    },
                )
                .collect();
            rows.addresses = contacts
                .private_shielded_addresses
                .iter()
                .map(
                    |((owner_id, contact_id), address)| PrivateShieldedAddressFFI {
                        owner_id: owner_id.to_buffer(),
                        contact_id: contact_id.to_buffer(),
                        address: *address,
                    },
                )
                .collect();
            rows.removed_addresses = contacts
                .removed_private_shielded_addresses
                .iter()
                .map(|(owner_id, contact_id)| ContactRequestRemovalFFI {
                    owner_id: owner_id.to_buffer(),
                    contact_id: contact_id.to_buffer(),
                })
                .collect();
        }
        rows
    }

    fn is_empty(&self) -> bool {
        self.positions.is_empty()
            && self.addresses.is_empty()
            && self.removed_addresses.is_empty()
            && self.cleared_identities.is_empty()
    }

    /// # Safety
    /// `callback` must be a valid [`PersistPrivateContactScanStateFn`] for
    /// `context`.
    unsafe fn persist(
        &self,
        callback: PersistPrivateContactScanStateFn,
        context: *mut c_void,
        wallet_id: &WalletId,
    ) -> i32 {
        fn ptr<T>(rows: &[T]) -> *const T {
            if rows.is_empty() {
                std::ptr::null()
            } else {
                rows.as_ptr()
            }
        }
        callback(
            context,
            wallet_id.as_ptr(),
            ptr(&self.positions),
            self.positions.len(),
            ptr(&self.addresses),
            self.addresses.len(),
            ptr(&self.removed_addresses),
            self.removed_addresses.len(),
            ptr(&self.cleared_identities),
            self.cleared_identities.len(),
        )
    }
}

/// Restore a wallet's private contact request scan state onto the identities
/// its load restored. Rows for an identity the load did not restore are
/// passed over. An error from the host, or a missing buffer, fails the load.
fn load_private_contact_scan_state(
    load: LoadPrivateContactScanStateFn,
    free: FreePrivateContactScanStateFn,
    context: *mut c_void,
    wallet_id: &WalletId,
    identity_manager: &mut IdentityManagerStartState,
) -> Result<BTreeMap<Identifier, PrivateContactRequestsPosition>, PersistenceError> {
    struct Guard {
        free: FreePrivateContactScanStateFn,
        context: *mut c_void,
        positions: *const PrivateContactRequestsPositionFFI,
        positions_count: usize,
        addresses: *const PrivateShieldedAddressFFI,
        addresses_count: usize,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if self.positions.is_null() && self.addresses.is_null() {
                return;
            }
            unsafe {
                (self.free)(
                    self.context,
                    self.positions,
                    self.positions_count,
                    self.addresses,
                    self.addresses_count,
                )
            };
        }
    }

    let mut guard = Guard {
        free,
        context,
        positions: std::ptr::null(),
        positions_count: 0,
        addresses: std::ptr::null(),
        addresses_count: 0,
    };
    let rc = unsafe {
        load(
            context,
            wallet_id.as_ptr(),
            &mut guard.positions,
            &mut guard.positions_count,
            &mut guard.addresses,
            &mut guard.addresses_count,
        )
    };
    if rc != 0 {
        return Err(persist_callback_error(
            rc,
            format!("on_load_private_contact_scan_state_fn returned error code {rc}"),
        ));
    }
    if (guard.positions.is_null() && guard.positions_count != 0)
        || (guard.addresses.is_null() && guard.addresses_count != 0)
    {
        return Err(PersistenceError::backend(
            "private contact request scan state: missing row buffer",
        ));
    }
    let positions: &[PrivateContactRequestsPositionFFI] = if guard.positions_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(guard.positions, guard.positions_count) }
    };
    let addresses: &[PrivateShieldedAddressFFI] = if guard.addresses_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(guard.addresses, guard.addresses_count) }
    };

    let mut identities: BTreeMap<Identifier, &mut ManagedIdentity> = identity_manager
        .wallet_identities
        .values_mut()
        .flat_map(BTreeMap::values_mut)
        .map(|managed| (managed.id(), managed))
        .collect();
    // A marked record of an identity not restored here still stands for a
    // private payment that may execute: it is returned, so the wallet holds
    // the identity when it is added. An unmarked one has nothing to hold.
    let mut unapplied = BTreeMap::new();
    for row in positions {
        let record = PrivateContactRequestsPosition {
            position: row.position,
            key_fingerprint: row.key_fingerprint,
            private_payments_unresolved: row.private_payments_unresolved,
        };
        match identities.get_mut(&Identifier::new(row.identity_id)) {
            Some(managed) => managed.apply_private_contact_requests_position(record),
            None if record.private_payments_unresolved => {
                unapplied.insert(Identifier::new(row.identity_id), record);
            }
            None => {}
        }
    }
    for row in addresses {
        if let Some(managed) = identities.get_mut(&Identifier::new(row.owner_id)) {
            managed.apply_private_shielded_address(Identifier::new(row.contact_id), row.address);
        }
    }
    Ok(unapplied)
}

/// The ids of every wallet the host keeps private contact request scan state
/// for ([`LoadPrivateContactScanStateWalletsFn`]), the host's array released
/// before this returns.
fn load_private_contact_scan_state_wallets(
    load: LoadPrivateContactScanStateWalletsFn,
    free: FreePrivateContactScanStateWalletsFn,
    context: *mut c_void,
) -> Result<Vec<WalletId>, PersistenceError> {
    struct Guard {
        free: FreePrivateContactScanStateWalletsFn,
        context: *mut c_void,
        wallet_ids: *const [u8; 32],
        count: usize,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.wallet_ids.is_null() {
                unsafe { (self.free)(self.context, self.wallet_ids, self.count) };
            }
        }
    }

    let mut guard = Guard {
        free,
        context,
        wallet_ids: std::ptr::null(),
        count: 0,
    };
    let rc = unsafe { load(context, &mut guard.wallet_ids, &mut guard.count) };
    if rc != 0 {
        return Err(persist_callback_error(
            rc,
            format!("on_load_private_contact_scan_state_wallets_fn returned error code {rc}"),
        ));
    }
    if guard.wallet_ids.is_null() && guard.count != 0 {
        return Err(PersistenceError::backend(
            "private contact request scan state wallets: missing row buffer",
        ));
    }
    if guard.count == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: the host keeps `count` contiguous ids valid until `guard`
    // hands them back.
    Ok(unsafe { slice::from_raw_parts(guard.wallet_ids, guard.count) }.to_vec())
}

/// Rebuild tracked locks from the host's frozen `AssetLockEntryFFI` rows.
/// Transactions use consensus encoding, proofs use DPP bincode, and outpoints
/// are raw txid bytes followed by a little-endian vout. Malformed or duplicate
/// rows fail the whole load. Consumed rows remain recovery tombstones.
fn build_unused_asset_locks(
    entry: &WalletRestoreEntryFFI,
) -> Result<
    BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>>,
    PersistenceError,
> {
    if entry.tracked_asset_locks.is_null() && entry.tracked_asset_locks_count != 0 {
        return Err(PersistenceError::backend(
            "tracked asset locks: missing row buffer",
        ));
    }
    let specs: &[AssetLockEntryFFI] = if entry.tracked_asset_locks_count == 0 {
        &[]
    } else {
        // SAFETY: Swift guarantees the pointer + count form a valid
        // slice for the callback window; this function runs inside
        // that window (called from `build_wallet_start_state` invoked
        // by `FFIPersister::load`).
        unsafe { slice::from_raw_parts(entry.tracked_asset_locks, entry.tracked_asset_locks_count) }
    };

    let mut map: BTreeMap<u32, BTreeMap<dashcore::OutPoint, platform_wallet::TrackedAssetLock>> =
        BTreeMap::new();
    let mut out_points = BTreeSet::new();
    for spec in specs {
        // Decode the outpoint: 32-byte raw txid + 4-byte LE vout.
        let txid = dashcore::Txid::from_slice(&spec.out_point[..32]).map_err(|e| {
            PersistenceError::backend(format!(
                "tracked asset lock: invalid txid in outpoint: {}",
                e
            ))
        })?;
        let vout_bytes: [u8; 4] = spec.out_point[32..]
            .try_into()
            .expect("4-byte slice from 36-byte array");
        let vout = u32::from_le_bytes(vout_bytes);
        let out_point = dashcore::OutPoint { txid, vout };
        if !out_points.insert(out_point) {
            return Err(PersistenceError::backend(
                "tracked asset locks: duplicate outpoint",
            ));
        }

        // Decode the consensus-encoded transaction.
        if spec.transaction_bytes.is_null() || spec.transaction_bytes_len == 0 {
            return Err(PersistenceError::backend(
                "tracked asset lock: empty transaction bytes",
            ));
        }
        // SAFETY: Swift guarantees the buffer is valid for the
        // callback window. We immediately decode + clone out of it,
        // so the lifetime concern is satisfied.
        let tx_bytes =
            unsafe { slice::from_raw_parts(spec.transaction_bytes, spec.transaction_bytes_len) };
        let transaction: dashcore::Transaction = dashcore::consensus::deserialize(tx_bytes)
            .map_err(|e| {
                PersistenceError::backend(format!(
                    "tracked asset lock: failed to decode transaction: {}",
                    e
                ))
            })?;

        let (proof, minimum_recipient_credits) = if spec.proof_bytes_len == 0 {
            (None, None)
        } else {
            if spec.proof_bytes.is_null() {
                return Err(PersistenceError::backend(
                    "tracked asset lock: missing recovery data",
                ));
            }
            // SAFETY: Same lifetime contract as `transaction_bytes`.
            let bytes = unsafe { slice::from_raw_parts(spec.proof_bytes, spec.proof_bytes_len) };
            decode_lock_recovery(bytes).map_err(|e| {
                PersistenceError::backend(format!(
                    "tracked asset lock: failed to decode recovery data: {e}"
                ))
            })?
        };

        let funding_type = funding_type_from_u8(spec.funding_type)?;
        let status = status_from_u8(spec.status)?;

        let tracked = platform_wallet::TrackedAssetLock {
            out_point,
            transaction,
            account_index: spec.account_index,
            funding_type,
            identity_index: spec.identity_index,
            amount: spec.amount_duffs,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits,
            platform_address_recipients: None,
            status,
            proof,
        };
        map.entry(spec.account_index)
            .or_default()
            .insert(out_point, tracked);
    }

    Ok(map)
}

pub(crate) fn funding_type_from_u8(
    b: u8,
) -> Result<
    key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
    PersistenceError,
> {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    Ok(match b {
        0 => AssetLockFundingType::IdentityRegistration,
        1 => AssetLockFundingType::IdentityTopUp,
        2 => AssetLockFundingType::IdentityTopUpNotBound,
        3 => AssetLockFundingType::IdentityInvitation,
        4 => AssetLockFundingType::AssetLockAddressTopUp,
        5 => AssetLockFundingType::AssetLockShieldedAddressTopUp,
        other => {
            return Err(PersistenceError::backend(format!(
                "tracked asset lock: unknown funding_type discriminant {}",
                other
            )))
        }
    })
}

pub(crate) fn status_from_u8(b: u8) -> Result<platform_wallet::AssetLockStatus, PersistenceError> {
    use platform_wallet::AssetLockStatus;
    Ok(match b {
        0 => AssetLockStatus::Built,
        1 => AssetLockStatus::Broadcast,
        2 => AssetLockStatus::InstantSendLocked,
        3 => AssetLockStatus::ChainLocked,
        4 => AssetLockStatus::Consumed,
        5 => AssetLockStatus::RecoveredFromChain,
        6 => AssetLockStatus::DrainCompleted,
        7 => AssetLockStatus::Refunded,
        other => {
            return Err(PersistenceError::backend(format!(
                "tracked asset lock: unknown status discriminant {}",
                other
            )))
        }
    })
}

/// Translate the `IdentityRestoreEntryFFI` slice carried on a wallet
/// entry into the wallet-bucket portion of an
/// [`IdentityManagerStartState`].
///
/// Every entry on a `WalletRestoreEntryFFI` is wallet-owned by
/// definition, so the returned map is shaped for direct insertion
/// into `wallet_identities[entry.wallet_id]`. Out-of-wallet identities
/// (no associated wallet) come from a separate path that today simply
/// doesn't exist in SwiftData — see the report observation.
///
/// The DPP `Identity` is reconstructed from the persisted scalars via
/// the `IdentityV0` shape — same approach
/// [`apply_identity_entry`](platform_wallet::IdentityManager::apply_identity_entry)
/// uses on the changeset replay path. Public keys are now pulled in
/// from the `keys` array on each `IdentityRestoreEntryFFI` (assembled
/// from the per-identity `PersistentPublicKey` rows on the Swift
/// side), so the restored `Identity.public_keys` map is populated at
/// load time. An identity with no persisted keys (e.g. an in-flight
/// registration whose key-persist round hasn't completed) loads with
/// an empty map and gets refreshed on the next sync round —
/// degraded-but-usable for that narrow case.
fn build_wallet_identity_bucket(
    entry: &WalletRestoreEntryFFI,
) -> Result<BTreeMap<u32, ManagedIdentity>, PersistenceError> {
    let identity_specs: &[IdentityRestoreEntryFFI] =
        if entry.identities.is_null() || entry.identities_count == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(entry.identities, entry.identities_count) }
        };

    let mut bucket: BTreeMap<u32, ManagedIdentity> = BTreeMap::new();

    for spec in identity_specs {
        let identifier = Identifier::from(spec.identity_id);
        let public_keys = unsafe { build_identity_public_keys(spec) };
        let identity = Identity::V0(IdentityV0 {
            id: identifier,
            public_keys,
            balance: spec.balance,
            revision: spec.revision,
        });
        let status = identity_status_from_tag(spec.status);
        let dpns_names = unsafe {
            c_string_array_to_vec(spec.dpns_names, spec.dpns_names_count)
                .into_iter()
                .map(|label| DpnsNameInfo {
                    label,
                    acquired_at: None,
                })
                .collect::<Vec<_>>()
        };
        let contested_dpns_names = unsafe {
            c_string_array_to_vec(spec.contested_dpns_names, spec.contested_dpns_names_count)
        };

        let mut managed = ManagedIdentity::new(identity, spec.identity_index);
        managed.status = status;
        managed.wallet_id = Some(entry.wallet_id);
        managed.dpns_names = dpns_names;
        managed.contested_dpns_names = contested_dpns_names;
        unsafe { restore_dashpay_contacts(spec, &identifier, &mut managed) };
        unsafe { restore_dashpay_payments(spec, &mut managed) };
        unsafe { restore_dashpay_ignored(spec, &mut managed) };
        unsafe { restore_contact_profiles(spec, &mut managed) };
        unsafe { restore_own_profile(spec, &mut managed) };
        bucket.insert(spec.identity_index, managed);
    }

    Ok(bucket)
}

/// Rebuild the per-identity DashPay payment history (`dashpay_payments`)
/// from the persisted SwiftData rows at load (H1).
///
/// Without this the in-memory map starts empty and only *Received*
/// entries are re-derived from UTXOs by the reconcile sweep, so *Sent*
/// entries (with their user memos) vanish from the authoritative model
/// on every relaunch. Direct map inserts, NO persister round — the rows
/// ARE the persisted state.
///
/// # Safety
///
/// `spec.payments` must be either null or point at `spec.payments_count`
/// valid `PaymentRestoreEntryFFI` rows whose `txid`/`memo` c-strings
/// Swift owns for the duration of the load callback.
unsafe fn restore_dashpay_payments(spec: &IdentityRestoreEntryFFI, managed: &mut ManagedIdentity) {
    if spec.payments.is_null() || spec.payments_count == 0 {
        return;
    }
    let rows = slice::from_raw_parts(spec.payments, spec.payments_count);
    apply_payment_rows(rows, managed);
}

/// Rebuild the per-identity ignored-sender set (`ignored_senders`) from
/// the persisted rows at load.
///
/// Without this the ignore set starts empty on every relaunch, so a
/// previously-ignored sender's still-on-platform immutable
/// `contactRequest` documents re-ingest on the next sync sweep and the
/// ignored sender resurfaces. Direct set inserts, NO persister round —
/// the rows ARE the persisted state. Much simpler than the contact-row
/// restore: each row is a bare 32-byte sender id (the host only persists
/// senders that are currently ignored, so un-ignored ones simply don't
/// appear here).
///
/// # Safety
///
/// `spec.ignored_senders` must be either null or point at
/// `spec.ignored_senders_count` valid `[u8; 32]` id arrays.
unsafe fn restore_dashpay_ignored(spec: &IdentityRestoreEntryFFI, managed: &mut ManagedIdentity) {
    if spec.ignored_senders.is_null() || spec.ignored_senders_count == 0 {
        return;
    }
    let rows = slice::from_raw_parts(spec.ignored_senders, spec.ignored_senders_count);
    apply_ignored_rows(rows, managed);
}

/// Fold a slice of 32-byte sender ids into the managed identity's ignored set.
/// Split out from [`restore_dashpay_ignored`] so the decode is
/// unit-testable without a full `IdentityRestoreEntryFFI`.
fn apply_ignored_rows(rows: &[[u8; 32]], managed: &mut ManagedIdentity) {
    for row in rows {
        managed.apply_ignored_sender(Identifier::from(*row));
    }
}

/// Fold a slice of [`PaymentRestoreEntryFFI`] rows into
/// the managed identity's payments map. Split out from [`restore_dashpay_payments`]
/// so the discriminant mapping + c-string decode is unit-testable
/// without a full `IdentityRestoreEntryFFI`.
///
/// # Safety
/// Each row's `txid`/`memo` pointers must be null or point at valid
/// NUL-terminated c-strings for the call's duration.
unsafe fn apply_payment_rows(rows: &[PaymentRestoreEntryFFI], managed: &mut ManagedIdentity) {
    use platform_wallet::wallet::identity::PaymentEntry;

    for row in rows {
        if row.txid.is_null() {
            continue;
        }
        let txid = match std::ffi::CStr::from_ptr(row.txid).to_str() {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        let Some(direction) = DashpayPaymentDirectionFFI::from_raw(row.direction_raw) else {
            tracing::warn!(
                direction = row.direction_raw,
                "skipping payment row with unknown direction"
            );
            continue;
        };
        let Some(status) = DashpayPaymentStatusFFI::from_raw(row.status_raw) else {
            tracing::warn!(
                status = row.status_raw,
                "skipping payment row with unknown status"
            );
            continue;
        };
        let memo = if row.memo.is_null() {
            None
        } else {
            CStr::from_ptr(row.memo).to_str().ok().map(str::to_string)
        };
        managed.dashpay_payments_mut().insert(
            txid,
            PaymentEntry {
                counterparty_id: Identifier::from(row.counterparty_id),
                amount_duffs: row.amount_duffs,
                memo,
                direction,
                status,
            },
        );
    }
}

/// Rebuild the per-identity cached **contact** profiles
/// (`contact_profiles`) from the persisted SwiftData rows at load.
///
/// So the requests/contacts UI shows names and avatars before the first
/// profile sweep instead of raw identity ids. NO persister round — the rows
/// ARE the persisted state. Only **present** profiles are restored, so every
/// restored entry rebuilds as
/// `ContactProfileEntry { profile: Some(..), checked_at_ms }`. When a
/// contact is refetched is decided by `sync_contact_profiles`.
///
/// # Safety
///
/// `spec.contact_profiles` must be either null or point at
/// `spec.contact_profiles_count` valid [`ContactProfileRestoreEntryFFI`]
/// rows whose four c-strings Swift owns for the duration of the load
/// callback.
unsafe fn restore_contact_profiles(spec: &IdentityRestoreEntryFFI, managed: &mut ManagedIdentity) {
    if spec.contact_profiles.is_null() || spec.contact_profiles_count == 0 {
        return;
    }
    let rows = slice::from_raw_parts(spec.contact_profiles, spec.contact_profiles_count);
    apply_contact_profile_rows(rows, managed);
}

/// Restore the profile the identity publishes itself from the row the host
/// stored, so that the wallet knows it before the first DashPay sync. No row
/// leaves it unknown.
///
/// The identity is built anew here, and a load skips a wallet that is already
/// registered, so a profile a sync has read is never replaced.
///
/// # Safety
///
/// `spec.dashpay_profile` must be either null or point at a valid
/// [`ContactProfileRestoreEntryFFI`] whose c-strings the host owns for the
/// duration of the load callback.
unsafe fn restore_own_profile(spec: &IdentityRestoreEntryFFI, managed: &mut ManagedIdentity) {
    if let Some(row) = spec.dashpay_profile.as_ref() {
        *managed.dashpay_profile_mut() = Some(profile_from_restore_row(row));
    }
}

/// Copy a host-owned profile row into a [`DashPayProfile`].
/// The host frees the buffers after restoration returns. Acceptance of each
/// field (the `https://`-only avatar URL, the payment-address forms) belongs
/// to [`normalize_persisted_profile`]; this only marshals.
///
/// # Safety
/// The row's string pointers must be null or readable NUL-terminated strings.
unsafe fn profile_from_restore_row(row: &ContactProfileRestoreEntryFFI) -> DashPayProfile {
    let opt_string = |ptr: *const std::os::raw::c_char| -> Option<String> {
        if ptr.is_null() {
            None
        } else {
            CStr::from_ptr(ptr).to_str().ok().map(str::to_string)
        }
    };
    normalize_persisted_profile(DashPayProfile {
        display_name: opt_string(row.display_name),
        bio: opt_string(row.bio),
        avatar_url: opt_string(row.avatar_url),
        avatar_hash: row.avatar_hash_present.then_some(row.avatar_hash),
        avatar_fingerprint: row
            .avatar_fingerprint_present
            .then_some(row.avatar_fingerprint),
        public_message: opt_string(row.public_message),
        core_payment_address: row
            .core_payment_address_present
            .then(|| row.core_payment_address.to_vec()),
        platform_payment_address: platform_address_from_buffer(
            &row.platform_payment_address,
            row.platform_payment_address_len,
            row.platform_payment_address_present,
        ),
        shielded_address: row
            .shielded_address_present
            .then(|| row.shielded_address.to_vec()),
    })
}

/// Fold a slice of [`ContactProfileRestoreEntryFFI`] rows into
/// the managed identity's contact-profile cache. Split out from
/// [`restore_contact_profiles`] so the c-string decode + profile
/// normalization is unit-testable without a full
/// [`IdentityRestoreEntryFFI`].
///
/// # Safety
/// Each row's four string pointers must be null or point at valid
/// NUL-terminated c-strings for the call's duration.
unsafe fn apply_contact_profile_rows(
    rows: &[ContactProfileRestoreEntryFFI],
    managed: &mut ManagedIdentity,
) {
    for row in rows {
        managed.restore_dashpay_contact_profile(
            Identifier::from(row.contact_id),
            ContactProfileEntry {
                profile: Some(profile_from_restore_row(row)),
                checked_at_ms: row.checked_at_ms,
            },
        );
    }
}

/// Rebuild the per-identity DashPay contact state from the SwiftData
/// contact rows the load callback hands back: pending sent / incoming
/// requests, and established contacts (a pair of rows per contact —
/// one per direction) with their owner-private metadata
/// (alias / note / hidden — contactInfo, M3) and broken-channel flag.
///
/// Direct map inserts, NO persister rounds — this runs inside `load()`
/// and the rows ARE the persisted state. Without this restore,
/// contacts only re-derive from chain on the first sync sweep, which
/// (a) leaves the Contacts UI empty on offline launches and (b) wipes
/// contactInfo metadata during the DIP-15 deferred-publish window:
/// the re-establish round emitted `alias = None` over the SwiftData
/// rows (the M3 part-3 relaunch-durability gap).
///
/// # Safety
///
/// `spec.contacts` must be either null or point at
/// `spec.contacts_count` valid `ContactRequestFFI` rows whose byte
/// buffers and strings Swift owns for the duration of the load
/// callback.
unsafe fn restore_dashpay_contacts(
    spec: &IdentityRestoreEntryFFI,
    owner_id: &Identifier,
    managed: &mut ManagedIdentity,
) {
    if spec.contacts.is_null() || spec.contacts_count == 0 {
        return;
    }
    let rows = slice::from_raw_parts(spec.contacts, spec.contacts_count);
    apply_contact_rows(rows, owner_id, managed);
}

/// Pair the per-direction [`ContactRequestFFI`] rows back into the
/// `ManagedIdentity`'s `sent` / `incoming` / `established` contact maps.
/// Extracted from [`restore_dashpay_contacts`] so the FFI→Rust decode is
/// unit-testable against rows built by the persist constructors (the other
/// restore families have the same `apply_*_rows` seam). The persist side is
/// tested field-by-field; this is the read-back half — where a dropped
/// optional or a swapped key index would otherwise be invisible.
///
/// # Safety
/// Each row's `*_ptr`/`*_len` byte buffers and C strings must be valid for
/// the call (Swift owns them during load; tests own them via the persist
/// constructors).
unsafe fn apply_contact_rows(
    rows: &[ContactRequestFFI],
    owner_id: &Identifier,
    managed: &mut ManagedIdentity,
) {
    use platform_wallet::{ContactRequest, EstablishedContact};

    /// Per-contact accumulator while pairing the direction rows.
    #[derive(Default)]
    struct PairAccumulator {
        outgoing: Option<ContactRequest>,
        incoming: Option<ContactRequest>,
        payment_channel_broken: bool,
        alias: Option<String>,
        note: Option<String>,
        is_hidden: bool,
        contact_account_label: Option<String>,
        accepted_accounts: Vec<u32>,
        external_account_reference: Option<u32>,
        contact_shielded_address: Option<[u8; 43]>,
    }

    let opt_string = |ptr: *const std::os::raw::c_char| -> Option<String> {
        if ptr.is_null() {
            None
        } else {
            Some(std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned())
        }
    };
    let opt_bytes = |ptr: *const u8, len: usize| -> Option<Vec<u8>> {
        if ptr.is_null() || len == 0 {
            None
        } else {
            Some(slice::from_raw_parts(ptr, len).to_vec())
        }
    };
    let u32s = |ptr: *const u32, len: usize| -> Vec<u32> {
        if ptr.is_null() || len == 0 {
            Vec::new()
        } else {
            slice::from_raw_parts(ptr, len).to_vec()
        }
    };

    let mut by_contact: BTreeMap<[u8; 32], PairAccumulator> = BTreeMap::new();
    for row in rows {
        let contact_id = Identifier::from(row.contact_id);
        let (sender_id, recipient_id) = if row.is_outgoing {
            (*owner_id, contact_id)
        } else {
            (contact_id, *owner_id)
        };
        let mut request = ContactRequest::new(
            sender_id,
            recipient_id,
            row.sender_key_index,
            row.recipient_key_index,
            row.account_reference,
            opt_bytes(row.encrypted_public_key, row.encrypted_public_key_len).unwrap_or_default(),
            row.core_height_created_at,
            row.created_at,
        );
        request.encrypted_account_label =
            opt_bytes(row.encrypted_account_label, row.encrypted_account_label_len);
        request.auto_accept_proof = opt_bytes(row.auto_accept_proof, row.auto_accept_proof_len);
        request.encrypted_shielded_address = opt_bytes(
            row.encrypted_shielded_address,
            row.encrypted_shielded_address_len,
        );

        let acc = by_contact.entry(row.contact_id).or_default();
        if row.is_outgoing {
            acc.outgoing = Some(request);
        } else {
            acc.incoming = Some(request);
            // The contact's account label is direction-specific — it rides
            // ONLY the incoming row, so take it from that row (never the
            // outgoing one, which may carry a label we sent).
            acc.contact_account_label = opt_string(row.contact_account_label);
            // So is the shielded address the contact gave: the wallet read it
            // from their incoming request, and the host hands back the bytes
            // it was given. Bytes that are not an address restore as none.
            acc.contact_shielded_address = row
                .has_contact_shielded_address
                .then_some(row.contact_shielded_address)
                .and_then(|address| validated_shielded_address(&address));
        }
        // Relationship-level properties are replicated onto both rows
        // by the persist projection; OR / first-non-null is the safe
        // re-fold.
        acc.payment_channel_broken |= row.payment_channel_broken;
        acc.is_hidden |= row.is_hidden;
        if acc.alias.is_none() {
            acc.alias = opt_string(row.alias);
        }
        if acc.note.is_none() {
            acc.note = opt_string(row.note);
        }
        // Relationship-level, replicated onto both rows — take the first
        // non-empty projection.
        if acc.accepted_accounts.is_empty() {
            acc.accepted_accounts = u32s(row.accepted_accounts, row.accepted_accounts_len);
        }
        // The outbound-account marker is relationship-level too; a host
        // that never stored it hands back `false`, which restores `None`
        // and keeps the conservative one-rebuild behaviour.
        if acc.external_account_reference.is_none() && row.has_external_account_reference {
            acc.external_account_reference = Some(row.external_account_reference);
        }
    }

    for (contact_id_bytes, acc) in by_contact {
        let contact_id = Identifier::from(contact_id_bytes);
        match (acc.outgoing, acc.incoming) {
            (Some(outgoing), Some(incoming)) => {
                let mut contact = EstablishedContact::new(contact_id, outgoing, incoming);
                contact.alias = acc.alias;
                contact.note = acc.note;
                contact.is_hidden = acc.is_hidden;
                contact.payment_channel_broken = acc.payment_channel_broken;
                contact.contact_account_label = acc.contact_account_label;
                contact.accepted_accounts = acc.accepted_accounts;
                contact.external_account_reference = acc.external_account_reference;
                contact.contact_shielded_address = acc.contact_shielded_address;
                managed.apply_established_contact(contact);
            }
            (Some(outgoing), None) => {
                managed.apply_sent_contact_request(outgoing);
            }
            (None, Some(incoming)) => {
                managed.apply_incoming_contact_request(incoming);
            }
            (None, None) => unreachable!("accumulator entries always hold at least one row"),
        }
    }
}

/// Translate the `keys` array hanging off an `IdentityRestoreEntryFFI`
/// into a `BTreeMap<KeyID, IdentityPublicKey>` ready to drop into
/// `IdentityV0.public_keys`.
///
/// Rows whose `key_type`, `purpose` or `security_level` discriminant
/// doesn't decode are skipped silently (forward-compatibility with
/// future enum variants on the Rust side); rows with null `data`
/// pointers or zero `data_len` are likewise skipped — neither is
/// recoverable, and the only consequence of skipping is the
/// auth-key-gate fallback to "fetch from chain on next sync".
///
/// # Safety
///
/// `spec.keys` must be either null or point at `spec.keys_count`
/// valid `IdentityKeyRestoreFFI` rows for the duration of the load
/// callback. Each row's `data` pointer must be either null or point
/// at `data_len` bytes Swift owns for the same window.
unsafe fn build_identity_public_keys(
    spec: &IdentityRestoreEntryFFI,
) -> BTreeMap<KeyID, IdentityPublicKey> {
    let mut map: BTreeMap<KeyID, IdentityPublicKey> = BTreeMap::new();
    if spec.keys.is_null() || spec.keys_count == 0 {
        return map;
    }
    let rows: &[IdentityKeyRestoreFFI] = slice::from_raw_parts(spec.keys, spec.keys_count);
    for row in rows {
        if let Some(pk) = identity_public_key_from_restore_row(row) {
            map.insert(row.key_id, pk);
        }
    }
    map
}

/// Rebuild one identity public key from its restore row, or `None` for a row
/// that cannot be decoded (an unknown key type, purpose or security level, or
/// no key bytes). A key stored as disabled comes back disabled, at the time
/// it was disabled.
///
/// # Safety
///
/// `row.data` must be either null or point at `row.data_len` readable bytes,
/// and `row.contract_bounds_document_type` either null or a NUL-terminated
/// string, both for the duration of the call.
unsafe fn identity_public_key_from_restore_row(
    row: &IdentityKeyRestoreFFI,
) -> Option<IdentityPublicKey> {
    let Ok(key_type) = KeyType::try_from(row.key_type) else {
        return None;
    };
    let Ok(purpose) = Purpose::try_from(row.purpose) else {
        return None;
    };
    let Ok(security_level) = SecurityLevel::try_from(row.security_level) else {
        return None;
    };
    if row.data.is_null() || row.data_len == 0 {
        return None;
    }
    let bytes: Vec<u8> = slice::from_raw_parts(row.data, row.data_len).to_vec();

    // Reconstruct the ContractBounds variant from the kind tag
    // + id + optional doc-type C-string trio. Mirrors the
    // encoding in `IdentityKeyEntryFFI::from_entry`. A kind=2
    // row with a null doc-type pointer is an FFI-side
    // inconsistency (the writer is supposed to demote to
    // kind=1 in that case — see identity_persistence.rs); we
    // demote it here too rather than fabricating an empty doc-
    // type name. Invalid kind tags load as unbounded so a
    // forward-compatible writer doesn't lock us out.
    let contract_bounds: Option<ContractBounds> = match row.contract_bounds_kind {
        0 => None,
        1 => Some(ContractBounds::SingleContract {
            id: row.contract_bounds_id.into(),
        }),
        2 => {
            if row.contract_bounds_document_type.is_null() {
                Some(ContractBounds::SingleContract {
                    id: row.contract_bounds_id.into(),
                })
            } else {
                match CStr::from_ptr(row.contract_bounds_document_type).to_str() {
                    Ok(name) => Some(ContractBounds::SingleContractDocumentType {
                        id: row.contract_bounds_id.into(),
                        document_type_name: name.to_string(),
                    }),
                    Err(_) => Some(ContractBounds::SingleContract {
                        id: row.contract_bounds_id.into(),
                    }),
                }
            }
        }
        3 => Some(ContractBounds::ContractGroup {
            id: row.contract_bounds_id.into(),
        }),
        _ => None,
    };

    let pk = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: row.key_id,
        purpose,
        security_level,
        contract_bounds,
        key_type,
        read_only: row.read_only,
        data: BinaryData::new(bytes),
        disabled_at: row.disabled_at_is_some.then_some(row.disabled_at),
    });
    // A limited key restores as limited: either limit makes it a version 1 key
    let pk = match (
        row.total_budget_is_some.then_some(row.total_budget),
        row.expires_at_is_some.then_some(row.expires_at),
    ) {
        (None, None) => pk,
        (total_budget, expires_at) => pk.with_limits(total_budget, expires_at),
    };
    Some(pk)
}

/// Decode a flat `*const *const c_char` array into a `Vec<String>`.
///
/// Used for the per-identity DPNS / contested-DPNS label arrays. The
/// outer pointer + count come from Swift; each inner pointer is a
/// NUL-terminated UTF-8 c-string. Inner entries that are null or
/// invalid UTF-8 are skipped (same forgiveness as
/// [`c_string_to_option`]).
///
/// # Safety
///
/// `ptr` must be either null or point at `count` valid `*const c_char`
/// pointers Swift owns for the duration of the load callback. Each
/// non-null inner pointer must reference NUL-terminated UTF-8 bytes.
unsafe fn c_string_array_to_vec(
    ptr: *const *const std::os::raw::c_char,
    count: usize,
) -> Vec<String> {
    if ptr.is_null() || count == 0 {
        return Vec::new();
    }
    let raw = slice::from_raw_parts(ptr, count);
    raw.iter()
        .filter_map(|inner| {
            if inner.is_null() {
                None
            } else {
                CStr::from_ptr(*inner).to_str().ok().map(str::to_owned)
            }
        })
        .collect()
}

/// Map the [`IdentityRestoreEntryFFI::status`] discriminant onto
/// `IdentityStatus`. Mirrors the encoding in
/// [`crate::identity_persistence::status_discriminant`]; unknown
/// discriminants degrade to `IdentityStatus::Unknown` rather than
/// erroring, so a forward-compatible Swift writer doesn't lock
/// rollback.
fn identity_status_from_tag(tag: u8) -> IdentityStatus {
    match tag {
        1 => IdentityStatus::PendingCreation,
        2 => IdentityStatus::Active,
        3 => IdentityStatus::FailedCreation,
        4 => IdentityStatus::NotFound,
        _ => IdentityStatus::Unknown,
    }
}

fn account_type_from_spec(spec: &AccountSpecFFI) -> Result<AccountType, PersistenceError> {
    // Validate the foreign byte before matching — `spec.type_tag` and
    // `spec.standard_tag` are now plain `u8` on the FFI surface
    // (previously typed as `repr(u8)` enum fields, which would have
    // been UB for out-of-range bytes from a corrupt SwiftData row /
    // forward-versioned tag / malformed host buffer).
    let type_tag = AccountTypeTagFFI::try_from_u8(spec.type_tag).ok_or_else(|| {
        PersistenceError::backend(format!(
            "AccountSpecFFI carries unknown type_tag byte {} (out of declared range)",
            spec.type_tag
        ))
    })?;
    // Key-wallet child indexes stop below 2^31; a larger one from the host
    // names no account.
    let child_index = |field: &str, value: u32| {
        ChildIndex::new(value).map_err(|e| {
            PersistenceError::backend(format!(
                "AccountSpecFFI carries invalid {field} {value}: {e}"
            ))
        })
    };
    Ok(match type_tag {
        AccountTypeTagFFI::Standard => {
            let standard_tag = StandardAccountTypeTagFFI::try_from_u8(spec.standard_tag)
                .ok_or_else(|| {
                    PersistenceError::backend(format!(
                        "AccountSpecFFI(Standard) carries unknown standard_tag byte {}",
                        spec.standard_tag
                    ))
                })?;
            let standard_account_type = match standard_tag {
                StandardAccountTypeTagFFI::Bip44 => StandardAccountType::BIP44Account,
                StandardAccountTypeTagFFI::Bip32 => StandardAccountType::BIP32Account,
            };
            AccountType::Standard {
                index: child_index("index", spec.index)?,
                standard_account_type,
            }
        }
        AccountTypeTagFFI::CoinJoin => AccountType::CoinJoin {
            index: child_index("index", spec.index)?,
        },
        AccountTypeTagFFI::IdentityRegistration => AccountType::IdentityRegistration,
        AccountTypeTagFFI::IdentityTopUp => AccountType::IdentityTopUp {
            registration_index: child_index("registration_index", spec.registration_index)?,
        },
        AccountTypeTagFFI::IdentityTopUpNotBoundToIdentity => {
            AccountType::IdentityTopUpNotBoundToIdentity
        }
        AccountTypeTagFFI::IdentityInvitation => AccountType::IdentityInvitation,
        AccountTypeTagFFI::AssetLockAddressTopUp => AccountType::AssetLockAddressTopUp,
        AccountTypeTagFFI::AssetLockShieldedAddressTopUp => {
            AccountType::AssetLockShieldedAddressTopUp
        }
        AccountTypeTagFFI::ProviderVotingKeys => AccountType::ProviderVotingKeys,
        AccountTypeTagFFI::ProviderOwnerKeys => AccountType::ProviderOwnerKeys,
        AccountTypeTagFFI::ProviderOperatorKeys => AccountType::ProviderOperatorKeys,
        AccountTypeTagFFI::ProviderPlatformKeys => AccountType::ProviderPlatformKeys,
        AccountTypeTagFFI::DashpayReceivingFunds => AccountType::DashpayReceivingFunds {
            index: child_index("index", spec.index)?,
            user_identity_id: spec.user_identity_id,
            friend_identity_id: spec.friend_identity_id,
        },
        AccountTypeTagFFI::DashpayExternalAccount => AccountType::DashpayExternalAccount {
            index: child_index("index", spec.index)?,
            user_identity_id: spec.user_identity_id,
            friend_identity_id: spec.friend_identity_id,
        },
        AccountTypeTagFFI::PlatformPayment => AccountType::PlatformPayment {
            account: child_index("index", spec.index)?,
            key_class: child_index("key_class", spec.key_class)?,
        },
        // TODO(events): the upstream `AccountType::IdentityAuthentication*`
        // variants were removed in the event-bus refactor. The FFI ABI
        // still surfaces the tags for backwards compatibility, so a
        // Swift caller passing one back through the load path needs a
        // new mapping target. Until the identity-key derivation moves
        // off `AccountType` entirely, fail loudly so we don't silently
        // pretend a record is restorable when its derivation context
        // is gone.
        AccountTypeTagFFI::IdentityAuthenticationEcdsa
        | AccountTypeTagFFI::IdentityAuthenticationBls => {
            return Err(PersistenceError::backend(format!(
                "AccountTypeTagFFI {:?} is no longer mappable to a key-wallet AccountType after the upstream event-bus refactor (TODO(events))",
                type_tag
            )));
        }
    })
}

/// Returns `true` for the ABI-only `IdentityAuthentication{Ecdsa,Bls}`
/// tag bytes whose upstream `AccountType` variants were removed
/// (TODO(events)). These are the only tags `account_type_from_spec`
/// deliberately returns `Err` for while still being valid
/// discriminants — callers use this predicate to distinguish
/// "recoverable drift" (warn + continue) from "real corruption /
/// out-of-range byte" (propagate the error).
fn is_legacy_removed_account_tag(type_tag: u8) -> bool {
    type_tag == AccountTypeTagFFI::IdentityAuthenticationEcdsa as u8
        || type_tag == AccountTypeTagFFI::IdentityAuthenticationBls as u8
}

/// Read `len` items from a host-owned pointer as a slice; empty for null.
///
/// # Safety
///
/// `ptr` must point to at least `len` valid items for the duration of
/// the callback. Caller holds the callback window open via
/// `LoadGuard`.
unsafe fn slice_from_raw<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        slice::from_raw_parts(ptr, len)
    }
}

/// Per-call statistics for [`restore_unresolved_asset_lock_tx_records`].
/// Pulled out as a struct so the caller logs a single rollup line and
/// the unit tests can assert on the breakdown without ad-hoc tuples.
#[derive(Debug, Default, PartialEq, Eq)]
struct UnresolvedRestoreStats {
    restored: usize,
    dropped_decode: usize,
    dropped_no_account: usize,
}

impl UnresolvedRestoreStats {
    fn dropped(&self) -> usize {
        self.dropped_decode + self.dropped_no_account
    }
}

/// What the host's row for a transaction says, decoded from the raw context
/// and block height the host copied.
fn stored_parent_state(context: u32, height: u32) -> StoredParentState {
    match context {
        TX_CONTEXT_RAW_IN_BLOCK | TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK => {
            StoredParentState::InBlock { height }
        }
        TX_CONTEXT_RAW_INSTANT_SEND => StoredParentState::InstantLocked,
        // Mempool, no row, or a value this build does not know: no evidence.
        _ => StoredParentState::Unconfirmed,
    }
}

/// Project a slice of [`UnresolvedAssetLockTxRecordFFI`] rows onto the
/// in-memory `transactions()` maps of the rebuilt `ManagedWalletInfo`,
/// routing each record to the first present family the proof lookup
/// searches: `standard_bip44_accounts[account_index]`, then
/// `standard_bip32_accounts[account_index]`, then
/// `coinjoin_accounts[account_index]`, then any DashPay receival
/// account (the lookup scans those by txid, index-independent).
///
/// See the call site in [`build_wallet_start_state`] for the design
/// rationale on WHY this exists at all (selective bulk-restore for
/// the chain-lock cascade path). This helper is the pure
/// computational core, separated so a Rust unit test can exercise it
/// without standing up an entire `WalletRestoreEntryFFI`.
///
/// Returns an `Err` only for non-recoverable corruption (malformed
/// `block_hash`). Per-row decode failures and no-matching-account
/// rows are counted into `UnresolvedRestoreStats` so the caller can
/// emit a single rollup log line.
fn restore_unresolved_asset_lock_tx_records(
    wallet_info: &mut ManagedWalletInfo,
    records: &[UnresolvedAssetLockTxRecordFFI],
) -> Result<UnresolvedRestoreStats, PersistenceError> {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    let mut stats = UnresolvedRestoreStats::default();
    for rec in records {
        let tx_bytes = unsafe { slice_from_raw(rec.tx_bytes, rec.tx_bytes_len) };
        let tx: dashcore::Transaction = match dashcore::consensus::encode::deserialize(tx_bytes) {
            Ok(t) => t,
            Err(e) => {
                stats.dropped_decode += 1;
                tracing::warn!(
                    account_index = rec.account_index,
                    error = %e,
                    "load: skipping unresolved-asset-lock tx record with undecodable bytes"
                );
                continue;
            }
        };

        // Only the two confirmed contexts are reconstructible from
        // the persisted scalars; `0` / `1` either have no block
        // info to project or need an IS-lock signature blob we
        // don't carry. Treat them as `Mempool` — defensive code
        // for an edge that shouldn't occur in practice (an asset
        // lock at `Built` / `Broadcast` has by definition not yet
        // observed IS-lock or block confirmation).
        let context = match rec.context_raw {
            TX_CONTEXT_RAW_IN_BLOCK => {
                let block_hash = dashcore::BlockHash::from_slice(&rec.block_hash).map_err(|e| {
                    PersistenceError::backend(format!(
                        "load: malformed block_hash on unresolved asset-lock tx record: {}",
                        e
                    ))
                })?;
                TransactionContext::InBlock(BlockInfo::new(
                    rec.block_height,
                    block_hash,
                    rec.block_timestamp as u32,
                ))
            }
            TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK => {
                let block_hash = dashcore::BlockHash::from_slice(&rec.block_hash).map_err(|e| {
                    PersistenceError::backend(format!(
                        "load: malformed block_hash on unresolved asset-lock tx record: {}",
                        e
                    ))
                })?;
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    rec.block_height,
                    block_hash,
                    rec.block_timestamp as u32,
                ))
            }
            _ => TransactionContext::Mempool,
        };

        // A pooled asset lock can be funded ENTIRELY from a BIP32
        // account or a DashPay receiving account — the builder
        // deliberately skips absent source families — so
        // `standard_bip44_accounts[account_index]` may not exist
        // for a perfectly valid record. The recovery lookup
        // (`funding_tx_record` in sync::proof) searches BIP44 and
        // BIP32 by this index, CoinJoin by index, and DashPay
        // receiving accounts by txid regardless of index; restore
        // the synthetic record into the FIRST present family that
        // lookup searches instead of dropping it — a dropped
        // record leaves an already-broadcast lock stuck at
        // `Broadcast` after restart, unrecoverable by any later
        // promotion path.
        let accounts = &mut wallet_info.accounts;
        // An index of 2^31 or above names no account in the indexed
        // families.
        let account = match ChildIndex::new(rec.account_index).ok() {
            Some(index) if accounts.standard_bip44_accounts.contains_key(&index) => {
                accounts.standard_bip44_accounts.get_mut(&index)
            }
            Some(index) if accounts.standard_bip32_accounts.contains_key(&index) => {
                accounts.standard_bip32_accounts.get_mut(&index)
            }
            Some(index) if accounts.coinjoin_accounts.contains_key(&index) => {
                accounts.coinjoin_accounts.get_mut(&index)
            }
            // Any receival account works: the proof lookup scans
            // them all by txid, ignoring the tracked source index.
            _ => accounts.dashpay_receival_accounts.values_mut().next(),
        };
        let Some(account) = account else {
            stats.dropped_no_account += 1;
            tracing::warn!(
                account_index = rec.account_index,
                "load: dropping unresolved-asset-lock tx record — no account in any \
                 family the proof lookup searches"
            );
            continue;
        };

        let account_type = account.managed_account_type().to_account_type();
        // The coins this account holds from the transaction, classified the
        // way the live checker would. When the transaction's InstantSend
        // lock or block arrives, key-wallet re-emits this record as-is, and
        // the store takes each coin's new flags from these details.
        let output_details = held_output_details(account, &tx);
        // Classify from the transaction itself, the way the upstream
        // router does: an `AssetLockPayloadType` special-tx payload IS
        // the definition of an asset lock. This array carries both the
        // locks' own funding transactions and the confirmed spenders of
        // their inputs (the conflict screen's evidence), and tagging an
        // ordinary spender as an asset lock would feed phantom entries
        // to anything keying off `transaction_type`.
        let transaction_type = if matches!(
            tx.special_transaction_payload,
            Some(
                dashcore::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(_)
            )
        ) {
            TransactionType::AssetLock
        } else {
            TransactionType::Standard
        };
        let record = TransactionRecord::new(
            tx,
            account_type,
            context,
            transaction_type,
            // The funding flow always starts from our own UTXOs
            // and writes one credit output to ourselves; per
            // `TransactionDirection::Internal`'s docstring, a
            // self-transfer with no outputs to external addresses
            // is "Internal". `wait_for_proof` doesn't read
            // direction; this is just the most-correct tag.
            TransactionDirection::Internal,
            Vec::new(),
            output_details,
            0,
        );
        account.transactions_mut().insert(record.txid, record);
        stats.restored += 1;
    }
    Ok(stats)
}

/// Re-stage persisted provider special transactions onto the wallet's
/// provider-key accounts at load, so rust-dashcore #876 retention keeps
/// them resident and the masternode-list aggregation survives a restart.
///
/// Mirrors [`restore_unresolved_asset_lock_tx_records`] (decode bytes →
/// rebuild `TransactionContext` from scalars → build a `TransactionRecord`
/// → raw `transactions_mut().insert`) but routes by provider-key account
/// TYPE rather than a BIP44 index: provider involvement is payload-based,
/// so the record is inserted onto EVERY present provider-key account. That
/// is retention-safe (#876 retention is evaluated at drop time by
/// account-is-provider-keys + payload-is-provider, both true on any
/// provider-key account) and the masternode aggregation dedups by txid, so
/// over-placement can't inflate counts — this avoids trusting a persisted
/// routing tag or re-running the `check_transaction` matcher at load.
fn restore_provider_special_txs(
    wallet_info: &mut ManagedWalletInfo,
    records: &[ProviderSpecialTxRestoreEntryFFI],
) -> Result<UnresolvedRestoreStats, PersistenceError> {
    use dashcore::transaction::TransactionPayload;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    let mut stats = UnresolvedRestoreStats::default();
    for rec in records {
        let tx_bytes = unsafe { slice_from_raw(rec.tx_bytes, rec.tx_bytes_len) };
        let tx: dashcore::Transaction = match dashcore::consensus::encode::deserialize(tx_bytes) {
            Ok(t) => t,
            Err(e) => {
                stats.dropped_decode += 1;
                tracing::warn!(error = %e, "load: skipping provider special tx with undecodable bytes");
                continue;
            }
        };

        // Tag the rebuilt record with the payload's provider type. A
        // non-provider payload here means the row was mis-staged; skip it.
        let tx_type = match &tx.special_transaction_payload {
            Some(TransactionPayload::ProviderRegistrationPayloadType(_)) => {
                TransactionType::ProviderRegistration
            }
            Some(TransactionPayload::ProviderUpdateServicePayloadType(_)) => {
                TransactionType::ProviderUpdateService
            }
            Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(_)) => {
                TransactionType::ProviderUpdateRegistrar
            }
            Some(TransactionPayload::ProviderUpdateRevocationPayloadType(_)) => {
                TransactionType::ProviderUpdateRevocation
            }
            _ => {
                stats.dropped_no_account += 1;
                continue;
            }
        };

        let context = match rec.context_raw {
            ctx @ (TX_CONTEXT_RAW_IN_BLOCK | TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK) => {
                let block_hash = dashcore::BlockHash::from_slice(&rec.block_hash).map_err(|e| {
                    PersistenceError::backend(format!(
                        "load: malformed block_hash on provider special tx record: {}",
                        e
                    ))
                })?;
                let mut info =
                    BlockInfo::new(rec.block_height, block_hash, rec.block_timestamp as u32);
                // Restore the in-block position (rust-dashcore#891) so the
                // masternode aggregation keeps Core's same-block apply order
                // across restarts. Absent on pre-field rows.
                if rec.has_block_position {
                    info = info.with_position(rec.block_position);
                }
                if ctx == TX_CONTEXT_RAW_IN_BLOCK {
                    TransactionContext::InBlock(info)
                } else {
                    TransactionContext::InChainLockedBlock(info)
                }
            }
            _ => TransactionContext::Mempool,
        };

        let mut inserted = false;
        for mut account in wallet_info.accounts.all_accounts_mut() {
            let account_type = account.managed_account_type().to_account_type();
            let is_provider = matches!(
                account_type,
                AccountType::ProviderVotingKeys
                    | AccountType::ProviderOwnerKeys
                    | AccountType::ProviderOperatorKeys
                    | AccountType::ProviderPlatformKeys
            );
            if !is_provider {
                continue;
            }
            let record = TransactionRecord::new(
                tx.clone(),
                account_type,
                context.clone(),
                tx_type,
                TransactionDirection::Internal,
                Vec::new(),
                Vec::new(),
                0,
            );
            account.transactions_mut().insert(record.txid, record);
            inserted = true;
        }

        if inserted {
            stats.restored += 1;
        } else {
            // No provider-key accounts on this wallet (shouldn't happen if
            // provider txs were staged) — count as dropped for diagnostics.
            stats.dropped_no_account += 1;
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    //! Unit tests for the load-side helpers. Focused on the
    //! restoration loops that don't need the full FFI plumbing —
    //! exercising the in-memory mutation against synthetic input.

    mod identity_key_restore {
        use super::super::identity_public_key_from_restore_row;
        use crate::wallet_restore_types::IdentityKeyRestoreFFI;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};

        const KEY_BYTES: [u8; 33] = [0x02; 33];

        fn restore_row(disabled_at: Option<u64>) -> IdentityKeyRestoreFFI {
            IdentityKeyRestoreFFI {
                key_id: 7,
                key_type: KeyType::ECDSA_SECP256K1 as u8,
                purpose: Purpose::AUTHENTICATION as u8,
                security_level: SecurityLevel::HIGH as u8,
                read_only: false,
                data: KEY_BYTES.as_ptr(),
                data_len: KEY_BYTES.len(),
                contract_bounds_kind: 0,
                contract_bounds_id: [0u8; 32],
                contract_bounds_document_type: std::ptr::null(),
                total_budget_is_some: false,
                total_budget: 0,
                expires_at_is_some: false,
                expires_at: 0,
                disabled_at_is_some: disabled_at.is_some(),
                disabled_at: disabled_at.unwrap_or(0),
            }
        }

        /// A key disabled on Platform has to stay disabled across a restart:
        /// restoring it as active offers it for signing, and Platform rejects
        /// the transition.
        #[test]
        fn should_restore_a_disabled_identity_key_as_disabled() {
            let row = restore_row(Some(1_700_000_000_000));
            let key = unsafe { identity_public_key_from_restore_row(&row) }
                .expect("a well-formed row restores");
            assert_eq!(key.disabled_at(), Some(1_700_000_000_000));
            assert!(key.is_disabled());
        }

        /// The flag decides, not the value: a key disabled at time zero is
        /// still disabled, and a stale value under a cleared flag is ignored.
        #[test]
        fn should_read_the_disabled_time_only_under_its_flag() {
            let disabled_at_zero = restore_row(Some(0));
            let key = unsafe { identity_public_key_from_restore_row(&disabled_at_zero) }
                .expect("a well-formed row restores");
            assert_eq!(key.disabled_at(), Some(0));

            let mut active = restore_row(None);
            active.disabled_at = 1_700_000_000_000;
            let key = unsafe { identity_public_key_from_restore_row(&active) }
                .expect("a well-formed row restores");
            assert_eq!(key.disabled_at(), None);
            assert!(!key.is_disabled());
        }
    }

    mod unconfirmed_outgoing_order {
        use super::super::order_unconfirmed_outgoing;
        use dashcore::blockdata::transaction::Transaction;
        use dashcore::{OutPoint, ScriptBuf, TxIn, TxOut};

        fn tx_spending(parents: &[(dashcore::Txid, u32)], value: u64) -> Transaction {
            Transaction {
                version: 2,
                lock_time: 0,
                input: parents
                    .iter()
                    .map(|(txid, vout)| TxIn {
                        previous_output: OutPoint {
                            txid: *txid,
                            vout: *vout,
                        },
                        script_sig: ScriptBuf::new(),
                        sequence: 0xffff_ffff,
                        witness: Default::default(),
                    })
                    .collect(),
                output: vec![TxOut {
                    value,
                    script_pubkey: ScriptBuf::new(),
                }],
                special_transaction_payload: None,
            }
        }

        fn root(value: u64) -> Transaction {
            tx_spending(
                &[(
                    "0000000000000000000000000000000000000000000000000000000000000001"
                        .parse()
                        .expect("static txid"),
                    0,
                )],
                value,
            )
        }

        /// The host stores `first_seen` in whole seconds, so a parent and the
        /// child spending its change can share one. Replaying the child first
        /// leaves it with no input and it is dropped as irrelevant — that
        /// send's replay is then silently lost, which is the whole failure
        /// this ordering exists to prevent.
        #[test]
        fn a_child_sharing_its_parents_second_is_replayed_after_it() {
            let parent = root(50_000);
            let child = tx_spending(&[(parent.txid(), 0)], 40_000);

            // Child offered first, identical timestamps: nothing but the
            // dependency pass can separate them.
            let ordered = order_unconfirmed_outgoing(vec![
                (1_700_000_000, child.clone()),
                (1_700_000_000, parent.clone()),
            ]);

            assert_eq!(
                ordered.iter().map(|tx| tx.txid()).collect::<Vec<_>>(),
                vec![parent.txid(), child.txid()],
                "the parent must be replayed before the child that spends it"
            );
        }

        /// A chain of three, offered fully reversed and all in one second.
        #[test]
        fn a_reversed_chain_is_restored_to_dependency_order() {
            let a = root(90_000);
            let b = tx_spending(&[(a.txid(), 0)], 80_000);
            let c = tx_spending(&[(b.txid(), 0)], 70_000);

            let ordered = order_unconfirmed_outgoing(vec![
                (1_700_000_000, c.clone()),
                (1_700_000_000, b.clone()),
                (1_700_000_000, a.clone()),
            ]);

            assert_eq!(
                ordered.iter().map(|tx| tx.txid()).collect::<Vec<_>>(),
                vec![a.txid(), b.txid(), c.txid()]
            );
        }

        /// A record whose bytes do not hash to the txid of the row it came
        /// from is dropped, not replayed.
        ///
        /// The replay runs through the ordinary state-update path, so a stale
        /// or partially-written `transactionData` would not merely be ignored
        /// — it would move accounting for whatever inputs and outputs those
        /// bytes happen to describe.
        #[test]
        fn a_record_that_does_not_hash_to_its_row_is_dropped() {
            use crate::wallet_restore_types::{
                UnconfirmedOutgoingTxRecordFFI, WalletRestoreEntryFFI,
            };
            use dashcore::consensus::encode::serialize;

            let honest = root(50_000);
            let impostor = root(60_000);

            let mut honest_bytes = serialize(&honest);
            let mut impostor_bytes = serialize(&impostor);
            let honest_txid = *dashcore::hashes::Hash::as_byte_array(&honest.txid());
            let impostor_txid = *dashcore::hashes::Hash::as_byte_array(&impostor.txid());

            let records = [
                UnconfirmedOutgoingTxRecordFFI {
                    txid: honest_txid,
                    tx_bytes: honest_bytes.as_mut_ptr(),
                    tx_bytes_len: honest_bytes.len(),
                    first_seen: 1_700_000_000,
                },
                // Same shape, but the bytes belong to a different transaction.
                UnconfirmedOutgoingTxRecordFFI {
                    txid: impostor_txid,
                    tx_bytes: honest_bytes.as_mut_ptr(),
                    tx_bytes_len: honest_bytes.len(),
                    first_seen: 1_700_000_001,
                },
            ];

            let entry = WalletRestoreEntryFFI {
                unconfirmed_outgoing_tx_records: records.as_ptr(),
                unconfirmed_outgoing_tx_records_count: records.len(),
                ..Default::default()
            };

            let decoded = super::super::decode_unconfirmed_outgoing(&entry);

            assert_eq!(
                decoded.iter().map(|tx| tx.txid()).collect::<Vec<_>>(),
                vec![honest.txid()],
                "only the record whose bytes match its row may be replayed"
            );
            let _ = impostor_bytes.as_mut_ptr();
        }

        /// Sends that do not depend on each other keep the order `first_seen`
        /// gave them — the dependency pass must not reshuffle the baseline.
        #[test]
        fn independent_sends_keep_their_first_seen_order() {
            let older = root(10_000);
            let newer = root(20_000);

            let ordered = order_unconfirmed_outgoing(vec![
                (1_700_000_050, newer.clone()),
                (1_700_000_000, older.clone()),
            ]);

            assert_eq!(
                ordered.iter().map(|tx| tx.txid()).collect::<Vec<_>>(),
                vec![older.txid(), newer.txid()]
            );
        }
    }

    use super::*;
    use crate::chain_fork::{platform_wallet_plan_chain_fork, ReplacedTransactionFFI};
    use crate::error::PlatformWalletFFIResultCode;

    #[test]
    fn should_restore_identity_balance_watermark_without_changing_legacy_rows() {
        unsafe extern "C" fn load_wallet(
            _: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            // The legacy restore row contains only integers and raw pointers.
            let mut identity: IdentityRestoreEntryFFI = std::mem::zeroed();
            identity.identity_id = [7; 32];
            identity.balance = 123;
            *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
                wallet_id: [42; 32],
                identities: Box::into_raw(Box::new(identity)),
                identities_count: 1,
                ..Default::default()
            }));
            *count = 1;
            0
        }
        unsafe extern "C" fn free_wallet(
            _: *mut c_void,
            entries: *const WalletRestoreEntryFFI,
            _: usize,
        ) {
            let row = Box::from_raw(entries.cast_mut());
            drop(Box::from_raw(row.identities.cast_mut()));
        }
        unsafe extern "C" fn load_stamp(
            ctx: *mut c_void,
            wallet: *const u8,
            identity: *const u8,
            found: *mut bool,
            stamp: *mut crate::types::BlockTime,
        ) -> i32 {
            assert_eq!(std::slice::from_raw_parts(wallet, 32), &[42; 32]);
            assert_eq!(std::slice::from_raw_parts(identity, 32), &[7; 32]);
            let mode = *(ctx as *const u8);
            if mode == 2 {
                return -1;
            }
            *found = mode == 1;
            // Known all-zero metadata must remain Some, not collapse to None.
            *stamp = crate::types::BlockTime {
                height: 0,
                core_height: 0,
                timestamp: 0,
            };
            0
        }
        for mode in [0_u8, 1, 2] {
            let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: (&mode as *const u8).cast_mut().cast(),
                    on_load_wallet_list_fn: Some(load_wallet),
                    on_load_wallet_list_free_fn: Some(free_wallet),
                    ..Default::default()
                },
                PersistenceCapabilities::NONE,
                PersistenceExtensionCallbacks {
                    load_identity_balance_block_time: Some(load_stamp),
                    ..Default::default()
                },
            );
            let result = persister.load();
            if mode == 2 {
                assert!(result.is_err());
                continue;
            }
            let restored = result.expect("restore watermark");
            let managed = &restored.wallets[&[42; 32]]
                .identity_manager
                .wallet_identities[&[42; 32]][&0];
            assert_eq!(managed.last_updated_balance_block_time.is_some(), mode == 1);
            assert_eq!(
                dpp::identity::accessors::IdentityGettersV0::balance(&managed.identity),
                123
            );
        }
        let legacy = FFIPersister::new(PersistenceCallbacks {
            on_load_wallet_list_fn: Some(load_wallet),
            on_load_wallet_list_free_fn: Some(free_wallet),
            ..Default::default()
        })
        .load()
        .expect("old hosts still restore");
        assert!(
            legacy.wallets[&[42; 32]].identity_manager.wallet_identities[&[42; 32]][&0]
                .last_updated_balance_block_time
                .is_none()
        );
    }

    /// What a scan-state host received, by callback.
    #[derive(Default)]
    struct ScanStateHost {
        positions: std::sync::Mutex<Vec<PrivateContactRequestsPositionFFI>>,
        addresses: std::sync::Mutex<Vec<PrivateShieldedAddressFFI>>,
        removed: std::sync::Mutex<Vec<([u8; 32], [u8; 32])>>,
        cleared: std::sync::Mutex<Vec<[u8; 32]>>,
        /// The name of the thread each `persist_scan_state` ran on.
        persisted_on: std::sync::Mutex<Vec<Option<String>>>,
        /// What `load_scan_state` answers: 0 rows as stored, 1 an error,
        /// 2 a count without a buffer.
        load_mode: u8,
        loads: std::sync::atomic::AtomicUsize,
        frees: std::sync::atomic::AtomicUsize,
        /// What `load_scan_state_wallets` lists.
        wallet_ids: std::sync::Mutex<Vec<[u8; 32]>>,
    }

    unsafe extern "C" fn load_scan_state_wallets(
        ctx: *mut c_void,
        out_wallet_ids: *mut *const [u8; 32],
        out_count: *mut usize,
    ) -> i32 {
        let host = &*(ctx as *const ScanStateHost);
        let ids = host.wallet_ids.lock().unwrap().clone();
        *out_count = ids.len();
        *out_wallet_ids = if ids.is_empty() {
            std::ptr::null()
        } else {
            Box::into_raw(ids.into_boxed_slice()).cast()
        };
        0
    }

    unsafe extern "C" fn free_scan_state_wallets(
        _: *mut c_void,
        wallet_ids: *const [u8; 32],
        count: usize,
    ) {
        if !wallet_ids.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                wallet_ids.cast_mut(),
                count,
            )));
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "C" fn persist_scan_state(
        ctx: *mut c_void,
        wallet: *const u8,
        positions: *const PrivateContactRequestsPositionFFI,
        positions_count: usize,
        addresses: *const PrivateShieldedAddressFFI,
        addresses_count: usize,
        removed: *const ContactRequestRemovalFFI,
        removed_count: usize,
        cleared: *const [u8; 32],
        cleared_count: usize,
    ) -> i32 {
        unsafe fn rows<'a, T>(ptr: *const T, count: usize) -> &'a [T] {
            if count == 0 {
                assert!(ptr.is_null(), "an empty array crosses as null");
                &[]
            } else {
                std::slice::from_raw_parts(ptr, count)
            }
        }
        assert_eq!(std::slice::from_raw_parts(wallet, 32), &[42; 32]);
        let host = &*(ctx as *const ScanStateHost);
        host.persisted_on
            .lock()
            .unwrap()
            .push(std::thread::current().name().map(str::to_owned));
        host.positions
            .lock()
            .unwrap()
            .extend_from_slice(rows(positions, positions_count));
        host.addresses
            .lock()
            .unwrap()
            .extend_from_slice(rows(addresses, addresses_count));
        host.removed.lock().unwrap().extend(
            rows(removed, removed_count)
                .iter()
                .map(|row| (row.owner_id, row.contact_id)),
        );
        host.cleared
            .lock()
            .unwrap()
            .extend_from_slice(rows(cleared, cleared_count));
        0
    }

    unsafe extern "C" fn load_scan_state(
        ctx: *mut c_void,
        wallet: *const u8,
        out_positions: *mut *const PrivateContactRequestsPositionFFI,
        out_positions_count: *mut usize,
        out_addresses: *mut *const PrivateShieldedAddressFFI,
        out_addresses_count: *mut usize,
    ) -> i32 {
        assert_eq!(std::slice::from_raw_parts(wallet, 32), &[42; 32]);
        let host = &*(ctx as *const ScanStateHost);
        host.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match host.load_mode {
            1 => return -1,
            2 => {
                *out_positions = std::ptr::null();
                *out_positions_count = 1;
                return 0;
            }
            _ => {}
        }
        let positions = host.positions.lock().unwrap().clone();
        let addresses = host.addresses.lock().unwrap().clone();
        *out_positions_count = positions.len();
        *out_positions = Box::into_raw(positions.into_boxed_slice()).cast();
        *out_addresses_count = addresses.len();
        *out_addresses = Box::into_raw(addresses.into_boxed_slice()).cast();
        0
    }

    unsafe extern "C" fn free_scan_state(
        ctx: *mut c_void,
        positions: *const PrivateContactRequestsPositionFFI,
        positions_count: usize,
        addresses: *const PrivateShieldedAddressFFI,
        addresses_count: usize,
    ) {
        let host = &*(ctx as *const ScanStateHost);
        host.frees.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !positions.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                positions.cast_mut(),
                positions_count,
            )));
        }
        if !addresses.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                addresses.cast_mut(),
                addresses_count,
            )));
        }
    }

    unsafe extern "C" fn load_one_identity(
        _: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        let mut identity: IdentityRestoreEntryFFI = std::mem::zeroed();
        identity.identity_id = [7; 32];
        *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
            wallet_id: [42; 32],
            identities: Box::into_raw(Box::new(identity)),
            identities_count: 1,
            ..Default::default()
        }));
        *count = 1;
        0
    }

    unsafe extern "C" fn free_one_identity(
        _: *mut c_void,
        entries: *const WalletRestoreEntryFFI,
        _: usize,
    ) {
        let row = Box::from_raw(entries.cast_mut());
        drop(Box::from_raw(row.identities.cast_mut()));
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "C" fn keep_scan_state_contacts(
        _: *mut c_void,
        _: *const u8,
        _: *const ContactRequestFFI,
        _: usize,
        _: *const ContactRequestRemovalFFI,
        _: usize,
        _: *const ContactRequestRemovalFFI,
        _: usize,
        _: *const ContactIgnoredSenderFFI,
        _: usize,
    ) -> i32 {
        0
    }

    fn scan_state_persister(
        host: &ScanStateHost,
        declared: PersistenceCapabilities,
        extensions: PersistenceExtensionCallbacks,
    ) -> FFIPersister {
        scan_state_persister_with_contacts(host, declared, extensions, true)
    }

    fn scan_state_persister_with_contacts(
        host: &ScanStateHost,
        declared: PersistenceCapabilities,
        extensions: PersistenceExtensionCallbacks,
        persists_contacts: bool,
    ) -> FFIPersister {
        scan_state_persister_with(host, declared, extensions, persists_contacts, true)
    }

    fn scan_state_persister_with(
        host: &ScanStateHost,
        declared: PersistenceCapabilities,
        extensions: PersistenceExtensionCallbacks,
        persists_contacts: bool,
        brackets_rounds: bool,
    ) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: (host as *const ScanStateHost).cast_mut().cast(),
                on_changeset_begin_fn: brackets_rounds.then_some(noop_begin),
                on_changeset_end_fn: brackets_rounds.then_some(noop_end),
                on_load_wallet_list_fn: Some(load_one_identity),
                on_load_wallet_list_free_fn: Some(free_one_identity),
                on_persist_contacts_fn: persists_contacts.then_some(keep_scan_state_contacts),
                ..Default::default()
            },
            declared,
            extensions,
        )
    }

    fn scan_state_trio() -> PersistenceExtensionCallbacks {
        PersistenceExtensionCallbacks {
            persist_private_contact_scan_state: Some(persist_scan_state),
            load_private_contact_scan_state: Some(load_scan_state),
            load_private_contact_scan_state_free: Some(free_scan_state),
            load_private_contact_scan_state_wallets: Some(load_scan_state_wallets),
            load_private_contact_scan_state_wallets_free: Some(free_scan_state_wallets),
            ..Default::default()
        }
    }

    /// A round carrying a read position, an address, an address removal and
    /// a removed identity reaches the host as those four arrays.
    #[test]
    fn should_persist_the_private_contact_request_scan_state_of_a_round() {
        use platform_wallet::changeset::IdentityChangeSet;

        let host = ScanStateHost::default();
        let persister = scan_state_persister(
            &host,
            PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE),
            scan_state_trio(),
        );
        assert!(persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART));

        let owner = Identifier::from([7; 32]);
        let mut contacts = ContactChangeSet::default();
        contacts.private_contact_requests_positions.insert(
            owner,
            PrivateContactRequestsPosition {
                position: 12,
                key_fingerprint: [3; 32],
                private_payments_unresolved: true,
            },
        );
        contacts
            .private_shielded_addresses
            .insert((owner, Identifier::from([5; 32])), [9; 43]);
        contacts
            .removed_private_shielded_addresses
            .insert((owner, Identifier::from([6; 32])));
        let identities = IdentityChangeSet {
            removed: BTreeSet::from([Identifier::from([8; 32])]),
            ..Default::default()
        };
        persister
            .store(
                [42; 32],
                PlatformWalletChangeSet {
                    contacts: Some(contacts),
                    identities: Some(identities),
                    ..Default::default()
                },
            )
            .expect("store the scan state");

        assert_eq!(
            *host.positions.lock().unwrap(),
            vec![PrivateContactRequestsPositionFFI {
                identity_id: [7; 32],
                position: 12,
                key_fingerprint: [3; 32],
                private_payments_unresolved: true,
            }]
        );
        assert_eq!(
            *host.addresses.lock().unwrap(),
            vec![PrivateShieldedAddressFFI {
                owner_id: [7; 32],
                contact_id: [5; 32],
                address: [9; 43],
            }]
        );
        assert_eq!(*host.removed.lock().unwrap(), vec![([7; 32], [6; 32])]);
        assert_eq!(*host.cleared.lock().unwrap(), vec![[8; 32]]);
    }

    /// A contact request the host cannot stage fails the whole round: the
    /// round carrying it and the read position read past it ends
    /// unsuccessfully, so an atomic host keeps neither and the wallet's
    /// ingest, which advances only once its round reached disk, leaves the
    /// position where it was.
    #[test]
    fn should_fail_the_round_when_the_host_cannot_stage_a_contact_request() {
        use platform_wallet::changeset::SentContactRequestKey;
        use platform_wallet::wallet::identity::ContactRequest;
        use std::sync::atomic::{AtomicBool, Ordering};

        static ENDED_SUCCESSFULLY: AtomicBool = AtomicBool::new(true);
        unsafe extern "C" fn record_end(_: *mut c_void, _: *const u8, success: bool) -> i32 {
            ENDED_SUCCESSFULLY.store(success, Ordering::SeqCst);
            0
        }
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn refuse_contacts(
            _: *mut c_void,
            _: *const u8,
            _: *const ContactRequestFFI,
            _: usize,
            _: *const ContactRequestRemovalFFI,
            _: usize,
            _: *const ContactRequestRemovalFFI,
            _: usize,
            _: *const ContactIgnoredSenderFFI,
            _: usize,
        ) -> i32 {
            -1
        }

        let host = ScanStateHost::default();
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: (&host as *const ScanStateHost).cast_mut().cast(),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(record_end),
                on_load_wallet_list_fn: Some(load_one_identity),
                on_load_wallet_list_free_fn: Some(free_one_identity),
                on_persist_contacts_fn: Some(refuse_contacts),
                ..Default::default()
            },
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            scan_state_trio(),
        );
        let owner = Identifier::from([7; 32]);
        let sender = Identifier::from([5; 32]);
        let mut contacts = ContactChangeSet::default();
        contacts.sent_requests.insert(
            SentContactRequestKey {
                owner_id: owner,
                recipient_id: sender,
            },
            platform_wallet::changeset::ContactRequestEntry {
                request: ContactRequest::new(owner, sender, 0, 0, 0, vec![0u8; 96], 0, 0),
            },
        );
        contacts.private_contact_requests_positions.insert(
            owner,
            PrivateContactRequestsPosition {
                position: 12,
                key_fingerprint: [3; 32],
                private_payments_unresolved: false,
            },
        );
        assert!(persister
            .store(
                [42; 32],
                PlatformWalletChangeSet {
                    contacts: Some(contacts),
                    ..Default::default()
                },
            )
            .is_err());
        assert!(
            !ENDED_SUCCESSFULLY.load(Ordering::SeqCst),
            "the round ends unsuccessfully, so an atomic host keeps none of it"
        );
    }

    /// A load hands the stored position and address back to the identity
    /// they belong to, passes over rows of an identity it did not restore,
    /// returns the host's arrays, and fails on a host error or a count
    /// without a buffer.
    #[test]
    fn should_restore_the_private_contact_request_scan_state_onto_its_identity() {
        use platform_wallet::wallet::identity::ContactRequest;

        let declared = PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART;
        let host = ScanStateHost::default();
        host.positions.lock().unwrap().extend([
            PrivateContactRequestsPositionFFI {
                identity_id: [7; 32],
                position: 12,
                key_fingerprint: [3; 32],
                private_payments_unresolved: true,
            },
            PrivateContactRequestsPositionFFI {
                identity_id: [8; 32],
                position: 99,
                key_fingerprint: [4; 32],
                private_payments_unresolved: false,
            },
        ]);
        host.addresses.lock().unwrap().extend([
            PrivateShieldedAddressFFI {
                owner_id: [7; 32],
                contact_id: [5; 32],
                address: [9; 43],
            },
            PrivateShieldedAddressFFI {
                owner_id: [8; 32],
                contact_id: [5; 32],
                address: [1; 43],
            },
        ]);
        let mut restored = scan_state_persister(&host, declared, scan_state_trio())
            .load()
            .expect("restore the scan state");
        assert_eq!(host.loads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(host.frees.load(std::sync::atomic::Ordering::SeqCst), 1);
        let wallet = restored.wallets.get_mut(&[42; 32]).expect("wallet");
        let identities = &mut wallet.identity_manager.wallet_identities;
        assert_eq!(identities[&[42; 32]].len(), 1, "no identity is invented");
        let managed = identities
            .get_mut(&[42; 32])
            .and_then(|identities| identities.get_mut(&0))
            .expect("identity");
        assert_eq!(managed.dashpay().private_contact_requests_position(), 12);
        assert!(
            managed.dashpay().private_payments_unresolved(),
            "the unresolved-payment marker is restored with the position"
        );
        // The address shows once the contact's request to us came privately
        // (a private request carries no core height).
        let owner = Identifier::from([7; 32]);
        let contact = Identifier::from([5; 32]);
        managed.apply_incoming_contact_request(ContactRequest::new(
            contact,
            owner,
            0,
            0,
            0,
            vec![0; 96],
            0,
            0,
        ));
        assert_eq!(
            managed
                .dashpay()
                .private_contact(&contact)
                .and_then(|private| private.shielded_address),
            Some([9; 43])
        );

        for (mode, what) in [(1, "a host error"), (2, "a count without a buffer")] {
            let failing = ScanStateHost {
                load_mode: mode,
                ..Default::default()
            };
            assert!(
                scan_state_persister(&failing, declared, scan_state_trio())
                    .load()
                    .is_err(),
                "{what} fails the load"
            );
        }
    }

    /// Configuring a shielded store restores the private payments of the
    /// wallets loaded before it. For an identity whose unresolved-payment
    /// marker the store's journal clears, that stores the identity's
    /// position, and the host receives it on the big-stack thread the export
    /// polls on, not on the caller's (dashpay/platform#6020).
    #[cfg(feature = "shielded")]
    #[test]
    fn should_poll_the_shielded_configure_on_the_big_stack_thread() {
        use crate::error::PlatformWalletFFIResultCode;
        use crate::handle::{Handle, PLATFORM_WALLET_MANAGER_STORAGE};
        use crate::manager::{
            platform_wallet_manager_destroy, platform_wallet_manager_load_from_persistor,
        };
        use crate::shielded_sync::platform_wallet_manager_configure_shielded;
        use crate::test_fixtures::mock_manager_with;
        use platform_wallet::wallet::shielded::{FileBackedShieldedStore, ShieldedStore};
        use std::ffi::CString;

        /// Releases the reference to the host the persister owns.
        unsafe extern "C" fn release_host(context: *mut c_void) {
            drop(std::sync::Arc::from_raw(context as *const ScanStateHost));
        }

        /// Destroys the manager when dropped, on a failed assertion too, and
        /// before the store's directory.
        struct Destroyed(Handle);
        impl Drop for Destroyed {
            fn drop(&mut self) {
                unsafe { platform_wallet_manager_destroy(self.0) };
            }
        }

        let host = std::sync::Arc::new(ScanStateHost::default());
        host.positions
            .lock()
            .unwrap()
            .push(position_row(7, 12, true));
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("shielded.sqlite");
        // The journal an earlier process opened: it holds no payment of the
        // wallet, which is what clears the marker.
        FileBackedShieldedStore::open_path(&path, 100)
            .expect("the store")
            .open_private_payment_journal([42; 32])
            .expect("the journal opened");

        // The persister lives in a manager whose workers may outlast its
        // destruction, so it owns a reference to the host, released with its
        // last owner, where the other scan-state tests lend it a local.
        let mut persister = scan_state_persister(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            scan_state_trio(),
        );
        persister.callbacks.context =
            std::sync::Arc::into_raw(std::sync::Arc::clone(&host)) as *mut c_void;
        persister.callbacks.release_fn = Some(release_host);
        let manager =
            Destroyed(PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager_with(persister)));
        let loaded = unsafe { platform_wallet_manager_load_from_persistor(manager.0) };
        assert_eq!(loaded.code, PlatformWalletFFIResultCode::Success);
        assert!(
            host.persisted_on.lock().unwrap().is_empty(),
            "the load stores no scan state"
        );
        host.positions.lock().unwrap().clear();

        let path = CString::new(path.to_str().expect("utf-8 temp path")).expect("no NUL");
        let configured =
            unsafe { platform_wallet_manager_configure_shielded(manager.0, path.as_ptr()) };
        assert_eq!(configured.code, PlatformWalletFFIResultCode::Success);

        assert_eq!(
            *host.persisted_on.lock().unwrap(),
            vec![Some("pw-ffi-bigstack".to_string())],
            "configure stores the cleared marker once, on the thread it is polled on"
        );
        let stored = host.positions.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].identity_id, [7; 32]);
        assert!(!stored[0].private_payments_unresolved);
    }

    /// A host that does not declare the capability, wires only part of the
    /// slots (the wallet list included), keeps no contact requests, or has no atomic changesets (no
    /// begin and end callbacks, or no declaration) does not meet the
    /// wallet's rule for keeping the scan state, has nothing read at load,
    /// and still stores and loads everything else. A host without the slots
    /// stores a round carrying scan state without error.
    #[test]
    fn should_leave_hosts_without_the_scan_state_capability_unchanged() {
        let host = ScanStateHost::default();
        host.positions
            .lock()
            .unwrap()
            .push(PrivateContactRequestsPositionFFI {
                identity_id: [7; 32],
                position: 12,
                key_fingerprint: [3; 32],
                private_payments_unresolved: true,
            });
        let undeclared =
            scan_state_persister(&host, PersistenceCapabilities::NONE, scan_state_trio());
        let half_wired = scan_state_persister(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
            PersistenceExtensionCallbacks {
                persist_private_contact_scan_state: Some(persist_scan_state),
                load_private_contact_scan_state: Some(load_scan_state),
                ..Default::default()
            },
        );
        // A host that cannot list the wallets it keeps marked records for
        // could not hand back a removed wallet's.
        let without_wallet_list = scan_state_persister(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            PersistenceExtensionCallbacks {
                load_private_contact_scan_state_wallets: None,
                load_private_contact_scan_state_wallets_free: None,
                ..scan_state_trio()
            },
        );
        let unwired = scan_state_persister(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
            PersistenceExtensionCallbacks::default(),
        );
        // A read position vouches for the requests read before it, which a
        // host without the contacts callback never keeps.
        let without_contacts = scan_state_persister_with_contacts(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            scan_state_trio(),
            false,
        );
        // The state is kept only with atomic changesets: a host declaring
        // both, with every slot, but no changeset begin and end callbacks, and
        // a host bracketing its rounds but not declaring them atomic.
        let without_brackets = scan_state_persister_with(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            scan_state_trio(),
            true,
            false,
        );
        let not_atomic = scan_state_persister(
            &host,
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
            scan_state_trio(),
        );
        for persister in [
            &undeclared,
            &half_wired,
            &without_wallet_list,
            &unwired,
            &without_contacts,
            &without_brackets,
            &not_atomic,
        ] {
            assert!(!persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART));
            let restored = persister.load().expect("the rest still restores");
            assert_eq!(
                restored.wallets[&[42; 32]]
                    .identity_manager
                    .wallet_identities[&[42; 32]][&0]
                    .dashpay()
                    .private_contact_requests_position(),
                0
            );
        }
        assert_eq!(
            host.loads.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "nothing is read from a host that does not attest the state"
        );

        let mut contacts = ContactChangeSet::default();
        contacts.private_contact_requests_positions.insert(
            Identifier::from([7; 32]),
            PrivateContactRequestsPosition {
                position: 1,
                key_fingerprint: [0; 32],
                private_payments_unresolved: false,
            },
        );
        unwired
            .store(
                [42; 32],
                PlatformWalletChangeSet {
                    contacts: Some(contacts),
                    ..Default::default()
                },
            )
            .expect("a host without the slots stores the round");
    }

    /// A host keeping marked scan state records: the per-wallet rows of
    /// several wallets, the wallets listed, the wallet-list load returning
    /// some of them.
    #[derive(Default)]
    struct RetainedHost {
        rows: std::sync::Mutex<BTreeMap<[u8; 32], Vec<PrivateContactRequestsPositionFFI>>>,
        wallets_returned: Vec<([u8; 32], [u8; 32])>,
        list_fails: bool,
        list_frees: std::sync::atomic::AtomicUsize,
    }

    unsafe extern "C" fn retained_load_rows(
        ctx: *mut c_void,
        wallet: *const u8,
        out_positions: *mut *const PrivateContactRequestsPositionFFI,
        out_positions_count: *mut usize,
        out_addresses: *mut *const PrivateShieldedAddressFFI,
        out_addresses_count: *mut usize,
    ) -> i32 {
        let host = &*(ctx as *const RetainedHost);
        let wallet: [u8; 32] = std::slice::from_raw_parts(wallet, 32).try_into().unwrap();
        let rows = host
            .rows
            .lock()
            .unwrap()
            .get(&wallet)
            .cloned()
            .unwrap_or_default();
        *out_positions_count = rows.len();
        *out_positions = if rows.is_empty() {
            std::ptr::null()
        } else {
            Box::into_raw(rows.into_boxed_slice()).cast()
        };
        *out_addresses = std::ptr::null();
        *out_addresses_count = 0;
        0
    }

    /// Stores nothing: these tests load what the host kept.
    #[allow(clippy::too_many_arguments)]
    unsafe extern "C" fn retained_persist_rows(
        _: *mut c_void,
        _: *const u8,
        _: *const PrivateContactRequestsPositionFFI,
        _: usize,
        _: *const PrivateShieldedAddressFFI,
        _: usize,
        _: *const ContactRequestRemovalFFI,
        _: usize,
        _: *const [u8; 32],
        _: usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn retained_free_rows(
        _: *mut c_void,
        positions: *const PrivateContactRequestsPositionFFI,
        positions_count: usize,
        _: *const PrivateShieldedAddressFFI,
        _: usize,
    ) {
        if !positions.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                positions.cast_mut(),
                positions_count,
            )));
        }
    }

    unsafe extern "C" fn retained_list_wallets(
        ctx: *mut c_void,
        out_wallet_ids: *mut *const [u8; 32],
        out_count: *mut usize,
    ) -> i32 {
        let host = &*(ctx as *const RetainedHost);
        if host.list_fails {
            return -1;
        }
        let ids: Vec<[u8; 32]> = host.rows.lock().unwrap().keys().copied().collect();
        *out_count = ids.len();
        *out_wallet_ids = if ids.is_empty() {
            std::ptr::null()
        } else {
            Box::into_raw(ids.into_boxed_slice()).cast()
        };
        0
    }

    unsafe extern "C" fn retained_free_wallets(
        ctx: *mut c_void,
        wallet_ids: *const [u8; 32],
        count: usize,
    ) {
        let host = &*(ctx as *const RetainedHost);
        host.list_frees
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !wallet_ids.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                wallet_ids.cast_mut(),
                count,
            )));
        }
    }

    unsafe extern "C" fn retained_load_wallets(
        ctx: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        let host = &*(ctx as *const RetainedHost);
        let rows: Vec<WalletRestoreEntryFFI> = host
            .wallets_returned
            .iter()
            .map(|(wallet_id, identity_id)| {
                let mut identity: IdentityRestoreEntryFFI = std::mem::zeroed();
                identity.identity_id = *identity_id;
                WalletRestoreEntryFFI {
                    wallet_id: *wallet_id,
                    identities: Box::into_raw(Box::new(identity)),
                    identities_count: 1,
                    ..Default::default()
                }
            })
            .collect();
        *count = rows.len();
        *entries = if rows.is_empty() {
            std::ptr::null()
        } else {
            Box::into_raw(rows.into_boxed_slice()).cast()
        };
        0
    }

    unsafe extern "C" fn retained_free_loaded_wallets(
        _: *mut c_void,
        entries: *const WalletRestoreEntryFFI,
        count: usize,
    ) {
        if entries.is_null() {
            return;
        }
        let rows = Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            entries.cast_mut(),
            count,
        ));
        for row in rows.iter() {
            drop(Box::from_raw(row.identities.cast_mut()));
        }
    }

    fn retained_persister(host: &RetainedHost) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: (host as *const RetainedHost).cast_mut().cast(),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(noop_end),
                on_load_wallet_list_fn: Some(retained_load_wallets),
                on_load_wallet_list_free_fn: Some(retained_free_loaded_wallets),
                on_persist_contacts_fn: Some(keep_scan_state_contacts),
                ..Default::default()
            },
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            PersistenceExtensionCallbacks {
                persist_private_contact_scan_state: Some(retained_persist_rows),
                load_private_contact_scan_state: Some(retained_load_rows),
                load_private_contact_scan_state_free: Some(retained_free_rows),
                load_private_contact_scan_state_wallets: Some(retained_list_wallets),
                load_private_contact_scan_state_wallets_free: Some(retained_free_wallets),
                ..Default::default()
            },
        )
    }

    fn position_row(
        identity: u8,
        position: u64,
        marked: bool,
    ) -> PrivateContactRequestsPositionFFI {
        PrivateContactRequestsPositionFFI {
            identity_id: [identity; 32],
            position,
            key_fingerprint: [identity; 32],
            private_payments_unresolved: marked,
        }
    }

    /// A load hands the wallet every marked record no restored identity
    /// takes, as `retained_private_contact_scan_states`: a removed wallet's,
    /// which the host lists but no longer returns, and a returned wallet's
    /// for an identity it did not restore. A record a restored identity takes
    /// is applied to it instead, an unmarked record of an absent identity is
    /// passed over, and a host holding no wallet still hands back what it
    /// kept. A host that cannot list its wallets fails the load.
    #[test]
    fn should_hand_back_the_marked_records_no_restored_identity_takes() {
        let host = RetainedHost {
            wallets_returned: vec![([42; 32], [7; 32])],
            ..Default::default()
        };
        host.rows.lock().unwrap().extend([
            (
                [42; 32],
                vec![
                    position_row(7, 12, true),
                    position_row(9, 13, true),
                    position_row(10, 14, false),
                ],
            ),
            (
                [43; 32],
                vec![position_row(11, 15, true), position_row(12, 16, false)],
            ),
        ]);
        let restored = retained_persister(&host).load().expect("the load");
        let managed = &restored.wallets[&[42; 32]]
            .identity_manager
            .wallet_identities[&[42; 32]][&0];
        assert!(
            managed.dashpay().private_payments_unresolved(),
            "a restored identity takes its own record"
        );
        let retained = &restored.retained_private_contact_scan_states;
        assert_eq!(
            retained.keys().copied().collect::<Vec<_>>(),
            vec![[42; 32], [43; 32]]
        );
        assert_eq!(
            retained[&[42; 32]].keys().copied().collect::<Vec<_>>(),
            vec![Identifier::from([9; 32])],
            "only the marked record of an identity the load did not restore"
        );
        assert_eq!(
            retained[&[43; 32]],
            BTreeMap::from([(
                Identifier::from([11; 32]),
                PrivateContactRequestsPosition {
                    position: 15,
                    key_fingerprint: [11; 32],
                    private_payments_unresolved: true,
                },
            )]),
            "a removed wallet's marked record, as stored"
        );
        assert_eq!(
            host.list_frees.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the listed ids are handed back"
        );

        let no_wallets = RetainedHost::default();
        no_wallets
            .rows
            .lock()
            .unwrap()
            .insert([43; 32], vec![position_row(11, 15, true)]);
        let restored = retained_persister(&no_wallets).load().expect("the load");
        assert!(restored.wallets.is_empty());
        assert!(restored.retained_private_contact_scan_states[&[43; 32]]
            .contains_key(&Identifier::from([11; 32])));

        let failing = RetainedHost {
            list_fails: true,
            ..Default::default()
        };
        assert!(
            retained_persister(&failing).load().is_err(),
            "a host that cannot list its wallets fails the load"
        );
    }

    /// A wallet registered under an id whose record the host kept marked
    /// after the wallet was removed holds the identity the record names as it
    /// is added, and no other.
    #[test]
    fn should_hold_an_identity_a_kept_marked_record_names_when_its_wallet_is_registered_again() {
        use crate::runtime::runtime;
        use crate::test_fixtures::{mock_manager, mock_manager_with};
        use dpp::identity::{Identity, IdentityV0};
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let seed = [21u8; 64];
        let create = |manager: &platform_wallet::PlatformWalletManager<FFIPersister>| {
            runtime()
                .block_on(manager.create_wallet_from_seed_bytes(
                    key_wallet::Network::Testnet,
                    &seed,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                ))
                .expect("a wallet")
        };
        let wallet_id = create(&mock_manager()).wallet_id();

        let marked = Identifier::from([31; 32]);
        let other = Identifier::from([32; 32]);
        let host = RetainedHost::default();
        host.rows
            .lock()
            .unwrap()
            .insert(wallet_id, vec![position_row(31, 5, true)]);
        let manager = mock_manager_with(retained_persister(&host));
        let wallet = create(&manager);
        assert_eq!(wallet.wallet_id(), wallet_id);

        // Each identity at an index of its own: a wallet holds one identity at an index.
        let held = |id: Identifier, identity_index: u32| {
            runtime().block_on(async {
                let mut wm = wallet.wallet_manager().write().await;
                let identities = &mut wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager;
                identities
                    .add_identity(
                        Identity::V0(IdentityV0 {
                            id,
                            public_keys: Default::default(),
                            balance: 0,
                            revision: 0,
                        }),
                        identity_index,
                        wallet.wallet_id(),
                        wallet.persister(),
                    )
                    .expect("the identity");
                identities
                    .managed_identity(&id)
                    .expect("the identity")
                    .dashpay()
                    .private_payments_unrestored()
            })
        };
        assert!(
            held(marked, 0),
            "the identity the kept record names is held"
        );
        assert!(!held(other, 1), "an identity no kept record names is not");
    }

    #[test]
    fn should_persist_balance_watermarks_only_for_the_owning_wallet() {
        use platform_wallet::changeset::{IdentityChangeSet, IdentityEntry};
        use std::sync::Mutex;

        unsafe extern "C" fn persist(
            ctx: *mut c_void,
            wallet: *const u8,
            _: *const u8,
            stamp: *const crate::types::BlockTime,
        ) -> i32 {
            assert_eq!(std::slice::from_raw_parts(wallet, 32), &[42; 32]);
            let stored = &*(ctx as *const Mutex<Option<u64>>);
            *stored.lock().unwrap() = stamp.as_ref().map(|stamp| stamp.height);
            0
        }

        let stored = Mutex::new(None::<u64>);
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: (&stored as *const Mutex<Option<u64>>).cast_mut().cast(),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(noop_end),
                ..Default::default()
            },
            PersistenceCapabilities::ATOMIC_CHANGESETS,
            PersistenceExtensionCallbacks {
                persist_identity_balance_block_time: Some(persist),
                ..Default::default()
            },
        );
        let mut managed = platform_wallet::ManagedIdentity::new_out_of_wallet(
            dpp::identity::Identity::V0(dpp::identity::v0::IdentityV0::default()),
        );
        managed.last_updated_balance_block_time = Some(platform_wallet::BlockTime::new(42, 7, 99));
        for owner in [Some([42; 32]), None, Some([42; 32]), Some([43; 32])] {
            managed.wallet_id = owner;
            managed.identity_index = owner.map(|_| 0);
            let mut identities = IdentityChangeSet::default();
            identities
                .identities
                .insert(managed.id(), IdentityEntry::from_managed(&managed));
            persister.store([42; 32], identities.into()).unwrap();
            assert_eq!(
                *stored.lock().unwrap(),
                (owner == Some([42; 32])).then_some(42)
            );
        }
    }

    #[test]
    fn should_roll_back_failed_identity_balance_watermark_store_and_clear_on_removal() {
        use platform_wallet::changeset::{IdentityChangeSet, IdentityEntry};
        use std::sync::Mutex;
        #[derive(Default)]
        struct Host {
            events: Mutex<Vec<(bool, bool)>>,
            fail: bool,
        }
        unsafe extern "C" fn persist(
            ctx: *mut c_void,
            _: *const u8,
            _: *const u8,
            stamp: *const crate::types::BlockTime,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            host.events.lock().unwrap().push((true, stamp.is_null()));
            if host.fail {
                -1
            } else {
                0
            }
        }
        unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
            let host = &*(ctx as *const Host);
            host.events.lock().unwrap().push((false, success));
            0
        }
        for fail in [false, true] {
            let host = Host {
                fail,
                ..Default::default()
            };
            let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: (&host as *const Host).cast_mut().cast(),
                    on_changeset_begin_fn: Some(noop_begin),
                    on_changeset_end_fn: Some(end),
                    ..Default::default()
                },
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                PersistenceExtensionCallbacks {
                    persist_identity_balance_block_time: Some(persist),
                    ..Default::default()
                },
            );
            let mut managed = platform_wallet::ManagedIdentity::new(
                dpp::identity::Identity::V0(dpp::identity::v0::IdentityV0::default()),
                0,
            );
            managed.wallet_id = Some([42; 32]);
            managed.last_updated_balance_block_time = Some(platform_wallet::BlockTime {
                height: 42,
                core_height: 7,
                timestamp: 99,
            });
            let mut identities = IdentityChangeSet::default();
            identities
                .identities
                .insert(managed.id(), IdentityEntry::from_managed(&managed));
            identities.removed.insert([9; 32].into());
            let result = persister.store(
                [42; 32],
                PlatformWalletChangeSet {
                    identities: Some(identities),
                    ..Default::default()
                },
            );
            assert_eq!(result.is_err(), fail);
            assert_eq!(
                *host.events.lock().unwrap(),
                vec![(true, false), (true, true), (false, !fail)]
            );
        }
    }

    // --- persists_durably: the fail-closed durability attestation ---

    /// An in-memory host (an empty callback table, as Swift's
    /// `modelContainer: nil`) keeps no tracked-lock rows, so the removal
    /// that untracks a lock SPV refused to send is taken as a no-op: the
    /// wallet goes on to release the lock's coins instead of stranding
    /// them.
    #[test]
    fn should_take_a_lock_removal_on_an_in_memory_host() {
        let in_memory = FFIPersister::new(PersistenceCallbacks::default());
        in_memory
            .store(
                [42; 32],
                PlatformWalletChangeSet {
                    asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                        removed: [dashcore::OutPoint::new(
                            dashcore::Txid::from_byte_array([6; 32]),
                            0,
                        )]
                        .into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("nothing kept, nothing to delete");
    }

    unsafe extern "C" fn noop_begin(_ctx: *mut c_void, _wallet_id: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn noop_end(_ctx: *mut c_void, _wallet_id: *const u8, _success: bool) -> i32 {
        0
    }
    unsafe extern "C" fn noop_pools(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _pools: *const AccountAddressPoolFFI,
        _count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_registrations(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _specs: *const AccountSpecFFI,
        _count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_invitations(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _upserts_ptr: *const InvitationEntryFFI,
        _upserts_count: usize,
        _removed_ptr: *const [u8; 36],
        _removed_count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_asset_locks(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _upserts_ptr: *const AssetLockEntryFFI,
        _upserts_count: usize,
        _removed_ptr: *const [u8; 36],
        _removed_count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_load_wallets(
        _ctx: *mut c_void,
        out_entries: *mut *const WalletRestoreEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        *out_entries = std::ptr::null();
        *out_count = 0;
        0
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn local_balance_restore_preserves_explicit_zero_sync_row_presence() {
        use crate::shielded_persistence::ShieldedSubwalletSyncStateFFI;
        use platform_wallet::wallet::shielded::SubwalletId;
        use std::sync::atomic::{AtomicUsize, Ordering};

        unsafe extern "C" fn load_wallet(
            _context: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
                wallet_id: [42; 32],
                ..Default::default()
            }));
            *count = 1;
            0
        }
        unsafe extern "C" fn free_wallet(
            context: *mut c_void,
            entries: *const WalletRestoreEntryFFI,
            _count: usize,
        ) {
            drop(Box::from_raw(entries.cast_mut()));
            (*(context as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn load_state(
            _context: *mut c_void,
            entries: *mut *const ShieldedSubwalletSyncStateFFI,
            count: *mut usize,
        ) -> i32 {
            *entries = Box::into_raw(Box::new(ShieldedSubwalletSyncStateFFI {
                wallet_id: [42; 32],
                account_index: 7,
                last_synced_index: 0,
            }));
            *count = 1;
            0
        }
        unsafe extern "C" fn free_state(
            context: *mut c_void,
            entries: *const ShieldedSubwalletSyncStateFFI,
            _count: usize,
        ) {
            drop(Box::from_raw(entries.cast_mut()));
            (*(context as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
        }
        let releases = AtomicUsize::new(0);
        let persister = FFIPersister::new(PersistenceCallbacks {
            context: (&releases as *const AtomicUsize).cast_mut().cast(),
            on_load_wallet_list_fn: Some(load_wallet),
            on_load_wallet_list_free_fn: Some(free_wallet),
            on_load_shielded_sync_states_fn: Some(load_state),
            on_load_shielded_sync_states_free_fn: Some(free_state),
            ..Default::default()
        });
        let snapshot = persister.load().expect("host snapshot");
        let account = &snapshot.shielded.per_subwallet[&SubwalletId::new([42; 32], 7)];
        assert_eq!(account.last_synced_index, 0);
        assert!(
            account.has_sync_state,
            "a persisted zero is known scan history"
        );
        assert!(account.notes.is_empty());
        assert!(!snapshot
            .shielded
            .per_subwallet
            .contains_key(&SubwalletId::new([42; 32], 8)));
        assert_eq!(
            releases.load(Ordering::SeqCst),
            2,
            "both host allocations freed"
        );
    }
    unsafe extern "C" fn noop_free_wallets(
        _ctx: *mut c_void,
        _entries: *const WalletRestoreEntryFFI,
        _count: usize,
    ) {
    }
    unsafe extern "C" fn noop_wallet_changeset(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _changeset: *const WalletChangeSetFFI,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_dashpay_payments(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _entries: *const DashpayPaymentPersistEntryFFI,
        _count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_wallet_changeset_sweeps(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _sweeps: *const SweepBatchFFI,
        _sweeps_count: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn noop_token_balances(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        _upserts: *const TokenBalanceUpsertFFI,
        _upserts_count: usize,
        _removed: *const TokenBalanceRemovalFFI,
        _removed_count: usize,
    ) -> i32 {
        0
    }

    fn declared_persister(
        cb: PersistenceCallbacks,
        capabilities: PersistenceCapabilities,
    ) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities(cb, capabilities)
    }

    // --- tracked masternodes: host-callback round trip ---------------------

    /// In-memory "host store" for the tracked-masternode callbacks: rows
    /// are copied into host-owned allocations on persist and handed back
    /// (host-owned again) on load, exercising the same alloc/free contract
    /// Swift and Kotlin implement.
    mod tracked_host {
        use super::*;
        use std::sync::Mutex;

        /// (network, proTxHash, label, added_at, snapshot_json).
        pub type StoredRow = (String, [u8; 32], Option<String>, u64, String);

        pub struct Store {
            pub rows: Mutex<Vec<StoredRow>>,
            pub loaned: Mutex<Vec<(Vec<TrackedMasternodeFFI>, Vec<CString>)>>,
        }

        pub unsafe extern "C" fn persist(
            ctx: *mut c_void,
            network: *const c_char,
            rows: *const TrackedMasternodeFFI,
            count: usize,
        ) -> i32 {
            let store = &*(ctx as *const Store);
            let network = CStr::from_ptr(network).to_str().unwrap().to_string();
            let mut guard = store.rows.lock().unwrap();
            guard.retain(|(n, ..)| n != &network);
            if !rows.is_null() {
                for row in slice::from_raw_parts(rows, count) {
                    let label = if row.label.is_null() {
                        None
                    } else {
                        Some(CStr::from_ptr(row.label).to_str().unwrap().to_string())
                    };
                    let snapshot = CStr::from_ptr(row.snapshot_json)
                        .to_str()
                        .unwrap()
                        .to_string();
                    guard.push((
                        network.clone(),
                        row.pro_tx_hash,
                        label,
                        row.added_at,
                        snapshot,
                    ));
                }
            }
            0
        }

        pub unsafe extern "C" fn load(
            ctx: *mut c_void,
            network: *const c_char,
            out_rows: *mut *const TrackedMasternodeFFI,
            out_count: *mut usize,
        ) -> i32 {
            let store = &*(ctx as *const Store);
            let network = CStr::from_ptr(network).to_str().unwrap().to_string();
            let mut strings = Vec::new();
            let rows: Vec<TrackedMasternodeFFI> = store
                .rows
                .lock()
                .unwrap()
                .iter()
                .filter(|(n, ..)| n == &network)
                .map(|(_, hash, label, added_at, snapshot)| {
                    let label_ptr = match label {
                        Some(l) => {
                            let c = CString::new(l.as_str()).unwrap();
                            let ptr = c.as_ptr();
                            strings.push(c);
                            ptr
                        }
                        None => std::ptr::null(),
                    };
                    let snapshot_c = CString::new(snapshot.as_str()).unwrap();
                    let snapshot_ptr = snapshot_c.as_ptr();
                    strings.push(snapshot_c);
                    TrackedMasternodeFFI {
                        pro_tx_hash: *hash,
                        label: label_ptr,
                        added_at: *added_at,
                        snapshot_json: snapshot_ptr,
                    }
                })
                .collect();
            *out_count = rows.len();
            *out_rows = if rows.is_empty() {
                std::ptr::null()
            } else {
                rows.as_ptr()
            };
            // Loan the allocations to Rust until the free callback.
            store.loaned.lock().unwrap().push((rows, strings));
            0
        }

        pub unsafe extern "C" fn free(
            ctx: *mut c_void,
            rows: *const TrackedMasternodeFFI,
            _count: usize,
        ) {
            let store = &*(ctx as *const Store);
            let mut loaned = store.loaned.lock().unwrap();
            loaned.retain(|(vec, _)| !(vec.is_empty() && rows.is_null()) && vec.as_ptr() != rows);
        }
    }

    #[test]
    fn tracked_masternodes_round_trip_through_host_callbacks() {
        use platform_wallet::masternode::{TrackedMasternode, TrackedMasternodeSnapshot};

        let store = Box::leak(Box::new(tracked_host::Store {
            rows: std::sync::Mutex::new(Vec::new()),
            loaned: std::sync::Mutex::new(Vec::new()),
        }));
        let cb = PersistenceCallbacks {
            context: store as *mut tracked_host::Store as *mut c_void,
            release_fn: Some(noop_release),
            ..Default::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            cb,
            PersistenceCapabilities::from_bits_retain(
                PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_MASTERNODES,
            ),
            PersistenceExtensionCallbacks {
                persist_tracked_masternodes: Some(tracked_host::persist),
                load_tracked_masternodes: Some(tracked_host::load),
                load_tracked_masternodes_free: Some(tracked_host::free),
                ..Default::default()
            },
        );

        // Structural + declared ⇒ attested.
        assert!(persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::TRACKED_MASTERNODES));

        let record = TrackedMasternode {
            pro_tx_hash: [7u8; 32],
            label: Some("home node".to_string()),
            added_at: 1_700_000_000,
            snapshot: TrackedMasternodeSnapshot {
                ever_listed: true,
                ..Default::default()
            },
        };
        let unnamed = TrackedMasternode {
            pro_tx_hash: [8u8; 32],
            label: None,
            added_at: 1_700_000_001,
            snapshot: TrackedMasternodeSnapshot::default(),
        };
        persister
            .persist_tracked_masternodes(
                dashcore::Network::Mainnet,
                &[record.clone(), unnamed.clone()],
            )
            .expect("persist");
        // Other-network rows are untouched by a mainnet replace.
        persister
            .persist_tracked_masternodes(dashcore::Network::Testnet, std::slice::from_ref(&record))
            .expect("persist testnet");
        persister
            .persist_tracked_masternodes(dashcore::Network::Mainnet, std::slice::from_ref(&record))
            .expect("replace mainnet");

        let loaded = persister
            .load_tracked_masternodes(dashcore::Network::Mainnet)
            .expect("load");
        assert_eq!(loaded, vec![record.clone()]);
        let testnet = persister
            .load_tracked_masternodes(dashcore::Network::Testnet)
            .expect("load testnet");
        assert_eq!(testnet.len(), 1);
        // Every loan was returned through the free callback.
        assert!(store.loaned.lock().unwrap().is_empty());
    }

    unsafe extern "C" fn noop_release(_ctx: *mut c_void) {}
    #[cfg(feature = "shielded")]
    use crate::test_fixtures::{
        noop_free_viewing_keys, noop_load_viewing_keys, noop_persist_viewing_keys,
    };

    /// The owned-context contract at the persister level: the host context
    /// is released exactly once, and only when the LAST `Arc` clone drops.
    /// A worker that outlives the manager (the straggler `destroy` used to
    /// have to defend against with a deliberate host-side leak) therefore
    /// keeps the host callback object alive for exactly as long as it can
    /// still call into it, and frees it on exit — no earlier, no twice.
    #[test]
    fn release_fires_once_when_the_last_arc_clone_drops() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        unsafe extern "C" fn count_release(context: *mut c_void) {
            if let Some(counter) = (context as *const AtomicUsize).as_ref() {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        }

        let releases = Box::leak(Box::new(AtomicUsize::new(0)));
        let callbacks = PersistenceCallbacks {
            context: releases as *const AtomicUsize as *mut c_void,
            release_fn: Some(count_release),
            ..PersistenceCallbacks::default()
        };

        let persister = Arc::new(FFIPersister::new(callbacks));
        let straggler = Arc::clone(&persister);

        drop(persister);
        assert_eq!(
            releases.load(Ordering::SeqCst),
            0,
            "a live straggler clone must keep the host context alive"
        );

        drop(straggler);
        assert_eq!(
            releases.load(Ordering::SeqCst),
            1,
            "the last clone dropping must release the host context exactly once"
        );
    }

    /// A callback-free persister (the `configure(modelContainer: nil)` shape)
    /// silently drops every write, so it must NOT attest durability — this is
    /// the concrete fail-open hole the fail-closed default exists to catch:
    /// an unpersisted invitation funding index re-exports the same bearer
    /// voucher key after a restart.
    #[test]
    fn callback_free_persister_has_no_capabilities() {
        let persister = FFIPersister::new(PersistenceCallbacks::default());
        assert_eq!(
            persister.persistence_capabilities(),
            PersistenceCapabilities::NONE
        );
        assert!(!persister.persists_durably());
    }

    /// A resync rewinds the position to zero. A host that never heard of it would hand the old
    /// position back at the next launch.
    #[test]
    fn should_hand_the_host_a_position_rewound_to_zero() {
        use platform_wallet::changeset::PlatformAddressChangeSet;

        unsafe extern "C" fn record(
            context: *mut c_void,
            _wallet_id: *const u8,
            height: u64,
            timestamp: u64,
            recent: u64,
        ) -> i32 {
            (*(context as *const std::sync::Mutex<Vec<(u64, u64, u64)>>))
                .lock()
                .unwrap()
                .push((height, timestamp, recent));
            0
        }
        let handed = std::sync::Mutex::new(Vec::<(u64, u64, u64)>::new());
        let persister = FFIPersister::new(PersistenceCallbacks {
            context: std::ptr::from_ref(&handed) as *mut c_void,
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_sync_state_fn: Some(record),
            ..Default::default()
        });
        let store = |addresses: PlatformAddressChangeSet| {
            persister.store([7; 32], addresses.into()).unwrap();
        };

        store(PlatformAddressChangeSet::default());
        assert!(handed.lock().unwrap().is_empty());
        store(PlatformAddressChangeSet {
            sync_height: Some(0),
            sync_timestamp: Some(0),
            last_known_recent_block: Some(0),
            ..Default::default()
        });
        assert_eq!(*handed.lock().unwrap(), vec![(0, 0, 0)]);
    }

    /// Partial callback pairs attest only complete, independently testable
    /// contracts. Atomicity must not imply invitation support, and a pool
    /// callback without its registration callback must not attest pools.
    #[test]
    fn partially_wired_persister_attests_only_complete_pairs() {
        let cb = PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            ..Default::default()
        };
        assert_eq!(
            declared_persister(cb, PersistenceCapabilities::ATOMIC_CHANGESETS)
                .persistence_capabilities(),
            PersistenceCapabilities::NONE
        );

        let cb = PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            ..Default::default()
        };
        let capabilities = declared_persister(cb, PersistenceCapabilities::ATOMIC_CHANGESETS)
            .persistence_capabilities();
        assert_eq!(capabilities, PersistenceCapabilities::ATOMIC_CHANGESETS);
        assert!(!capabilities.contains(PersistenceCapabilities::INVITATION_CREATION));

        let declaration = PersistenceCapabilities::INVITATIONS
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES);
        let cb = PersistenceCallbacks {
            on_persist_invitations_fn: Some(noop_invitations),
            on_persist_account_address_pools_fn: Some(noop_pools),
            ..Default::default()
        };
        let capabilities = declared_persister(cb, declaration).persistence_capabilities();
        assert_eq!(capabilities, PersistenceCapabilities::INVITATIONS);

        let cb = PersistenceCallbacks {
            on_persist_account_registrations_fn: Some(noop_registrations),
            on_persist_account_address_pools_fn: Some(noop_pools),
            ..Default::default()
        };
        let capabilities =
            declared_persister(cb, PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
                .persistence_capabilities();
        assert_eq!(
            capabilities,
            PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES
        );
        assert!(!capabilities.contains(PersistenceCapabilities::WALLET_RESTORE));
    }

    /// `CORE_SWEEP_REMOVAL` requires the extension's size-negotiated
    /// sweeps slot, the legacy changeset callback it corrects, AND the
    /// host's explicit declaration. The legacy callback alone must never
    /// attest it: its C signature never changed, so an out-of-tree host
    /// built before sweeps existed still has that pointer wired — the
    /// extension slot is the only structural fact that distinguishes a
    /// sweep-aware host, because it exists only when the host's declared
    /// `struct_size` proved it.
    /// `DASHPAY_PAYMENTS` requires the payments slot AND the declaration —
    /// the flip channel's mirror of the sweep bit's gating. Android's
    /// vtable leaves `on_persist_dashpay_payments_fn` unset, so even a
    /// host blindly OR-ing the bit must read as payments-blind: the
    /// wallet-event adapter keys the sweep's Failed-flip staging on this
    /// bit, and an accepted-and-dropped overlay is exactly the shape the
    /// gating exists to prevent.
    #[test]
    fn dashpay_payments_requires_the_slot_and_the_declaration() {
        fn persister_with(
            callbacks: PersistenceCallbacks,
            declared: PersistenceCapabilities,
        ) -> FFIPersister {
            FFIPersister::new_with_persistence_capabilities(callbacks, declared)
        }
        // Declared but slot unwired (the Android shape): absent.
        assert!(!persister_with(
            PersistenceCallbacks::default(),
            PersistenceCapabilities::DASHPAY_PAYMENTS
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::DASHPAY_PAYMENTS));

        // Slot wired but never declared: absent.
        assert!(!persister_with(
            PersistenceCallbacks {
                on_persist_dashpay_payments_fn: Some(noop_dashpay_payments),
                ..Default::default()
            },
            PersistenceCapabilities::NONE
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::DASHPAY_PAYMENTS));

        // Wired and declared: attested.
        assert!(persister_with(
            PersistenceCallbacks {
                on_persist_dashpay_payments_fn: Some(noop_dashpay_payments),
                ..Default::default()
            },
            PersistenceCapabilities::DASHPAY_PAYMENTS
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::DASHPAY_PAYMENTS));
    }

    #[test]
    fn core_sweep_removal_requires_the_extension_slot_and_the_declaration() {
        fn persister_with(
            callbacks: PersistenceCallbacks,
            declared: PersistenceCapabilities,
            sweeps: Option<PersistWalletChangesetSweepsFn>,
        ) -> FFIPersister {
            FFIPersister::new_with_persistence_capabilities_and_extension_callbacks(
                callbacks, declared, None, sweeps,
            )
        }
        fn wired_callbacks() -> PersistenceCallbacks {
            PersistenceCallbacks {
                on_persist_wallet_changeset_fn: Some(noop_wallet_changeset),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(noop_end),
                ..Default::default()
            }
        }
        /// Everything the bit needs, atomic round included — the "without
        /// the atomic round" case is the one below, which passes
        /// `CORE_SWEEP_REMOVAL` on its own.
        fn declared() -> PersistenceCapabilities {
            PersistenceCapabilities::CORE_SWEEP_REMOVAL
                .union(PersistenceCapabilities::ATOMIC_CHANGESETS)
        }

        // The pre-sweep-aware binary shape: legacy changeset callback
        // wired, declaration present (a host blindly OR-ing bits), but no
        // extension slot — absent.
        assert!(!persister_with(wired_callbacks(), declared(), None)
            .persistence_capabilities()
            .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));

        // Extension slot wired and declared, but no changeset callback to
        // persist the rows a sweep would correct: absent.
        assert!(!persister_with(
            PersistenceCallbacks::default(),
            declared(),
            Some(noop_wallet_changeset_sweeps)
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));

        // Structurally complete but never declared: absent.
        assert!(!persister_with(
            wired_callbacks(),
            PersistenceCapabilities::NONE,
            Some(noop_wallet_changeset_sweeps)
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));

        // Structurally complete and declared, but without the atomic round
        // the split transport needs: absent. Sweeps arrive on their own
        // call, so a host with no begin/end boundary can make the changeset
        // durable and stop before the removal lands.
        assert!(!persister_with(
            wired_callbacks(),
            PersistenceCapabilities::CORE_SWEEP_REMOVAL,
            Some(noop_wallet_changeset_sweeps)
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));

        // Declared atomic, but the begin/end pair is not actually wired:
        // absent. The declaration alone cannot bracket the two calls.
        assert!(!persister_with(
            PersistenceCallbacks {
                on_persist_wallet_changeset_fn: Some(noop_wallet_changeset),
                ..Default::default()
            },
            declared(),
            Some(noop_wallet_changeset_sweeps)
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));

        // Everything present: attested.
        assert!(persister_with(
            wired_callbacks(),
            declared(),
            Some(noop_wallet_changeset_sweeps)
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL));
    }

    /// The delivery contract of the extension transport itself: a
    /// sweep-carrying round hands its batches to the extension slot AFTER
    /// the changeset callback, within the same round, in emission order and
    /// with payloads intact — order is the one property a persister cannot
    /// reconstruct, since a later batch can keep a coin spent that an
    /// earlier one freed. The same round against a persister whose
    /// extension never proved the slot must still succeed with the sweeps
    /// simply undelivered: the adapter's `CORE_SWEEP_REMOVAL` gate is what
    /// turns that into a withheld watermark rather than a false success.
    #[test]
    fn store_delivers_sweeps_through_the_extension_slot_after_the_changeset() {
        use platform_wallet::changeset::changeset::SweepBatch;
        use platform_wallet::changeset::CoreChangeSet;

        #[derive(Default)]
        struct Sink {
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe extern "C" fn record_changeset(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events.lock().unwrap().push("changeset".into());
            0
        }
        unsafe extern "C" fn record_sweeps(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            sweeps: *const SweepBatchFFI,
            sweeps_count: usize,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            let mut events = sink.events.lock().unwrap();
            for batch in slice::from_raw_parts(sweeps, sweeps_count) {
                // Both pointers are null at count 0 (see `SweepBatchFFI`), and
                // `from_raw_parts(null, 0)` is UB — not merely a no-op — so
                // the guard is symmetric with `released_outpoints` below. A
                // host binding copying this consumer inherits the same shape.
                let txids = if batch.txids.is_null() {
                    &[][..]
                } else {
                    slice::from_raw_parts(batch.txids, batch.txids_count)
                };
                let released = if batch.released_outpoints.is_null() {
                    &[][..]
                } else {
                    slice::from_raw_parts(batch.released_outpoints, batch.released_outpoints_count)
                };
                let winner_height = if batch.has_winner_mined_height {
                    format!("Some({})", batch.winner_mined_height)
                } else {
                    "None".to_string()
                };
                events.push(format!(
                    "sweep txids={:?} winner={} height={} released={:?}",
                    txids.iter().map(|t| t[0]).collect::<Vec<_>>(),
                    batch.superseded_by[0],
                    winner_height,
                    released
                        .iter()
                        .map(|o| (o.txid[0], o.vout))
                        .collect::<Vec<_>>(),
                ));
            }
            0
        }

        fn sweep_changeset() -> PlatformWalletChangeSet {
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    sweeps: vec![
                        // Block-context: the winner's mined height crosses.
                        SweepBatch {
                            txids: vec![dashcore::Txid::from_byte_array([0x11; 32])],
                            superseded_by: dashcore::Txid::from_byte_array([0x22; 32]),
                            winner_mined_height: Some(910),
                            released_outpoints: vec![dashcore::OutPoint::new(
                                dashcore::Txid::from_byte_array([0x33; 32]),
                                7,
                            )],
                        },
                        // IS-locked winner: no height — the consumer must
                        // see the absence, not a fabricated zero.
                        SweepBatch {
                            txids: vec![
                                dashcore::Txid::from_byte_array([0x44; 32]),
                                dashcore::Txid::from_byte_array([0x55; 32]),
                            ],
                            superseded_by: dashcore::Txid::from_byte_array([0x66; 32]),
                            winner_mined_height: None,
                            released_outpoints: vec![],
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            }
        }

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extension_callbacks(
            callbacks,
            PersistenceCapabilities::CORE_SWEEP_REMOVAL,
            None,
            Some(record_sweeps),
        );
        persister
            .store([1u8; 32], sweep_changeset())
            .expect("sweep round must succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec![
                "changeset".to_string(),
                "sweep txids=[17] winner=34 height=Some(910) released=[(51, 7)]".to_string(),
                "sweep txids=[68, 85] winner=102 height=None released=[]".to_string(),
            ],
        );
        drop(persister);

        // No extension slot: the round still succeeds, the changeset
        // callback still fires, and the sweeps are never delivered — the
        // legacy-host shape, safe because such a persister can never attest
        // CORE_SWEEP_REMOVAL (see the capability test above).
        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::NONE,
        );
        persister
            .store([1u8; 32], sweep_changeset())
            .expect("sweepless-host round must still succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset".to_string()]
        );
        drop(persister);
    }

    /// The DashPay backfill record reaches the host through its own
    /// size-negotiated extension slot (dashpay/platform#4302): a round that
    /// carries one fires it after the changeset callback with the whole
    /// record — scalars and every covered contact — a round without one
    /// never fires it, and a host without the slot still succeeds, keeping
    /// the pre-record behaviour of a rewind per launch.
    #[test]
    fn store_delivers_the_dashpay_backfill_record_through_the_extension_slot() {
        use platform_wallet::changeset::{CoreChangeSet, DashPayBackfillRecord};

        #[derive(Default)]
        struct Sink {
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe extern "C" fn record_changeset(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events.lock().unwrap().push("changeset".into());
            0
        }
        unsafe extern "C" fn record_backfill(
            ctx: *mut c_void,
            wallet_id: *const u8,
            floor: u32,
            rewound_from: u32,
            covered: *const DashPayBackfillCoveredContactFFI,
            covered_count: usize,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            let wallet_id = std::slice::from_raw_parts(wallet_id, 32);
            let covered: Vec<String> = if covered.is_null() {
                assert_eq!(covered_count, 0, "null cover set must carry count 0");
                Vec::new()
            } else {
                std::slice::from_raw_parts(covered, covered_count)
                    .iter()
                    .map(|c| {
                        format!(
                            "{}/{}@{}",
                            c.owner_identity_id[0], c.contact_identity_id[0], c.covered_from
                        )
                    })
                    .collect()
            };
            sink.events.lock().unwrap().push(format!(
                "backfill wallet={} floor={floor} rewound_from={rewound_from} covered=[{}]",
                wallet_id[0],
                covered.join(",")
            ));
            0
        }

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
            PersistenceExtensionCallbacks {
                wallet_dashpay_backfill: Some(record_backfill),
                ..Default::default()
            },
        );

        // A round with no record: the slot stays silent.
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        synced_height: Some(500),
                        ..CoreChangeSet::default()
                    }),
                    ..PlatformWalletChangeSet::default()
                },
            )
            .expect("round without a record");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset".to_string()]
        );

        // The rescan's round: lowered cursor first, then the whole record.
        let mut record = DashPayBackfillRecord::default();
        record.record_pass(
            2_537_092,
            Some(2_167_092),
            [
                (
                    dpp::prelude::Identifier::from([9u8; 32]),
                    dpp::prelude::Identifier::from([2u8; 32]),
                    0,
                    2_300_000,
                ),
                (
                    dpp::prelude::Identifier::from([1u8; 32]),
                    dpp::prelude::Identifier::from([3u8; 32]),
                    0,
                    2_167_092,
                ),
            ],
        );
        sink.events.lock().unwrap().clear();
        persister
            .store(
                [7u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        synced_height: Some(2_167_092),
                        ..CoreChangeSet::default()
                    }),
                    dashpay_backfill: Some(record),
                    ..PlatformWalletChangeSet::default()
                },
            )
            .expect("rescan round");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec![
                "changeset".to_string(),
                "backfill wallet=7 floor=2167092 rewound_from=2537092 \
                 covered=[1/3@2167092,9/2@2300000]"
                    .to_string(),
            ],
            "the record follows the changeset callback, in record order"
        );

        // An empty cover set crosses as a null pointer with count 0.
        sink.events.lock().unwrap().clear();
        persister
            .store(
                [7u8; 32],
                PlatformWalletChangeSet {
                    dashpay_backfill: Some(DashPayBackfillRecord::default()),
                    ..PlatformWalletChangeSet::default()
                },
            )
            .expect("empty record round");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["backfill wallet=7 floor=0 rewound_from=0 covered=[]".to_string()]
        );

        // A host without the slot: a covering record is withheld and the
        // round still succeeds — Rust never offers it one, since such a host
        // does not store the record.
        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let legacy = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::NONE,
        );
        assert!(!legacy.stores_dashpay_backfill());
        let covering = DashPayBackfillRecord::from_entries(
            100,
            1_000,
            vec![platform_wallet::changeset::DashPayBackfillCoveredContact {
                owner: Identifier::from([0xAA; 32]),
                contact: Identifier::from([0xBB; 32]),
                account_index: 0,
                covered_from: 100,
            }],
        );
        legacy
            .store(
                [7u8; 32],
                PlatformWalletChangeSet {
                    dashpay_backfill: Some(covering),
                    ..PlatformWalletChangeSet::default()
                },
            )
            .expect("a host without the slot still stores the round");
        assert!(sink.events.lock().unwrap().is_empty());
        // But an empty record is an invalidation of coverage the host handed
        // back, which it cannot perform: the round fails before anything is
        // applied, rather than being acknowledged.
        let refused = legacy.store(
            [7u8; 32],
            PlatformWalletChangeSet {
                dashpay_backfill: Some(DashPayBackfillRecord::default()),
                ..PlatformWalletChangeSet::default()
            },
        );
        assert!(matches!(
            refused,
            Err(ref error) if error.kind() == Some(PersistenceErrorKind::Fatal)
        ));
        assert!(sink.events.lock().unwrap().is_empty());
        drop(persister);
    }

    /// A backfill record rides the round that lowers the cursor it vouches
    /// for, and must not reach the host when that cursor did not — a host
    /// without atomic rounds would keep the coverage over its old cursor
    /// (dashpay/platform#4302 review). Withheld when the changeset callback
    /// fails for a round that carries a cursor, and on every round —
    /// record-only ones included — for a host with no changeset callback,
    /// which holds no cursor a record could vouch for, or whose rounds are
    /// not atomic, so a later callback's failure could not roll the record
    /// back. Delivered for a record-only round on an atomic host that stores
    /// cursors.
    #[test]
    fn a_backfill_record_is_withheld_when_its_cursor_did_not_reach_the_host() {
        use platform_wallet::changeset::{CoreChangeSet, DashPayBackfillRecord};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct Sink {
            backfills: AtomicUsize,
        }
        unsafe extern "C" fn reject_changeset(
            _ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            1
        }
        unsafe extern "C" fn accept_changeset(
            _ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn count_backfill(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _floor: u32,
            _rewound_from: u32,
            _covered: *const DashPayBackfillCoveredContactFFI,
            _covered_count: usize,
        ) -> i32 {
            (*(ctx as *const Sink))
                .backfills
                .fetch_add(1, Ordering::SeqCst);
            0
        }
        fn persister_with(
            sink: &Sink,
            changeset: Option<PersistWalletChangesetFnForTest>,
            atomic: bool,
        ) -> FFIPersister {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: sink as *const Sink as *mut c_void,
                    on_changeset_begin_fn: atomic.then_some(noop_begin as _),
                    on_changeset_end_fn: atomic.then_some(noop_end as _),
                    on_persist_wallet_changeset_fn: changeset,
                    ..PersistenceCallbacks::default()
                },
                if atomic {
                    PersistenceCapabilities::ATOMIC_CHANGESETS
                } else {
                    PersistenceCapabilities::NONE
                },
                PersistenceExtensionCallbacks {
                    wallet_dashpay_backfill: Some(count_backfill),
                    ..Default::default()
                },
            )
        }
        let persister = |sink: &Sink, changeset: Option<PersistWalletChangesetFnForTest>| {
            persister_with(sink, changeset, true)
        };
        type PersistWalletChangesetFnForTest =
            unsafe extern "C" fn(*mut c_void, *const u8, *const WalletChangeSetFFI) -> i32;
        // The gates guard coverage, so the rounds below carry a record that
        // covers a contact; an empty one is an invalidation (see the end).
        let covering = || {
            let mut record = DashPayBackfillRecord::default();
            record.record_pass(
                1_000,
                Some(100),
                [(
                    Identifier::from([0xAA; 32]),
                    Identifier::from([0xBB; 32]),
                    0,
                    100,
                )],
            );
            record
        };
        let rewind_round = || PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                synced_height: Some(100),
                synced_height_is_rewind: true,
                ..CoreChangeSet::default()
            }),
            dashpay_backfill: Some(covering()),
            ..PlatformWalletChangeSet::default()
        };

        // The host rejected the cursor: the record must not follow it.
        let sink = Sink::default();
        let rejected = persister(&sink, Some(reject_changeset));
        assert!(rejected.store([1u8; 32], rewind_round()).is_err());
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 0);

        let record_only_round = || PlatformWalletChangeSet {
            dashpay_backfill: Some(covering()),
            ..PlatformWalletChangeSet::default()
        };

        // The host takes no cursors at all: a record over one is meaningless,
        // on the rewind round and on every record-only round after it.
        let sink = Sink::default();
        let cursorless = persister(&sink, None);
        cursorless
            .store([1u8; 32], rewind_round())
            .expect("nothing failed");
        cursorless
            .store([1u8; 32], record_only_round())
            .expect("record-only round");
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 0);

        // A host that stores cursors gets the record with its cursor, and a
        // record-only round (no cursor to pair with) on its own.
        let sink = Sink::default();
        let accepting = persister(&sink, Some(accept_changeset));
        accepting
            .store([1u8; 32], rewind_round())
            .expect("rewind round");
        accepting
            .store([1u8; 32], record_only_round())
            .expect("record-only round");
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 2);

        // A host whose rounds are not atomic cannot roll back a cursor and a
        // record whose round a later callback failed: it gets neither round's
        // record.
        let sink = Sink::default();
        let non_atomic = persister_with(&sink, Some(accept_changeset), false);
        non_atomic
            .store([1u8; 32], rewind_round())
            .expect("rewind round");
        non_atomic
            .store([1u8; 32], record_only_round())
            .expect("record-only round");
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 0);

        // An empty record covers no one, so it vouches for no cursor: it is
        // an invalidation and reaches the cursorless and the non-atomic host
        // alike, so neither can keep an earlier run's coverage
        // (dashpay/platform#4302 review).
        let invalidation = || PlatformWalletChangeSet {
            dashpay_backfill: Some(DashPayBackfillRecord::default()),
            ..PlatformWalletChangeSet::default()
        };
        non_atomic
            .store([1u8; 32], invalidation())
            .expect("invalidation");
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 1);
        let sink = Sink::default();
        let cursorless = persister(&sink, None);
        cursorless
            .store([1u8; 32], invalidation())
            .expect("invalidation");
        assert_eq!(sink.backfills.load(Ordering::SeqCst), 1);
    }

    /// The lifecycle end of the invalidation above, through the real FFI
    /// adapter, across sessions: an earlier session stored coverage the host
    /// now hands back, and this session recreates the wallet without the
    /// account it covers. The host's record must be cleared before the wallet
    /// is published (dashpay/platform#4302 review):
    /// - a host with the backfill slot but no atomic rounds gets the empty
    ///   record, and a failing callback fails the registration;
    /// - a host WITHOUT the slot cannot clear it, so the registration fails
    ///   with a typed persistence error instead of being acknowledged;
    /// - a host that hands back no record registers normally either way.
    #[test]
    fn a_recreated_wallet_must_clear_coverage_the_ffi_host_handed_back() {
        use crate::event_handler::{
            EventExtensionCallbacks, EventHandlerCallbacks, FFIEventHandler,
        };
        use crate::runtime::runtime;
        use crate::wallet_restore_types::WalletRestoreEntryFFI;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use platform_wallet::changeset::PersistenceErrorKind;
        use platform_wallet::{PlatformWalletError, PlatformWalletManager};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct Host {
            wallet_id: [u8; 32],
            holds_record: bool,
            covered: [DashPayBackfillCoveredContactFFI; 1],
            invalidations: AtomicUsize,
            covering: AtomicUsize,
            fail: AtomicBool,
        }
        unsafe extern "C" fn load_wallets(
            ctx: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
                wallet_id: host.wallet_id,
                has_dashpay_backfill: host.holds_record,
                dashpay_backfill_floor: 100,
                dashpay_backfill_rewound_from: 1_000,
                dashpay_backfill_covered: if host.holds_record {
                    host.covered.as_ptr()
                } else {
                    std::ptr::null()
                },
                dashpay_backfill_covered_count: usize::from(host.holds_record),
                ..Default::default()
            }));
            *count = 1;
            0
        }
        unsafe extern "C" fn free_wallets(
            _: *mut c_void,
            entries: *const WalletRestoreEntryFFI,
            _: usize,
        ) {
            drop(Box::from_raw(entries.cast_mut()));
        }
        unsafe extern "C" fn on_backfill(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _floor: u32,
            _rewound_from: u32,
            _covered: *const DashPayBackfillCoveredContactFFI,
            covered_count: usize,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            if covered_count == 0 {
                host.invalidations.fetch_add(1, Ordering::SeqCst);
            } else {
                host.covering.fetch_add(1, Ordering::SeqCst);
            }
            i32::from(host.fail.load(Ordering::SeqCst))
        }
        unsafe extern "C" fn accounts(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn pools(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountAddressPoolFFI,
            _: usize,
        ) -> i32 {
            0
        }
        // `atomic_accounts`: atomic rounds and both account writers, but no
        // changeset callback, so no cursor reaches the host.
        fn manager_for(
            host: Option<&'static Host>,
            slot: bool,
            atomic_accounts: bool,
        ) -> PlatformWalletManager<FFIPersister> {
            let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: host.map_or(std::ptr::null_mut(), |host| {
                        host as *const Host as *mut c_void
                    }),
                    on_load_wallet_list_fn: host.map(|_| load_wallets as _),
                    on_load_wallet_list_free_fn: host.map(|_| free_wallets as _),
                    on_changeset_begin_fn: atomic_accounts.then_some(noop_begin as _),
                    on_changeset_end_fn: atomic_accounts.then_some(noop_end as _),
                    on_persist_account_registrations_fn: atomic_accounts.then_some(accounts as _),
                    on_persist_account_address_pools_fn: atomic_accounts.then_some(pools as _),
                    ..PersistenceCallbacks::default()
                },
                if atomic_accounts {
                    PersistenceCapabilities::ATOMIC_CHANGESETS
                        .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)
                } else {
                    PersistenceCapabilities::NONE
                },
                PersistenceExtensionCallbacks {
                    wallet_dashpay_backfill: slot.then_some(on_backfill as _),
                    ..Default::default()
                },
            );
            let events = FFIEventHandler::new(
                EventHandlerCallbacks {
                    context: std::ptr::null_mut(),
                    on_wallet_event_fn: None,
                    on_error_fn: None,
                    on_platform_address_sync_completed_fn: None,
                    on_shielded_sync_completed_fn: None,
                    on_shielded_sync_progress_fn: None,
                    on_shielded_tree_progress_fn: None,
                    release_fn: None,
                },
                EventExtensionCallbacks::default(),
            );
            let _runtime_guard = runtime().enter();
            PlatformWalletManager::new(
                Arc::new(
                    dash_sdk::SdkBuilder::new_mock()
                        .with_network(dashcore::Network::Testnet)
                        .build()
                        .expect("mock sdk"),
                ),
                Arc::new(persister),
                Arc::new(events),
            )
        }
        let create = |manager: &PlatformWalletManager<FFIPersister>| {
            runtime().block_on(manager.create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
        };
        let wallet_id = create(&manager_for(None, true, false))
            .expect("the id this seed registers under")
            .wallet_id();
        let host = |holds_record: bool| -> &'static Host {
            Box::leak(Box::new(Host {
                wallet_id,
                holds_record,
                covered: [DashPayBackfillCoveredContactFFI {
                    owner_identity_id: [0xAA; 32],
                    contact_identity_id: [0xBB; 32],
                    account_index: 0,
                    covered_from: 200,
                }],
                invalidations: AtomicUsize::new(0),
                covering: AtomicUsize::new(0),
                fail: AtomicBool::new(false),
            }))
        };

        // The slot, no atomic rounds: the invalidation is delivered, and a
        // host that fails it fails the registration.
        let with_slot = host(true);
        with_slot.fail.store(true, Ordering::SeqCst);
        let manager = manager_for(Some(with_slot), true, false);
        assert!(
            create(&manager).is_err(),
            "an invalidation the host failed must fail the registration"
        );
        with_slot.fail.store(false, Ordering::SeqCst);
        create(&manager).expect("the invalidation lands");
        assert_eq!(with_slot.invalidations.load(Ordering::SeqCst), 2);
        assert_eq!(
            with_slot.covering.load(Ordering::SeqCst),
            0,
            "a host that is not atomic never receives coverage"
        );

        // No slot: the coverage cannot be cleared, so nothing is published.
        let manager = manager_for(Some(host(true)), false, false);
        match create(&manager) {
            Ok(_) => panic!("coverage the host cannot clear must block the registration"),
            Err(PlatformWalletError::PersisterStore(source)) => {
                assert_eq!(source.kind(), Some(PersistenceErrorKind::Fatal));
            }
            Err(other) => panic!("expected a typed store failure, got {other:?}"),
        }
        assert!(runtime().block_on(manager.get_wallet(&wallet_id)).is_none());

        // A host that hands back no record keeps the no-record fallback,
        // with or without the slot.
        for slot in [false, true] {
            let clean = host(false);
            create(&manager_for(Some(clean), slot, false)).expect("nothing to clear");
            assert_eq!(clean.invalidations.load(Ordering::SeqCst), 0);
        }

        // Atomic rounds and both account writers, but no cursor callback:
        // the host cannot keep coverage, so it is cleared like on any other
        // such host and never offered coverage.
        let cursorless = host(true);
        create(&manager_for(Some(cursorless), true, true)).expect("the invalidation lands");
        assert_eq!(cursorless.invalidations.load(Ordering::SeqCst), 1);
        assert_eq!(cursorless.covering.load(Ordering::SeqCst), 0);
    }

    /// Coverage counts as durable on an FFI host only when everything it
    /// rides with can reach the host: atomic rounds, both account writers,
    /// the backfill slot, AND the changeset callback that carries the cursor
    /// the coverage vouches for. `store` withholds every covering record
    /// from a host without that callback, so advertising the record there
    /// let the owning layer treat suppressed coverage as stored
    /// (dashpay/platform#4302 review).
    #[test]
    fn backfill_coverage_needs_a_host_that_stores_its_cursor() {
        use platform_wallet::changeset::persists_backfill_coverage;

        unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
            0
        }
        unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
            0
        }
        unsafe extern "C" fn accounts(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn pools(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountAddressPoolFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn changeset(
            _: *mut c_void,
            _: *const u8,
            _: *const WalletChangeSetFFI,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn backfill(
            _: *mut c_void,
            _: *const u8,
            _: u32,
            _: u32,
            _: *const DashPayBackfillCoveredContactFFI,
            _: usize,
        ) -> i32 {
            0
        }
        let host = |cursor_callback: bool, slot: bool| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    on_changeset_begin_fn: Some(begin),
                    on_changeset_end_fn: Some(end),
                    on_persist_account_registrations_fn: Some(accounts),
                    on_persist_account_address_pools_fn: Some(pools),
                    on_persist_wallet_changeset_fn: cursor_callback.then_some(changeset as _),
                    ..PersistenceCallbacks::default()
                },
                PersistenceCapabilities::ATOMIC_CHANGESETS
                    .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS),
                PersistenceExtensionCallbacks {
                    wallet_dashpay_backfill: slot.then_some(backfill as _),
                    ..Default::default()
                },
            )
        };
        assert!(
            !persists_backfill_coverage(&host(false, true)),
            "an atomic, account-capable host with the slot but no cursor callback"
        );
        assert!(!persists_backfill_coverage(&host(true, false)));
        assert!(persists_backfill_coverage(&host(true, true)));
    }

    /// An atomic FFI host keeps outbound-account markers on disk only when it
    /// also wires both account writers: `ACCOUNT_ADDRESS_POOLS` is derived
    /// from them, and a host without them would acknowledge an account it
    /// never stored beside a marker naming it (dashpay/platform#4302 review).
    #[test]
    fn outbound_markers_need_an_atomic_host_with_account_writers() {
        use platform_wallet::changeset::persists_outbound_account_markers;

        unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
            0
        }
        unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
            0
        }
        unsafe extern "C" fn accounts(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn pools(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountAddressPoolFFI,
            _: usize,
        ) -> i32 {
            0
        }
        let declared = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS);
        let host = |registrations: bool, address_pools: bool| {
            FFIPersister::new_with_persistence_capabilities(
                PersistenceCallbacks {
                    on_changeset_begin_fn: Some(begin),
                    on_changeset_end_fn: Some(end),
                    on_persist_account_registrations_fn: registrations.then_some(accounts as _),
                    on_persist_account_address_pools_fn: address_pools.then_some(pools as _),
                    ..PersistenceCallbacks::default()
                },
                declared,
            )
        };
        assert!(!persists_outbound_account_markers(&host(false, false)));
        assert!(!persists_outbound_account_markers(&host(true, false)));
        assert!(!persists_outbound_account_markers(&host(false, true)));
        assert!(persists_outbound_account_markers(&host(true, true)));
    }

    /// Why the outbound-account marker may ride an account's round only on
    /// an atomic host: without begin/end brackets `FFIPersister` cannot claim
    /// `ATOMIC_CHANGESETS` even when the host declares it, and it carries on
    /// to the contacts callback after the account callback failed. A marker
    /// in that round would land beside the account the host still holds, so
    /// `register_external_contact_account` leaves it out of rounds on such a
    /// host (dashpay/platform#4302 review).
    #[test]
    fn a_non_atomic_host_keeps_contact_rows_after_rejecting_the_account() {
        use key_wallet::account::AccountType;
        use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
        use key_wallet::mnemonic::Mnemonic;
        use platform_wallet::changeset::{
            AccountRegistrationEntry, ContactChangeSet, SentContactRequestKey,
        };
        use platform_wallet::wallet::identity::{ContactRequest, EstablishedContact};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct Host {
            marked_rows: AtomicUsize,
        }
        unsafe extern "C" fn reject_accounts(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            _: usize,
        ) -> i32 {
            1
        }
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn keep_contacts(
            ctx: *mut c_void,
            _: *const u8,
            upserts: *const ContactRequestFFI,
            count: usize,
            _: *const ContactRequestRemovalFFI,
            _: usize,
            _: *const ContactRequestRemovalFFI,
            _: usize,
            _: *const ContactIgnoredSenderFFI,
            _: usize,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            for row in std::slice::from_raw_parts(upserts, count) {
                if row.has_external_account_reference {
                    host.marked_rows.fetch_add(1, Ordering::SeqCst);
                }
            }
            0
        }

        let host = Host::default();
        let persister = FFIPersister::new_with_persistence_capabilities(
            PersistenceCallbacks {
                context: &host as *const Host as *mut c_void,
                on_persist_account_registrations_fn: Some(reject_accounts),
                on_persist_contacts_fn: Some(keep_contacts),
                ..PersistenceCallbacks::default()
            },
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert!(
            !persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ATOMIC_CHANGESETS),
            "a declaration without begin/end brackets is not an atomic round"
        );

        let seed = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector")
        .to_seed("");
        let master =
            ExtendedPrivKey::new_master(dashcore::Network::Testnet, &*seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let mut established = EstablishedContact::new(
            contact,
            ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0),
            ContactRequest::new(contact, owner, 0, 0, 8, vec![0u8; 96], 100, 0),
        );
        established.external_account_reference = Some(8);
        let mut contacts = ContactChangeSet::default();
        contacts.established.insert(
            SentContactRequestKey {
                owner_id: owner,
                recipient_id: contact,
            },
            established,
        );
        let round = PlatformWalletChangeSet {
            account_registrations: vec![AccountRegistrationEntry {
                account_type: AccountType::DashpayExternalAccount {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner.to_buffer(),
                    friend_identity_id: contact.to_buffer(),
                },
                account_xpub: xpub,
            }],
            contacts: Some(contacts),
            ..PlatformWalletChangeSet::default()
        };
        assert!(persister.store([7u8; 32], round).is_err());
        assert!(
            host.marked_rows.load(Ordering::SeqCst) > 0,
            "the contact rows still reached the host after the account was rejected"
        );
    }

    /// A rebuilt outbound account reaches the host as one round: its row,
    /// then the reset of its stored pool, then the new pool. The reset names
    /// the account and carries no xpub. A host without the slot is not asked
    /// and stores the rest of the round, as before the slot existed, and
    /// neither is a host that does not attest atomic rounds, which could not
    /// take the deletion back; a host whose reset fails fails the round.
    #[test]
    fn should_reset_an_account_pool_between_its_registration_and_its_pool_snapshot() {
        use key_wallet::account::AccountType;
        use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
        use key_wallet::managed_account::address_pool::AddressPoolType;
        use key_wallet::mnemonic::Mnemonic;
        use platform_wallet::changeset::{AccountAddressPoolEntry, AccountRegistrationEntry};

        #[derive(Default)]
        struct Host {
            calls: Mutex<Vec<String>>,
            ended_with_success: Mutex<Vec<bool>>,
            fail_reset: bool,
        }
        unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
            (*(ctx as *const Host))
                .ended_with_success
                .lock()
                .push(success);
            0
        }
        unsafe extern "C" fn registrations(
            ctx: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            count: usize,
        ) -> i32 {
            (*(ctx as *const Host))
                .calls
                .lock()
                .push(format!("registrations {count}"));
            0
        }
        unsafe extern "C" fn pools(
            ctx: *mut c_void,
            _: *const u8,
            _: *const AccountAddressPoolFFI,
            count: usize,
        ) -> i32 {
            (*(ctx as *const Host))
                .calls
                .lock()
                .push(format!("pools {count}"));
            0
        }
        unsafe extern "C" fn reset(
            ctx: *mut c_void,
            _: *const u8,
            specs: *const AccountSpecFFI,
            count: usize,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            for spec in slice::from_raw_parts(specs, count) {
                host.calls.lock().push(format!(
                    "reset type {} user {:02x} friend {:02x} xpub {}",
                    spec.type_tag,
                    spec.user_identity_id[0],
                    spec.friend_identity_id[0],
                    if spec.account_xpub_bytes.is_null() && spec.account_xpub_bytes_len == 0 {
                        "none"
                    } else {
                        "some"
                    },
                ));
            }
            i32::from(host.fail_reset)
        }

        let account_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [0x0A; 32],
            friend_identity_id: [0x0B; 32],
        };
        let seed = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector")
        .to_seed("");
        let master =
            ExtendedPrivKey::new_master(dashcore::Network::Testnet, &*seed).expect("master");
        let round = PlatformWalletChangeSet {
            account_registrations: vec![AccountRegistrationEntry {
                account_type,
                account_xpub: ExtendedPubKey::from_priv(&master),
            }],
            account_address_pools: vec![AccountAddressPoolEntry {
                account_type,
                pool_type: AddressPoolType::Absent,
                addresses: Vec::new(),
            }],
            account_pool_resets: vec![account_type],
            ..PlatformWalletChangeSet::default()
        };
        let persister = |host: &Host, slot: bool, capabilities: PersistenceCapabilities| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: host as *const Host as *mut c_void,
                    on_changeset_begin_fn: Some(noop_begin),
                    on_changeset_end_fn: Some(end),
                    on_persist_account_registrations_fn: Some(registrations),
                    on_persist_account_address_pools_fn: Some(pools),
                    ..PersistenceCallbacks::default()
                },
                capabilities,
                PersistenceExtensionCallbacks {
                    reset_account_address_pools: slot.then_some(reset as _),
                    ..Default::default()
                },
            )
        };

        let atomic = PersistenceCapabilities::ATOMIC_CHANGESETS;
        let host = Host::default();
        persister(&host, true, atomic)
            .store([42; 32], round.clone())
            .expect("a rebuild round stores");
        assert_eq!(
            *host.calls.lock(),
            vec![
                "registrations 1".to_owned(),
                format!(
                    "reset type {} user 0a friend 0b xpub none",
                    AccountTypeTagFFI::DashpayExternalAccount as u8
                ),
                "pools 1".to_owned(),
            ]
        );
        assert_eq!(*host.ended_with_success.lock(), vec![true]);

        let host = Host::default();
        persister(&host, false, atomic)
            .store([42; 32], round.clone())
            .expect("a host without the slot stores the rest of the round");
        assert_eq!(*host.calls.lock(), vec!["registrations 1", "pools 1"]);
        assert_eq!(*host.ended_with_success.lock(), vec![true]);

        let host = Host::default();
        persister(&host, true, PersistenceCapabilities::NONE)
            .store([42; 32], round.clone())
            .expect("a host without atomic rounds stores the rest of the round");
        assert_eq!(
            *host.calls.lock(),
            vec!["registrations 1", "pools 1"],
            "a host that could not roll the deletion back is not asked to reset"
        );

        let host = Host {
            fail_reset: true,
            ..Host::default()
        };
        assert!(
            persister(&host, true, atomic)
                .store([42; 32], round)
                .is_err(),
            "a reset the host could not apply fails the round"
        );
        assert_eq!(*host.ended_with_success.lock(), vec![false]);
    }

    /// The restore side of dashpay/platform#4302: a wallet-restore entry
    /// carrying the record decodes into the start state's
    /// `dashpay_backfill` in canonical form, and an entry without it — the
    /// zero-init default every pre-record host produces — decodes as the
    /// empty record, so the rescan sweep rewinds once as it always did.
    #[test]
    fn wallet_restore_decodes_the_dashpay_backfill_record() {
        use platform_wallet::changeset::DashPayBackfillRecord;

        let none = WalletRestoreEntryFFI::default();
        assert!(!none.has_dashpay_backfill);
        assert!(super::decode_dashpay_backfill(&none).is_empty());

        // The flag alone, with a null cover set: a record that covers no
        // one, never a torn read.
        let bare = WalletRestoreEntryFFI {
            has_dashpay_backfill: true,
            dashpay_backfill_floor: 10,
            dashpay_backfill_rewound_from: 20,
            ..Default::default()
        };
        let decoded = super::decode_dashpay_backfill(&bare);
        assert!(decoded.is_empty());
        assert_eq!((decoded.floor, decoded.rewound_from), (10, 20));

        // Out of order and duplicated, as a host might hand it back: the
        // decoded record is sorted with one entry per account, the highest
        // height of a duplicate kept.
        let covered = [
            DashPayBackfillCoveredContactFFI {
                owner_identity_id: [9u8; 32],
                contact_identity_id: [2u8; 32],
                account_index: 0,
                covered_from: 2_300_000,
            },
            DashPayBackfillCoveredContactFFI {
                owner_identity_id: [1u8; 32],
                contact_identity_id: [3u8; 32],
                account_index: 0,
                covered_from: 2_167_092,
            },
            DashPayBackfillCoveredContactFFI {
                owner_identity_id: [9u8; 32],
                contact_identity_id: [2u8; 32],
                account_index: 0,
                covered_from: 2_999_999,
            },
        ];
        let entry = WalletRestoreEntryFFI {
            has_dashpay_backfill: true,
            dashpay_backfill_floor: 2_167_092,
            dashpay_backfill_rewound_from: 2_537_092,
            dashpay_backfill_covered: covered.as_ptr(),
            dashpay_backfill_covered_count: covered.len(),
            ..Default::default()
        };
        let decoded = super::decode_dashpay_backfill(&entry);
        let mut expected = DashPayBackfillRecord::default();
        expected.record_pass(
            2_537_092,
            Some(2_167_092),
            [
                (
                    dpp::prelude::Identifier::from([1u8; 32]),
                    dpp::prelude::Identifier::from([3u8; 32]),
                    0,
                    2_167_092,
                ),
                (
                    dpp::prelude::Identifier::from([9u8; 32]),
                    dpp::prelude::Identifier::from([2u8; 32]),
                    0,
                    2_999_999,
                ),
            ],
        );
        assert_eq!(decoded, expected);
        assert_eq!(
            decoded.covered_from(
                &dpp::prelude::Identifier::from([9u8; 32]),
                &dpp::prelude::Identifier::from([2u8; 32]),
                0
            ),
            Some(2_999_999),
            "a duplicated account keeps its highest height, so the record fails closed"
        );
    }

    /// The numeric chainlock height reaches the host through its own
    /// size-negotiated extension slot: a chainlock-advancing round fires it
    /// after the changeset callback with the height a non-Rust host cannot
    /// read out of the bincode blob, a round with no chainlock never fires
    /// it, and a host without the slot still succeeds — it just never
    /// learns the finality boundary and must hold its sweep tombstones.
    #[test]
    fn store_delivers_the_chainlock_height_through_the_extension_slot() {
        use platform_wallet::changeset::CoreChangeSet;

        #[derive(Default)]
        struct Sink {
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe extern "C" fn record_changeset(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events.lock().unwrap().push("changeset".into());
            0
        }
        unsafe extern "C" fn record_chain_lock_height(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            chain_lock_height: u32,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events
                .lock()
                .unwrap()
                .push(format!("chain_lock_height={chain_lock_height}"));
            0
        }
        fn chain_lock_at(height: u32) -> dashcore::ephemerealdata::chain_lock::ChainLock {
            use dashcore::bls_sig_utils::BLSSignature;
            use dashcore::BlockHash;
            dashcore::ephemerealdata::chain_lock::ChainLock {
                block_height: height,
                block_hash: BlockHash::from_byte_array([0xCC; 32]),
                signature: BLSSignature::from([0u8; 96]),
            }
        }

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_all_extension_callbacks(
            callbacks,
            PersistenceCapabilities::NONE,
            None,
            None,
            Some(record_chain_lock_height),
        );
        // A round with no chainlock: the slot stays silent.
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        synced_height: Some(10),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("chainlock-less round must succeed");
        // A chainlock-advancing round: the numeric height crosses, after
        // the changeset callback.
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        last_applied_chain_lock: Some(chain_lock_at(4_242)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("chainlock round must succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec![
                "changeset".to_string(),
                "changeset".to_string(),
                "chain_lock_height=4242".to_string(),
            ],
        );
        drop(persister);

        // Host without the slot: the same round still succeeds.
        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::NONE,
        );
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        last_applied_chain_lock: Some(chain_lock_at(4_242)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("slotless-host chainlock round must still succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset".to_string()]
        );
        drop(persister);
    }

    /// The credit verdicts reach the host through their own
    /// size-negotiated slot, BEFORE the changeset callback of the same
    /// round (the persister needs them while it materialises the round's
    /// UTXO rows), with outpoint, class and height intact; a round with no
    /// verdict never fires the slot; and a host without the slot still
    /// succeeds — it just materialises the row unspent, as every host did
    /// before the slot existed.
    #[test]
    fn store_delivers_credit_verdicts_through_the_extension_slot_before_the_changeset() {
        use platform_wallet::changeset::changeset::UtxoCreditVerdict;
        use platform_wallet::changeset::CoreChangeSet;

        #[derive(Default)]
        struct Sink {
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe extern "C" fn record_changeset(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events.lock().unwrap().push("changeset".into());
            0
        }
        unsafe extern "C" fn record_verdicts(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            verdicts: *const UtxoCreditVerdictFFI,
            verdicts_count: usize,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            let mut events = sink.events.lock().unwrap();
            for verdict in slice::from_raw_parts(verdicts, verdicts_count) {
                events.push(format!(
                    "verdict txid={:02x} vout={} class={} height={}",
                    verdict.outpoint.txid[0],
                    verdict.outpoint.vout,
                    verdict.verdict,
                    verdict.spent_at_height
                ));
            }
            0
        }
        fn outpoint(byte: u8, vout: u32) -> dashcore::OutPoint {
            dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([byte; 32]),
                vout,
            }
        }
        fn verdict_round() -> PlatformWalletChangeSet {
            let mut core = CoreChangeSet::default();
            core.utxo_credit_verdicts.insert(
                outpoint(0xAB, 1),
                UtxoCreditVerdict::ObservedSpent { height: 2_402_896 },
            );
            core.utxo_credit_verdicts
                .insert(outpoint(0xCD, 0), UtxoCreditVerdict::Doomed);
            core.utxo_credit_verdicts
                .insert(outpoint(0xEF, 2), UtxoCreditVerdict::Uncredited);
            PlatformWalletChangeSet {
                core: Some(core),
                ..Default::default()
            }
        }

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            PersistenceCapabilities::NONE,
            PersistenceExtensionCallbacks {
                wallet_changeset_utxo_verdicts: Some(record_verdicts),
                ..Default::default()
            },
        );
        // A round with no verdict: the slot stays silent.
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        synced_height: Some(10),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("verdict-less round must succeed");
        // A round carrying verdicts: they cross first, in outpoint order.
        persister
            .store([1u8; 32], verdict_round())
            .expect("verdict round must succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec![
                "changeset".to_string(),
                "verdict txid=ab vout=1 class=1 height=2402896".to_string(),
                "verdict txid=cd vout=0 class=2 height=0".to_string(),
                "verdict txid=ef vout=2 class=3 height=0".to_string(),
                "changeset".to_string(),
            ],
        );
        drop(persister);

        // Host without the slot: the same round still succeeds.
        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::NONE,
        );
        persister
            .store([1u8; 32], verdict_round())
            .expect("slotless-host verdict round must still succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset".to_string()]
        );
        drop(persister);
    }

    /// Per-wallet accounting crosses right after the round's changeset, one
    /// row per record that carries details. A detail-less record (an asset
    /// lock's funding record rebuilt at load and re-emitted when a chain
    /// lock promotes it) crosses as NO row, so the host keeps what it stored
    /// instead of overwriting it with the placeholder 0. So does a record that
    /// lacks an input of the wallet, whose amount is wrong. A host without the
    /// slot still succeeds.
    #[test]
    fn store_delivers_transaction_accounting_after_the_changeset_skipping_detailless_records() {
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::managed_account::transaction_record::{
            OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::TransactionType;
        use platform_wallet::changeset::CoreChangeSet;
        use platform_wallet::test_support::core_fixtures::{
            block, foreign_address, outside, pay, spend_of,
        };

        #[derive(Default)]
        struct Sink {
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe extern "C" fn record_changeset(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _changeset: *const WalletChangeSetFFI,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            sink.events.lock().unwrap().push("changeset".into());
            0
        }
        unsafe extern "C" fn record_accounting_rows(
            ctx: *mut c_void,
            wallet_id: *const u8,
            rows: *const TransactionAccountingFFI,
            rows_count: usize,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            let wallet = *wallet_id;
            let mut events = sink.events.lock().unwrap();
            for row in slice::from_raw_parts(rows, rows_count) {
                events.push(format!(
                    "accounting wallet={wallet:02x} txid={} net={} direction={} has_fee={}",
                    hex::encode(row.txid),
                    row.net_amount,
                    row.direction,
                    row.has_fee
                ));
            }
            0
        }
        let bip44 = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let received_tx = spend_of(&[outside(1)], vec![pay(5_000, &foreign_address(2))]);
        let received = TransactionRecord::new(
            received_tx.clone(),
            bip44,
            block(10),
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            vec![OutputDetail {
                index: 0,
                role: OutputRole::Received,
                address: Some(foreign_address(2)),
                value: 5_000,
            }],
            5_000,
        );
        let restored_lock = TransactionRecord::new(
            spend_of(&[outside(3)], vec![pay(9_000, &foreign_address(4))]),
            bip44,
            block(11),
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            Vec::new(),
            0,
        );
        let mut lacking_input = received.clone();
        lacking_input.transaction = spend_of(&[outside(5)], vec![pay(5_000, &foreign_address(2))]);
        lacking_input.txid = lacking_input.transaction.txid();
        let round = || PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                records: vec![
                    received.clone(),
                    restored_lock.clone(),
                    lacking_input.clone(),
                ],
                records_lacking_inputs: [lacking_input.txid].into(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            PersistenceCapabilities::NONE,
            PersistenceExtensionCallbacks {
                persist_transaction_accounting: Some(record_accounting_rows),
                ..Default::default()
            },
        );
        persister
            .store([0xAA; 32], round())
            .expect("accounting round must succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec![
                "changeset".to_string(),
                format!(
                    "accounting wallet=aa txid={} net=5000 direction=0 has_fee=false",
                    hex::encode(received_tx.txid().as_byte_array())
                ),
            ],
        );
        drop(persister);

        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            on_persist_wallet_changeset_fn: Some(record_changeset),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::NONE,
        );
        persister
            .store([0xAA; 32], round())
            .expect("slotless-host round must still succeed");
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset".to_string()]
        );
    }

    /// The load-time backfill reads the host's unaccounted transactions
    /// through the load/free pair (an undecodable body is skipped, not
    /// fatal) until the host reports the wallet backfilled. It then writes
    /// the rows and the completion marker as ONE round: begin, rows, marker,
    /// end. A failing row write rolls the round back with no marker, so the
    /// backfill runs again. Without every slot nothing is read.
    #[test]
    fn should_backfill_accounting_through_the_extension_in_one_round() {
        use key_wallet::managed_account::transaction_record::TransactionDirection;
        use platform_wallet::test_support::core_fixtures::{
            foreign_address, outside, pay, spend_of,
        };

        struct Host {
            backfilled: bool,
            rows: Vec<CoreHistoryTransactionFFI>,
            /// Reported instead of `rows.len()`, with a null array when
            /// `rows` is empty.
            claimed_count: Option<usize>,
            fail_rows: bool,
            loads: std::sync::Mutex<usize>,
            frees: std::sync::Mutex<usize>,
            events: std::sync::Mutex<Vec<String>>,
        }
        unsafe fn host<'a>(ctx: *mut c_void) -> &'a Host {
            &*(ctx as *const Host)
        }
        unsafe extern "C" fn load(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            out_backfilled: *mut bool,
            out_rows: *mut *const CoreHistoryTransactionFFI,
            out_count: *mut usize,
        ) -> i32 {
            let host = host(ctx);
            *host.loads.lock().unwrap() += 1;
            *out_backfilled = host.backfilled;
            if !host.backfilled {
                *out_rows = if host.rows.is_empty() {
                    std::ptr::null()
                } else {
                    host.rows.as_ptr()
                };
                *out_count = host.claimed_count.unwrap_or(host.rows.len());
            }
            0
        }
        unsafe extern "C" fn free(
            ctx: *mut c_void,
            _rows: *const CoreHistoryTransactionFFI,
            _count: usize,
        ) {
            *host(ctx).frees.lock().unwrap() += 1;
        }
        unsafe extern "C" fn persist(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            rows: *const TransactionAccountingFFI,
            rows_count: usize,
        ) -> i32 {
            let host = host(ctx);
            for row in slice::from_raw_parts(rows, rows_count) {
                host.events.lock().unwrap().push(format!(
                    "row net={} direction={} fee={}",
                    row.net_amount, row.direction, row.fee
                ));
            }
            i32::from(host.fail_rows)
        }
        unsafe extern "C" fn accounted(ctx: *mut c_void, _wallet_id: *const u8) -> i32 {
            host(ctx).events.lock().unwrap().push("accounted".into());
            0
        }
        unsafe extern "C" fn begin(ctx: *mut c_void, _wallet_id: *const u8) -> i32 {
            host(ctx).events.lock().unwrap().push("begin".into());
            0
        }
        unsafe extern "C" fn end(ctx: *mut c_void, _wallet_id: *const u8, success: bool) -> i32 {
            host(ctx)
                .events
                .lock()
                .unwrap()
                .push(format!("end success={success}"));
            0
        }

        let first = spend_of(&[outside(1)], vec![pay(5_000, &foreign_address(2))]);
        let second = spend_of(&[outside(3)], vec![pay(7_000, &foreign_address(4))]);
        let bodies = [
            dashcore::consensus::encode::serialize(&first),
            vec![0xFF],
            dashcore::consensus::encode::serialize(&second),
        ];
        let make_host = |backfilled: bool, fail_rows: bool| Host {
            backfilled,
            rows: bodies
                .iter()
                .map(|body| CoreHistoryTransactionFFI {
                    tx_bytes: body.as_ptr(),
                    tx_bytes_len: body.len(),
                })
                .collect(),
            claimed_count: None,
            fail_rows,
            loads: std::sync::Mutex::new(0),
            frees: std::sync::Mutex::new(0),
            events: std::sync::Mutex::new(Vec::new()),
        };
        let extensions = PersistenceExtensionCallbacks {
            persist_transaction_accounting: Some(persist),
            load_core_history_for_accounting: Some(load),
            load_core_history_for_accounting_free: Some(free),
            persist_core_history_accounted: Some(accounted),
            ..Default::default()
        };
        let persister_for = |host: &Host, extensions: PersistenceExtensionCallbacks| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: host as *const Host as *mut c_void,
                    on_changeset_begin_fn: Some(begin),
                    on_changeset_end_fn: Some(end),
                    ..PersistenceCallbacks::default()
                },
                PersistenceCapabilities::NONE,
                extensions,
            )
        };
        let row = WalletAccounting {
            txid: first.txid(),
            net_amount: -5_000,
            direction: TransactionDirection::Outgoing,
            fee: Some(250),
        };

        // Not yet backfilled: the decodable bodies come back, the
        // undecodable one is counted (it keeps the backfill open), and the
        // loan is returned.
        let host = make_host(false, false);
        let persister = persister_for(&host, extensions);
        let unaccounted = persister
            .load_core_history_for_accounting([1; 32])
            .expect("history read must succeed")
            .expect("not backfilled yet");
        assert_eq!(
            unaccounted
                .transactions
                .iter()
                .map(|tx| tx.txid())
                .collect::<Vec<_>>(),
            vec![first.txid(), second.txid()]
        );
        assert_eq!(unaccounted.undecodable, 1);
        assert_eq!(*host.frees.lock().unwrap(), 1);

        // Rows and marker commit in one round.
        persister
            .store_history_accounting([1; 32], &[row], true)
            .expect("backfill round must succeed");
        assert_eq!(
            *host.events.lock().unwrap(),
            vec![
                "begin",
                "row net=-5000 direction=1 fee=250",
                "accounted",
                "end success=true"
            ]
        );
        drop(persister);

        // Nothing to write still records completion.
        let host = make_host(false, false);
        persister_for(&host, extensions)
            .store_history_accounting([1; 32], &[], true)
            .expect("empty backfill round must succeed");
        assert_eq!(
            *host.events.lock().unwrap(),
            vec!["begin", "accounted", "end success=true"]
        );

        // An incomplete backfill writes its rows but no marker, so it stays
        // open for the next load.
        let host = make_host(false, false);
        persister_for(&host, extensions)
            .store_history_accounting([1; 32], &[row], false)
            .expect("incomplete backfill round must succeed");
        assert_eq!(
            *host.events.lock().unwrap(),
            vec![
                "begin",
                "row net=-5000 direction=1 fee=250",
                "end success=true"
            ]
        );

        // A failing row write rolls back, with no marker.
        let host = make_host(false, true);
        assert!(persister_for(&host, extensions)
            .store_history_accounting([1; 32], &[row], true)
            .is_err());
        assert_eq!(
            *host.events.lock().unwrap(),
            vec![
                "begin",
                "row net=-5000 direction=1 fee=250",
                "end success=false"
            ]
        );

        // Backfilled: nothing to do.
        let host = make_host(true, false);
        assert_eq!(
            persister_for(&host, extensions)
                .load_core_history_for_accounting([1; 32])
                .expect("history read must succeed"),
            None
        );

        // Without the completion slot the host is never read.
        let host = make_host(false, false);
        let without_marker = PersistenceExtensionCallbacks {
            persist_core_history_accounted: None,
            ..extensions
        };
        assert_eq!(
            persister_for(&host, without_marker)
                .load_core_history_for_accounting([1; 32])
                .expect("a host that cannot complete a backfill is not read"),
            None
        );
        assert_eq!(*host.loads.lock().unwrap(), 0);

        // A count with no array is a broken answer, not an empty history:
        // reading it as empty would let the round record completion.
        let mut host = make_host(false, false);
        host.rows.clear();
        host.claimed_count = Some(3);
        assert!(persister_for(&host, extensions)
            .load_core_history_for_accounting([1; 32])
            .is_err());
        assert_eq!(*host.frees.lock().unwrap(), 1, "the loan is still returned");

        // A count too large for any array is a broken answer: it is neither
        // sliced nor preallocated for, and the loan is still returned.
        let mut host = make_host(false, false);
        host.claimed_count = Some(usize::MAX);
        assert!(persister_for(&host, extensions)
            .load_core_history_for_accounting([1; 32])
            .is_err());
        assert_eq!(*host.frees.lock().unwrap(), 1, "the loan is still returned");

        // Without the begin/end pair the rows and the marker could not commit
        // as one unit: the host is never read, and a store writes nothing.
        let host = make_host(false, false);
        let unbracketed = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: &host as *const Host as *mut c_void,
                on_changeset_begin_fn: Some(begin),
                ..PersistenceCallbacks::default()
            },
            PersistenceCapabilities::NONE,
            extensions,
        );
        assert_eq!(
            unbracketed
                .load_core_history_for_accounting([1; 32])
                .expect("a host without the round pair is not read"),
            None
        );
        assert_eq!(*host.loads.lock().unwrap(), 0);
        assert!(unbracketed
            .store_history_accounting([1; 32], &[row], true)
            .is_err());
        assert!(host.events.lock().unwrap().is_empty());
    }

    /// The accounting backfill's funding read uses a stored body in any
    /// context, InstantSend included, and reports a host failure or an
    /// unusable body as an error rather than a miss. `get_core_tx_record`
    /// keeps its policy: all three read as a miss there.
    #[test]
    fn should_read_a_funding_body_strictly_for_the_accounting_backfill() {
        use platform_wallet::test_support::core_fixtures::{
            foreign_address, outside, pay, spend_of,
        };

        struct Host {
            rc: i32,
            found: bool,
            context_kind: u8,
            body: Vec<u8>,
            frees: std::sync::Mutex<usize>,
        }
        unsafe extern "C" fn get(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            _txid: *const u8,
            out_context_kind: *mut u8,
            _out_block_height: *mut u32,
            _out_block_hash: *mut u8,
            _out_block_timestamp: *mut u32,
            out_tx_bytes: *mut *const u8,
            out_tx_bytes_len: *mut usize,
            out_found: *mut bool,
        ) -> i32 {
            let host = &*(ctx as *const Host);
            *out_context_kind = host.context_kind;
            *out_found = host.found;
            if !host.body.is_empty() {
                *out_tx_bytes = host.body.as_ptr();
                *out_tx_bytes_len = host.body.len();
            }
            host.rc
        }
        unsafe extern "C" fn free(ctx: *mut c_void, _bytes: *const u8, _len: usize) {
            *(&*(ctx as *const Host)).frees.lock().unwrap() += 1;
        }

        let funding = spend_of(&[outside(1)], vec![pay(5_000, &foreign_address(2))]);
        let body = dashcore::consensus::encode::serialize(&funding);
        let read = |rc: i32, found: bool, context_kind: u8, body: Vec<u8>| {
            let host = Host {
                rc,
                found,
                context_kind,
                body,
                frees: std::sync::Mutex::new(0),
            };
            let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: &host as *const Host as *mut c_void,
                    on_get_core_tx_record_fn: Some(get),
                    on_get_core_tx_record_free_fn: Some(free),
                    ..PersistenceCallbacks::default()
                },
                PersistenceCapabilities::NONE,
                PersistenceExtensionCallbacks::default(),
            );
            let strict = persister.get_core_transaction([1; 32], &funding.txid());
            let record = persister
                .get_core_tx_record([1; 32], &funding.txid())
                .expect("the record read keeps reading failures as a miss")
                .map(|record| record.transaction);
            let frees = *host.frees.lock().unwrap();
            drop(persister);
            (strict, record, frees)
        };

        // An InstantSend hit: the body is real, only the IS lock is missing.
        let (strict, record, frees) = read(0, true, 1, body.clone());
        assert_eq!(strict.expect("an IS hit is a hit"), Some(funding.clone()));
        assert_eq!(record, None, "the proof-facing read still skips IS");
        assert_eq!(frees, 2, "each read hands the buffer back");

        let (strict, record, _) = read(0, true, TX_CONTEXT_RAW_IN_BLOCK as u8, body.clone());
        assert_eq!(strict.unwrap(), Some(funding.clone()));
        assert_eq!(record, Some(funding.clone()));

        let (strict, record, _) = read(0, false, 0, Vec::new());
        assert_eq!(strict.unwrap(), None, "not stored is the only miss");
        assert_eq!(record, None);

        let (strict, record, _) = read(7, false, 0, Vec::new());
        assert!(strict.is_err(), "a failing host is not a miss");
        assert_eq!(record, None);

        let (strict, record, _) = read(0, true, 0, vec![0xFF]);
        assert!(strict.is_err(), "an undecodable stored body is not a miss");
        assert_eq!(record, None);

        let (strict, record, _) = read(0, true, 0, Vec::new());
        assert!(strict.is_err(), "a hit without a body is not a miss");
        assert_eq!(record, None);
    }

    #[test]
    fn should_roundtrip_drain_operation_ids_including_consumed_tombstones() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        unsafe extern "C" fn load_id(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
        ) -> i32 {
            let id = *(context as *const Option<[u8; 16]>);
            *found = id.is_some();
            if let Some(id) = id {
                std::ptr::copy_nonoverlapping(id.as_ptr(), output, 16);
            }
            0
        }
        for (operation_id, status) in [
            (Some([0xA5; 16]), platform_wallet::AssetLockStatus::Built),
            (
                Some([0xA5; 16]),
                platform_wallet::AssetLockStatus::Broadcast,
            ),
            (None, platform_wallet::AssetLockStatus::Consumed),
            (Some([0xA5; 16]), platform_wallet::AssetLockStatus::Consumed),
            (
                Some([0xA5; 16]),
                platform_wallet::AssetLockStatus::DrainCompleted,
            ),
        ] {
            let entry = platform_wallet::changeset::AssetLockEntry {
                out_point: dashcore::OutPoint {
                    txid: dashcore::Txid::from_byte_array([3; 32]),
                    vout: 0,
                },
                transaction: dashcore::Transaction {
                    version: 3,
                    lock_time: 0,
                    input: vec![],
                    output: vec![],
                    special_transaction_payload: None,
                },
                account_index: 7,
                funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                identity_index: 0,
                amount_duffs: 1000,
                status: status.clone(),
                proof: (status == platform_wallet::AssetLockStatus::DrainCompleted)
                    .then(Default::default),
                operation_id,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: operation_id.map(|_| 55_972_000),
                platform_address_recipients: None,
            };
            let (entries, _storage) = build_asset_lock_entries(&[&entry]);
            let wallet = WalletRestoreEntryFFI {
                tracked_asset_locks: entries.as_ptr(),
                tracked_asset_locks_count: entries.len(),
                ..Default::default()
            };
            let mut restored = build_unused_asset_locks(&wallet).expect("valid persisted lock");
            assert_eq!(
                restored[&7][&entry.out_point].operation_id, None,
                "legacy ABI has no UUID field"
            );
            load_asset_lock_operation_ids(
                load_id,
                (&operation_id as *const Option<[u8; 16]>).cast_mut().cast(),
                &[42; 32],
                &mut restored,
            )
            .expect("valid UUID sidecar");
            assert_eq!(restored[&7][&entry.out_point].operation_id, operation_id);
            assert_eq!(
                restored[&7][&entry.out_point].minimum_recipient_credits,
                entry.minimum_recipient_credits
            );
            assert_eq!(restored[&7][&entry.out_point].proof, entry.proof);
            assert_eq!(restored[&7][&entry.out_point].status, status);
            let duplicated = [entries[0], entries[0]];
            let bad_wallet = WalletRestoreEntryFFI {
                tracked_asset_locks: duplicated.as_ptr(),
                tracked_asset_locks_count: 2,
                ..Default::default()
            };
            assert!(
                build_unused_asset_locks(&bad_wallet).is_err(),
                "duplicate outpoints cannot overwrite correlation"
            );
            if operation_id.is_some() {
                let changeset = PlatformWalletChangeSet {
                    asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                        asset_locks: [(entry.out_point, entry.clone())].into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let callbacks = || PersistenceCallbacks {
                    on_changeset_begin_fn: Some(noop_begin),
                    on_changeset_end_fn: Some(noop_end),
                    on_persist_asset_locks_fn: Some(noop_asset_locks),
                    ..Default::default()
                };
                let legacy = FFIPersister::new(callbacks());
                assert!(
                    legacy.store([42; 32], changeset.clone()).is_err(),
                    "a legacy host cannot silently discard a drain UUID"
                );
                unsafe extern "C" fn persist_id(
                    context: *mut c_void,
                    wallet: *const u8,
                    _: *const u8,
                    id: *const u8,
                ) -> i32 {
                    assert_eq!(slice::from_raw_parts(wallet, 32), &[42; 32]);
                    assert_eq!(slice::from_raw_parts(id, 16), &[0xA5; 16]);
                    *(context as *mut bool) = true;
                    0
                }
                let mut called = false;
                let writer = FFIPersister::new_with_persistence_capabilities_and_extensions(
                    PersistenceCallbacks {
                        context: std::ptr::addr_of_mut!(called).cast(),
                        ..callbacks()
                    },
                    PersistenceCapabilities::NONE,
                    PersistenceExtensionCallbacks {
                        persist_asset_lock_operation_id: Some(persist_id),
                        ..Default::default()
                    },
                );
                writer
                    .store([42; 32], changeset)
                    .expect("UUID sidecar persisted with the base row");
                assert!(called);
            }
        }
    }

    /// The recipient sidecar round-trips next to the frozen row: a host with
    /// the slots gets every recorded recipient on store and hands it back on
    /// load; a host without the slots is not failed (the row stores, the
    /// recipient is simply absent after load) and never attests the bit.
    #[test]
    fn should_roundtrip_shielded_recipients_and_tolerate_a_host_without_the_slots() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let raw = [0x33u8; 43];
        unsafe extern "C" fn load_recipient(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
        ) -> i32 {
            let stored = *(context as *const Option<[u8; 43]>);
            *found = stored.is_some();
            if let Some(stored) = stored {
                std::ptr::copy_nonoverlapping(stored.as_ptr(), output, 43);
            }
            0
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            out_point: dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([4; 32]),
                vout: 0,
            },
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 2,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: Some(raw),
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        };
        let (entries, _storage) = build_asset_lock_entries(&[&entry]);
        let wallet = WalletRestoreEntryFFI {
            tracked_asset_locks: entries.as_ptr(),
            tracked_asset_locks_count: entries.len(),
            ..Default::default()
        };
        let mut restored = build_unused_asset_locks(&wallet).expect("valid persisted lock");
        assert_eq!(
            restored[&2][&entry.out_point].shielded_recipient, None,
            "legacy ABI has no recipient field"
        );
        for stored in [None, Some(raw)] {
            load_asset_lock_shielded_recipients(
                load_recipient,
                (&stored as *const Option<[u8; 43]>).cast_mut().cast(),
                &[42; 32],
                &mut restored,
            )
            .expect("valid recipient sidecar");
            assert_eq!(restored[&2][&entry.out_point].shielded_recipient, stored);
        }

        let changeset = PlatformWalletChangeSet {
            asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                asset_locks: [(entry.out_point, entry.clone())].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let callbacks = || PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_asset_locks_fn: Some(noop_asset_locks),
            on_load_wallet_list_fn: Some(noop_load_wallets),
            on_load_wallet_list_free_fn: Some(noop_free_wallets),
            ..Default::default()
        };
        let legacy = FFIPersister::new(callbacks());
        legacy
            .store([42; 32], changeset.clone())
            .expect("a host without the recipient slot still stores the row");
        assert!(!legacy
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS));

        unsafe extern "C" fn persist_recipient(
            context: *mut c_void,
            wallet: *const u8,
            _: *const u8,
            recipient: *const u8,
        ) -> i32 {
            assert_eq!(slice::from_raw_parts(wallet, 32), &[42; 32]);
            let seen = slice::from_raw_parts(recipient, 43);
            *(context as *mut Option<[u8; 43]>) = Some(seen.try_into().unwrap());
            0
        }
        let mut seen: Option<[u8; 43]> = None;
        let extensions = PersistenceExtensionCallbacks {
            persist_asset_lock_shielded_recipient: Some(persist_recipient),
            load_asset_lock_shielded_recipient: Some(load_recipient),
            ..Default::default()
        };
        let writer = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(seen).cast(),
                ..callbacks()
            },
            PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS,
            extensions,
        );
        assert!(writer
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS));
        writer
            .store([42; 32], changeset)
            .expect("recipient sidecar persisted with the base row");
        assert_eq!(seen, Some(raw));
        for incomplete in [
            PersistenceExtensionCallbacks {
                persist_asset_lock_shielded_recipient: None,
                ..extensions
            },
            PersistenceExtensionCallbacks {
                load_asset_lock_shielded_recipient: None,
                ..extensions
            },
        ] {
            assert!(
                !FFIPersister::new_with_persistence_capabilities_and_extensions(
                    callbacks(),
                    PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS,
                    incomplete,
                )
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS)
            );
        }
    }

    /// The identity-recipient sidecar round-trips next to the frozen row: a
    /// host with both slots gets every recorded identity on store and hands
    /// it back on load, and attests the bit only with both slots. A host
    /// without the persist slot fails the round instead of dropping the
    /// recipient, since the wallet records one only for an attesting host.
    /// An assignment is a round of its own carrying the recipient alone: the
    /// begin callback, the recipient callback for the outpoint with no row
    /// upsert before it, and the end callback committing it. A host refusing
    /// it (no row, or another identity) gets the end callback rolling back,
    /// and the assignment fails. A host without the round brackets or the
    /// recipient slot is refused before any callback.
    #[test]
    fn should_assign_an_identity_recipient_in_a_round_of_its_own() {
        #[derive(Default)]
        struct Host {
            refuse: bool,
            upserts: usize,
            recipients: Vec<([u8; 36], [u8; 32])>,
            ends: Vec<bool>,
        }
        unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
            (*(ctx as *mut Host)).ends.push(success);
            0
        }
        unsafe extern "C" fn upsert(
            ctx: *mut c_void,
            _: *const u8,
            _: *const AssetLockEntryFFI,
            _: usize,
            _: *const [u8; 36],
            _: usize,
        ) -> i32 {
            (*(ctx as *mut Host)).upserts += 1;
            0
        }
        unsafe extern "C" fn persist_recipient(
            ctx: *mut c_void,
            _: *const u8,
            out_point: *const u8,
            recipient: *const u8,
        ) -> i32 {
            let host = &mut *(ctx as *mut Host);
            if host.refuse {
                return PLATFORM_WALLET_PERSIST_RC_CONSTRAINT;
            }
            host.recipients.push((
                slice::from_raw_parts(out_point, 36).try_into().unwrap(),
                slice::from_raw_parts(recipient, 32).try_into().unwrap(),
            ));
            0
        }
        unsafe extern "C" fn load_recipient(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            _: *mut u8,
        ) -> i32 {
            *found = false;
            0
        }
        let out_point = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([6; 32]),
            vout: 1,
        };
        let identity = Identifier::from([0x45u8; 32]);
        let extensions = PersistenceExtensionCallbacks {
            persist_asset_lock_identity_recipient: Some(persist_recipient),
            load_asset_lock_identity_recipient: Some(load_recipient),
            ..Default::default()
        };
        let mut host = Host::default();
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(host).cast(),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(end),
                on_persist_asset_locks_fn: Some(upsert),
                on_load_wallet_list_fn: Some(noop_load_wallets),
                on_load_wallet_list_free_fn: Some(noop_free_wallets),
                ..Default::default()
            },
            PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS,
            extensions,
        );

        persister
            .assign_asset_lock_identity_recipient([42; 32], out_point, identity)
            .expect("the host takes the recipient");
        host.refuse = true;
        let refused = persister
            .assign_asset_lock_identity_recipient([42; 32], out_point, identity)
            .expect_err("the host refuses the recipient");
        assert_eq!(refused.kind(), Some(PersistenceErrorKind::Constraint));
        assert_eq!(
            host.recipients,
            vec![(outpoint_to_bytes(&out_point), identity.to_buffer())]
        );
        assert_eq!(host.upserts, 0, "no row upsert rides the assignment");
        assert_eq!(host.ends, vec![true, false], "committed, then rolled back");

        let mut bare = Host::default();
        let without_brackets = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(bare).cast(),
                on_persist_asset_locks_fn: Some(upsert),
                ..Default::default()
            },
            PersistenceCapabilities::NONE,
            extensions,
        );
        assert!(without_brackets
            .assign_asset_lock_identity_recipient([42; 32], out_point, identity)
            .is_err());
        assert!(bare.recipients.is_empty() && bare.ends.is_empty());
    }

    /// A host that follows forks, for the tests of the fork slot. It logs
    /// every callback, and what the slot was handed.
    #[derive(Default)]
    struct ForkHost {
        calls: Vec<&'static str>,
        begin_rc: i32,
        follow_rc: i32,
        end_rc: i32,
        /// The transactions it stores above the fork.
        replaced: Vec<[u8; 32]>,
        asks_for_no_plan: bool,
        /// The height and restored coins of each fork.
        seen: Vec<(u32, Vec<dashcore::OutPoint>)>,
    }

    impl ForkHost {
        unsafe extern "C" fn begin(ctx: *mut c_void, _: *const u8) -> i32 {
            let host = &mut *(ctx as *mut Self);
            host.calls.push("begin");
            host.begin_rc
        }

        unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
            let host = &mut *(ctx as *mut Self);
            host.calls
                .push(if success { "commit" } else { "roll back" });
            host.end_rc
        }

        unsafe extern "C" fn store(ctx: *mut c_void, _: *const u8) -> i32 {
            (*(ctx as *mut Self)).calls.push("store");
            0
        }

        unsafe extern "C" fn follow(
            ctx: *mut c_void,
            wallet_id: *const u8,
            truncation: *const ChainTruncationFFI,
            planner: *mut ChainForkPlannerFFI,
        ) -> i32 {
            let host = &mut *(ctx as *mut Self);
            host.calls.push("follow");
            assert_eq!(slice::from_raw_parts(wallet_id, 32), [42; 32]);
            let truncation = &*truncation;
            let restored = if truncation.restored_outpoints_count == 0 {
                assert!(truncation.restored_outpoints.is_null());
                Vec::new()
            } else {
                slice::from_raw_parts(
                    truncation.restored_outpoints,
                    truncation.restored_outpoints_count,
                )
                .iter()
                .map(dashcore::OutPoint::from)
                .collect()
            };
            host.seen.push((truncation.height, restored));
            if host.asks_for_no_plan {
                return host.follow_rc;
            }
            let replaced: Vec<ReplacedTransactionFFI> = host
                .replaced
                .iter()
                .map(|txid| ReplacedTransactionFFI {
                    txid: *txid,
                    has_instant_lock: false,
                    funds_locked_asset_lock: false,
                })
                .collect();
            let mut plan = std::mem::MaybeUninit::uninit();
            let planned = platform_wallet_plan_chain_fork(
                planner,
                replaced.as_ptr(),
                replaced.len(),
                std::ptr::null(),
                0,
                plan.as_mut_ptr(),
            );
            assert_eq!(planned.code, PlatformWalletFFIResultCode::Success);
            host.follow_rc
        }

        fn callbacks(&mut self) -> PersistenceCallbacks {
            PersistenceCallbacks {
                context: std::ptr::from_mut(self).cast(),
                on_changeset_begin_fn: Some(Self::begin),
                on_changeset_end_fn: Some(Self::end),
                on_store_fn: Some(Self::store),
                ..Default::default()
            }
        }

        fn persister(&mut self) -> FFIPersister {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                self.callbacks(),
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                PersistenceExtensionCallbacks {
                    persist_chain_truncation: Some(Self::follow),
                    ..Default::default()
                },
            )
        }
    }

    fn fork_txid(byte: u8) -> dashcore::Txid {
        dashcore::Txid::from_byte_array([byte; 32])
    }

    #[test]
    fn should_have_the_host_follow_a_fork_in_a_round_of_its_own() {
        let truncation = ChainTruncation {
            height: 1_234,
            txids: vec![fork_txid(1), fork_txid(2)],
            unconfirmed_txids: vec![fork_txid(3)],
            restored_outpoints: vec![dashcore::OutPoint {
                txid: fork_txid(4),
                vout: 7,
            }],
        };
        let mut host = ForkHost {
            // One the wallet dropped, one it kept, and one it could not name.
            replaced: vec![[1; 32], [3; 32], [9; 32]],
            ..Default::default()
        };
        let persister = host.persister();

        let removed = persister
            .store_chain_truncation([42; 32], &truncation)
            .expect("the host follows the fork");

        // The host reports nothing itself, and the wallet's own list is in the
        // answer whether or not the host stores it.
        assert_eq!(
            removed,
            Some(vec![fork_txid(1), fork_txid(2), fork_txid(9)])
        );
        assert_eq!(host.seen, [(1_234, truncation.restored_outpoints)]);
        assert_eq!(host.calls, ["begin", "follow", "commit"]);
    }

    /// Rust cannot know what such a host removed, so it must not take the fork
    /// for followed.
    #[test]
    fn should_fail_the_round_of_a_host_that_asked_for_no_plan() {
        let mut host = ForkHost {
            asks_for_no_plan: true,
            ..Default::default()
        };
        let persister = host.persister();

        let error = persister
            .store_chain_truncation([42; 32], &ChainTruncation::default())
            .expect_err("no plan, no fork");

        assert_eq!(error.kind(), Some(PersistenceErrorKind::Fatal));
        assert_eq!(host.seen, [(0, Vec::new())]);
        assert_eq!(host.calls, ["begin", "follow", "roll back"]);
    }

    /// A lock that comes after the block, or merged into one changeset with
    /// it, shows in no record, so the host gets it beside the changeset.
    #[test]
    fn should_hand_the_host_the_lock_of_a_mined_transaction_after_its_coins() {
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
        use platform_wallet::changeset::{CoreChangeSet, Merge};

        #[derive(Default)]
        struct Host {
            calls: Vec<(&'static str, Vec<[u8; 32]>)>,
            refuses_locks: bool,
        }
        unsafe extern "C" fn changeset(
            ctx: *mut c_void,
            _: *const u8,
            _: *const WalletChangeSetFFI,
        ) -> i32 {
            (*(ctx as *mut Host)).calls.push(("changeset", Vec::new()));
            0
        }
        unsafe extern "C" fn locks(
            ctx: *mut c_void,
            wallet_id: *const u8,
            txids: *const [u8; 32],
            count: usize,
        ) -> i32 {
            assert_eq!(slice::from_raw_parts(wallet_id, 32), [42; 32]);
            let host = &mut *(ctx as *mut Host);
            let txids = slice::from_raw_parts(txids, count).to_vec();
            host.calls.push(("locks", txids));
            i32::from(host.refuses_locks)
        }

        let transaction = synthetic_minimal_tx();
        let txid = transaction.txid();
        let mined = || CoreChangeSet {
            records: vec![TransactionRecord::new(
                transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InBlock(BlockInfo::new(
                    5,
                    dashcore::BlockHash::from_byte_array([8; 32]),
                    0,
                )),
                TransactionType::Standard,
                TransactionDirection::Incoming,
                Vec::new(),
                Vec::new(),
                0,
            )],
            ..Default::default()
        };
        let locked = || CoreChangeSet {
            instant_locks_for_non_final_records: [(txid, InstantLock::default())].into(),
            ..Default::default()
        };
        let mut locked_then_mined = locked();
        locked_then_mined.merge(mined());

        let mut host = Host::default();
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(host).cast(),
                on_persist_wallet_changeset_fn: Some(changeset),
                ..Default::default()
            },
            PersistenceCapabilities::NONE,
            PersistenceExtensionCallbacks {
                wallet_changeset_instant_locks: Some(locks),
                ..Default::default()
            },
        );
        let store = |core| {
            persister.store(
                [42; 32],
                PlatformWalletChangeSet {
                    core: Some(core),
                    ..Default::default()
                },
            )
        };

        store(mined()).expect("stored");
        store(locked()).expect("stored");
        store(locked_then_mined).expect("stored");
        let raw = *txid.as_byte_array();
        assert_eq!(
            host.calls,
            [
                ("changeset", vec![]),
                ("changeset", vec![]),
                ("locks", vec![raw]),
                ("changeset", vec![]),
                ("locks", vec![raw]),
            ]
        );

        host.refuses_locks = true;
        store(locked()).expect_err("a lock the host did not store fails the round");
    }

    /// Without the slot, the round pair or the declared atomic round the host
    /// cannot follow a fork as one step, and no callback runs.
    #[test]
    fn should_call_nothing_for_a_fork_when_the_host_cannot_follow_it() {
        let with_slot = PersistenceExtensionCallbacks {
            persist_chain_truncation: Some(ForkHost::follow),
            ..Default::default()
        };
        let mut host = ForkHost::default();
        let cases = [
            (
                "no slot",
                host.callbacks(),
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                PersistenceExtensionCallbacks::default(),
            ),
            (
                "atomic rounds not declared",
                host.callbacks(),
                PersistenceCapabilities::NONE,
                with_slot,
            ),
            (
                "no begin callback",
                PersistenceCallbacks {
                    on_changeset_begin_fn: None,
                    ..host.callbacks()
                },
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                with_slot,
            ),
            (
                "no end callback",
                PersistenceCallbacks {
                    on_changeset_end_fn: None,
                    ..host.callbacks()
                },
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                with_slot,
            ),
        ];
        for (case, callbacks, declared, extensions) in cases {
            let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            );
            let answer = persister.store_chain_truncation(
                [42; 32],
                &ChainTruncation {
                    height: 5,
                    txids: vec![fork_txid(1)],
                    ..Default::default()
                },
            );
            assert!(matches!(answer, Ok(None)), "{case}: {answer:?}");
        }
        assert!(host.calls.is_empty(), "{:?}", host.calls);
    }

    #[test]
    fn should_report_a_fork_the_host_did_not_follow_with_the_hosts_own_classification() {
        use PersistenceErrorKind::{Constraint, Fatal, Transient};
        const TRANSIENT: i32 = PLATFORM_WALLET_PERSIST_RC_TRANSIENT;
        const CONSTRAINT: i32 = PLATFORM_WALLET_PERSIST_RC_CONSTRAINT;

        // Return codes of begin, the fork slot and end, the error they make,
        // and the callbacks that ran.
        let rolled_back: &[&str] = &["begin", "follow", "roll back"];
        let committed: &[&str] = &["begin", "follow", "commit"];
        let refused: &[&str] = &["begin"];
        let cases = [
            ((TRANSIENT, 0, 0), Transient, refused),
            ((1, 0, 0), Fatal, refused),
            ((0, TRANSIENT, 0), Transient, rolled_back),
            ((0, CONSTRAINT, 0), Constraint, rolled_back),
            ((0, 1, 0), Fatal, rolled_back),
            // A rollback that failed leaves the round's state unknown.
            ((0, TRANSIENT, TRANSIENT), Fatal, rolled_back),
            ((0, 0, TRANSIENT), Transient, committed),
            ((0, 0, CONSTRAINT), Constraint, committed),
            ((0, 0, 1), Fatal, committed),
        ];
        for ((begin_rc, follow_rc, end_rc), kind, calls) in cases {
            let case = format!("begin {begin_rc}, slot {follow_rc}, end {end_rc}");
            let mut host = ForkHost {
                begin_rc,
                follow_rc,
                end_rc,
                replaced: vec![[9; 32]],
                ..Default::default()
            };
            let persister = host.persister();
            let truncation = ChainTruncation {
                height: 5,
                ..Default::default()
            };

            let error = persister
                .store_chain_truncation([42; 32], &truncation)
                .expect_err(&case);
            assert_eq!(error.kind(), Some(kind), "{case}");
            assert_eq!(host.calls, calls, "{case}");

            // The refused round is closed: the same fork can be offered again.
            (host.begin_rc, host.follow_rc, host.end_rc) = (0, 0, 0);
            assert_eq!(
                persister
                    .store_chain_truncation([42; 32], &truncation)
                    .expect(&case),
                Some(vec![fork_txid(9)]),
                "{case}"
            );
        }
    }

    #[test]
    fn should_roundtrip_identity_recipients_and_fail_a_round_without_the_slot() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let identity = Identifier::from([0x44u8; 32]);
        unsafe extern "C" fn load_recipient(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
        ) -> i32 {
            let stored = *(context as *const Option<[u8; 32]>);
            *found = stored.is_some();
            if let Some(stored) = stored {
                std::ptr::copy_nonoverlapping(stored.as_ptr(), output, 32);
            }
            0
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            out_point: dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([5; 32]),
                vout: 0,
            },
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 2,
            funding_type: AssetLockFundingType::IdentityTopUpNotBound,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: Some(identity),
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        };
        let (entries, _storage) = build_asset_lock_entries(&[&entry]);
        let wallet = WalletRestoreEntryFFI {
            tracked_asset_locks: entries.as_ptr(),
            tracked_asset_locks_count: entries.len(),
            ..Default::default()
        };
        let mut restored = build_unused_asset_locks(&wallet).expect("valid persisted lock");
        assert_eq!(
            restored[&2][&entry.out_point].identity_recipient, None,
            "legacy ABI has no recipient field"
        );
        for stored in [None, Some(identity.to_buffer())] {
            load_asset_lock_identity_recipients(
                load_recipient,
                (&stored as *const Option<[u8; 32]>).cast_mut().cast(),
                &[42; 32],
                &mut restored,
            )
            .expect("valid recipient sidecar");
            assert_eq!(
                restored[&2][&entry.out_point].identity_recipient,
                stored.map(Identifier::from)
            );
        }

        let changeset = PlatformWalletChangeSet {
            asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                asset_locks: [(entry.out_point, entry.clone())].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let callbacks = || PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_asset_locks_fn: Some(noop_asset_locks),
            on_load_wallet_list_fn: Some(noop_load_wallets),
            on_load_wallet_list_free_fn: Some(noop_free_wallets),
            ..Default::default()
        };
        let legacy = FFIPersister::new(callbacks());
        assert!(legacy.store([42; 32], changeset.clone()).is_err());
        assert!(!legacy
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS));

        unsafe extern "C" fn persist_recipient(
            context: *mut c_void,
            wallet: *const u8,
            _: *const u8,
            recipient: *const u8,
        ) -> i32 {
            assert_eq!(slice::from_raw_parts(wallet, 32), &[42; 32]);
            let seen = slice::from_raw_parts(recipient, 32);
            *(context as *mut Option<[u8; 32]>) = Some(seen.try_into().unwrap());
            0
        }
        let mut seen: Option<[u8; 32]> = None;
        let extensions = PersistenceExtensionCallbacks {
            persist_asset_lock_identity_recipient: Some(persist_recipient),
            load_asset_lock_identity_recipient: Some(load_recipient),
            ..Default::default()
        };
        let writer = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(seen).cast(),
                ..callbacks()
            },
            PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS,
            extensions,
        );
        assert!(writer
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS));
        writer
            .store([42; 32], changeset)
            .expect("recipient sidecar persisted with the base row");
        assert_eq!(seen, Some(identity.to_buffer()));
        for incomplete in [
            PersistenceExtensionCallbacks {
                persist_asset_lock_identity_recipient: None,
                ..extensions
            },
            PersistenceExtensionCallbacks {
                load_asset_lock_identity_recipient: None,
                ..extensions
            },
        ] {
            assert!(
                !FFIPersister::new_with_persistence_capabilities_and_extensions(
                    callbacks(),
                    PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS,
                    incomplete,
                )
                .persistence_capabilities()
                .contains(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS)
            );
        }
    }

    /// The Platform-address recipient sidecar round-trips next to the frozen
    /// row: a host with both slots gets every recorded record on store and
    /// hands it back on load; a row without one loads with none; unreadable
    /// bytes fail the load. The bit is attested only with both slots and a
    /// declared atomic round (the row and its recipients arrive in separate
    /// callbacks), and a host without the persist slot fails the round
    /// instead of dropping the recipients.
    #[test]
    fn should_roundtrip_platform_address_recipients_and_require_an_atomic_round() {
        use dpp::address_funds::PlatformAddress;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        use platform_wallet::changeset::PlatformAddressRecipients;

        let recipients = PlatformAddressRecipients::new(
            [
                (PlatformAddress::P2pkh([0x44; 20]), Some(1_000_000)),
                (PlatformAddress::P2pkh([0x01; 20]), None),
            ]
            .into(),
        )
        .unwrap();
        unsafe extern "C" fn load_recipients(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
            capacity: usize,
            len: *mut usize,
        ) -> i32 {
            let stored = &*(context as *const Option<Vec<u8>>);
            *found = stored.is_some();
            if let Some(stored) = stored {
                assert!(stored.len() <= capacity);
                std::ptr::copy_nonoverlapping(stored.as_ptr(), output, stored.len());
                *len = stored.len();
            }
            0
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            minimum_recipient_credits: None,
            out_point: dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([6; 32]),
                vout: 0,
            },
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 2,
            funding_type: AssetLockFundingType::AssetLockAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            platform_address_recipients: Some(recipients.clone()),
        };
        let (entries, _storage) = build_asset_lock_entries(&[&entry]);
        let wallet = WalletRestoreEntryFFI {
            tracked_asset_locks: entries.as_ptr(),
            tracked_asset_locks_count: entries.len(),
            ..Default::default()
        };
        let mut restored = build_unused_asset_locks(&wallet).expect("valid persisted lock");
        assert_eq!(
            restored[&2][&entry.out_point].platform_address_recipients, None,
            "legacy ABI has no recipients field"
        );
        for stored in [None, Some(recipients.clone())] {
            let bytes = stored.as_ref().map(PlatformAddressRecipients::to_bytes);
            load_asset_lock_platform_address_recipients(
                load_recipients,
                (&bytes as *const Option<Vec<u8>>).cast_mut().cast(),
                &[42; 32],
                &mut restored,
            )
            .expect("valid recipient sidecar");
            assert_eq!(
                restored[&2][&entry.out_point].platform_address_recipients,
                stored
            );
        }
        let malformed = Some(vec![0x09u8, 0, 1]);
        assert!(load_asset_lock_platform_address_recipients(
            load_recipients,
            (&malformed as *const Option<Vec<u8>>).cast_mut().cast(),
            &[42; 32],
            &mut restored,
        )
        .is_err());

        let changeset = PlatformWalletChangeSet {
            asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                asset_locks: [(entry.out_point, entry.clone())].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let callbacks = || PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_asset_locks_fn: Some(noop_asset_locks),
            on_load_wallet_list_fn: Some(noop_load_wallets),
            on_load_wallet_list_free_fn: Some(noop_free_wallets),
            ..Default::default()
        };
        let legacy = FFIPersister::new(callbacks());
        assert!(legacy.store([42; 32], changeset.clone()).is_err());
        assert!(!legacy
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS));

        unsafe extern "C" fn persist_recipients(
            context: *mut c_void,
            wallet: *const u8,
            _: *const u8,
            recipients: *const u8,
            len: usize,
        ) -> i32 {
            assert_eq!(slice::from_raw_parts(wallet, 32), &[42; 32]);
            *(context as *mut Option<Vec<u8>>) =
                Some(slice::from_raw_parts(recipients, len).to_vec());
            0
        }
        let mut seen: Option<Vec<u8>> = None;
        let extensions = PersistenceExtensionCallbacks {
            persist_asset_lock_platform_address_recipients: Some(persist_recipients),
            load_asset_lock_platform_address_recipients: Some(load_recipients),
            ..Default::default()
        };
        let attested = PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
            .union(PersistenceCapabilities::ATOMIC_CHANGESETS);
        let writer = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(seen).cast(),
                ..callbacks()
            },
            attested,
            extensions,
        );
        assert!(writer
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS));
        writer
            .store([42; 32], changeset.clone())
            .expect("recipient sidecar persisted with the base row");
        assert_eq!(seen, Some(recipients.to_bytes()));

        // A host with both slots that commits each callback on its own (no
        // declared atomic round) cannot create the association, as after a
        // removal: the upsert reaches neither the row writer nor the
        // sidecar, and the round fails, so no row is stored without its
        // payees.
        static ROW_WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        unsafe extern "C" fn counting_asset_locks(
            _: *mut c_void,
            _: *const u8,
            _: *const AssetLockEntryFFI,
            upserts_count: usize,
            _: *const [u8; 36],
            _: usize,
        ) -> i32 {
            ROW_WRITES.fetch_add(upserts_count, std::sync::atomic::Ordering::SeqCst);
            0
        }
        let mut non_atomic_seen: Option<Vec<u8>> = None;
        let non_atomic = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of_mut!(non_atomic_seen).cast(),
                on_persist_asset_locks_fn: Some(counting_asset_locks),
                ..callbacks()
            },
            PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
            extensions,
        );
        assert!(non_atomic.store([42; 32], changeset).is_err());
        assert_eq!(ROW_WRITES.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(non_atomic_seen, None);
        drop(non_atomic);

        let not_attested = |callbacks: PersistenceCallbacks,
                            declared: PersistenceCapabilities,
                            extensions: PersistenceExtensionCallbacks| {
            !FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            )
            .persistence_capabilities()
            .contains(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS)
        };
        // Either slot missing.
        for incomplete in [
            PersistenceExtensionCallbacks {
                persist_asset_lock_platform_address_recipients: None,
                ..extensions
            },
            PersistenceExtensionCallbacks {
                load_asset_lock_platform_address_recipients: None,
                ..extensions
            },
        ] {
            assert!(not_attested(callbacks(), attested, incomplete));
        }
        // No declared atomic round, or no begin/end pair to run one.
        assert!(not_attested(
            callbacks(),
            PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
            extensions,
        ));
        assert!(not_attested(
            PersistenceCallbacks {
                on_changeset_begin_fn: None,
                on_changeset_end_fn: None,
                ..callbacks()
            },
            attested,
            extensions,
        ));
        // No legacy asset-lock row callback, or no wallet-list restore.
        assert!(not_attested(
            PersistenceCallbacks {
                on_persist_asset_locks_fn: None,
                ..callbacks()
            },
            attested,
            extensions,
        ));
        assert!(not_attested(
            PersistenceCallbacks {
                on_load_wallet_list_fn: None,
                on_load_wallet_list_free_fn: None,
                ..callbacks()
            },
            attested,
            extensions,
        ));
    }

    /// Saved payees load only for a host attested the recipient store: the
    /// wallet records them for no other host, so any other host that hands
    /// some back fails the load, as does a failing loader. A host whose loader
    /// finds none loads whatever it attests.
    #[test]
    fn should_load_platform_address_recipients_only_for_an_attested_host() {
        use dpp::address_funds::PlatformAddress;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        use platform_wallet::changeset::PlatformAddressRecipients;

        struct Host {
            wallet: WalletRestoreEntryFFI,
            record: Vec<u8>,
            fail: bool,
            found: bool,
        }

        unsafe extern "C" fn load_wallet(
            context: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            *entries = &(*(context as *const Host)).wallet;
            *count = 1;
            0
        }
        unsafe extern "C" fn load_recipients(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
            _: usize,
            len: *mut usize,
        ) -> i32 {
            let host = &*(context as *const Host);
            if host.fail {
                return -1;
            }
            *found = host.found;
            if host.found {
                std::ptr::copy_nonoverlapping(host.record.as_ptr(), output, host.record.len());
                *len = host.record.len();
            }
            0
        }
        unsafe extern "C" fn persist_recipients(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *const u8,
            _: usize,
        ) -> i32 {
            0
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            minimum_recipient_credits: None,
            out_point: dashcore::OutPoint::new(dashcore::Txid::from_byte_array([6; 32]), 0),
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            platform_address_recipients: None,
        };
        let (entries, _storage) = build_asset_lock_entries(&[&entry]);
        let recipients = PlatformAddressRecipients::new(
            [
                (PlatformAddress::P2pkh([0x44; 20]), Some(1_000_000)),
                (PlatformAddress::P2pkh([0x01; 20]), None),
            ]
            .into(),
        )
        .unwrap();
        let mut host = Host {
            wallet: WalletRestoreEntryFFI {
                wallet_id: [42; 32],
                tracked_asset_locks: entries.as_ptr(),
                tracked_asset_locks_count: entries.len(),
                ..Default::default()
            },
            record: recipients.to_bytes(),
            fail: false,
            found: true,
        };
        let recipients_bit = PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS;
        let atomic = PersistenceCapabilities::ATOMIC_CHANGESETS;
        // (the writer is wired, the round brackets are wired, declared)
        for (writer, brackets, declared) in [
            (true, true, recipients_bit.union(atomic)),
            (false, true, recipients_bit.union(atomic)),
            (true, false, recipients_bit.union(atomic)),
            (true, true, recipients_bit),
            (true, true, atomic),
            (false, false, PersistenceCapabilities::NONE),
        ] {
            for (fail, found) in [(false, true), (false, false), (true, true)] {
                host.fail = fail;
                host.found = found;
                let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
                    PersistenceCallbacks {
                        context: std::ptr::addr_of!(host).cast_mut().cast(),
                        on_changeset_begin_fn: if brackets { Some(noop_begin) } else { None },
                        on_changeset_end_fn: if brackets { Some(noop_end) } else { None },
                        on_persist_asset_locks_fn: Some(noop_asset_locks),
                        on_load_wallet_list_fn: Some(load_wallet),
                        on_load_wallet_list_free_fn: Some(noop_free_wallets),
                        ..Default::default()
                    },
                    declared,
                    PersistenceExtensionCallbacks {
                        persist_asset_lock_platform_address_recipients: if writer {
                            Some(persist_recipients)
                        } else {
                            None
                        },
                        load_asset_lock_platform_address_recipients: Some(load_recipients),
                        ..Default::default()
                    },
                );
                let attested = persister
                    .persistence_capabilities()
                    .contains(recipients_bit);
                let label = format!(
                    "writer={writer} brackets={brackets} declared={declared:?} \
                     fail={fail} found={found}"
                );
                assert_eq!(
                    attested,
                    writer && brackets && declared.contains(recipients_bit.union(atomic)),
                    "{label}"
                );
                let loaded = persister.load();
                if fail || (found && !attested) {
                    assert!(loaded.is_err(), "{label}");
                    continue;
                }
                let loaded = loaded.unwrap_or_else(|error| panic!("{label}: {error}"));
                assert_eq!(
                    loaded.wallets[&[42; 32]].unused_asset_locks[&0][&entry.out_point]
                        .platform_address_recipients,
                    found.then(|| recipients.clone()),
                    "{label}"
                );
            }
        }
        host.fail = false;
        host.found = true;

        // A host that declares the recipient store without its loader is
        // refused before any row is restored: its recorded locks would come
        // back as owned top-ups. One that never declared it loads without.
        for (declared, refused) in [
            (recipients_bit.union(atomic), true),
            (recipients_bit, true),
            (atomic, false),
        ] {
            let loader_less = FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: std::ptr::addr_of!(host).cast_mut().cast(),
                    on_changeset_begin_fn: Some(noop_begin),
                    on_changeset_end_fn: Some(noop_end),
                    on_persist_asset_locks_fn: Some(noop_asset_locks),
                    on_load_wallet_list_fn: Some(load_wallet),
                    on_load_wallet_list_free_fn: Some(noop_free_wallets),
                    ..Default::default()
                },
                declared,
                PersistenceExtensionCallbacks {
                    persist_asset_lock_platform_address_recipients: Some(persist_recipients),
                    ..Default::default()
                },
            );
            let loaded = loader_less.load();
            assert_eq!(loaded.is_err(), refused, "declared={declared:?}");
            if let Ok(loaded) = loaded {
                assert_eq!(
                    loaded.wallets[&[42; 32]].unused_asset_locks[&0][&entry.out_point]
                        .platform_address_recipients,
                    None
                );
            }
        }

        // Recipients are restored as stored, whatever the lock's funding type:
        // the pairing is checked where a lock is built and where it is
        // consumed, and refusing it here could leave a wallet that no longer
        // loads (funding type is last-write-wins, recipients are immutable).
        let mut identity_top_up = entry.clone();
        identity_top_up.funding_type = AssetLockFundingType::IdentityTopUp;
        let (mismatched, _mismatched_storage) = build_asset_lock_entries(&[&identity_top_up]);
        let mismatched_host = Host {
            wallet: WalletRestoreEntryFFI {
                wallet_id: [42; 32],
                tracked_asset_locks: mismatched.as_ptr(),
                tracked_asset_locks_count: mismatched.len(),
                ..Default::default()
            },
            record: recipients.to_bytes(),
            fail: false,
            found: true,
        };
        let mismatched_reader = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: std::ptr::addr_of!(mismatched_host).cast_mut().cast(),
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(noop_end),
                on_persist_asset_locks_fn: Some(noop_asset_locks),
                on_load_wallet_list_fn: Some(load_wallet),
                on_load_wallet_list_free_fn: Some(noop_free_wallets),
                ..Default::default()
            },
            recipients_bit.union(atomic),
            PersistenceExtensionCallbacks {
                persist_asset_lock_platform_address_recipients: Some(persist_recipients),
                load_asset_lock_platform_address_recipients: Some(load_recipients),
                ..Default::default()
            },
        );
        let loaded = mismatched_reader.load().expect("restored as stored");
        assert_eq!(
            loaded.wallets[&[42; 32]].unused_asset_locks[&0][&entry.out_point]
                .platform_address_recipients,
            Some(recipients.clone())
        );
    }

    /// The store never acknowledges a recipient record no host writer took: a
    /// host with no row writer is not attested the recipient store, so it
    /// restores no tracked lock, and a round carrying recipients for it
    /// fails; its plain row writes and removals are no-ops.
    #[test]
    fn should_not_acknowledge_an_asset_lock_write_no_host_writer_took() {
        use dpp::address_funds::PlatformAddress;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        use platform_wallet::changeset::{AssetLockChangeSet, PlatformAddressRecipients};

        struct Host {
            wallets: Vec<WalletRestoreEntryFFI>,
            record: Vec<u8>,
            found: bool,
        }

        unsafe extern "C" fn load_wallets(
            context: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            let host = &*(context as *const Host);
            *entries = host.wallets.as_ptr();
            *count = host.wallets.len();
            0
        }
        unsafe extern "C" fn load_recipients(
            context: *mut c_void,
            _: *const u8,
            _: *const u8,
            found: *mut bool,
            output: *mut u8,
            _: usize,
            len: *mut usize,
        ) -> i32 {
            let host = &*(context as *const Host);
            *found = host.found;
            if host.found {
                std::ptr::copy_nonoverlapping(host.record.as_ptr(), output, host.record.len());
                *len = host.record.len();
            }
            0
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            minimum_recipient_credits: None,
            out_point: dashcore::OutPoint::new(dashcore::Txid::from_byte_array([6; 32]), 0),
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            platform_address_recipients: None,
        };
        let (entries, _storage) = build_asset_lock_entries(&[&entry]);
        let recipients = PlatformAddressRecipients::new(
            [
                (PlatformAddress::P2pkh([0x44; 20]), Some(1_000_000)),
                (PlatformAddress::P2pkh([0x01; 20]), None),
            ]
            .into(),
        )
        .unwrap();
        let wallet = || WalletRestoreEntryFFI {
            wallet_id: [42; 32],
            tracked_asset_locks: entries.as_ptr(),
            tracked_asset_locks_count: entries.len(),
            ..Default::default()
        };
        // The callbacks read the host through this pointer while the test
        // changes what it returns between loads.
        let host: *mut Host = Box::into_raw(Box::new(Host {
            wallets: vec![wallet()],
            record: recipients.to_bytes(),
            found: true,
        }));
        let declared = PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
            .union(PersistenceCapabilities::ATOMIC_CHANGESETS);
        let reader = move |row_writer: bool| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                PersistenceCallbacks {
                    context: host.cast(),
                    on_changeset_begin_fn: Some(noop_begin),
                    on_changeset_end_fn: Some(noop_end),
                    on_persist_asset_locks_fn: if row_writer {
                        Some(noop_asset_locks)
                    } else {
                        None
                    },
                    on_load_wallet_list_fn: Some(load_wallets),
                    on_load_wallet_list_free_fn: Some(noop_free_wallets),
                    ..Default::default()
                },
                declared,
                PersistenceExtensionCallbacks {
                    load_asset_lock_platform_address_recipients: Some(load_recipients),
                    ..Default::default()
                },
            )
        };
        let store = |persister: &FFIPersister, changes: AssetLockChangeSet| {
            persister.store(
                [42; 32],
                PlatformWalletChangeSet {
                    asset_locks: Some(changes),
                    ..Default::default()
                },
            )
        };
        let consumed = |recorded: Option<&PlatformAddressRecipients>| {
            let mut advanced = entry.clone();
            advanced.status = platform_wallet::AssetLockStatus::Consumed;
            advanced.platform_address_recipients = recorded.cloned();
            AssetLockChangeSet {
                asset_locks: [(entry.out_point, advanced)].into(),
                ..Default::default()
            }
        };
        let removal = || AssetLockChangeSet {
            removed: [entry.out_point].into(),
            ..Default::default()
        };

        // No row writer: the host cannot rewrite or delete a tracked-lock
        // row, so it may restore none, and the load fails. It keeps no rows,
        // so a row write or removal is a no-op; one carrying recipients is
        // still refused, as nothing records them. The row comes back with no
        // recipients, so only the row-writer rule fails the load.
        unsafe { (*host).found = false };
        let no_writer = reader(false);
        assert!(no_writer.load().is_err(), "a restored row with no writer");
        assert!(store(&no_writer, consumed(Some(&recipients))).is_err());
        store(&no_writer, consumed(None)).expect("nothing kept, nothing to update");
        store(&no_writer, removal()).expect("nothing kept, nothing to delete");

        drop(no_writer);
        // SAFETY: the only persister reading the host was dropped above.
        drop(unsafe { Box::from_raw(host) });
    }

    /// A round carrying an upsert with Platform-address recipients the host
    /// cannot record is refused before the host sees any callback of it, so
    /// a host that commits each callback on its own keeps nothing of the
    /// round, and a bracketed host is not even asked to open one, whether or
    /// not the same round removes the row.
    #[test]
    fn should_refuse_an_unrecordable_recipient_upsert_before_any_callback() {
        use dash_sdk::platform::address_sync::AddressFunds;
        use dpp::address_funds::PlatformAddress;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        use platform_wallet::changeset::{
            AssetLockChangeSet, PlatformAddressBalanceEntry, PlatformAddressChangeSet,
            PlatformAddressRecipients,
        };
        use std::cell::Cell;

        #[derive(Default)]
        struct Host {
            calls: Cell<usize>,
        }
        unsafe extern "C" fn count_begin(context: *mut c_void, _: *const u8) -> i32 {
            let host = &*(context as *const Host);
            host.calls.set(host.calls.get() + 1);
            0
        }
        unsafe extern "C" fn count_end(context: *mut c_void, _: *const u8, _: bool) -> i32 {
            let host = &*(context as *const Host);
            host.calls.set(host.calls.get() + 1);
            0
        }
        unsafe extern "C" fn count_balances(
            context: *mut c_void,
            _: *const u8,
            _: *const AddressBalanceEntryFFI,
            _: usize,
        ) -> i32 {
            let host = &*(context as *const Host);
            host.calls.set(host.calls.get() + 1);
            0
        }
        unsafe extern "C" fn count_rows(
            context: *mut c_void,
            _: *const u8,
            _: *const AssetLockEntryFFI,
            _: usize,
            _: *const [u8; 36],
            _: usize,
        ) -> i32 {
            let host = &*(context as *const Host);
            host.calls.set(host.calls.get() + 1);
            0
        }

        let entry = platform_wallet::changeset::AssetLockEntry {
            minimum_recipient_credits: None,
            out_point: dashcore::OutPoint::new(dashcore::Txid::from_byte_array([9; 32]), 0),
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Broadcast,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            platform_address_recipients: Some(
                PlatformAddressRecipients::new([(PlatformAddress::P2pkh([0x44; 20]), None)].into())
                    .unwrap(),
            ),
        };
        let round = |removed: bool| PlatformWalletChangeSet {
            platform_addresses: Some(PlatformAddressChangeSet {
                addresses: vec![PlatformAddressBalanceEntry {
                    wallet_id: [42; 32],
                    account_index: 0,
                    address_index: 0,
                    address: key_wallet::PlatformP2PKHAddress::new([1; 20]),
                    funds: AddressFunds {
                        nonce: 1,
                        balance: 500,
                        as_of_height: 10,
                    },
                }],
                ..Default::default()
            }),
            asset_locks: Some(AssetLockChangeSet {
                asset_locks: [(entry.out_point, entry.clone())].into(),
                removed: if removed {
                    [entry.out_point].into()
                } else {
                    Default::default()
                },
            }),
            ..Default::default()
        };

        let host = Host::default();
        let callbacks = |bracketed: bool| PersistenceCallbacks {
            context: std::ptr::addr_of!(host).cast_mut().cast(),
            on_changeset_begin_fn: bracketed.then_some(count_begin as _),
            on_changeset_end_fn: bracketed.then_some(count_end as _),
            on_persist_address_balances_fn: Some(count_balances),
            on_persist_asset_locks_fn: Some(count_rows),
            ..Default::default()
        };
        let one_by_one = FFIPersister::new(callbacks(false));
        let bracketed = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks(true),
            PersistenceCapabilities::ATOMIC_CHANGESETS,
            PersistenceExtensionCallbacks::default(),
        );
        for persister in [&one_by_one, &bracketed] {
            for removed in [false, true] {
                let refused = persister
                    .store([42; 32], round(removed))
                    .expect_err("recipients the host cannot record");
                assert_eq!(
                    refused.kind(),
                    Some(PersistenceErrorKind::Fatal),
                    "{refused:?}"
                );
                assert_eq!(host.calls.get(), 0, "a callback ran for a refused round");
            }
        }

        // Without the recipients the same round reaches the host.
        let mut plain = round(false);
        for lock in plain.asset_locks.as_mut().unwrap().asset_locks.values_mut() {
            lock.platform_address_recipients = None;
        }
        one_by_one.store([42; 32], plain).expect("a plain round");
        assert_eq!(host.calls.get(), 2, "the balance and the row writer");
    }

    #[test]
    fn should_require_explicit_operation_id_persistence_attestation() {
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *const u8,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *mut bool,
            _: *mut u8,
        ) -> i32 {
            0
        }
        let callbacks = || PersistenceCallbacks {
            on_persist_asset_locks_fn: Some(noop_asset_locks),
            on_load_wallet_list_fn: Some(noop_load_wallets),
            on_load_wallet_list_free_fn: Some(noop_free_wallets),
            ..Default::default()
        };
        let required = PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS;
        let extensions = PersistenceExtensionCallbacks {
            persist_asset_lock_operation_id: Some(persist),
            load_asset_lock_operation_id: Some(load),
            ..Default::default()
        };
        let persister = |callbacks, declaration, extensions| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks,
                declaration,
                extensions,
            )
        };
        assert!(
            !persister(callbacks(), PersistenceCapabilities::NONE, extensions)
                .persistence_capabilities()
                .contains(required)
        );
        assert!(persister(callbacks(), required, extensions)
            .persistence_capabilities()
            .contains(required));
        assert!(!declared_persister(callbacks(), required)
            .persistence_capabilities()
            .contains(required));
        for incomplete in [
            PersistenceExtensionCallbacks {
                persist_asset_lock_operation_id: None,
                ..extensions
            },
            PersistenceExtensionCallbacks {
                load_asset_lock_operation_id: None,
                ..extensions
            },
        ] {
            assert!(!persister(callbacks(), required, incomplete)
                .persistence_capabilities()
                .contains(required));
        }
        let mut missing_load = callbacks();
        missing_load.on_load_wallet_list_fn = None;
        assert!(!persister(missing_load, required, extensions)
            .persistence_capabilities()
            .contains(required));
    }

    #[test]
    fn should_restore_the_completion_receipt_discriminants() {
        assert_eq!(
            status_from_u8(6).unwrap(),
            platform_wallet::AssetLockStatus::DrainCompleted
        );
        assert_eq!(
            status_from_u8(7).unwrap(),
            platform_wallet::AssetLockStatus::Refunded
        );
        assert_eq!(
            status_from_u8(4).unwrap(),
            platform_wallet::AssetLockStatus::Consumed
        );
        assert!(status_from_u8(8).is_err());
    }

    #[test]
    fn should_reject_a_missing_wallet_restore_buffer() {
        unsafe extern "C" fn missing(
            _: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            *entries = std::ptr::null();
            *count = 1;
            0
        }
        let persister = FFIPersister::new(PersistenceCallbacks {
            on_load_wallet_list_fn: Some(missing),
            ..Default::default()
        });
        assert!(
            persister.load().is_err(),
            "an unreadable snapshot cannot prove an operation absent"
        );
    }

    #[test]
    fn asset_lock_reconciliation_requires_atomic_persistence_callbacks() {
        fn complete_callbacks() -> PersistenceCallbacks {
            PersistenceCallbacks {
                on_changeset_begin_fn: Some(noop_begin),
                on_changeset_end_fn: Some(noop_end),
                on_persist_asset_locks_fn: Some(noop_asset_locks),
                ..Default::default()
            }
        }

        let required = PersistenceCapabilities::ASSET_LOCK_RECONCILIATION;
        assert!(declared_persister(complete_callbacks(), required)
            .persistence_capabilities()
            .contains(required));

        let mut missing_begin = complete_callbacks();
        missing_begin.on_changeset_begin_fn = None;
        let mut missing_end = complete_callbacks();
        missing_end.on_changeset_end_fn = None;
        let mut missing_asset_locks = complete_callbacks();
        missing_asset_locks.on_persist_asset_locks_fn = None;

        for callbacks in [missing_begin, missing_end, missing_asset_locks] {
            assert!(!declared_persister(callbacks, required)
                .persistence_capabilities()
                .contains(required));
        }
    }

    /// A complete non-shielded vtable exposes every capability representable
    /// by its callbacks. Deferred contact crypto remains absent because the
    /// vtable has no callback contract for that queue.
    #[test]
    fn fully_wired_persister_attests_feature_specific_capabilities() {
        let mut cb = PersistenceCallbacks::default();
        let expected = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::INVITATIONS)
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
            .union(PersistenceCapabilities::PROVIDER_TRANSACTIONS)
            .union(PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE)
            .union(PersistenceCapabilities::WALLET_RESTORE)
            .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS)
            .union(PersistenceCapabilities::CORE_SWEEP_REMOVAL);
        cb.on_changeset_begin_fn = Some(noop_begin);
        cb.on_changeset_end_fn = Some(noop_end);
        cb.on_persist_account_registrations_fn = Some(noop_registrations);
        cb.on_persist_account_address_pools_fn = Some(noop_pools);
        cb.on_persist_invitations_fn = Some(noop_invitations);
        cb.on_persist_asset_locks_fn = Some(noop_asset_locks);
        cb.on_load_wallet_list_fn = Some(noop_load_wallets);
        cb.on_load_wallet_list_free_fn = Some(noop_free_wallets);
        cb.on_persist_wallet_changeset_fn = Some(noop_wallet_changeset);
        cb.on_persist_token_balances_fn = Some(noop_token_balances);
        // "Fully wired" includes the extension's sweeps slot — the legacy
        // vtable alone can no longer attest CORE_SWEEP_REMOVAL.
        let capabilities = FFIPersister::new_with_persistence_capabilities_and_extension_callbacks(
            cb,
            expected,
            None,
            Some(noop_wallet_changeset_sweeps),
        )
        .persistence_capabilities();

        assert_eq!(capabilities, expected);
        assert!(capabilities.contains(PersistenceCapabilities::INVITATION_CREATION));
        assert!(!capabilities.contains(PersistenceCapabilities::PENDING_CONTACT_CRYPTO));
    }

    #[test]
    fn complete_callbacks_without_declaration_attest_nothing() {
        let cb = PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            on_persist_invitations_fn: Some(noop_invitations),
            on_persist_account_registrations_fn: Some(noop_registrations),
            on_persist_account_address_pools_fn: Some(noop_pools),
            on_load_wallet_list_fn: Some(noop_load_wallets),
            on_load_wallet_list_free_fn: Some(noop_free_wallets),
            ..Default::default()
        };
        assert_eq!(
            FFIPersister::new(cb).persistence_capabilities(),
            PersistenceCapabilities::NONE
        );
    }

    #[test]
    fn declaration_is_intersected_with_callback_structure() {
        let cb = PersistenceCallbacks {
            on_changeset_begin_fn: Some(noop_begin),
            on_changeset_end_fn: Some(noop_end),
            ..Default::default()
        };
        assert_eq!(
            declared_persister(cb, PersistenceCapabilities::INVITATION_CREATION)
                .persistence_capabilities(),
            PersistenceCapabilities::ATOMIC_CHANGESETS
        );
    }

    #[test]
    fn ffi_capability_projection_has_stable_v1_layout_values() {
        let ffi = PersistenceCapabilitiesFFI::from(
            PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::WALLET_RESTORE),
        );
        assert_eq!(ffi.version, 1);
        assert_eq!(ffi.reserved, 0);
        assert_eq!(ffi.bits, 0x81);
        assert_eq!(std::mem::size_of::<PersistenceCapabilitiesFFI>(), 16);
        // Additive capabilities and callbacks are deliberately NOT appended to
        // the legacy unsized callback vtable. Pin its established size and
        // terminal DashPay slot: reading even a single later word would overrun
        // a host compiled against this ABI.
        #[cfg(not(feature = "shielded"))]
        assert_eq!(
            std::mem::size_of::<PersistenceCallbacks>(),
            25 * std::mem::size_of::<usize>()
        );
        #[cfg(feature = "shielded")]
        assert_eq!(
            std::mem::size_of::<PersistenceCallbacks>(),
            41 * std::mem::size_of::<usize>()
        );
        assert_eq!(
            std::mem::offset_of!(PersistenceCallbacks, on_persist_dashpay_payments_fn)
                + std::mem::size_of::<usize>(),
            std::mem::size_of::<PersistenceCallbacks>()
        );
        assert_eq!(PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION, 1);
        // The extension is append-only under version 1 (size-gated reads):
        // pin the exact slot adjacency so every historical struct_size
        // boundary keeps meaning what it meant when a host declared it.
        // The DPNS slot's end is exactly where the tracked-masternode trio
        // begins (mainline shipped the trio at those offsets before the
        // sweeps/chainlock slots merged in, so the trio keeps them), the
        // trio's end is where the sweeps slot begins, the sweeps slot's
        // end is where the chainlock-height slot begins, and the
        // later slots extend that prefix. Reordering any of them would
        // silently misread every extension already in the field.
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_dpns_name_states_fn
            ) + std::mem::size_of::<Option<PersistDpnsNameStatesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_tracked_masternodes_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_tracked_masternodes_fn
            ) + std::mem::size_of::<Option<PersistTrackedMasternodesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_tracked_masternodes_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_tracked_masternodes_fn
            ) + std::mem::size_of::<Option<LoadTrackedMasternodesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_tracked_masternodes_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_tracked_masternodes_free_fn
            ) + std::mem::size_of::<Option<FreeTrackedMasternodesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_sweeps_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_sweeps_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetSweepsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_chain_lock_height_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_chain_lock_height_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetChainLockHeightFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_utxo_verdicts_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_utxo_verdicts_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetUtxoVerdictsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_identity_balance_block_time_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_identity_balance_block_time_fn
            ) + std::mem::size_of::<Option<PersistIdentityBalanceBlockTimeFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_identity_balance_block_time_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_identity_balance_block_time_fn
            ) + std::mem::size_of::<Option<LoadIdentityBalanceBlockTimeFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_dashpay_backfill_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_dashpay_backfill_fn
            ) + std::mem::size_of::<Option<PersistWalletDashPayBackfillFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_operation_id_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_operation_id_fn
            ) + std::mem::size_of::<Option<PersistAssetLockOperationIdFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_operation_id_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_operation_id_fn
            ) + std::mem::size_of::<Option<LoadAssetLockOperationIdFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_shielded_recipient_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_shielded_recipient_fn
            ) + std::mem::size_of::<Option<PersistAssetLockShieldedRecipientFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_shielded_recipient_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_shielded_recipient_fn
            ) + std::mem::size_of::<Option<LoadAssetLockShieldedRecipientFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_private_contact_scan_state_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_private_contact_scan_state_fn
            ) + std::mem::size_of::<Option<PersistPrivateContactScanStateFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_fn
            ) + std::mem::size_of::<Option<LoadPrivateContactScanStateFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_free_fn
            ) + std::mem::size_of::<Option<FreePrivateContactScanStateFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_wallets_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_wallets_fn
            ) + std::mem::size_of::<Option<LoadPrivateContactScanStateWalletsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_wallets_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_private_contact_scan_state_wallets_free_fn
            ) + std::mem::size_of::<Option<FreePrivateContactScanStateWalletsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_outpoint_locks_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_outpoint_locks_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetOutpointLocksFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_locked_outpoints_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_locked_outpoints_fn
            ) + std::mem::size_of::<Option<LoadWalletLockedOutpointsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_locked_outpoints_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_locked_outpoints_free_fn
            ) + std::mem::size_of::<Option<FreeWalletLockedOutpointsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_reset_account_address_pools_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_reset_account_address_pools_fn
            ) + std::mem::size_of::<Option<ResetAccountAddressPoolsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_p2pqkh_addresses_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_p2pqkh_addresses_fn
            ) + std::mem::size_of::<Option<PersistP2pqkhAddressesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_p2pqkh_addresses_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_p2pqkh_addresses_fn
            ) + std::mem::size_of::<Option<LoadWalletP2pqkhAddressesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_p2pqkh_addresses_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_p2pqkh_addresses_free_fn
            ) + std::mem::size_of::<Option<FreeWalletP2pqkhAddressesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_identity_recipient_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_identity_recipient_fn
            ) + std::mem::size_of::<Option<PersistAssetLockIdentityRecipientFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_identity_recipient_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_identity_recipient_fn
            ) + std::mem::size_of::<Option<LoadAssetLockIdentityRecipientFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_account_balances_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_account_balances_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetAccountBalancesFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_transaction_accounting_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_transaction_accounting_fn
            ) + std::mem::size_of::<Option<PersistTransactionAccountingFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_core_history_for_accounting_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_core_history_for_accounting_fn
            ) + std::mem::size_of::<Option<LoadCoreHistoryForAccountingFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_core_history_for_accounting_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_core_history_for_accounting_free_fn
            ) + std::mem::size_of::<Option<FreeCoreHistoryForAccountingFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_core_history_accounted_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_core_history_accounted_fn
            ) + std::mem::size_of::<Option<PersistCoreHistoryAccountedFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_platform_address_recipients_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_asset_lock_platform_address_recipients_fn
            ) + std::mem::size_of::<Option<PersistAssetLockPlatformAddressRecipientsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_platform_address_recipients_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_asset_lock_platform_address_recipients_fn
            ) + std::mem::size_of::<Option<LoadAssetLockPlatformAddressRecipientsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_chain_truncation_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_chain_truncation_fn
            ) + std::mem::size_of::<Option<PersistChainTruncationFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_instant_locks_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_instant_locks_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetInstantLocksFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_pending_broadcasts_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_pending_broadcasts_fn
            ) + std::mem::size_of::<Option<PersistWalletChangesetPendingBroadcastsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_fn
            ) + std::mem::size_of::<Option<LoadWalletPendingBroadcastsFn>>(),
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_free_fn
            )
        );
        assert_eq!(
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_free_fn
            ) + std::mem::size_of::<Option<FreeWalletPendingBroadcastsFn>>(),
            std::mem::size_of::<PersistenceCallbacksExtension>()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            PERSISTENCE_CAPABILITIES_VERSION
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS,
            PersistenceCapabilities::ATOMIC_CHANGESETS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_INVITATIONS,
            PersistenceCapabilities::INVITATIONS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_FUNDING_INDICES,
            PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_SHIELDED_VIEWING_KEYS,
            PersistenceCapabilities::SHIELDED_VIEWING_KEYS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PROVIDER_TRANSACTIONS,
            PersistenceCapabilities::PROVIDER_TRANSACTIONS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_UNSIGNED_TOKEN_STORAGE,
            PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_CONTACT_CRYPTO,
            PersistenceCapabilities::PENDING_CONTACT_CRYPTO.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE,
            PersistenceCapabilities::WALLET_RESTORE.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DPNS_NAME_STATES,
            PersistenceCapabilities::DPNS_NAME_STATES.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS,
            PersistenceCapabilities::TRACKED_ASSET_LOCKS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_MASTERNODES,
            PersistenceCapabilities::TRACKED_MASTERNODES.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_CORE_SWEEP_REMOVAL,
            PersistenceCapabilities::CORE_SWEEP_REMOVAL.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DASHPAY_PAYMENTS,
            PersistenceCapabilities::DASHPAY_PAYMENTS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_OPERATION_IDS,
            PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS,
            PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS,
            PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
            PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE,
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_OUTPOINT_LOCKS,
            PersistenceCapabilities::OUTPOINT_LOCKS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES,
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_BROADCASTS,
            PersistenceCapabilities::PENDING_BROADCASTS.bits()
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ACCOUNT_ADDRESS_POOLS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_FUNDING_INDICES
        );
        assert_eq!(
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_DEFERRED_CONTACT_CRYPTO,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_CONTACT_CRYPTO
        );
    }

    /// A store round carrying a `dashpay_payments_overlay` — the
    /// single-row delta `record_dashpay_payment` emits for every
    /// payment mutation — must project exactly those rows through
    /// `on_persist_dashpay_payments_fn`, and a round carrying only the
    /// full-map `IdentityEntry.dashpay_payments` snapshot must NOT
    /// fire the callback at all. The first half is the write half of
    /// the relaunch-durability loop (without it a live send's Sent
    /// entry + memo exist only in memory while `store()` returns Ok);
    /// the second half pins the bounded-work contract — replaying an
    /// identity's complete history on every snapshot is unbounded
    /// per-call work as history grows.
    #[test]
    fn store_projects_dashpay_payments_overlay_only() {
        use platform_wallet::changeset::IdentityChangeSet;
        use platform_wallet::wallet::identity::{PaymentEntry, PaymentStatus};
        use std::sync::atomic::{AtomicUsize, Ordering};

        type CollectedRow = ([u8; 32], String, u64, u8, u8, Option<String>);

        #[derive(Default)]
        struct PaymentSink {
            rows: std::sync::Mutex<Vec<CollectedRow>>,
            calls: AtomicUsize,
        }
        unsafe extern "C" fn collect_payments(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            entries: *const DashpayPaymentPersistEntryFFI,
            count: usize,
        ) -> i32 {
            let sink = &*(ctx as *const PaymentSink);
            sink.calls.fetch_add(1, Ordering::SeqCst);
            let slice = std::slice::from_raw_parts(entries, count);
            let mut rows = sink.rows.lock().expect("sink lock");
            for e in slice {
                let txid = std::ffi::CStr::from_ptr(e.txid)
                    .to_str()
                    .expect("txid utf8")
                    .to_string();
                let memo = if e.memo.is_null() {
                    None
                } else {
                    Some(
                        std::ffi::CStr::from_ptr(e.memo)
                            .to_str()
                            .expect("memo utf8")
                            .to_string(),
                    )
                };
                rows.push((
                    e.owner_identity_id,
                    txid,
                    e.amount_duffs,
                    e.direction_raw,
                    e.status_raw,
                    memo,
                ));
            }
            0
        }

        // An identity snapshot whose payments map carries a row that is
        // NOT in the overlay — the projection must ignore the snapshot
        // entirely.
        let identity = dpp::identity::Identity::V0(dpp::identity::v0::IdentityV0::default());
        let mut managed = platform_wallet::ManagedIdentity::new(identity, 0);
        let historical_txid = "cc".repeat(32);
        managed.dashpay_payments_mut().insert(
            historical_txid.clone(),
            PaymentEntry::new_sent(dpp::prelude::Identifier::from([6u8; 32]), 999, None),
        );
        let owner_id = managed.id();
        let mut id_cs = IdentityChangeSet::default();
        id_cs.identities.insert(
            owner_id,
            platform_wallet::changeset::IdentityEntry::from_managed(&managed),
        );

        // The overlay delta: one Confirmed Sent row with a memo for the
        // snapshot's owner, one Received row for a second owner.
        let sent_txid = "aa".repeat(32);
        let mut confirmed = PaymentEntry::new_sent(
            dpp::prelude::Identifier::from([7u8; 32]),
            12_000,
            Some("lunch".into()),
        );
        confirmed.status = PaymentStatus::Confirmed;
        let other_owner = dpp::prelude::Identifier::from([9u8; 32]);
        let received_txid = "bb".repeat(32);
        let mut overlay: std::collections::BTreeMap<
            dpp::prelude::Identifier,
            std::collections::BTreeMap<String, PaymentEntry>,
        > = Default::default();
        overlay
            .entry(owner_id)
            .or_default()
            .insert(sent_txid.clone(), confirmed);
        overlay.entry(other_owner).or_default().insert(
            received_txid.clone(),
            PaymentEntry::new_received(dpp::prelude::Identifier::from([8u8; 32]), 7_500, None),
        );

        let changeset = PlatformWalletChangeSet {
            identities: Some(id_cs.clone()),
            dashpay_payments_overlay: Some(overlay),
            ..Default::default()
        };

        let sink = std::sync::Arc::new(PaymentSink::default());
        let callbacks = PersistenceCallbacks {
            context: std::sync::Arc::as_ptr(&sink) as *mut c_void,
            on_persist_dashpay_payments_fn: Some(collect_payments),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new(callbacks);
        persister
            .store([1u8; 32], changeset)
            .expect("payment round must succeed");

        assert_eq!(sink.calls.load(Ordering::SeqCst), 1);
        let mut rows = sink.rows.lock().expect("sink lock").clone();
        rows.sort();
        assert_eq!(
            rows.len(),
            2,
            "exactly the overlay's delta rows — the snapshot's historical row must not ride along"
        );
        // BTreeMap order: default-id owner ([0; 32]) before [9; 32].
        let (owner, txid, amount, direction, status, memo) = &rows[0];
        assert_eq!(*owner, owner_id.to_buffer());
        assert_eq!(*txid, sent_txid);
        assert_eq!(*amount, 12_000);
        assert_eq!(*direction, 0, "Sent discriminant");
        assert_eq!(*status, 1, "Confirmed discriminant");
        assert_eq!(memo.as_deref(), Some("lunch"));
        let (owner, txid, amount, direction, status, memo) = &rows[1];
        assert_eq!(*owner, [9u8; 32]);
        assert_eq!(*txid, received_txid);
        assert_eq!(*amount, 7_500);
        assert_eq!(*direction, 1, "Received discriminant");
        assert_eq!(*status, 1, "Received entries record as Confirmed");
        assert!(memo.is_none());

        // A snapshot-only round (payments in the identity map, no
        // overlay) must NOT fire the callback — the bounded-work pin:
        // identity snapshots must not replay payment history.
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    identities: Some(id_cs),
                    ..Default::default()
                },
            )
            .expect("snapshot-only round must succeed");
        assert_eq!(sink.calls.load(Ordering::SeqCst), 1);

        // A payments-free round must not fire the callback at all.
        persister
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect("empty round must succeed");
        assert_eq!(sink.calls.load(Ordering::SeqCst), 1);
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn shielded_viewing_key_capability_requires_complete_callback_triplet() {
        let cb = PersistenceCallbacks {
            on_persist_shielded_viewing_keys_fn: Some(noop_persist_viewing_keys),
            on_load_shielded_viewing_keys_fn: Some(noop_load_viewing_keys),
            ..Default::default()
        };
        assert!(
            !declared_persister(cb, PersistenceCapabilities::SHIELDED_VIEWING_KEYS)
                .persistence_capabilities()
                .contains(PersistenceCapabilities::SHIELDED_VIEWING_KEYS)
        );

        let cb = PersistenceCallbacks {
            on_persist_shielded_viewing_keys_fn: Some(noop_persist_viewing_keys),
            on_load_shielded_viewing_keys_fn: Some(noop_load_viewing_keys),
            on_load_shielded_viewing_keys_free_fn: Some(noop_free_viewing_keys),
            ..Default::default()
        };
        assert!(
            declared_persister(cb, PersistenceCapabilities::SHIELDED_VIEWING_KEYS)
                .persistence_capabilities()
                .contains(PersistenceCapabilities::SHIELDED_VIEWING_KEYS)
        );
    }

    use crate::core_wallet_types::{free_wallet_changeset_ffi, WalletChangeSetFFI};
    use dashcore::blockdata::transaction::txin::TxIn;
    use dashcore::blockdata::transaction::txout::TxOut;
    use dashcore::blockdata::transaction::Transaction;
    use dashcore::consensus::encode::serialize;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::transaction::special_transaction::TransactionPayload;
    use dashcore::{BlockHash, OutPoint, Txid};
    use dashcore::{Network, ScriptBuf};
    use key_wallet::account::{Account, AccountType, StandardAccountType};
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{OutputRole, TransactionRecord};
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::wallet::Wallet;
    use key_wallet::Seed;

    /// Regression: restored pool addresses must be tagged with the
    /// WALLET's network, not the network the base58 string parses as.
    /// Devnet shares testnet's base58 prefixes, so a devnet wallet's
    /// persisted "y…" address parses as Testnet, and `require_network`
    /// only validates — it keeps the as-parsed tag. `Address` equality
    /// includes the network, so a Testnet-tagged restored key misses
    /// every runtime lookup built via `Address::from_script(script,
    /// Devnet)`: outputs paying restored addresses were matched
    /// (script-keyed `contains_script_pub_key` hits) but never credited
    /// as UTXOs (`get_address_info` missed) — a restored devnet wallet
    /// permanently lost the change of its own transactions.
    #[test]
    fn restored_address_info_is_tagged_with_wallet_network() {
        use std::ffi::CString;
        // A valid testnet-prefixed (0x8C, "y…") P2PKH address, as a
        // devnet wallet persists them.
        let addr = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA";
        let addr_c = CString::new(addr).unwrap();
        let path_c = CString::new("m/44'/1'/0'/1/0").unwrap();
        let entry = CoreAddressEntryFFI {
            public_key: [0u8; 48],
            public_key_len: 0,
            key_type_tag: 0,
            pool_type_tag: AddressPoolTypeTagFFI::Internal as u8,
            address_index: 0,
            is_used: false,
            address_base58: addr_c.as_ptr(),
            derivation_path: path_c.as_ptr(),
        };
        let info = unsafe { address_info_from_ffi(&entry, Network::Devnet) }
            .expect("restore must accept a testnet-prefixed string on devnet");
        let runtime_key =
            dashcore::Address::from_script(&info.address.script_pubkey(), Network::Devnet)
                .expect("p2pkh script must convert back to an address");
        assert_eq!(
            info.address, runtime_key,
            "restored address must be identical (network tag included) to the \
             runtime `from_script` lookup key"
        );
    }

    /// Pins the contract that an `InBlock` unresolved-asset-lock row
    /// projects onto the matching BIP44 account's in-memory
    /// `transactions()` map with the correct context — the precise
    /// invariant the chain-lock cascade depends on at the next CLSig
    /// after a wallet restart.
    #[test]
    fn restore_unresolved_records_inserts_inblock_record() {
        let mut wallet_info = test_managed_wallet_info_with_bip44(0);
        let tx = synthetic_minimal_tx();
        let txid = tx.txid();
        let tx_bytes = serialize(&tx);

        // Build a single `InBlock` row pointing at account 0.
        let mut tx_buf: Vec<u8> = tx_bytes.clone();
        let block_hash = [0x42u8; 32];
        let rec = UnresolvedAssetLockTxRecordFFI {
            account_index: 0,
            tx_bytes: tx_buf.as_mut_ptr(),
            tx_bytes_len: tx_buf.len(),
            context_raw: 2,
            block_height: 1475917,
            block_hash,
            block_timestamp: 1700000000,
            first_seen: 1699999000,
        };

        let stats = restore_unresolved_asset_lock_tx_records(&mut wallet_info, &[rec])
            .expect("restoration should not return an error for a well-formed row");
        assert_eq!(
            stats,
            UnresolvedRestoreStats {
                restored: 1,
                dropped_decode: 0,
                dropped_no_account: 0
            }
        );

        let account = wallet_info
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("BIP44 account 0 must exist on the synthetic wallet");
        let restored = account
            .transactions()
            .get(&txid)
            .expect("restored record must be in the in-memory map");
        match &restored.context {
            key_wallet::transaction_checking::TransactionContext::InBlock(info) => {
                assert_eq!(info.height(), 1475917);
                let actual_hash = info.block_hash();
                let actual_hash_bytes: &[u8; 32] = actual_hash.as_ref();
                assert_eq!(actual_hash_bytes, &block_hash);
            }
            other => panic!("expected InBlock context, got {:?}", other),
        }

        // Keep the buffer alive until after the read so the
        // `tx_bytes` pointer remains valid for the duration of
        // `restore_unresolved_asset_lock_tx_records`. The function
        // copies the decoded `Transaction` into the record, so the
        // original buffer can drop after the call returns — but we
        // keep it alive explicitly here to make the lifetime
        // contract obvious for reviewers.
        drop(tx_buf);
    }

    /// Pins that a no-matching-account row is counted but doesn't
    /// abort the load — important so a stray persisted row from a
    /// pruned account doesn't poison wallet load.
    #[test]
    fn restore_unresolved_records_skips_missing_account() {
        let mut wallet_info = test_managed_wallet_info_with_bip44(0);
        let tx = synthetic_minimal_tx();
        let mut tx_buf: Vec<u8> = serialize(&tx);

        let rec = UnresolvedAssetLockTxRecordFFI {
            account_index: 99, // not present
            tx_bytes: tx_buf.as_mut_ptr(),
            tx_bytes_len: tx_buf.len(),
            context_raw: 2,
            block_height: 1,
            block_hash: [0u8; 32],
            block_timestamp: 0,
            first_seen: 0,
        };

        let stats = restore_unresolved_asset_lock_tx_records(&mut wallet_info, &[rec])
            .expect("missing-account is a recoverable drop, not an error");
        assert_eq!(stats.restored, 0);
        assert_eq!(stats.dropped_no_account, 1);
        drop(tx_buf);
    }

    /// Where the asset lock in [`reloaded_after_unlocked_asset_lock`] returns
    /// its change.
    #[derive(Clone, Copy)]
    enum ChangeTo {
        /// The funding BIP44 account's own change pool.
        FundingAccount,
        /// The BIP32 account — not the one the restored record is filed under.
        OtherAccount,
    }

    const ASSET_LOCK_CREDITS: u64 = 60_000_000;
    const ASSET_LOCK_CHANGE: u64 = 39_999_000;

    /// A wallet that locked part of one confirmed coin into an asset lock
    /// (burn output at vout 0, the credit output in the payload) and got the
    /// rest back as change at vout 1, saw the lock only in the mempool (no
    /// InstantSend lock), and was then reloaded: the coins are restored, the
    /// lock's record is not, and the funding transaction comes back as an
    /// unresolved asset-lock record — what a store hands back after the app
    /// was killed between the broadcast and the lock. Returns the wallet, the
    /// funding transaction, and the outpoint of its change.
    fn reloaded_after_unlocked_asset_lock(
        rt: &tokio::runtime::Runtime,
        change_to: ChangeTo,
    ) -> (TestWalletContext, Transaction, OutPoint) {
        let mut ctx = TestWalletContext::new_random();
        let funding = Transaction::dummy(
            &ctx.receive_address,
            0..1,
            &[ASSET_LOCK_CREDITS + ASSET_LOCK_CHANGE + 1_000],
        );
        rt.block_on(ctx.check_transaction(
            &funding,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1,
                BlockHash::all_zeros(),
                1_700_000_000,
            )),
        ));

        let change_address = match change_to {
            ChangeTo::FundingAccount => ctx
                .managed_wallet
                .first_bip44_managed_account_mut()
                .expect("bip44 managed account")
                .next_change_address(Some(&ctx.xpub))
                .expect("bip44 change address"),
            ChangeTo::OtherAccount => {
                let xpub = ctx
                    .wallet
                    .accounts
                    .standard_bip32_accounts
                    .get(&ChildIndex::ZERO)
                    .expect("bip32 account")
                    .account_xpub;
                ctx.managed_wallet
                    .first_bip32_managed_account_mut()
                    .expect("bip32 managed account")
                    .next_receive_address(Some(&xpub))
                    .expect("bip32 receive address")
            }
        };
        let credit_to = TestWalletContext::new_random().receive_address;
        let lock = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: funding.txid(),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: 0xffffffff,
                witness: dashcore::Witness::default(),
            }],
            output: vec![
                TxOut {
                    value: ASSET_LOCK_CREDITS,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                },
                TxOut {
                    value: ASSET_LOCK_CHANGE,
                    script_pubkey: change_address.script_pubkey(),
                },
            ],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![TxOut {
                    value: ASSET_LOCK_CREDITS,
                    script_pubkey: credit_to.script_pubkey(),
                }]),
            )),
        };
        let seen = rt.block_on(ctx.check_transaction(&lock, TransactionContext::Mempool));
        assert!(seen.is_relevant, "the asset lock must be the wallet's");
        let change = OutPoint {
            txid: lock.txid(),
            vout: 1,
        };

        // Reload: the in-memory records go, the coins stay.
        for account in ctx.managed_wallet.accounts.all_funding_accounts_mut() {
            account.transactions_mut().remove(&lock.txid());
        }
        restore_mempool_lock_record(&mut ctx.managed_wallet, &lock);

        (ctx, lock, change)
    }

    /// Restore `tx` as an unresolved asset-lock record at account index 0,
    /// as a store does for a lock it last saw in the mempool.
    fn restore_mempool_lock_record(wallet_info: &mut ManagedWalletInfo, tx: &Transaction) {
        let mut tx_buf = serialize(tx);
        let rec = UnresolvedAssetLockTxRecordFFI {
            account_index: 0,
            tx_bytes: tx_buf.as_mut_ptr(),
            tx_bytes_len: tx_buf.len(),
            context_raw: 0,
            block_height: 0,
            block_hash: [0u8; 32],
            block_timestamp: 0,
            first_seen: 1_700_000_100,
        };
        let stats = restore_unresolved_asset_lock_tx_records(wallet_info, &[rec])
            .expect("a well-formed row restores");
        assert_eq!(stats.restored, 1);
        drop(tx_buf);
    }

    /// Every account's record of `txid` — the slices the bridge re-reads
    /// from the wallet when an InstantSend lock arrives for a known
    /// transaction.
    fn wallet_slices(wallet_info: &ManagedWalletInfo, txid: &Txid) -> Vec<TransactionRecord> {
        wallet_info
            .accounts
            .all_accounts()
            .into_iter()
            .filter_map(|account| account.transactions().get(txid).cloned())
            .collect()
    }

    /// The coins a store adds or refreshes for `records`, as
    /// `(outpoint, height, is_confirmed, is_instantlocked)` — read through the
    /// same projection the Swift and Kotlin stores apply.
    fn stored_coin_flags(records: Vec<TransactionRecord>) -> Vec<(OutPoint, u32, bool, bool)> {
        let cs = platform_wallet::changeset::CoreChangeSet {
            records: records.clone(),
            account_records: records,
            ..Default::default()
        };
        let ffi = WalletChangeSetFFI::from_changeset(&cs);
        let mut flags = Vec::new();
        let accounts: &[_] = if ffi.accounts.is_null() {
            &[]
        } else {
            unsafe { slice::from_raw_parts(ffi.accounts, ffi.accounts_count) }
        };
        for account in accounts {
            if account.utxos_added.is_null() {
                continue;
            }
            let utxos =
                unsafe { slice::from_raw_parts(account.utxos_added, account.utxos_added_count) };
            for utxo in utxos {
                flags.push((
                    OutPoint {
                        txid: Txid::from_byte_array(utxo.outpoint.txid),
                        vout: utxo.outpoint.vout,
                    },
                    utxo.height,
                    utxo.is_confirmed,
                    utxo.is_instantlocked,
                ));
            }
        }
        unsafe { free_wallet_changeset_ffi(&ffi) };
        flags
    }

    /// The restored record names the change the lock pays back to its own
    /// account — the only coin of the lock that account holds — and nothing
    /// else: not the burn output, not the credit output.
    #[test]
    fn should_name_the_held_change_on_a_restored_lock_record() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (ctx, lock, change) = reloaded_after_unlocked_asset_lock(&rt, ChangeTo::FundingAccount);

        let record = ctx
            .managed_wallet
            .first_bip44_managed_account()
            .expect("bip44 managed account")
            .transactions()
            .get(&lock.txid())
            .expect("restored record");
        assert_eq!(record.output_details.len(), 1);
        let detail = &record.output_details[0];
        assert_eq!(detail.index, change.vout);
        assert_eq!(detail.role, OutputRole::Change);
        assert_eq!(detail.value, ASSET_LOCK_CHANGE);
    }

    #[test]
    fn should_keep_stored_accounting_when_a_restored_lock_gains_finality() {
        use platform_wallet::changeset::record_accounting;

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (mut ctx, lock, change) =
            reloaded_after_unlocked_asset_lock(&rt, ChangeTo::FundingAccount);
        assert!(ctx
            .managed_wallet
            .mark_instant_send_utxos(&lock.txid(), &InstantLock::default()));

        let records = wallet_slices(&ctx.managed_wallet, &lock.txid());
        assert!(!records.is_empty());
        assert!(
            records
                .iter()
                .all(|record| record_accounting(record).is_none()),
            "held change without spent-input ownership must not overwrite stored accounting"
        );
        assert!(stored_coin_flags(records).contains(&(change, 0, false, true)));
    }

    /// A change coin the account no longer holds gets no detail: a store
    /// whose row for it is already gone would insert it as unspent.
    #[test]
    fn should_leave_a_coin_no_longer_held_off_a_restored_lock_record() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (mut ctx, lock, change) =
            reloaded_after_unlocked_asset_lock(&rt, ChangeTo::FundingAccount);
        let account = ctx
            .managed_wallet
            .first_bip44_managed_account_mut()
            .expect("bip44 managed account");
        account.utxos.remove(&change);
        account.transactions_mut().remove(&lock.txid());
        restore_mempool_lock_record(&mut ctx.managed_wallet, &lock);

        let record = ctx
            .managed_wallet
            .first_bip44_managed_account()
            .expect("bip44 managed account")
            .transactions()
            .get(&lock.txid())
            .expect("restored record");
        assert!(record.output_details.is_empty());
    }

    /// The block that confirms a restored lock reaches the store: the change
    /// is written back confirmed, at the block's height.
    #[test]
    fn should_store_the_change_confirmed_when_a_restored_lock_is_mined() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (mut ctx, lock, change) =
            reloaded_after_unlocked_asset_lock(&rt, ChangeTo::FundingAccount);

        let result = rt.block_on(ctx.check_transaction(
            &lock,
            TransactionContext::InBlock(BlockInfo::new(500, BlockHash::all_zeros(), 1_700_000_500)),
        ));
        let records = result
            .new_records
            .into_iter()
            .chain(result.updated_records)
            .collect();

        let flags = stored_coin_flags(records);
        assert!(
            flags.contains(&(change, 500, true, false)),
            "the store must receive the change as confirmed at 500, got {flags:?}"
        );
    }

    /// An InstantSend lock arriving for a restored lock reaches the store:
    /// the change is written back locked, so it is spendable before the
    /// block.
    #[test]
    fn should_store_the_change_locked_when_a_restored_lock_gets_its_instant_lock() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (mut ctx, lock, change) =
            reloaded_after_unlocked_asset_lock(&rt, ChangeTo::FundingAccount);

        assert!(ctx
            .managed_wallet
            .mark_instant_send_utxos(&lock.txid(), &InstantLock::default()));

        let flags = stored_coin_flags(wallet_slices(&ctx.managed_wallet, &lock.txid()));
        assert!(
            flags.contains(&(change, 0, false, true)),
            "the store must receive the change as InstantSend-locked, got {flags:?}"
        );
    }

    /// Change paid to another account than the one the restored record is
    /// filed under: the restored record does not claim it, and the block
    /// still reaches the store through that account's own record.
    #[test]
    fn should_store_another_accounts_change_confirmed_when_a_restored_lock_is_mined() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (mut ctx, lock, change) =
            reloaded_after_unlocked_asset_lock(&rt, ChangeTo::OtherAccount);
        let restored = ctx
            .managed_wallet
            .first_bip44_managed_account()
            .expect("bip44 managed account")
            .transactions()
            .get(&lock.txid())
            .expect("restored record");
        assert!(restored.output_details.is_empty());

        let result = rt.block_on(ctx.check_transaction(
            &lock,
            TransactionContext::InBlock(BlockInfo::new(500, BlockHash::all_zeros(), 1_700_000_500)),
        ));
        let records = result
            .new_records
            .into_iter()
            .chain(result.updated_records)
            .collect();

        let flags = stored_coin_flags(records);
        assert!(
            flags.contains(&(change, 500, true, false)),
            "the store must receive the other account's change as confirmed, got {flags:?}"
        );
    }

    /// Helper: build a `ManagedWalletInfo` with a single BIP44
    /// account at `index`. Uses a hard-coded valid xpub so the
    /// construction is deterministic; the test cares about the
    /// `transactions()` map structure, not key material.
    fn test_managed_wallet_info_with_bip44(index: u32) -> ManagedWalletInfo {
        // Derive a valid testnet xpub from the canonical
        // `abandon × 11 about` BIP-39 vector so the construction is
        // reproducible and doesn't depend on a hand-typed
        // base58-checked string. Same pattern the upstream
        // `account_collection_test.rs` uses.
        let mnemonic = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector must parse");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed)
            .expect("master derivation must succeed");
        let xpub = ExtendedPubKey::from_priv(&master);
        let account = Account::from_xpub(
            None,
            AccountType::Standard {
                index: ChildIndex::new(index).expect("test account index is a valid child index"),
                standard_account_type: StandardAccountType::BIP44Account,
            },
            xpub,
            Network::Testnet,
        )
        .expect("Account::from_xpub on a valid xpub must succeed");
        let mut accounts = key_wallet::AccountCollection::new();
        accounts
            .insert(account)
            .expect("inserting the single account must succeed");
        let wallet = Wallet::new_external_signable(Network::Testnet, [0u8; 32], accounts);
        ManagedWalletInfo::from_wallet(&wallet, 0)
    }

    /// Same construction as `test_managed_wallet_info_with_bip44` but with a
    /// single account of the given standard/DashPay `account_type` — the
    /// pooled-restore tests need wallets whose ONLY account is a non-BIP44
    /// family, because that's exactly the shape the pooled builder produces
    /// when it skips absent source families.
    fn test_managed_wallet_info_with_account(account_type: AccountType) -> ManagedWalletInfo {
        let mnemonic = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector must parse");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed)
            .expect("master derivation must succeed");
        let xpub = ExtendedPubKey::from_priv(&master);
        let account = Account::from_xpub(None, account_type, xpub, Network::Testnet)
            .expect("Account::from_xpub on a valid xpub must succeed");
        let mut accounts = key_wallet::AccountCollection::new();
        accounts
            .insert(account)
            .expect("inserting the single account must succeed");
        let wallet = Wallet::new_external_signable(Network::Testnet, [0u8; 32], accounts);
        ManagedWalletInfo::from_wallet(&wallet, 0)
    }

    /// A lock funded EXCLUSIVELY from a BIP32 account (the pooled builder
    /// skips absent families, so no BIP44 account exists at the index) must
    /// restore into `standard_bip32_accounts` — the pre-fix bridge only
    /// consulted BIP44 and dropped the record, leaving an already-broadcast
    /// lock unrecoverable after restart.
    #[test]
    fn restore_routes_to_bip32_when_indexed_bip44_absent() {
        let mut wallet_info = test_managed_wallet_info_with_account(AccountType::Standard {
            index: ChildIndex::new_const(7),
            standard_account_type: StandardAccountType::BIP32Account,
        });
        let tx = synthetic_minimal_tx();
        let txid = tx.txid();
        let mut tx_buf: Vec<u8> = serialize(&tx);

        let rec = UnresolvedAssetLockTxRecordFFI {
            account_index: 7,
            tx_bytes: tx_buf.as_mut_ptr(),
            tx_bytes_len: tx_buf.len(),
            context_raw: 2,
            block_height: 1475917,
            block_hash: [0x42u8; 32],
            block_timestamp: 1700000000,
            first_seen: 1699999000,
        };

        let stats = restore_unresolved_asset_lock_tx_records(&mut wallet_info, &[rec])
            .expect("restoration should not error");
        assert_eq!(
            stats.restored, 1,
            "the BIP32-only record must restore, not drop"
        );
        assert!(
            wallet_info
                .accounts
                .standard_bip32_accounts
                .get(&ChildIndex::new_const(7))
                .expect("BIP32 account 7 must exist")
                .transactions()
                .contains_key(&txid),
            "the restored record must land in the BIP32 account the proof lookup searches"
        );
        drop(tx_buf);
    }

    /// A lock funded EXCLUSIVELY from a DashPay receiving account (no
    /// standard account exists at the tracked index at all) must restore
    /// into a receival account — the proof lookup scans them by txid,
    /// ignoring the tracked source index, so any receival account makes the
    /// record findable again after restart.
    #[test]
    fn restore_routes_to_dashpay_receival_when_indexed_standard_absent() {
        let mut wallet_info =
            test_managed_wallet_info_with_account(AccountType::DashpayReceivingFunds {
                index: ChildIndex::new_const(2),
                user_identity_id: [0x11u8; 32],
                friend_identity_id: [0x22u8; 32],
            });
        let tx = synthetic_minimal_tx();
        let txid = tx.txid();
        let mut tx_buf: Vec<u8> = serialize(&tx);

        let rec = UnresolvedAssetLockTxRecordFFI {
            // Tracked source index that matches NO standard account.
            account_index: 3,
            tx_bytes: tx_buf.as_mut_ptr(),
            tx_bytes_len: tx_buf.len(),
            context_raw: 2,
            block_height: 1475917,
            block_hash: [0x42u8; 32],
            block_timestamp: 1700000000,
            first_seen: 1699999000,
        };

        let stats = restore_unresolved_asset_lock_tx_records(&mut wallet_info, &[rec])
            .expect("restoration should not error");
        assert_eq!(
            stats.restored, 1,
            "the DashPay-only record must restore, not drop"
        );
        assert!(
            wallet_info
                .accounts
                .dashpay_receival_accounts
                .values()
                .any(|account| account.transactions().contains_key(&txid)),
            "the restored record must land in a receival account (searched by txid)"
        );
        drop(tx_buf);
    }

    /// Same reproducible testnet xpub as `test_managed_wallet_info_with_bip44`,
    /// wrapped as a `ProviderOwnerKeys` account so the managed collection
    /// ends up with a `provider_owner_keys` account carrying its address
    /// pool — the restore target the provider arms route into.
    fn test_managed_wallet_info_with_provider_owner() -> ManagedWalletInfo {
        ManagedWalletInfo::from_wallet(&test_wallet_with_provider_owner(), 0)
    }

    fn test_wallet_with_provider_owner() -> Wallet {
        let mnemonic = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector must parse");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed)
            .expect("master derivation must succeed");
        let xpub = ExtendedPubKey::from_priv(&master);
        let account =
            Account::from_xpub(None, AccountType::ProviderOwnerKeys, xpub, Network::Testnet)
                .expect("Account::from_xpub on a valid xpub must succeed");
        let mut accounts = key_wallet::AccountCollection::new();
        accounts
            .insert(account)
            .expect("inserting the provider-owner account must succeed");
        Wallet::new_external_signable(Network::Testnet, [0u8; 32], accounts)
    }

    /// Restore-arm coverage (PR #4120): a persisted core-address-pool row
    /// targeting a PROVIDER account (`ProviderOwnerKeys`) must rehydrate
    /// its used-flag + beyond-gap index into
    /// `wallet_info.accounts.provider_owner_keys`'s pool. Pins the provider
    /// arms so a regression back to the funds-only match — which dropped
    /// these rows with a "no matching funds account" warn — is caught.
    #[test]
    fn provider_owner_address_pool_round_trips_used_and_highest_index() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use std::ffi::CString;

        let wallet = test_wallet_with_provider_owner();
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

        // Read the managed provider-owner pool's actual type so the staged
        // FFI pool routes to it regardless of the pool-type convention.
        let (pool_type, first_underived) = {
            let owner = wallet_info
                .accounts
                .provider_owner_keys
                .as_mut()
                .expect("managed provider-owner account must exist");
            let pool = &owner.managed_account_type_mut().address_pools_mut()[0];
            let first_underived = pool.highest_generated().map_or(0, |h| h + 1);
            (pool.pool_type(), first_underived)
        };
        let pool_type_tag: u8 = match pool_type {
            AddressPoolType::External => 0,
            AddressPoolType::Internal => 1,
            AddressPoolType::Absent => 2,
            AddressPoolType::AbsentHardened => 3,
        };

        // A used address at the first index past the pre-derived gap window;
        // key-wallet refuses a row that would leave a gap before it.
        let restored_index = first_underived;
        let addr_c = CString::new("yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA").unwrap();
        let path_c = CString::new(format!("m/9'/1'/2'/{restored_index}")).unwrap();
        let row = CoreAddressEntryFFI {
            public_key: [0u8; 48],
            public_key_len: 0,
            key_type_tag: 0,
            pool_type_tag,
            address_index: restored_index,
            is_used: true,
            address_base58: addr_c.as_ptr(),
            derivation_path: path_c.as_ptr(),
        };
        let no_xpub: &[u8] = &[];
        let pool = AccountAddressPoolFFI {
            account: build_account_spec_ffi(&AccountType::ProviderOwnerKeys, no_xpub),
            pool_type_tag,
            addresses_ptr: &row,
            addresses_count: 1,
        };
        let pools = [pool];

        // SAFETY: `row` / `addr_c` / `path_c` outlive the call below.
        let stats = unsafe {
            restore_core_address_pools(
                &wallet,
                &mut wallet_info,
                &pools,
                Network::Testnet,
                &[0u8; 32],
            )
        }
        .expect("restore must succeed for a well-formed provider pool");
        assert_eq!(
            stats,
            AddressPoolRestoreStats {
                routed: 1,
                dropped: 0,
                ..Default::default()
            },
            "the single provider-owner row must route into the managed pool, not drop"
        );

        // The used-flag + beyond-gap index must now live on the managed pool.
        let owner = wallet_info
            .accounts
            .provider_owner_keys
            .as_mut()
            .expect("managed provider-owner account must exist");
        let mut pools_mut = owner.managed_account_type_mut().address_pools_mut();
        let restored = pools_mut
            .iter_mut()
            .find(|p| p.pool_type() == pool_type)
            .expect("the provider-owner pool must exist");
        assert!(
            restored.addresses()[&restored_index].is_used(),
            "the used index must be restored into the pool"
        );
        assert_eq!(
            restored.highest_used(),
            Some(restored_index),
            "highest_used must reflect the restored used index"
        );
        assert!(
            restored
                .highest_generated()
                .is_some_and(|h| h >= restored_index),
            "highest_generated must advance past the pre-derived gap window"
        );

        drop(addr_c);
        drop(path_c);
    }

    /// A staged provider special tx must round-trip its persisted in-block
    /// position (rust-dashcore#891) onto the rebuilt record's `BlockInfo`,
    /// so the masternode aggregation keeps Core's same-block apply order
    /// across restarts — and a pre-field row (`has_block_position: false`)
    /// must restore with `position() == None`.
    #[test]
    fn provider_special_tx_restore_round_trips_block_position() {
        use dashcore::blockdata::transaction::special_transaction::provider_update_service::ProviderUpdateServicePayload;
        use dashcore::transaction::TransactionPayload;

        let payload = ProviderUpdateServicePayload {
            version: 1,
            mn_type: None,
            pro_tx_hash: dashcore::Txid::from_byte_array([7u8; 32]),
            service_address: dashcore::sml::masternode_list_entry::MasternodeNetInfo::Legacy(
                std::net::SocketAddr::new(
                    std::net::Ipv6Addr::from(42u128.to_le_bytes()).into(),
                    19999,
                ),
            ),
            script_payout: ScriptBuf::new(),
            inputs_hash: [3u8; 32].into(),
            platform_node_id: None,
            platform_p2p_port: None,
            platform_http_port: None,
            payload_sig: [0u8; 96].into(),
        };
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(
                TransactionPayload::ProviderUpdateServicePayloadType(payload),
            ),
        };
        let mut tx_bytes = serialize(&tx);

        for (has_position, expected) in [(true, Some(5u32)), (false, None)] {
            let entry = ProviderSpecialTxRestoreEntryFFI {
                tx_bytes: tx_bytes.as_mut_ptr(),
                tx_bytes_len: tx_bytes.len(),
                context_raw: 2,
                block_height: 900,
                block_hash: [9u8; 32],
                block_timestamp: 1_700_000_000,
                block_position: 5,
                has_block_position: has_position,
                first_seen: 0,
            };

            let mut wallet_info = test_managed_wallet_info_with_provider_owner();
            let stats = restore_provider_special_txs(&mut wallet_info, &[entry])
                .expect("staged provider tx must restore");
            assert_eq!(
                stats.restored, 1,
                "the record must land on a provider account"
            );

            let record = wallet_info
                .accounts
                .provider_owner_keys
                .as_ref()
                .expect("provider-owner account must exist")
                .transactions()
                .get(&tx.txid())
                .expect("restored record must be resident");
            assert_eq!(
                record.context.block_info().and_then(|b| b.position()),
                expected,
                "restored BlockInfo position must mirror the persisted row \
                 (has_block_position = {has_position})"
            );
        }
    }

    /// Build a minimal P2PKH `AddressInfo` carrying `public_key`, keyed
    /// off `index`. The address is the P2PKH payload of a 20-byte hash
    /// seeded from `index` (exactly how the pools build platform-node /
    /// provider-key entries) so it base58-round-trips through
    /// [`address_info_from_ffi`], which re-parses the rendered string and
    /// rebuilds the address from its script.
    fn typed_key_test_address_info(index: u32, public_key: Option<PublicKeyType>) -> AddressInfo {
        let mut h = [0u8; 20];
        h[0] = index as u8;
        h[1] = (index >> 8) as u8;
        let payload =
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array(h));
        let address = dashcore::Address::new(Network::Testnet, payload);
        AddressInfo {
            address,
            public_key,
            index,
            path: DerivationPath::from_str(&format!("m/9'/1'/2'/{}", index))
                .expect("static derivation path must parse"),
            state: AddressState::Available,
        }
    }

    /// Push `key` at `index` through the FFI row round-trip
    /// (`build_core_address_entry_ffi` → `address_info_from_ffi`), returning
    /// the decoded row's typed key.
    fn round_trip_typed_key(index: u32, key: PublicKeyType) -> Option<PublicKeyType> {
        let info = typed_key_test_address_info(index, Some(key));
        let mut owned: Vec<CString> = Vec::new();
        let entry = build_core_address_entry_ffi(
            &info,
            AddressPoolTypeTagFFI::AbsentHardened as u8,
            false,
            &mut owned,
        )
        .expect("build_core_address_entry_ffi must succeed");
        // SAFETY: the address / path c-strings live in `owned`, kept alive
        // until after this decode.
        let restored = unsafe { address_info_from_ffi(&entry, Network::Testnet) }
            .expect("address_info_from_ffi must decode the row");
        drop(owned);
        restored.public_key
    }

    /// A BLS (48B) operator key, an Ed25519 (32B) platform-node key, and an
    /// ECDSA (33B) control must each survive the widened
    /// [`CoreAddressEntryFFI`] round-trip byte-for-byte and decode typed
    /// correctly. This is what lets the seedless masternode-ownership scan match a
    /// ProRegTx `platform_node_id` after restore (replacing the old
    /// 33-byte-slot merge that only preserved a pre-derived key).
    #[test]
    fn typed_public_key_survives_ffi_round_trip() {
        let (bls_idx, eddsa_idx, ecdsa_idx) = (3, 4, 5);
        let bls = vec![0xABu8; 48];
        let eddsa = vec![0xCDu8; 32];
        let ecdsa = vec![0x02u8; 33];

        let out_bls = round_trip_typed_key(bls_idx, PublicKeyType::BLS(bls.clone()));
        match out_bls {
            Some(PublicKeyType::BLS(bytes)) => {
                assert_eq!(bytes, bls, "BLS operator key must survive byte-for-byte")
            }
            other => panic!("expected a typed BLS key after round-trip, got {:?}", other),
        }

        let out_ed = round_trip_typed_key(eddsa_idx, PublicKeyType::EdDSA(eddsa.clone()));
        match out_ed {
            Some(PublicKeyType::EdDSA(bytes)) => {
                assert_eq!(
                    bytes, eddsa,
                    "Ed25519 platform-node key must survive byte-for-byte"
                )
            }
            other => panic!(
                "expected a typed EdDSA key after round-trip, got {:?}",
                other
            ),
        }

        let out_ec = round_trip_typed_key(ecdsa_idx, PublicKeyType::ECDSA(ecdsa.clone()));
        match out_ec {
            Some(PublicKeyType::ECDSA(bytes)) => {
                assert_eq!(bytes, ecdsa, "ECDSA control key must survive byte-for-byte")
            }
            other => panic!(
                "expected a typed ECDSA key after round-trip, got {:?}",
                other
            ),
        }
    }

    /// Pin what the persisted address row does to `AddressState`.
    /// `CoreAddressEntryFFI` carries a single `is_used` bool, so only
    /// `Used` and `Available` survive a save/load cycle intact.
    /// `Reserved { .. }` flattens to used: the row is a reuse guard, and a
    /// reload must never hand out an address that was handed out (the
    /// two-step DashPay contact payment reserves its address across the
    /// broadcast). A released reservation is stored as `Available`.
    #[test]
    fn address_state_round_trip_keeps_used_and_flattens_reserved() {
        for (state, expected) in [
            (AddressState::Available, AddressState::Available),
            (AddressState::Used, AddressState::Used),
            (
                AddressState::Reserved { at: 1_700_000_000 },
                AddressState::Used,
            ),
        ] {
            let mut info = typed_key_test_address_info(11, None);
            info.state = state;

            let mut owned: Vec<CString> = Vec::new();
            let entry = build_core_address_entry_ffi(
                &info,
                AddressPoolTypeTagFFI::AbsentHardened as u8,
                false,
                &mut owned,
            )
            .expect("build_core_address_entry_ffi must succeed");
            // SAFETY: the address / path c-strings live in `owned`, kept
            // alive until after this decode.
            let restored = unsafe { address_info_from_ffi(&entry, Network::Testnet) }
                .expect("address_info_from_ffi must decode the row");
            drop(owned);

            assert_eq!(
                restored.state, expected,
                "{:?} must restore as {:?} through the persisted row",
                state, expected
            );
        }
    }

    /// `account_xpub` must survive the persist→restore byte round-trip — it is
    /// the key the seed-binding self-check (`PlatformWallet::verify_seed_binds`)
    /// later compares the resolver-derived xpub against, so a corrupted restore
    /// would silently make a correct seed fail to bind. This drives the exact
    /// production chain: the store side bincode-encodes the account xpub
    /// (`build_account_specs_for_callback`), and the restore side decodes it from
    /// `AccountSpecFFI.account_xpub_bytes` and rebuilds the account via
    /// `Account::from_xpub` (`build_wallet_start_state`). Pins that both ends use
    /// the same bincode config and that `Account::from_xpub` preserves the xpub.
    /// (Asserted here at the FFI persister layer, where the bytes round-trip
    /// actually happens — `load_from_persistor` itself only sees decoded structs.)
    #[test]
    fn account_xpub_survives_persist_restore_round_trip() {
        let mnemonic = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("static BIP-39 vector must parse");
        let seed = mnemonic.to_seed("");
        let wallet = Wallet::from_seed(
            Seed::new(*seed),
            Network::Testnet,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
        )
        .expect("seeded wallet");
        let wallet_id = wallet.wallet_id;
        let source = wallet
            .get_bip44_account(ChildIndex::ZERO)
            .expect("a Default-created wallet has BIP44 account 0");
        let account_type = source.account_type;
        let expected_xpub = source.account_xpub;

        // Store side: encode the xpub exactly as the callback producer does.
        let xpub_bytes =
            bincode::encode_to_vec(expected_xpub, config::standard()).expect("encode account xpub");
        // The C struct the host hands back on restore.
        let spec = build_account_spec_ffi(&account_type, &xpub_bytes);

        // Restore side: reconstruct the account type + decode the xpub exactly as
        // `build_wallet_start_state` does, then rebuild via `Account::from_xpub`.
        let restored_type =
            account_type_from_spec(&spec).expect("account type tag round-trips through the spec");
        let raw = unsafe { slice_from_raw(spec.account_xpub_bytes, spec.account_xpub_bytes_len) };
        let (decoded_xpub, _): (ExtendedPubKey, usize) = bincode::decode_from_slice(
            raw,
            config::standard().with_limit::<ACCOUNT_XPUB_DECODE_LIMIT_BYTES>(),
        )
        .expect("decode account xpub");
        assert_eq!(
            decoded_xpub, expected_xpub,
            "the bincode round-trip must preserve the account xpub byte-for-byte"
        );
        let restored = Account::from_xpub(
            Some(wallet_id),
            restored_type,
            decoded_xpub,
            Network::Testnet,
        )
        .expect("Account::from_xpub on the restored xpub must succeed");
        assert_eq!(
            restored.account_xpub, expected_xpub,
            "the restored account's xpub must equal the original — the key verify_seed_binds binds against"
        );
    }

    /// `build_wallet_start_state` rebuilds the BLS operator-key and EdDSA
    /// platform-node-key accounts watch-only from their bincode-encoded specs.
    #[test]
    fn provider_key_accounts_survive_restore_round_trip() {
        let wallet = Wallet::from_seed(
            Seed::new([0x42; 64]),
            Network::Testnet,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
        )
        .expect("seeded wallet");
        let bls = wallet
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .expect("a Default-created wallet has a BLS provider account")
            .bls_public_key
            .clone();
        let eddsa = wallet
            .accounts
            .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
            .expect("a Default-created wallet has an EdDSA provider account")
            .ed25519_public_key
            .clone();
        let bls_bytes = bincode::encode_to_vec(&bls, config::standard()).expect("encode BLS xpub");
        let eddsa_bytes =
            bincode::encode_to_vec(&eddsa, config::standard()).expect("encode EdDSA xpub");
        let specs = [
            build_account_spec_ffi(&AccountType::ProviderOperatorKeys, &bls_bytes),
            build_account_spec_ffi(&AccountType::ProviderPlatformKeys, &eddsa_bytes),
        ];
        let entry = WalletRestoreEntryFFI {
            wallet_id: wallet.wallet_id,
            accounts: specs.as_ptr(),
            accounts_count: specs.len(),
            ..Default::default()
        };

        let (state, _) =
            build_wallet_start_state(&entry).expect("provider key accounts must restore");

        let restored_bls = state
            .wallet
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .expect("BLS provider account must be rebuilt");
        let restored_bls_bytes =
            bincode::encode_to_vec(&restored_bls.bls_public_key, config::standard())
                .expect("encode restored BLS xpub");
        assert_eq!(restored_bls_bytes, bls_bytes);
        assert_eq!(
            restored_bls.parent_wallet_id.as_deref(),
            Some(&wallet.wallet_id[..])
        );
        assert!(restored_bls.is_watch_only);
        let restored_eddsa = state
            .wallet
            .accounts
            .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
            .expect("EdDSA provider account must be rebuilt");
        assert_eq!(restored_eddsa.ed25519_public_key, eddsa);
        assert_eq!(
            restored_eddsa.parent_wallet_id.as_deref(),
            Some(&wallet.wallet_id[..])
        );
        assert!(restored_eddsa.is_watch_only);
    }

    /// A coin stored unconfirmed under a transaction the store has in a block
    /// this wallet has processed is restored confirmed at that block's
    /// height; one under an InstantSend-locked transaction is restored
    /// locked; one under a mempool transaction, an unknown context, or a
    /// block beyond this wallet's processed height is restored as stored.
    #[test]
    fn should_restore_a_coin_as_final_as_its_stored_transaction() {
        let wallet = Wallet::from_seed(
            Seed::new([0x42; 64]),
            Network::Testnet,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
        )
        .expect("seeded wallet");
        let bip44 = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let xpub = wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 account")
            .account_xpub;
        let xpub_bytes = bincode::encode_to_vec(xpub, config::standard()).expect("encode xpub");
        let specs = [build_account_spec_ffi(&bip44, &xpub_bytes)];
        let script = TestWalletContext::new_random()
            .receive_address
            .script_pubkey();
        let coin =
            |txid_byte: u8, parent_context: u32, parent_block_height: u32| UtxoRestoreEntryFFI {
                type_tag: specs[0].type_tag,
                standard_tag: specs[0].standard_tag,
                account_index: specs[0].index,
                registration_index: specs[0].registration_index,
                key_class: specs[0].key_class,
                user_identity_id: specs[0].user_identity_id,
                friend_identity_id: specs[0].friend_identity_id,
                prev_txid: [txid_byte; 32],
                vout: 1,
                value_duffs: 1_000_000,
                script_pubkey: script.as_bytes().as_ptr(),
                script_pubkey_len: script.len(),
                height: 0,
                is_coinbase: false,
                is_confirmed: false,
                is_instantlocked: false,
                is_locked: false,
                parent_context,
                parent_block_height,
            };
        let utxos = [
            coin(1, TX_CONTEXT_RAW_IN_BLOCK, 500),
            coin(2, TX_CONTEXT_RAW_INSTANT_SEND, 0),
            coin(3, 0, 0),
            coin(4, TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK, 600),
            coin(5, 7, 700),
            coin(6, TX_CONTEXT_RAW_IN_BLOCK, 2_000),
        ];
        let entry = WalletRestoreEntryFFI {
            wallet_id: wallet.wallet_id,
            network: Network::Testnet.into(),
            accounts: specs.as_ptr(),
            accounts_count: specs.len(),
            utxos: utxos.as_ptr(),
            utxos_count: utxos.len(),
            synced_height: 1_000,
            last_processed_height: 1_000,
            ..Default::default()
        };

        let (state, _) = build_wallet_start_state(&entry).expect("the wallet restores");

        let account = state
            .wallet_info
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 managed account");
        let restored = |txid_byte: u8| {
            account
                .utxos
                .get(&OutPoint {
                    txid: Txid::from_byte_array([txid_byte; 32]),
                    vout: 1,
                })
                .expect("the coin is restored")
        };
        let in_block = restored(1);
        assert!(in_block.is_confirmed);
        assert_eq!(in_block.height, 500);
        let locked = restored(2);
        assert!(locked.is_instantlocked);
        assert!(!locked.is_confirmed);
        let mempool = restored(3);
        assert!(!mempool.is_confirmed);
        assert!(!mempool.is_instantlocked);
        let chain_locked = restored(4);
        assert!(chain_locked.is_confirmed);
        assert_eq!(chain_locked.height, 600);
        let unknown_context = restored(5);
        assert!(!unknown_context.is_confirmed);
        assert!(!unknown_context.is_instantlocked);
        let above_this_wallet = restored(6);
        assert!(!above_this_wallet.is_confirmed);
    }

    /// A dead send and one that is too old are not replayed, and neither their
    /// coins nor those of a send built on one are in the restored wallet. The
    /// host's coin rows decide that: a host that hands over none gets every
    /// send and every coin.
    #[test]
    fn should_leave_dead_sends_and_their_coins_out_only_on_the_hosts_rows() {
        let wallet = Wallet::from_seed(
            Seed::new([0x42; 64]),
            Network::Testnet,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
        )
        .expect("seeded wallet");
        let bip44 = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let xpub_bytes = bincode::encode_to_vec(xpub, config::standard()).expect("encode xpub");
        let specs = [build_account_spec_ffi(&bip44, &xpub_bytes)];
        let script = TestWalletContext::new_random()
            .receive_address
            .script_pubkey();

        let funding = |byte: u8| OutPoint::new(Txid::from_byte_array([byte; 32]), 0);
        let spending = |inputs: &[OutPoint]| dashcore::Transaction {
            version: 2,
            lock_time: 0,
            input: inputs
                .iter()
                .map(|previous_output| dashcore::TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let newer = spending(&[funding(1)]);
        let older = spending(&[funding(2)]);
        let lost = spending(&[funding(3), funding(4)]);
        // Not offered: its only coin is the winner's. An offered send is built on its change.
        let related = spending(&[funding(5)]);
        let child = spending(&[OutPoint::new(related.txid(), 0), funding(6)]);
        // Its coin is its own, but no node keeps it any more.
        let forgotten = spending(&[funding(8)]);
        // As old, but its change is confirmed, so only its own row is behind.
        let settled = spending(&[funding(10)]);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_secs();
        let transactions = [
            &newer, &older, &lost, &child, &forgotten, &settled, &related,
        ];
        let mut bodies = transactions.map(serialize);
        let records: Vec<_> = transactions
            .iter()
            .zip(&mut bodies)
            .zip([now, 1, 2, 3, 4, 5, 0])
            .map(|((tx, body), first_seen)| UnconfirmedOutgoingTxRecordFFI {
                txid: *tx.txid().as_byte_array(),
                tx_bytes: body.as_mut_ptr(),
                tx_bytes_len: body.len(),
                first_seen,
            })
            .collect();
        let (offered, related_records) = records.split_at(6);
        let claim = |coin, spending_txid, spender_context| UnconfirmedInputCoinFFI {
            outpoint: outpoint_to_bytes(&coin),
            spending_txid,
            spender_context,
            spender_block_height: 0,
        };
        let claims = [
            claim(funding(1), *newer.txid().as_byte_array(), 0),
            claim(funding(3), *lost.txid().as_byte_array(), 0),
            claim(funding(4), [9; 32], TX_CONTEXT_RAW_IN_BLOCK),
            claim(funding(5), [9; 32], TX_CONTEXT_RAW_IN_BLOCK),
            claim(funding(8), *forgotten.txid().as_byte_array(), 0),
            claim(funding(10), *settled.txid().as_byte_array(), 0),
        ];

        let coin = |(txid, vout): (Txid, u32), value_duffs, is_confirmed| UtxoRestoreEntryFFI {
            type_tag: specs[0].type_tag,
            standard_tag: specs[0].standard_tag,
            account_index: specs[0].index,
            registration_index: specs[0].registration_index,
            key_class: specs[0].key_class,
            user_identity_id: specs[0].user_identity_id,
            friend_identity_id: specs[0].friend_identity_id,
            prev_txid: *txid.as_byte_array(),
            vout,
            value_duffs,
            script_pubkey: script.as_bytes().as_ptr(),
            script_pubkey_len: script.len(),
            height: if is_confirmed { 500 } else { 0 },
            is_coinbase: false,
            is_confirmed,
            is_instantlocked: false,
            is_locked: false,
            parent_context: 0,
            parent_block_height: 0,
        };
        let utxos = [
            coin((funding(7).txid, 0), 1, true),
            coin((newer.txid(), 0), 10, false),
            coin((lost.txid(), 0), 100, false),
            coin((related.txid(), 1), 1_000, false),
            coin((child.txid(), 0), 10_000, false),
            // Confirmed by its own row, so its transaction is not dead after all.
            coin((lost.txid(), 1), 100_000, true),
            coin((forgotten.txid(), 0), 1_000_000, false),
            coin((settled.txid(), 0), 10_000_000, true),
        ];
        let mut entry = WalletRestoreEntryFFI {
            wallet_id: wallet.wallet_id,
            network: Network::Testnet.into(),
            accounts: specs.as_ptr(),
            accounts_count: specs.len(),
            utxos: utxos.as_ptr(),
            utxos_count: utxos.len(),
            synced_height: 1_000,
            last_processed_height: 1_000,
            unconfirmed_outgoing_tx_records: offered.as_ptr(),
            unconfirmed_outgoing_tx_records_count: offered.len(),
            ..Default::default()
        };
        let restored = |entry: &WalletRestoreEntryFFI| {
            let (state, _) = build_wallet_start_state(entry).expect("the wallet restores");
            let balance = state.wallet_info.balance;
            (
                state.unconfirmed_outgoing_txs,
                (balance.confirmed(), balance.unconfirmed()),
            )
        };
        assert_eq!(
            restored(&entry),
            (
                vec![
                    older.clone(),
                    lost,
                    child,
                    forgotten,
                    settled.clone(),
                    newer.clone()
                ],
                (10_100_001, 1_011_110)
            )
        );

        entry.unconfirmed_related_tx_records = related_records.as_ptr();
        entry.unconfirmed_related_tx_records_count = related_records.len();
        entry.unconfirmed_input_coins = claims.as_ptr();
        entry.unconfirmed_input_coins_count = claims.len();
        assert_eq!(
            restored(&entry),
            (vec![older, settled, newer], (10_100_001, 10))
        );
    }

    /// The BLS xpub decoder is the only account-xpub graph with a
    /// length-prefixed field (the public key bytes). A host-supplied blob
    /// whose prefix claims a gigabyte must fail on the decode budget, before
    /// the decoder reserves memory for the claimed payload.
    #[test]
    fn should_reject_inflated_bls_xpub_length_under_the_decode_budget() {
        use key_wallet::bip32::ChildNumber;

        // network, depth, parent fingerprint, child number: the fixed-width
        // header every extended key starts with.
        let mut bytes = bincode::encode_to_vec(
            (
                Network::Testnet,
                0u8,
                [0u8; 4],
                ChildNumber::Normal(ChildIndex::ZERO),
            ),
            config::standard(),
        )
        .expect("encode xpub header");
        // Vec<u8> length prefix claiming 1 GiB (bincode varint u32 marker),
        // followed by a single byte of payload.
        bytes.extend_from_slice(&[0xFC, 0x00, 0x00, 0x00, 0x40, 0x00]);

        let error = bincode::decode_from_slice::<ExtendedBLSPubKey, _>(
            &bytes,
            config::standard().with_limit::<ACCOUNT_XPUB_DECODE_LIMIT_BYTES>(),
        )
        .expect_err("a BLS xpub claiming a 1 GiB public key must not decode");
        assert!(
            matches!(error, bincode::error::DecodeError::LimitExceeded),
            "the decode budget must reject the claimed length, got {error:?}"
        );
    }

    /// Helper: a minimum valid consensus-encodable transaction —
    /// version 1, one synthetic input, one zero-value output. The
    /// restoration helper only cares that the bytes round-trip
    /// through `consensus::encode::deserialize`; the tx's semantic
    /// validity is irrelevant.
    fn synthetic_minimal_tx() -> Transaction {
        Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::null(),
                script_sig: ScriptBuf::new(),
                sequence: 0xffffffff,
                witness: dashcore::Witness::default(),
            }],
            output: vec![TxOut {
                value: 0,
                script_pubkey: ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        }
    }

    /// **H1 — DashPay payment history is restored at load.**
    /// The fold must rebuild `dashpay_payments` (Sent AND Received, with
    /// memos) from the persisted rows, mapping the direction/status
    /// discriminants and decoding the c-strings. Without this restore step
    /// there is no payment restore at all, so the in-memory map starts empty
    /// and Sent entries vanish on relaunch.
    #[test]
    fn restore_payments_fold_rebuilds_sent_and_received() {
        use platform_wallet::wallet::identity::{PaymentDirection, PaymentStatus};

        let owner = IdentityV0 {
            id: Identifier::from([0xAA; 32]),
            public_keys: std::collections::BTreeMap::new(),
            balance: 0,
            revision: 0,
        };
        let mut managed = ManagedIdentity::new(Identity::V0(owner), 0);

        // Keep the CStrings alive for the duration of the call.
        let sent_txid = std::ffi::CString::new("aa".repeat(32)).unwrap();
        let sent_memo = std::ffi::CString::new("lunch").unwrap();
        let recv_txid = std::ffi::CString::new("bb".repeat(32)).unwrap();

        let rows = [
            PaymentRestoreEntryFFI {
                txid: sent_txid.as_ptr(),
                counterparty_id: [0xBB; 32],
                amount_duffs: 1_000_000,
                direction_raw: 0, // Sent
                status_raw: 0,    // Pending
                memo: sent_memo.as_ptr(),
            },
            PaymentRestoreEntryFFI {
                txid: recv_txid.as_ptr(),
                counterparty_id: [0xCC; 32],
                amount_duffs: 500_000,
                direction_raw: 1, // Received
                status_raw: 1,    // Confirmed
                memo: std::ptr::null(),
            },
        ];

        unsafe { apply_payment_rows(&rows, &mut managed) };

        assert_eq!(managed.dashpay().payments.len(), 2);
        let sent = managed
            .dashpay()
            .payments
            .get(&"aa".repeat(32))
            .expect("sent entry restored");
        assert_eq!(sent.direction, PaymentDirection::Sent);
        assert_eq!(sent.status, PaymentStatus::Pending);
        assert_eq!(sent.amount_duffs, 1_000_000);
        assert_eq!(sent.memo.as_deref(), Some("lunch"));
        assert_eq!(sent.counterparty_id, Identifier::from([0xBB; 32]));

        let recv = managed
            .dashpay()
            .payments
            .get(&"bb".repeat(32))
            .expect("received entry restored");
        assert_eq!(recv.direction, PaymentDirection::Received);
        assert_eq!(recv.status, PaymentStatus::Confirmed);
        assert!(recv.memo.is_none());

        // An unknown discriminant is skipped, not panicked.
        let bad_txid = std::ffi::CString::new("cc".repeat(32)).unwrap();
        let bad = [PaymentRestoreEntryFFI {
            txid: bad_txid.as_ptr(),
            counterparty_id: [0xDD; 32],
            amount_duffs: 1,
            direction_raw: 9,
            status_raw: 0,
            memo: std::ptr::null(),
        }];
        unsafe { apply_payment_rows(&bad, &mut managed) };
        assert_eq!(
            managed.dashpay().payments.len(),
            2,
            "a row with an unknown direction must be skipped, not inserted"
        );
    }

    /// **Cached contact profiles are restored at load.**
    /// The fold must rebuild `contact_profiles` (keyed by the contact's
    /// identity id) from the persisted rows, decoding the c-strings and
    /// the `_present`-gated avatar hash / fingerprint, and re-validating
    /// the public avatar URL, so the UI has names before the first sweep.
    #[test]
    fn restore_contact_profiles_fold_rebuilds_cache() {
        use crate::wallet_restore_types::ContactProfileRestoreEntryFFI;

        let owner = IdentityV0 {
            id: Identifier::from([0xAA; 32]),
            public_keys: std::collections::BTreeMap::new(),
            balance: 0,
            revision: 0,
        };
        let mut managed = ManagedIdentity::new(Identity::V0(owner), 0);

        // Keep the CStrings alive for the duration of the call.
        let display_name = std::ffi::CString::new("Alice").unwrap();
        let public_message = std::ffi::CString::new("gm").unwrap();
        let good_url = std::ffi::CString::new("https://example.com/a.png").unwrap();
        // A non-https URL: must be dropped to None, but the rest of the
        // profile (display name) must still be restored.
        let bad_url = std::ffi::CString::new("http://evil.example/track.gif").unwrap();
        let other_name = std::ffi::CString::new("Bob").unwrap();

        let rows = [
            ContactProfileRestoreEntryFFI {
                contact_id: [0xBB; 32],
                display_name: display_name.as_ptr(),
                bio: std::ptr::null(),
                avatar_url: good_url.as_ptr(),
                avatar_hash: [0x11; 32],
                avatar_hash_present: true,
                avatar_fingerprint: [0x22; 8],
                avatar_fingerprint_present: true,
                core_payment_address: transparent_address(0x00, 0xC1),
                core_payment_address_present: true,
                platform_payment_address: [0; 33],
                platform_payment_address_present: false,
                platform_payment_address_len: 0,
                shielded_address: shielded_fixture(),
                shielded_address_present: true,
                public_message: public_message.as_ptr(),
                checked_at_ms: 1_700_000_000_000,
            },
            ContactProfileRestoreEntryFFI {
                contact_id: [0xCC; 32],
                display_name: other_name.as_ptr(),
                bio: std::ptr::null(),
                avatar_url: bad_url.as_ptr(),
                avatar_hash: [0u8; 32],
                avatar_hash_present: false,
                avatar_fingerprint: [0u8; 8],
                avatar_fingerprint_present: false,
                core_payment_address: [0; 21],
                core_payment_address_present: false,
                platform_payment_address: [0; 33],
                platform_payment_address_present: false,
                platform_payment_address_len: 0,
                shielded_address: [0; 43],
                shielded_address_present: false,
                public_message: std::ptr::null(),
                checked_at_ms: 1_700_000_000_001,
            },
        ];

        unsafe { apply_contact_profile_rows(&rows, &mut managed) };

        assert_eq!(managed.dashpay().contact_profiles.len(), 2);

        let alice = managed
            .dashpay()
            .contact_profiles
            .get(&Identifier::from([0xBB; 32]))
            .expect("alice contact profile restored");
        assert_eq!(alice.checked_at_ms, 1_700_000_000_000);
        let alice_profile = alice.profile.as_ref().expect("present profile");
        assert_eq!(alice_profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(alice_profile.public_message.as_deref(), Some("gm"));
        assert_eq!(
            alice_profile.avatar_url.as_deref(),
            Some("https://example.com/a.png")
        );
        assert_eq!(alice_profile.avatar_hash, Some([0x11; 32]));
        assert_eq!(alice_profile.avatar_fingerprint, Some([0x22; 8]));
        assert_eq!(
            alice_profile.core_payment_address,
            Some(transparent_address(0x00, 0xC1).to_vec())
        );
        assert_eq!(alice_profile.platform_payment_address, None);
        assert_eq!(
            alice_profile.shielded_address,
            Some(shielded_fixture().to_vec())
        );
        assert!(alice_profile.bio.is_none());

        let bob = managed
            .dashpay()
            .contact_profiles
            .get(&Identifier::from([0xCC; 32]))
            .expect("bob contact profile restored");
        let bob_profile = bob.profile.as_ref().expect("present profile");
        assert_eq!(bob_profile.display_name.as_deref(), Some("Bob"));
        // The non-https avatar URL is dropped on the way back in; the
        // rest of the profile survives.
        assert!(
            bob_profile.avatar_url.is_none(),
            "a non-https avatar URL must be dropped at restore"
        );
        assert!(bob_profile.avatar_hash.is_none());
        assert!(bob_profile.avatar_fingerprint.is_none());
        assert!(bob_profile.shielded_address.is_none());
    }

    /// A storage-form transparent payment address: a 0x00/0x01 version byte,
    /// then a 20-byte hash.
    fn transparent_address(version: u8, fill: u8) -> [u8; 21] {
        let mut address = [fill; 21];
        address[0] = version;
        address
    }

    /// Orchard key-components vector 0 (`default_d || default_pk_d`), a valid
    /// raw Orchard address.
    /// https://github.com/zcash-hackworks/zcash-test-vectors/blob/master/orchard_key_components.py
    fn shielded_fixture() -> [u8; 43] {
        [
            0x8f, 0xf3, 0x38, 0x69, 0x71, 0xcb, 0x64, 0xb8, 0xe7, 0x78, 0x99, 0x08, 0xdd, 0x8e,
            0xbd, 0x7d, 0xe9, 0x2a, 0x68, 0xe5, 0x86, 0xa3, 0x4d, 0xb8, 0xfe, 0xa9, 0x99, 0xef,
            0xd2, 0x01, 0x6f, 0xae, 0x76, 0x75, 0x0a, 0xfa, 0xe7, 0xee, 0x94, 0x16, 0x46, 0xbc,
            0xb9,
        ]
    }

    /// Restore re-validates each payment address through platform-wallet,
    /// dropping a wrong-version transparent address and undecodable Orchard
    /// bytes from a stale or corrupt host row while keeping the rest.
    #[test]
    fn should_drop_invalid_payment_addresses_on_restore() {
        use crate::wallet_restore_types::ContactProfileRestoreEntryFFI;

        let name = std::ffi::CString::new("Carol").unwrap();
        let row = ContactProfileRestoreEntryFFI {
            contact_id: [0xDD; 32],
            display_name: name.as_ptr(),
            bio: std::ptr::null(),
            avatar_url: std::ptr::null(),
            avatar_hash: [0; 32],
            avatar_hash_present: false,
            avatar_fingerprint: [0; 8],
            avatar_fingerprint_present: false,
            core_payment_address: transparent_address(0x05, 0xC1),
            core_payment_address_present: true,
            platform_payment_address: platform_buffer(&transparent_address(0x01, 0xD1)),
            platform_payment_address_present: true,
            platform_payment_address_len: 21,
            shielded_address: [0xFF; 43],
            shielded_address_present: true,
            public_message: std::ptr::null(),
            checked_at_ms: 0,
        };
        let profile = unsafe { profile_from_restore_row(&row) };
        assert_eq!(profile.display_name.as_deref(), Some("Carol"));
        assert_eq!(profile.core_payment_address, None);
        assert_eq!(
            profile.platform_payment_address,
            Some(transparent_address(0x01, 0xD1).to_vec())
        );
        assert_eq!(profile.shielded_address, None);
    }

    /// `address` at the start of the buffer a restore row carries a Platform
    /// address in.
    fn platform_buffer(address: &[u8]) -> [u8; 33] {
        let mut buffer = [0u8; 33];
        buffer[..address.len()].copy_from_slice(address);
        buffer
    }

    /// A restore row carries the Platform address a profile publishes at its
    /// own length: 21 bytes for a P2PKH or P2SH address, 33 for a
    /// post-quantum one. A length that is not the address's own, or one past
    /// the buffer, restores no address and keeps the rest of the profile.
    #[test]
    fn should_restore_a_platform_address_of_either_size_at_its_length() {
        use crate::wallet_restore_types::ContactProfileRestoreEntryFFI;
        use dpp::address_funds::PlatformAddress;

        let name = std::ffi::CString::new("Carol").unwrap();
        let restore = |buffer: [u8; 33], len: u8, present: bool| {
            let row = ContactProfileRestoreEntryFFI {
                contact_id: [0xDD; 32],
                display_name: name.as_ptr(),
                bio: std::ptr::null(),
                avatar_url: std::ptr::null(),
                avatar_hash: [0; 32],
                avatar_hash_present: false,
                avatar_fingerprint: [0; 8],
                avatar_fingerprint_present: false,
                core_payment_address: [0; 21],
                core_payment_address_present: false,
                platform_payment_address: buffer,
                platform_payment_address_present: present,
                platform_payment_address_len: len,
                shielded_address: [0; 43],
                shielded_address_present: false,
                public_message: std::ptr::null(),
                checked_at_ms: 0,
            };
            let profile = unsafe { profile_from_restore_row(&row) };
            assert_eq!(profile.display_name.as_deref(), Some("Carol"));
            profile.platform_payment_address
        };

        for address in PlatformAddress::one_of_each_type() {
            let bytes = address.to_bytes();
            let buffer = platform_buffer(&bytes);
            assert_eq!(
                restore(buffer, bytes.len() as u8, true),
                Some(bytes.clone()),
                "{address:?}"
            );
            assert_eq!(restore(buffer, bytes.len() as u8, false), None);
            assert_eq!(restore(buffer, bytes.len() as u8 - 1, true), None);
            assert_eq!(restore(buffer, 0, true), None);
            // Past the buffer: not cut down to the 33 bytes that would fit, which
            // for a post-quantum address are the address itself.
            assert_eq!(restore(buffer, 34, true), None, "{address:?}");
            assert_eq!(restore(buffer, u8::MAX, true), None, "{address:?}");
        }
    }

    /// A host that keeps the own profile of one identity the way the SDKs do: it copies what the
    /// identity callback hands it, deletes on a removal, and hands the row back at the load.
    #[derive(Default)]
    struct OwnProfileHost {
        row: std::sync::Mutex<Option<StoredOwnProfile>>,
        /// The restore structs of the running load, freed by the free callback.
        frees: std::sync::atomic::AtomicUsize,
    }

    struct StoredOwnProfile {
        row: ContactProfileRestoreEntryFFI,
        /// Display name, bio, avatar URL and public message, which `row` points into.
        _text: [Option<std::ffi::CString>; 4],
    }
    // SAFETY: the row's pointers are into the strings stored beside it.
    unsafe impl Send for StoredOwnProfile {}

    const OWN_PROFILE_WALLET: [u8; 32] = [42; 32];
    const OWN_PROFILE_IDENTITY: [u8; 32] = [7; 32];

    impl OwnProfileHost {
        unsafe extern "C" fn persist(
            ctx: *mut c_void,
            _: *const u8,
            upserts: *const IdentityEntryFFI,
            upserts_count: usize,
            _: *const [u8; 32],
            _: usize,
        ) -> i32 {
            let host = &*(ctx as *const Self);
            for e in slice::from_raw_parts(upserts, upserts_count) {
                assert!(!(e.dashpay_profile_present && e.dashpay_profile_removed));
                if e.dashpay_profile_removed {
                    *host.row.lock().unwrap() = None;
                }
                if !e.dashpay_profile_present {
                    continue;
                }
                let text = [
                    e.dashpay_profile_display_name,
                    e.dashpay_profile_bio,
                    e.dashpay_profile_avatar_url,
                    e.dashpay_profile_public_message,
                ]
                .map(|text| (!text.is_null()).then(|| CStr::from_ptr(text).to_owned()));
                let pointer = |i: usize| text[i].as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
                let row = ContactProfileRestoreEntryFFI {
                    contact_id: e.identity_id,
                    display_name: pointer(0),
                    bio: pointer(1),
                    avatar_url: pointer(2),
                    avatar_hash: e.dashpay_profile_avatar_hash,
                    avatar_hash_present: e.dashpay_profile_avatar_hash_present,
                    avatar_fingerprint: e.dashpay_profile_avatar_fingerprint,
                    avatar_fingerprint_present: e.dashpay_profile_avatar_fingerprint_present,
                    core_payment_address: e.dashpay_profile_core_payment_address,
                    core_payment_address_present: e.dashpay_profile_core_payment_address_present,
                    platform_payment_address: e.dashpay_profile_platform_payment_address,
                    platform_payment_address_present: e
                        .dashpay_profile_platform_payment_address_present,
                    platform_payment_address_len: e.dashpay_profile_platform_payment_address_len,
                    shielded_address: e.dashpay_profile_shielded_address,
                    shielded_address_present: e.dashpay_profile_shielded_address_present,
                    public_message: pointer(3),
                    checked_at_ms: 0,
                };
                *host.row.lock().unwrap() = Some(StoredOwnProfile { row, _text: text });
            }
            0
        }

        unsafe extern "C" fn load(
            ctx: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            let host = &*(ctx as *const Self);
            // Integers and raw pointers only, so all-zero is a valid row.
            let mut identity: IdentityRestoreEntryFFI = std::mem::zeroed();
            identity.identity_id = OWN_PROFILE_IDENTITY;
            if let Some(stored) = host.row.lock().unwrap().as_ref() {
                identity.dashpay_profile = &stored.row;
            }
            *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
                wallet_id: OWN_PROFILE_WALLET,
                identities: Box::into_raw(Box::new(identity)),
                identities_count: 1,
                ..Default::default()
            }));
            *count = 1;
            0
        }

        unsafe extern "C" fn free(
            ctx: *mut c_void,
            entries: *const WalletRestoreEntryFFI,
            _: usize,
        ) {
            let row = Box::from_raw(entries.cast_mut());
            drop(Box::from_raw(row.identities.cast_mut()));
            (*(ctx as *const Self))
                .frees
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        fn persister(&self) -> FFIPersister {
            FFIPersister::new(PersistenceCallbacks {
                context: (self as *const Self).cast_mut().cast(),
                on_persist_identities_fn: Some(Self::persist),
                on_load_wallet_list_fn: Some(Self::load),
                on_load_wallet_list_free_fn: Some(Self::free),
                ..Default::default()
            })
        }

        /// Store the identity with `profile`; `named` is what the round's `dashpay_profiles` says.
        fn store(&self, profile: Option<&DashPayProfile>, named: bool) {
            let id = Identifier::from(OWN_PROFILE_IDENTITY);
            let mut managed = ManagedIdentity::new(
                Identity::V0(IdentityV0 {
                    id,
                    ..Default::default()
                }),
                0,
            );
            managed.wallet_id = Some(OWN_PROFILE_WALLET);
            *managed.dashpay_profile_mut() = profile.cloned();
            let mut identities = platform_wallet::changeset::IdentityChangeSet::default();
            identities.identities.insert(
                id,
                platform_wallet::changeset::IdentityEntry::from_managed(&managed),
            );
            self.persister()
                .store(
                    OWN_PROFILE_WALLET,
                    PlatformWalletChangeSet {
                        identities: Some(identities),
                        dashpay_profiles: named.then(|| [(id, profile.cloned())].into()),
                        ..Default::default()
                    },
                )
                .expect("store the identity");
        }

        /// The own profile a wallet that starts now holds.
        fn restored(&self) -> Option<DashPayProfile> {
            let freed_before = self.frees.load(std::sync::atomic::Ordering::SeqCst);
            let state = self.persister().load().expect("load the wallet");
            assert_eq!(
                self.frees.load(std::sync::atomic::Ordering::SeqCst),
                freed_before + 1,
                "the host gets its rows back once"
            );
            // Read after the host freed its rows: the wallet holds copies.
            state.wallets[&OWN_PROFILE_WALLET]
                .identity_manager
                .wallet_identities[&OWN_PROFILE_WALLET][&0]
                .dashpay()
                .profile
                .clone()
        }
    }

    /// dashpay/platform#8274: a restarted wallet knows the profile its identity publishes, with
    /// every field that was stored, before any sync.
    #[test]
    fn should_restore_the_own_profile_the_host_stored() {
        let post_quantum = dpp::address_funds::PlatformAddress::P2pqkh([0x5A; 32]).to_bytes();
        assert_eq!(post_quantum.len(), 33);
        let full = DashPayProfile {
            display_name: Some("Alice".into()),
            bio: Some("bio".into()),
            avatar_url: Some("https://example.com/a.png".into()),
            avatar_hash: Some([0; 32]),
            avatar_fingerprint: Some([0x22; 8]),
            public_message: Some("gm".into()),
            core_payment_address: Some(transparent_address(0x00, 0xC1).to_vec()),
            platform_payment_address: Some(post_quantum),
            shielded_address: Some(shielded_fixture().to_vec()),
        };
        let older_address = DashPayProfile {
            platform_payment_address: Some(transparent_address(0x01, 0xD1).to_vec()),
            ..full.clone()
        };
        let name_only = DashPayProfile {
            display_name: Some("Alice".into()),
            ..Default::default()
        };
        let host = OwnProfileHost::default();
        for profile in [full, older_address, name_only] {
            host.store(Some(&profile), true);
            assert_eq!(host.restored(), Some(profile));
        }
    }

    /// A profile that was never read is no removal: the host has no row, or keeps the one it has.
    /// A removed one takes the row along, so it does not come back with the next start.
    #[test]
    fn should_restore_no_removed_own_profile_and_keep_one_a_snapshot_does_not_carry() {
        let profile = DashPayProfile {
            display_name: Some("Alice".into()),
            ..Default::default()
        };
        let host = OwnProfileHost::default();
        host.store(None, false);
        assert_eq!(host.restored(), None, "never read");

        host.store(Some(&profile), true);
        host.store(None, false);
        assert_eq!(host.restored(), Some(profile.clone()), "no update");

        host.store(None, true);
        assert_eq!(host.restored(), None, "removed");

        host.store(Some(&profile), true);
        assert_eq!(host.restored(), Some(profile), "published again");
    }

    /// Regression: ignored senders must be restored at load so a
    /// previously-ignored sender does NOT resurface on relaunch.
    ///
    /// A fresh `ManagedIdentity` ignores nothing — that empty set is
    /// exactly the post-relaunch state in which the still-on-platform
    /// immutable `contactRequest`s re-ingest on the next sweep. Before
    /// `restore_dashpay_ignored`/`apply_ignored_rows` existed, the load
    /// path rebuilt contacts + payments but left this set empty; this test
    /// pins that the ignored senders are now rehydrated, and that the
    /// suppression is per-sender (a bumped-`accountReference` request from
    /// the same sender is STILL suppressed).
    #[test]
    fn restore_ignored_rows_rebuilds_ignore_set() {
        let owner = IdentityV0 {
            id: Identifier::from([0xAA; 32]),
            public_keys: std::collections::BTreeMap::new(),
            balance: 0,
            revision: 0,
        };
        let mut managed = ManagedIdentity::new(Identity::V0(owner), 0);

        // Post-relaunch precondition: nothing is ignored yet.
        assert!(!managed.is_sender_ignored(&Identifier::from([0xBB; 32])));

        let rows: [[u8; 32]; 2] = [[0xBB; 32], [0xDD; 32]];

        apply_ignored_rows(&rows, &mut managed);

        assert_eq!(managed.dashpay().ignored_senders().len(), 2);
        assert!(managed.is_sender_ignored(&Identifier::from([0xBB; 32])));
        assert!(managed.is_sender_ignored(&Identifier::from([0xDD; 32])));
        // Per-sender suppression: the ignored sender is suppressed
        // regardless of accountReference (no per-ref discrimination).
        assert!(!managed.is_sender_ignored(&Identifier::from([0xEE; 32])));
    }

    /// Persist→restore round-trip for the contact maps. The persist
    /// projection (`from_outgoing`/`from_incoming`/`from_established_*`) is
    /// tested field-by-field, but the FFI→Rust read-back (`apply_contact_rows`)
    /// was untested — so a dropped optional or a swapped key index on restore
    /// would be invisible (the exact bug class that shipped on the parse side).
    /// This builds rows via the SAME persist constructors the live path uses,
    /// decodes them, and asserts field-by-field — including the
    /// direction-specific `contact_account_label` (incoming-row only) and
    /// distinct sender ≠ recipient key indices (a swap is otherwise invisible,
    /// both `u32`).
    #[test]
    fn apply_contact_rows_round_trips_all_fields() {
        use platform_wallet::ContactRequest;

        let owner = Identifier::from([0x11; 32]);
        let sent_c = Identifier::from([0xA1; 32]);
        let in_c = Identifier::from([0xA2; 32]);
        let estab_c = Identifier::from([0xA3; 32]);

        let sent_req = ContactRequest::new(owner, sent_c, 3, 4, 11, vec![1u8; 96], 100, 1000);
        let in_req = ContactRequest::new(in_c, owner, 5, 6, 22, vec![2u8; 96], 101, 1001);
        let exchange_c = Identifier::from([0xA4; 32]);
        let exchange_req = ContactRequest::new(exchange_c, owner, 0, 0, 55, Vec::new(), 0, 1004);
        let mut estab_out = ContactRequest::new(owner, estab_c, 7, 8, 33, vec![3u8; 96], 102, 1002);
        estab_out.auto_accept_proof = Some(vec![9u8; 40]);
        let mut estab_in = ContactRequest::new(estab_c, owner, 9, 10, 44, vec![4u8; 96], 103, 1003);
        estab_in.encrypted_account_label = Some(vec![0x2au8; 48]);
        estab_in.auto_accept_proof = Some(vec![8u8; 38]);
        estab_in.encrypted_shielded_address = Some(vec![0x3cu8; 64]);
        // The default address of the official Orchard key test vector.
        let estab_shielded_address = Some([
            0x8f, 0xf3, 0x38, 0x69, 0x71, 0xcb, 0x64, 0xb8, 0xe7, 0x78, 0x99, 0x08, 0xdd, 0x8e,
            0xbd, 0x7d, 0xe9, 0x2a, 0x68, 0xe5, 0x86, 0xa3, 0x4d, 0xb8, 0xfe, 0xa9, 0x99, 0xef,
            0xd2, 0x01, 0x6f, 0xae, 0x76, 0x75, 0x0a, 0xfa, 0xe7, 0xee, 0x94, 0x16, 0x46, 0xbc,
            0xb9,
        ]);

        let mut rows = vec![
            ContactRequestFFI::from_outgoing(owner.to_buffer(), sent_c.to_buffer(), &sent_req),
            ContactRequestFFI::from_incoming(owner.to_buffer(), in_c.to_buffer(), &in_req),
            ContactRequestFFI::from_incoming(
                owner.to_buffer(),
                exchange_c.to_buffer(),
                &exchange_req,
            ),
            ContactRequestFFI::from_established_outgoing(
                owner.to_buffer(),
                estab_c.to_buffer(),
                &estab_out,
                true,
                Some("ally"),
                Some("a note"),
                true,
                &[7, 42],
                Some(4),
            ),
            ContactRequestFFI::from_established_incoming(
                owner.to_buffer(),
                estab_c.to_buffer(),
                &estab_in,
                true,
                Some("ally"),
                Some("a note"),
                true,
                Some("Main wallet"),
                &[7, 42],
                Some(4),
                estab_shielded_address,
            ),
        ];

        let identity_v0 = IdentityV0 {
            id: owner,
            public_keys: std::collections::BTreeMap::new(),
            balance: 0,
            revision: 0,
        };
        let mut managed = ManagedIdentity::new(Identity::V0(identity_v0), 0);

        unsafe { apply_contact_rows(&rows, &owner, &mut managed) };

        let s = managed
            .dashpay()
            .sent_contact_requests()
            .get(&sent_c)
            .expect("pending sent request restored");
        assert_eq!(
            (
                s.sender_key_index,
                s.recipient_key_index,
                s.account_reference
            ),
            (3, 4, 11)
        );
        let i = managed
            .dashpay()
            .incoming_contact_requests()
            .get(&in_c)
            .expect("pending incoming request restored");
        assert_eq!(
            (
                i.sender_key_index,
                i.recipient_key_index,
                i.account_reference
            ),
            (5, 6, 22)
        );

        // A host hands an empty key back as none; the wallet still tells the request by it
        assert_eq!(
            managed
                .dashpay()
                .incoming_contact_requests()
                .get(&exchange_c),
            Some(&exchange_req)
        );
        assert!(exchange_req.came_through_key_exchange());

        let e = managed
            .dashpay()
            .established_contacts()
            .get(&estab_c)
            .expect("established contact restored");
        assert_eq!(e.outgoing_request.auto_accept_proof, Some(vec![9u8; 40]));
        assert_eq!(
            e.incoming_request.encrypted_account_label,
            Some(vec![0x2au8; 48]),
            "the incoming encrypted label must survive read-back (the shipped-bug class)"
        );
        assert_eq!(e.incoming_request.auto_accept_proof, Some(vec![8u8; 38]));
        assert_eq!(e.alias.as_deref(), Some("ally"));
        assert_eq!(e.note.as_deref(), Some("a note"));
        assert!(e.is_hidden);
        assert!(e.payment_channel_broken);
        assert_eq!(
            e.external_account_reference,
            Some(4),
            "the outbound-account marker must survive the restore (dashpay/platform#4302)"
        );
        assert_eq!(
            e.contact_account_label.as_deref(),
            Some("Main wallet"),
            "contact_account_label must restore from the incoming row only"
        );
        assert_eq!(
            e.incoming_request.encrypted_shielded_address,
            Some(vec![0x3cu8; 64]),
            "the incoming request's encrypted shielded address must survive read-back"
        );
        assert_eq!(e.outgoing_request.encrypted_shielded_address, None);
        assert_eq!(
            e.contact_shielded_address, estab_shielded_address,
            "the contact's shielded address must restore from the incoming row"
        );
        assert_eq!(
            e.accepted_accounts,
            vec![7, 42],
            "accepted_accounts must round-trip through the FFI rows (matching the SQLite backend)"
        );
        // Key indices restored without a swap (incoming sender=9, recipient=10).
        assert_eq!(
            (
                e.incoming_request.sender_key_index,
                e.incoming_request.recipient_key_index
            ),
            (9, 10)
        );

        unsafe { free_contact_requests_ffi(rows.as_mut_ptr(), rows.len()) };
    }

    // ── Inbound retry classification from host return codes ──

    /// Returns the "retryable, nothing applied" sentinel.
    extern "C" fn transient_metadata(
        _ctx: *mut TestCVoid,
        _wallet_id: *const u8,
        _network: FFINetwork,
        _wallet_group_id: *const u8,
        _birth_height: u32,
    ) -> i32 {
        PLATFORM_WALLET_PERSIST_RC_TRANSIENT
    }

    /// Returns the constraint sentinel.
    extern "C" fn constraint_metadata(
        _ctx: *mut TestCVoid,
        _wallet_id: *const u8,
        _network: FFINetwork,
        _wallet_group_id: *const u8,
        _birth_height: u32,
    ) -> i32 {
        PLATFORM_WALLET_PERSIST_RC_CONSTRAINT
    }

    /// Returns a plain non-zero value, as a host on the original contract does.
    extern "C" fn unclassified_metadata(
        _ctx: *mut TestCVoid,
        _wallet_id: *const u8,
        _network: FFINetwork,
        _wallet_group_id: *const u8,
        _birth_height: u32,
    ) -> i32 {
        7
    }

    extern "C" fn ok_begin(_ctx: *mut TestCVoid, _wallet_id: *const u8) -> i32 {
        0
    }

    extern "C" fn ok_end(_ctx: *mut TestCVoid, _wallet_id: *const u8, _success: bool) -> i32 {
        0
    }

    /// Succeeds, so the round's only failure is the one the test drives.
    extern "C" fn ok_metadata(
        _ctx: *mut TestCVoid,
        _wallet_id: *const u8,
        _network: FFINetwork,
        _wallet_group_id: *const u8,
        _birth_height: u32,
    ) -> i32 {
        0
    }

    /// One payload: the metadata entry whose callback each test drives.
    fn metadata_changeset() -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            wallet_metadata: Some(platform_wallet::changeset::WalletMetadataEntry {
                network: Network::Testnet,
                wallet_group_id: [1u8; 32],
                birth_height: 1,
            }),
            ..PlatformWalletChangeSet::default()
        }
    }

    /// Persister with metadata callback `metadata`, optionally bracketing
    /// rounds and attesting atomicity.
    fn store_failing_persister(
        metadata: unsafe extern "C" fn(
            *mut TestCVoid,
            *const u8,
            FFINetwork,
            *const u8,
            u32,
        ) -> i32,
        bracketed: bool,
        capabilities: PersistenceCapabilities,
    ) -> FFIPersister {
        let callbacks = PersistenceCallbacks {
            on_persist_wallet_metadata_fn: Some(metadata),
            on_changeset_begin_fn: bracketed.then_some(ok_begin as _),
            on_changeset_end_fn: bracketed.then_some(ok_end as _),
            ..PersistenceCallbacks::default()
        };
        FFIPersister::new_with_persistence_capabilities(callbacks, capabilities)
    }

    fn store_error_kind(persister: &FFIPersister) -> Option<PersistenceErrorKind> {
        persister
            .store([1u8; 32], metadata_changeset())
            .expect_err("the metadata callback fails every round here")
            .kind()
    }

    /// The point of the inbound direction: a host that sees its own
    /// `SQLITE_BUSY` can say so, and the caller learns it may retry.
    #[test]
    fn transient_sentinel_reaches_the_caller_from_an_atomic_round() {
        let persister = store_failing_persister(
            transient_metadata,
            true,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&persister),
            Some(PersistenceErrorKind::Transient)
        );
    }

    /// A transient verdict invites re-sending the WHOLE changeset, and
    /// changeset vectors merge by appending — so without an all-or-nothing
    /// round the re-send would duplicate rows. The verdict is withheld.
    #[test]
    fn transient_sentinel_is_withheld_when_the_round_is_not_atomic() {
        // Brackets wired, but the host never attested atomicity.
        let unattested =
            store_failing_persister(transient_metadata, true, PersistenceCapabilities::NONE);
        assert_eq!(
            store_error_kind(&unattested),
            Some(PersistenceErrorKind::Fatal),
            "an unattested round must not invite a retry"
        );

        // Attested, but with no round brackets to roll anything back — the
        // structural half of ATOMIC_CHANGESETS is missing.
        let unbracketed = store_failing_persister(
            transient_metadata,
            false,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&unbracketed),
            Some(PersistenceErrorKind::Fatal),
            "an attestation without begin/end brackets must not invite a retry"
        );
    }

    /// `Constraint` invites no retry, so it passes through either way.
    #[test]
    fn constraint_sentinel_survives_whether_or_not_the_round_is_atomic() {
        for (bracketed, capabilities) in [
            (true, PersistenceCapabilities::ATOMIC_CHANGESETS),
            (false, PersistenceCapabilities::NONE),
        ] {
            let persister = store_failing_persister(constraint_metadata, bracketed, capabilities);
            assert_eq!(
                store_error_kind(&persister),
                Some(PersistenceErrorKind::Constraint)
            );
        }
    }

    /// Back-compatibility: a plain non-zero value keeps its conservative
    /// reading.
    #[test]
    fn unclassified_non_zero_return_stays_fatal() {
        let persister = store_failing_persister(
            unclassified_metadata,
            true,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&persister),
            Some(PersistenceErrorKind::Fatal)
        );
    }

    /// The round reports the most severe kind any callback returned: here the
    /// commit fails unclassified after a per-kind callback said transient.
    #[test]
    fn a_fatal_callback_masks_a_transient_sibling() {
        extern "C" fn fatal_end(
            _ctx: *mut TestCVoid,
            _wallet_id: *const u8,
            _success: bool,
        ) -> i32 {
            7
        }

        let callbacks = PersistenceCallbacks {
            on_persist_wallet_metadata_fn: Some(transient_metadata),
            on_changeset_begin_fn: Some(ok_begin),
            on_changeset_end_fn: Some(fatal_end),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&persister),
            Some(PersistenceErrorKind::Fatal),
            "a transient sibling must not soften the round's fatal verdict"
        );
    }

    /// `end` fires with `success = false` to drive the rollback, so a failure
    /// there is a failure to UNDO. The round's disposition is then unknown,
    /// and unknown is never retryable — whatever the host classifies it as.
    #[test]
    fn a_failed_rollback_is_never_reported_as_retryable() {
        extern "C" fn transient_end(
            _ctx: *mut TestCVoid,
            _wallet_id: *const u8,
            _success: bool,
        ) -> i32 {
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT
        }

        let callbacks = PersistenceCallbacks {
            on_persist_wallet_metadata_fn: Some(transient_metadata),
            on_changeset_begin_fn: Some(ok_begin),
            on_changeset_end_fn: Some(transient_end),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&persister),
            Some(PersistenceErrorKind::Fatal),
            "a rollback the host could not complete must not invite a re-send"
        );
    }

    /// The other side of that coin: on an otherwise-clean round `end` is the
    /// COMMIT, nothing was applied when it fails, and the host's transient
    /// classification is legitimate.
    #[test]
    fn a_transient_commit_failure_on_a_clean_round_stays_retryable() {
        extern "C" fn transient_end(
            _ctx: *mut TestCVoid,
            _wallet_id: *const u8,
            _success: bool,
        ) -> i32 {
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT
        }

        let callbacks = PersistenceCallbacks {
            on_persist_wallet_metadata_fn: Some(ok_metadata),
            on_changeset_begin_fn: Some(ok_begin),
            on_changeset_end_fn: Some(transient_end),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities(
            callbacks,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        assert_eq!(
            store_error_kind(&persister),
            Some(PersistenceErrorKind::Transient),
            "a failed commit that applied nothing keeps the host's classification"
        );
    }

    /// A load either happened or did not, so it carries the host's
    /// classification with no atomicity precondition.
    #[test]
    fn transient_sentinel_reaches_the_caller_from_a_load() {
        extern "C" fn transient_load(
            _ctx: *mut TestCVoid,
            _out_entries: *mut *const WalletRestoreEntryFFI,
            _out_count: *mut usize,
        ) -> i32 {
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT
        }

        let callbacks = PersistenceCallbacks {
            on_load_wallet_list_fn: Some(transient_load),
            ..PersistenceCallbacks::default()
        };
        let err = FFIPersister::new(callbacks)
            .load()
            .expect_err("the load callback fails");
        assert_eq!(err.kind(), Some(PersistenceErrorKind::Transient));
    }

    /// The sentinels must stay off the values a host already returns.
    #[test]
    fn sentinel_values_are_pinned_including_the_accepted_resolver_overlap() {
        // The persistence family's own established values: success, the
        // generic failure hosts already return, and -1.
        for taken in [0, 1, -1] {
            assert_ne!(PLATFORM_WALLET_PERSIST_RC_TRANSIENT, taken);
            assert_ne!(PLATFORM_WALLET_PERSIST_RC_CONSTRAINT, taken);
        }
        assert_ne!(
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
            PLATFORM_WALLET_PERSIST_RC_CONSTRAINT
        );

        // The mnemonic-resolver callback family in `rs-unified-sdk-jni`
        // (`src/mnemonic.rs`), copied because that crate is not a dependency
        // here. The persistence sentinels deliberately reuse those integers:
        // the two vtables share no call path, and renumbering a published C
        // ABI to avoid a resemblance costs every host a migration. Hosts are
        // kept off the literals by named constants on both sides
        // (`NativePersistenceBridge.PERSIST_RC_*`, `PlatformWalletPersistRC`).
        // These assertions are the tripwire: renumbering either family fires
        // this test so the decision is re-read rather than re-derived.
        const RESOLVE_NOT_FOUND: i32 = -1;
        const RESOLVE_BUFFER_TOO_SMALL: i32 = -2;
        const RESOLVE_OTHER: i32 = -3;
        assert_eq!(
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
            RESOLVE_BUFFER_TOO_SMALL
        );
        assert_eq!(PLATFORM_WALLET_PERSIST_RC_CONSTRAINT, RESOLVE_OTHER);
        assert_ne!(PLATFORM_WALLET_PERSIST_RC_TRANSIENT, RESOLVE_NOT_FOUND);
        assert_ne!(PLATFORM_WALLET_PERSIST_RC_CONSTRAINT, RESOLVE_NOT_FOUND);
    }

    // ── Round serialization + defensive state machine (dashpay/platform#4069) ──

    #[test]
    fn should_restore_only_committed_asset_lock_status_after_a_failed_round() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        use std::sync::{mpsc, Condvar, Mutex as StdMutex};
        use std::time::Duration;

        struct Host {
            transaction: Vec<u8>,
            status: AtomicUsize,
            // The end callback pauses after staging Consumed and before a
            // failed commit rolls it back, like Swift's shared ModelContext.
            end: StdMutex<(bool, bool)>,
            changed: Condvar,
        }
        unsafe extern "C" fn stage(
            context: *mut c_void,
            _: *const u8,
            entries: *const AssetLockEntryFFI,
            count: usize,
            _: *const [u8; 36],
            _: usize,
        ) -> i32 {
            assert_eq!(count, 1);
            (&*context.cast::<Host>())
                .status
                .store((*entries).status as usize, Ordering::SeqCst);
            0
        }
        unsafe extern "C" fn reject_commit(
            context: *mut c_void,
            _: *const u8,
            success: bool,
        ) -> i32 {
            assert!(success);
            let host = &*context.cast::<Host>();
            let mut end = host.end.lock().unwrap();
            end.0 = true;
            host.changed.notify_all();
            while !end.1 {
                end = host.changed.wait(end).unwrap();
            }
            host.status.store(1, Ordering::SeqCst); // rollback to Broadcast
            -1
        }
        unsafe extern "C" fn load(
            context: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            let host = &*context.cast::<Host>();
            let mut out_point = [3; 36];
            out_point[32..].fill(0);
            let lock = Box::new(AssetLockEntryFFI {
                out_point,
                transaction_bytes: host.transaction.as_ptr(),
                transaction_bytes_len: host.transaction.len(),
                account_index: 0,
                funding_type: 5,
                identity_index: 0,
                amount_duffs: 1000,
                status: host.status.load(Ordering::SeqCst) as u8,
                proof_bytes: std::ptr::null(),
                proof_bytes_len: 0,
            });
            *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
                wallet_id: [42; 32],
                tracked_asset_locks: Box::into_raw(lock),
                tracked_asset_locks_count: 1,
                ..Default::default()
            }));
            *count = 1;
            0
        }
        unsafe extern "C" fn free(_: *mut c_void, entries: *const WalletRestoreEntryFFI, _: usize) {
            let wallet = Box::from_raw(entries.cast_mut());
            drop(Box::from_raw(wallet.tracked_asset_locks.cast_mut()));
        }
        let entry = platform_wallet::changeset::AssetLockEntry {
            out_point: dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([3; 32]),
                vout: 0,
            },
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount_duffs: 1000,
            status: platform_wallet::AssetLockStatus::Consumed,
            proof: None,
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        };
        let out_point = entry.out_point;
        let host = Arc::new(Host {
            transaction: dashcore::consensus::serialize(&entry.transaction),
            status: AtomicUsize::new(1),
            end: StdMutex::new((false, false)),
            changed: Condvar::new(),
        });
        let persister = Arc::new(FFIPersister::new(PersistenceCallbacks {
            context: Arc::as_ptr(&host).cast_mut().cast(),
            on_persist_asset_locks_fn: Some(stage),
            on_changeset_end_fn: Some(reject_commit),
            on_load_wallet_list_fn: Some(load),
            on_load_wallet_list_free_fn: Some(free),
            ..Default::default()
        }));
        let writer = {
            let persister = Arc::clone(&persister);
            std::thread::spawn(move || {
                persister.store(
                    [42; 32],
                    PlatformWalletChangeSet {
                        asset_locks: Some(platform_wallet::changeset::AssetLockChangeSet {
                            asset_locks: [(entry.out_point, entry)].into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
            })
        };
        {
            let mut end = host.end.lock().unwrap();
            while !end.0 {
                end = host.changed.wait(end).unwrap();
            }
        }
        let (started_tx, started_rx) = mpsc::channel();
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let reader = {
            let persister = Arc::clone(&persister);
            std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                let loaded = persister.load();
                loaded_tx.send(()).unwrap();
                loaded
            })
        };
        started_rx.recv().unwrap();
        let returned_before_commit = loaded_rx.recv_timeout(Duration::from_millis(100)).is_ok();
        // Always release the writer before asserting, including on regressions.
        host.end.lock().unwrap().1 = true;
        host.changed.notify_all();
        assert!(writer.join().unwrap().is_err());
        let loaded = reader.join().unwrap().unwrap();
        assert!(
            !returned_before_commit,
            "restore observed an uncommitted round"
        );
        assert_eq!(
            loaded.wallets[&[42; 32]].unused_asset_locks[&0][&out_point].status,
            platform_wallet::AssetLockStatus::Broadcast
        );
    }

    #[test]
    fn should_refuse_restore_after_an_unclosed_persistence_round() {
        let persister = FFIPersister::new(PersistenceCallbacks::default());
        persister.round_lock.lock().begin_round().unwrap();
        assert!(persister.load().is_err());
    }

    use std::os::raw::c_void as TestCVoid;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Shared context for the begin/end probe callbacks. Records the
    /// chronological boundary log and flags any interleave (a begin while
    /// another round is already open, or an end that doesn't close the
    /// round it should).
    struct RoundProbe {
        /// `true` = begin fired, `false` = end fired, in call order.
        events: parking_lot::Mutex<Vec<bool>>,
        /// Live round depth: must only ever toggle 0↔1. Anything else
        /// means two rounds overlapped.
        depth: AtomicUsize,
        /// Latched if `depth` ever leaves the {0,1} set.
        interleaved: AtomicBool,
    }

    impl RoundProbe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: parking_lot::Mutex::new(Vec::new()),
                depth: AtomicUsize::new(0),
                interleaved: AtomicBool::new(false),
            })
        }
    }

    extern "C" fn probe_begin(ctx: *mut TestCVoid, _wallet_id: *const u8) -> i32 {
        let probe = unsafe { &*(ctx as *const RoundProbe) };
        // Entering a round: depth must transition 0 -> 1.
        if probe.depth.fetch_add(1, Ordering::SeqCst) != 0 {
            probe.interleaved.store(true, Ordering::SeqCst);
        }
        probe.events.lock().push(true);
        // Widen the interleave window so an UNSERIALIZED persister is
        // caught deterministically: without the round lock, the sibling
        // thread's begin lands inside this sleep.
        std::thread::sleep(std::time::Duration::from_millis(15));
        0
    }

    extern "C" fn probe_end(ctx: *mut TestCVoid, _wallet_id: *const u8, _success: bool) -> i32 {
        let probe = unsafe { &*(ctx as *const RoundProbe) };
        probe.events.lock().push(false);
        // Leaving a round: depth must transition 1 -> 0.
        if probe.depth.fetch_sub(1, Ordering::SeqCst) != 1 {
            probe.interleaved.store(true, Ordering::SeqCst);
        }
        0
    }

    /// dashpay/platform#4069 (P1 from QuantumExplorer's review): two
    /// concurrent `store()` rounds through the SAME `FFIPersister` must be
    /// fully serialized — no begin fires while another round's begin→end
    /// bracket is still open. Without the global round lock the probe's
    /// `begin` sleep lets the sibling thread's begin interleave, tripping
    /// `interleaved`.
    #[test]
    fn concurrent_store_rounds_are_serialized() {
        let probe = RoundProbe::new();
        let callbacks = PersistenceCallbacks {
            context: Arc::as_ptr(&probe) as *mut TestCVoid,
            on_changeset_begin_fn: Some(probe_begin),
            on_changeset_end_fn: Some(probe_end),
            ..PersistenceCallbacks::default()
        };
        let persister = Arc::new(FFIPersister::new(callbacks));

        const THREADS: u8 = 2;
        const ROUNDS_PER_THREAD: usize = 10;
        let mut handles = Vec::new();
        for t in 0..THREADS {
            let p = Arc::clone(&persister);
            handles.push(std::thread::spawn(move || {
                for _ in 0..ROUNDS_PER_THREAD {
                    // An empty changeset still fires begin + end (they
                    // bracket every round unconditionally).
                    p.store([t; 32], PlatformWalletChangeSet::default())
                        .expect("empty changeset round must succeed");
                }
            }));
        }
        for h in handles {
            h.join().expect("store thread panicked");
        }

        assert!(
            !probe.interleaved.load(Ordering::SeqCst),
            "begin/end rounds interleaved — the global round lock did not \
             serialize concurrent store() calls"
        );

        let events = probe.events.lock();
        let expected = THREADS as usize * ROUNDS_PER_THREAD * 2;
        assert_eq!(
            events.len(),
            expected,
            "each round must fire exactly one begin + one end"
        );
        // Every begin must be immediately followed by its own end.
        let mut i = 0;
        while i < events.len() {
            assert!(events[i], "expected a begin at position {i}");
            assert!(!events[i + 1], "expected an end at position {}", i + 1);
            i += 2;
        }
        drop(events);

        // Keep the probe alive until no thread can touch the context
        // pointer any more.
        drop(persister);
        drop(probe);
    }

    #[test]
    fn store_notification_remains_post_commit_and_advisory() {
        struct StoreNotificationProbe {
            end_called: AtomicBool,
            store_called: AtomicBool,
            store_saw_end: AtomicBool,
        }

        extern "C" fn failing_store(ctx: *mut TestCVoid, _wallet_id: *const u8) -> i32 {
            let probe = unsafe { &*(ctx as *const StoreNotificationProbe) };
            probe.store_called.store(true, Ordering::SeqCst);
            probe
                .store_saw_end
                .store(probe.end_called.load(Ordering::SeqCst), Ordering::SeqCst);
            7
        }

        extern "C" fn recording_end(
            ctx: *mut TestCVoid,
            _wallet_id: *const u8,
            success: bool,
        ) -> i32 {
            let probe = unsafe { &*(ctx as *const StoreNotificationProbe) };
            probe.end_called.store(success, Ordering::SeqCst);
            0
        }

        let probe = StoreNotificationProbe {
            end_called: AtomicBool::new(false),
            store_called: AtomicBool::new(false),
            store_saw_end: AtomicBool::new(false),
        };
        let callbacks = PersistenceCallbacks {
            context: &probe as *const StoreNotificationProbe as *mut TestCVoid,
            on_store_fn: Some(failing_store),
            on_changeset_end_fn: Some(recording_end),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new(callbacks);

        persister
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect("post-commit notification failure must remain advisory");

        assert!(probe.end_called.load(Ordering::SeqCst));
        assert!(probe.store_called.load(Ordering::SeqCst));
        assert!(probe.store_saw_end.load(Ordering::SeqCst));

        let legacy_probe = StoreNotificationProbe {
            end_called: AtomicBool::new(false),
            store_called: AtomicBool::new(false),
            store_saw_end: AtomicBool::new(false),
        };
        let callbacks = PersistenceCallbacks {
            context: &legacy_probe as *const StoreNotificationProbe as *mut TestCVoid,
            on_store_fn: Some(failing_store),
            ..PersistenceCallbacks::default()
        };
        FFIPersister::new(callbacks)
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect_err("legacy notification failure must retain its store error contract");
        assert!(legacy_probe.store_called.load(Ordering::SeqCst));
        assert!(!legacy_probe.store_saw_end.load(Ordering::SeqCst));

        extern "C" fn failing_metadata(
            _ctx: *mut TestCVoid,
            _wallet_id: *const u8,
            _network: FFINetwork,
            _wallet_group_id: *const u8,
            _birth_height: u32,
        ) -> i32 {
            7
        }

        let rejected_probe = StoreNotificationProbe {
            end_called: AtomicBool::new(false),
            store_called: AtomicBool::new(false),
            store_saw_end: AtomicBool::new(false),
        };
        let callbacks = PersistenceCallbacks {
            context: &rejected_probe as *const StoreNotificationProbe as *mut TestCVoid,
            on_persist_wallet_metadata_fn: Some(failing_metadata),
            on_store_fn: Some(failing_store),
            on_changeset_end_fn: Some(recording_end),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new(callbacks);
        let changeset = PlatformWalletChangeSet {
            wallet_metadata: Some(platform_wallet::changeset::WalletMetadataEntry {
                network: Network::Testnet,
                wallet_group_id: [1u8; 32],
                birth_height: 1,
            }),
            ..PlatformWalletChangeSet::default()
        };

        persister
            .store([1u8; 32], changeset)
            .expect_err("a rejected per-kind callback must fail before notification");
        assert!(!rejected_probe.store_called.load(Ordering::SeqCst));
    }

    /// A nonzero `begin` return is fatal: the client failed to open its
    /// transaction, so `store()` must abort before any per-kind write and
    /// leave the round CLOSED (so the next `store()` isn't wedged).
    #[test]
    fn nonzero_begin_aborts_the_round() {
        extern "C" fn failing_begin(_ctx: *mut TestCVoid, _wallet_id: *const u8) -> i32 {
            7
        }
        let callbacks = PersistenceCallbacks {
            on_changeset_begin_fn: Some(failing_begin),
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new(callbacks);
        let err = persister
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect_err("a nonzero begin must fail the round");
        assert!(
            err.to_string()
                .contains("changeset-begin callback returned error code 7"),
            "unexpected error: {err}"
        );
        // The round must be closed again: a follow-up store() with a
        // healthy (absent) begin succeeds — proving `in_round` was reset.
        let healthy = PersistenceCallbacks::default();
        let persister2 = FFIPersister::new(healthy);
        persister2
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect("a healthy round must succeed");
        // And the failing persister itself is not wedged: repeated calls
        // keep returning the same begin error, never a "round already
        // open" rejection.
        let err2 = persister
            .store([1u8; 32], PlatformWalletChangeSet::default())
            .expect_err("second call must also fail on begin, not on a stuck round");
        assert!(
            err2.to_string().contains("changeset-begin"),
            "expected a fresh begin error, got a wedged-round error: {err2}"
        );
    }

    /// The round state machine rejects a nested begin and an unmatched end
    /// as errors (never panics), and a normal begin→end pair round-trips.
    #[test]
    fn round_guard_state_machine_rejects_nesting_and_unmatched_end() {
        let mut state = RoundGuardState::default();
        // Fresh: begin opens the round.
        state
            .begin_round()
            .expect("first begin must open the round");
        // Nested begin is rejected (error, not panic).
        let nested = state
            .begin_round()
            .expect_err("a nested begin must be rejected");
        assert!(
            nested.to_string().contains("nested begin"),
            "unexpected nested-begin error: {nested}"
        );
        // End closes it.
        state.end_round().expect("end must close the open round");
        // A second end is unmatched → rejected.
        let unmatched = state
            .end_round()
            .expect_err("an unmatched end must be rejected");
        assert!(
            unmatched.to_string().contains("unmatched end"),
            "unexpected unmatched-end error: {unmatched}"
        );
        // Fully cycled back to a usable state.
        state
            .begin_round()
            .expect("state must be reusable after a clean cycle");
        state
            .end_round()
            .expect("end must close the reopened round");
    }

    /// Stub one marked-used entry at `(account_type, pool_type, index)`
    /// for the grouping test. Only the grouping key and the `used`
    /// flag matter here.
    fn stub_marked_used(
        account_type: AccountType,
        pool_type: AddressPoolType,
        index: u32,
    ) -> key_wallet::transaction_checking::DerivedAddressInfo {
        use key_wallet::bip32::{ChildNumber, DerivationPath};
        // Compressed secp256k1 generator point — a well-known valid key.
        const TEST_PUBKEY_G: [u8; 33] = [
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ];
        let pubkey =
            dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
        let address = dashcore::Address::p2pkh(&pubkey, Network::Testnet);
        let path = DerivationPath::from(vec![
            ChildNumber::Normal(ChildIndex::ZERO),
            ChildIndex::new(index)
                .map(ChildNumber::Normal)
                .expect("valid child number"),
        ]);
        key_wallet::transaction_checking::DerivedAddressInfo {
            account_type,
            pool_type,
            info: AddressInfo {
                address,
                public_key: Some(PublicKeyType::ECDSA(TEST_PUBKEY_G.to_vec())),
                index,
                path,
                state: AddressState::Used,
            },
        }
    }

    /// Marked-used entries bucket into one `AccountAddressPoolEntry`
    /// per `(account_type, pool_type)` pair — the shape
    /// `build_address_pools_for_callback` expects — and every emitted
    /// address keeps `used == true` so the Swift persister flips the
    /// row instead of resetting it.
    #[test]
    fn marked_used_entries_group_per_account_and_pool() {
        let bip44 = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let owner_keys = AccountType::ProviderOwnerKeys;

        let marked = vec![
            stub_marked_used(bip44, AddressPoolType::External, 0),
            stub_marked_used(bip44, AddressPoolType::External, 3),
            stub_marked_used(bip44, AddressPoolType::Internal, 1),
            stub_marked_used(owner_keys, AddressPoolType::Absent, 0),
        ];

        let entries = group_marked_used_into_pool_entries(&marked);
        assert_eq!(entries.len(), 3, "one bucket per (account, pool) pair");

        let bip44_external = entries
            .iter()
            .find(|e| e.account_type == bip44 && e.pool_type == AddressPoolType::External)
            .expect("bip44 external bucket");
        assert_eq!(bip44_external.addresses.len(), 2);

        let owner_bucket = entries
            .iter()
            .find(|e| e.account_type == owner_keys)
            .expect("provider owner keys bucket");
        assert_eq!(owner_bucket.pool_type, AddressPoolType::Absent);
        assert_eq!(owner_bucket.addresses.len(), 1);
        assert!(
            entries
                .iter()
                .flat_map(|e| e.addresses.iter())
                .all(|a| matches!(a.state, AddressState::Used)),
            "every emitted marked-used address must carry used == true"
        );
    }

    /// A cold restore must hand every persisted owned DPNS label to the
    /// in-memory identity, so a later capped fetch only adds to it and no
    /// snapshot emitted before the next complete fetch drops an owned pick
    /// that lies outside the fetched prefix.
    #[test]
    fn restored_identity_carries_its_persisted_dpns_names() {
        use super::build_wallet_identity_bucket;
        use crate::wallet_restore_types::{IdentityRestoreEntryFFI, WalletRestoreEntryFFI};
        use std::ffi::CString;
        use std::os::raw::c_char;

        let labels: Vec<CString> = ["alice", "bob", "carol"]
            .iter()
            .map(|l| CString::new(*l).unwrap())
            .collect();
        let pointers: Vec<*const c_char> = labels.iter().map(|l| l.as_ptr()).collect();
        let mut identity: IdentityRestoreEntryFFI = unsafe { std::mem::zeroed() };
        identity.identity_id = [7; 32];
        identity.dpns_names = pointers.as_ptr();
        identity.dpns_names_count = pointers.len();
        let entry = WalletRestoreEntryFFI {
            wallet_id: [42; 32],
            identities: &identity,
            identities_count: 1,
            ..Default::default()
        };

        let bucket = build_wallet_identity_bucket(&entry).expect("identity must restore");
        let restored: Vec<&str> = bucket[&0]
            .dpns_names
            .iter()
            .map(|n| n.label.as_str())
            .collect();
        assert_eq!(restored, ["alice", "bob", "carol"]);
    }
}

#[cfg(test)]
mod outpoint_lock_tests {
    //! The outpoint-lock trio: a round's lock changes reach the host through
    //! their own extension slot, the host's stored locks come back on load,
    //! and `OUTPOINT_LOCKS` is attested only with the whole trio declared.

    use super::*;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Seed;
    use platform_wallet::changeset::CoreChangeSet;

    #[derive(Default)]
    struct Sink {
        locks: std::sync::Mutex<Vec<(dashcore::OutPoint, bool)>>,
        stored: Vec<OutPointFFI>,
        freed: std::sync::Mutex<usize>,
    }

    unsafe extern "C" fn record_locks(
        ctx: *mut c_void,
        _wallet_id: *const u8,
        locks: *const OutpointLockFFI,
        locks_count: usize,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        let mut recorded = sink.locks.lock().unwrap();
        for lock in slice::from_raw_parts(locks, locks_count) {
            recorded.push((dashcore::OutPoint::from(&lock.outpoint), lock.locked));
        }
        0
    }

    unsafe extern "C" fn load_locks(
        ctx: *mut c_void,
        _wallet_id: *const u8,
        out_outpoints: *mut *const OutPointFFI,
        out_count: *mut usize,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        *out_outpoints = sink.stored.as_ptr();
        *out_count = sink.stored.len();
        0
    }

    unsafe extern "C" fn free_locks(
        ctx: *mut c_void,
        _outpoints: *const OutPointFFI,
        _count: usize,
    ) {
        let sink = &*(ctx as *const Sink);
        *sink.freed.lock().unwrap() += 1;
    }

    fn outpoint(byte: u8, vout: u32) -> dashcore::OutPoint {
        dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([byte; 32]),
            vout,
        }
    }

    fn trio() -> PersistenceExtensionCallbacks {
        PersistenceExtensionCallbacks {
            wallet_changeset_outpoint_locks: Some(record_locks),
            load_wallet_locked_outpoints: Some(load_locks),
            load_wallet_locked_outpoints_free: Some(free_locks),
            ..Default::default()
        }
    }

    #[test]
    fn should_hand_a_rounds_lock_changes_to_the_host_in_outpoint_order() {
        let sink = Sink::default();
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            PersistenceCapabilities::NONE,
            trio(),
        );
        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        synced_height: Some(10),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("a round without lock changes succeeds");
        assert!(
            sink.locks.lock().unwrap().is_empty(),
            "a round without lock changes never fires the slot"
        );

        persister
            .store(
                [1u8; 32],
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        outpoint_locks: BTreeMap::from([
                            (outpoint(0xCD, 0), false),
                            (outpoint(0xAB, 1), true),
                        ]),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .expect("a lock round succeeds");
        assert_eq!(
            sink.locks.lock().unwrap().clone(),
            vec![(outpoint(0xAB, 1), true), (outpoint(0xCD, 0), false)]
        );
        drop(persister);
    }

    #[test]
    fn should_restore_the_hosts_locks_into_the_wallet_on_load() {
        let wallet = key_wallet::Wallet::from_seed(
            Seed::new([0x21; 64]),
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let mut info = key_wallet::wallet::ManagedWalletInfo::from_wallet(&wallet, 0);
        let sink = Sink {
            stored: vec![
                OutPointFFI::from(&outpoint(0x11, 0)),
                OutPointFFI::from(&outpoint(0x22, 3)),
            ],
            ..Sink::default()
        };
        let callbacks = PersistenceCallbacks {
            context: &sink as *const Sink as *mut c_void,
            ..PersistenceCallbacks::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            PersistenceCapabilities::NONE,
            trio(),
        );

        persister
            .restore_locked_outpoints(&[1u8; 32], &mut info)
            .expect("restore");
        assert!(info.is_outpoint_locked(&outpoint(0x11, 0)));
        assert!(info.is_outpoint_locked(&outpoint(0x22, 3)));
        assert_eq!(
            *sink.freed.lock().unwrap(),
            1,
            "the host's array is freed once"
        );
        drop(persister);
    }

    unsafe extern "C" fn load_a_count_with_no_buffer(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        out_outpoints: *mut *const OutPointFFI,
        out_count: *mut usize,
    ) -> i32 {
        *out_outpoints = std::ptr::null();
        *out_count = 1;
        0
    }

    #[test]
    fn should_fail_the_load_when_the_host_reports_locks_without_a_buffer() {
        let wallet = key_wallet::Wallet::from_seed(
            Seed::new([0x42; 64]),
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let mut info = key_wallet::wallet::ManagedWalletInfo::from_wallet(&wallet, 0);
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks::default(),
            PersistenceCapabilities::NONE,
            PersistenceExtensionCallbacks {
                load_wallet_locked_outpoints: Some(load_a_count_with_no_buffer),
                ..trio()
            },
        );

        assert!(persister
            .restore_locked_outpoints(&[1u8; 32], &mut info)
            .is_err());
        assert!(info.locked_outpoints().is_empty());
    }

    #[test]
    fn should_attest_outpoint_locks_only_with_the_trio_and_the_wallet_list_declared() {
        unsafe extern "C" fn no_wallets(
            _context: *mut c_void,
            entries: *mut *const WalletRestoreEntryFFI,
            count: *mut usize,
        ) -> i32 {
            *entries = std::ptr::null();
            *count = 0;
            0
        }
        unsafe extern "C" fn free_no_wallets(
            _context: *mut c_void,
            _entries: *const WalletRestoreEntryFFI,
            _count: usize,
        ) {
        }
        // The wallet list load is where the stored locks come back.
        let with_wallet_list = || PersistenceCallbacks {
            on_load_wallet_list_fn: Some(no_wallets),
            on_load_wallet_list_free_fn: Some(free_no_wallets),
            ..PersistenceCallbacks::default()
        };
        let attests = |callbacks, declared, extensions| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            )
            .persistence_capabilities()
            .contains(PersistenceCapabilities::OUTPOINT_LOCKS)
        };
        let declared = PersistenceCapabilities::OUTPOINT_LOCKS;

        assert!(attests(with_wallet_list(), declared, trio()));
        assert!(
            !attests(with_wallet_list(), PersistenceCapabilities::NONE, trio()),
            "the host must declare the bit"
        );
        assert!(
            !attests(
                with_wallet_list(),
                declared,
                PersistenceExtensionCallbacks {
                    load_wallet_locked_outpoints_free: None,
                    ..trio()
                },
            ),
            "the whole trio is required"
        );
        assert!(
            !attests(PersistenceCallbacks::default(), declared, trio()),
            "without the wallet list load no lock is ever restored"
        );
    }
}

#[cfg(test)]
mod account_name_tests;

#[cfg(test)]
mod pending_broadcast_tests;

#[cfg(test)]
mod account_balance_tests {
    //! The account-balance slot: a round's per-account balances reach the
    //! host through their own extension slot, right after the changeset
    //! callback, and only on rounds that carry them.

    use super::*;
    use key_wallet::WalletCoreBalance;
    use platform_wallet::changeset::CoreChangeSet;

    const WALLET: [u8; 32] = [7u8; 32];

    #[derive(Default)]
    struct Sink {
        /// The callbacks that ran, in call order.
        events: std::sync::Mutex<Vec<&'static str>>,
        rows: std::sync::Mutex<Vec<AccountBalanceChangeFFI>>,
        wallet_ids: std::sync::Mutex<Vec<[u8; 32]>>,
        /// What the balance callback returns.
        balances_rc: i32,
    }

    unsafe extern "C" fn record_changeset(
        ctx: *mut c_void,
        _wallet_id: *const u8,
        _changeset: *const WalletChangeSetFFI,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        sink.events.lock().unwrap().push("changeset");
        0
    }

    unsafe extern "C" fn record_balances(
        ctx: *mut c_void,
        wallet_id: *const u8,
        balances: *const AccountBalanceChangeFFI,
        balances_count: usize,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        sink.events.lock().unwrap().push("balances");
        sink.wallet_ids
            .lock()
            .unwrap()
            .push(*(wallet_id as *const [u8; 32]));
        sink.rows
            .lock()
            .unwrap()
            .extend_from_slice(slice::from_raw_parts(balances, balances_count));
        sink.balances_rc
    }

    fn persister(sink: &Sink) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                context: sink as *const Sink as *mut c_void,
                on_persist_wallet_changeset_fn: Some(record_changeset),
                ..PersistenceCallbacks::default()
            },
            PersistenceCapabilities::NONE,
            PersistenceExtensionCallbacks {
                wallet_changeset_account_balances: Some(record_balances),
                ..Default::default()
            },
        )
    }

    fn round(core: CoreChangeSet) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            core: Some(core),
            ..Default::default()
        }
    }

    fn bip44(index: u32) -> AccountType {
        AccountType::Standard {
            index: ChildIndex::new_const(index),
            standard_account_type: StandardAccountType::BIP44Account,
        }
    }

    #[test]
    fn should_hand_a_rounds_account_balances_to_the_host_after_the_changeset_callback() {
        let sink = Sink::default();
        let persister = persister(&sink);
        let bip32 = AccountType::Standard {
            index: ChildIndex::new_const(1),
            standard_account_type: StandardAccountType::BIP32Account,
        };
        let coinjoin = AccountType::CoinJoin {
            index: ChildIndex::new_const(2),
        };
        let receival = AccountType::DashpayReceivingFunds {
            index: ChildIndex::new_const(3),
            user_identity_id: [0xAA; 32],
            friend_identity_id: [0xBB; 32],
        };
        persister
            .store(
                WALLET,
                round(CoreChangeSet {
                    account_balances: BTreeMap::from([
                        (bip44(0), WalletCoreBalance::new(100_000, 2_000, 30, 4)),
                        (bip32, WalletCoreBalance::new(5, 6, 7, 8)),
                        (coinjoin, WalletCoreBalance::new(9, 10, 11, 12)),
                        (receival, WalletCoreBalance::new(13, 14, 15, 16)),
                    ]),
                    ..Default::default()
                }),
            )
            .expect("a balance round succeeds");

        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset", "balances"],
            "fired once, after the changeset callback"
        );
        assert_eq!(sink.wallet_ids.lock().unwrap().clone(), vec![WALLET]);

        let rows = sink.rows.lock().unwrap().clone();
        assert_eq!(rows.len(), 4, "one row per account");
        let row =
            |type_tag: AccountTypeTagFFI, standard_tag: StandardAccountTypeTagFFI, index: u32| {
                rows.iter()
                    .find(|r| {
                        r.type_tag == type_tag && r.standard_tag == standard_tag && r.index == index
                    })
                    .copied()
                    .unwrap_or_else(|| panic!("a row for {type_tag:?} {standard_tag:?} #{index}"))
            };
        let values =
            |r: AccountBalanceChangeFFI| (r.confirmed, r.unconfirmed, r.immature, r.locked);

        let bip44_row = row(
            AccountTypeTagFFI::Standard,
            StandardAccountTypeTagFFI::Bip44,
            0,
        );
        assert_eq!(values(bip44_row), (100_000, 2_000, 30, 4));
        let bip32_row = row(
            AccountTypeTagFFI::Standard,
            StandardAccountTypeTagFFI::Bip32,
            1,
        );
        assert_eq!(values(bip32_row), (5, 6, 7, 8));
        let coinjoin_row = row(
            AccountTypeTagFFI::CoinJoin,
            StandardAccountTypeTagFFI::Bip44,
            2,
        );
        assert_eq!(values(coinjoin_row), (9, 10, 11, 12));
        let receival_row = row(
            AccountTypeTagFFI::DashpayReceivingFunds,
            StandardAccountTypeTagFFI::Bip44,
            3,
        );
        assert_eq!(values(receival_row), (13, 14, 15, 16));
        assert_eq!(receival_row.user_identity_id, [0xAA; 32]);
        assert_eq!(receival_row.friend_identity_id, [0xBB; 32]);
        for r in [bip44_row, bip32_row, coinjoin_row] {
            assert_eq!(r.user_identity_id, [0; 32]);
            assert_eq!(r.friend_identity_id, [0; 32]);
        }
        for r in rows {
            assert_eq!((r.registration_index, r.key_class), (0, 0));
        }
        drop(persister);
    }

    #[test]
    fn should_not_fire_the_account_balance_slot_on_a_round_without_balances() {
        let sink = Sink::default();
        let persister = persister(&sink);
        persister
            .store(
                WALLET,
                round(CoreChangeSet {
                    synced_height: Some(10),
                    ..Default::default()
                }),
            )
            .expect("a round without balances succeeds");
        assert_eq!(sink.events.lock().unwrap().clone(), vec!["changeset"]);
        assert!(sink.rows.lock().unwrap().is_empty());
        drop(persister);
    }

    #[test]
    fn should_fail_the_round_when_the_host_refuses_the_account_balances() {
        let sink = Sink {
            balances_rc: 1,
            ..Sink::default()
        };
        let persister = persister(&sink);
        assert!(persister
            .store(
                WALLET,
                round(CoreChangeSet {
                    account_balances: BTreeMap::from([(
                        bip44(0),
                        WalletCoreBalance::new(1, 0, 0, 0)
                    )]),
                    ..Default::default()
                }),
            )
            .is_err());
        assert_eq!(
            sink.events.lock().unwrap().clone(),
            vec!["changeset", "balances"]
        );
        drop(persister);
    }
}

#[cfg(test)]
mod p2pqkh_address_tests {
    //! The `P2pqkh` platform address trio: a round's addresses reach the host
    //! through their own extension slot, the host's stored rows come back as
    //! the wallet's address book on load, and `PLATFORM_P2PQKH_ADDRESSES` is
    //! attested only with the whole trio declared.

    use super::*;
    use dash_sdk::platform::address_sync::AddressFunds;
    use platform_wallet::changeset::PlatformAddressChangeSet;
    use platform_wallet::{P2pqkhAddressBranch, P2pqkhAddressEntry};

    const WALLET: [u8; 32] = [1u8; 32];

    #[derive(Default)]
    struct Sink {
        persisted: std::sync::Mutex<Vec<P2pqkhAddressEntryFFI>>,
        stored: Vec<P2pqkhAddressEntryFFI>,
        loads: std::sync::Mutex<usize>,
        asked_for: std::sync::Mutex<Vec<[u8; 32]>>,
        freed: std::sync::Mutex<usize>,
    }

    unsafe extern "C" fn record_addresses(
        ctx: *mut c_void,
        _wallet_id: *const u8,
        entries: *const P2pqkhAddressEntryFFI,
        entries_count: usize,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        sink.persisted
            .lock()
            .unwrap()
            .extend_from_slice(slice::from_raw_parts(entries, entries_count));
        0
    }

    unsafe extern "C" fn load_addresses(
        ctx: *mut c_void,
        wallet_id: *const u8,
        out_entries: *mut *const P2pqkhAddressEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        let sink = &*(ctx as *const Sink);
        *sink.loads.lock().unwrap() += 1;
        sink.asked_for
            .lock()
            .unwrap()
            .push(*(wallet_id as *const [u8; 32]));
        *out_entries = sink.stored.as_ptr();
        *out_count = sink.stored.len();
        0
    }

    unsafe extern "C" fn free_addresses(
        ctx: *mut c_void,
        _entries: *const P2pqkhAddressEntryFFI,
        _count: usize,
    ) {
        let sink = &*(ctx as *const Sink);
        *sink.freed.lock().unwrap() += 1;
    }

    unsafe extern "C" fn no_wallets(
        _context: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        *entries = std::ptr::null();
        *count = 0;
        0
    }

    unsafe extern "C" fn free_no_wallets(
        _context: *mut c_void,
        _entries: *const WalletRestoreEntryFFI,
        _count: usize,
    ) {
    }

    unsafe extern "C" fn one_wallet(
        _context: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
            wallet_id: WALLET,
            ..Default::default()
        }));
        *count = 1;
        0
    }

    unsafe extern "C" fn free_one_wallet(
        _context: *mut c_void,
        entries: *const WalletRestoreEntryFFI,
        _count: usize,
    ) {
        drop(Box::from_raw(entries.cast_mut()));
    }

    /// What a host that stores these addresses declares: the bit, and that
    /// its rounds commit or roll back whole.
    const DECLARED: PersistenceCapabilities = PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
        .union(PersistenceCapabilities::ATOMIC_CHANGESETS);

    fn trio() -> PersistenceExtensionCallbacks {
        PersistenceExtensionCallbacks {
            persist_p2pqkh_addresses: Some(record_addresses),
            load_wallet_p2pqkh_addresses: Some(load_addresses),
            load_wallet_p2pqkh_addresses_free: Some(free_addresses),
            ..Default::default()
        }
    }

    unsafe extern "C" fn begin_round(_context: *mut c_void, _wallet_id: *const u8) -> i32 {
        0
    }

    unsafe extern "C" fn end_round(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _success: bool,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_wallet_metadata(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _network: FFINetwork,
        _wallet_group_id: *const u8,
        _birth_height: u32,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_account_registrations(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _specs: *const AccountSpecFFI,
        _count: usize,
    ) -> i32 {
        0
    }

    /// Everything the capability needs of the frozen vtable: the wallet
    /// list load, where the stored addresses come back, and the callbacks
    /// that store a new wallet with its first addresses in one round.
    fn with_wallet_list(sink: &Sink) -> PersistenceCallbacks {
        PersistenceCallbacks {
            context: sink as *const Sink as *mut c_void,
            on_changeset_begin_fn: Some(begin_round),
            on_changeset_end_fn: Some(end_round),
            on_persist_wallet_metadata_fn: Some(persist_wallet_metadata),
            on_persist_account_registrations_fn: Some(persist_account_registrations),
            on_load_wallet_list_fn: Some(no_wallets),
            on_load_wallet_list_free_fn: Some(free_no_wallets),
            ..PersistenceCallbacks::default()
        }
    }

    fn attesting_persister(sink: &Sink) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            with_wallet_list(sink),
            DECLARED,
            trio(),
        )
    }

    fn entry(index: u32, funds: Option<AddressFunds>, used: bool) -> P2pqkhAddressEntry {
        P2pqkhAddressEntry {
            wallet_id: WALLET,
            slot: P2pqkhAddressBranch::new(0, KeyType::ML_DSA_65).slot(index),
            hash: [index as u8 + 1; 32],
            funds,
            used,
        }
    }

    fn address_round(entries: Vec<P2pqkhAddressEntry>) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            platform_addresses: Some(PlatformAddressChangeSet {
                p2pqkh_addresses: entries,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn should_hand_a_rounds_addresses_to_the_host() {
        let sink = Sink::default();
        let persister = attesting_persister(&sink);
        persister
            .store(WALLET, address_round(Vec::new()))
            .expect("a round without such an address succeeds");
        assert!(
            sink.persisted.lock().unwrap().is_empty(),
            "a round without such an address never fires the slot"
        );

        let funds = AddressFunds {
            nonce: 2,
            balance: 700,
            as_of_height: 40,
        };
        let entries = vec![entry(0, None, false), entry(1, Some(funds), true)];
        persister
            .store(WALLET, address_round(entries.clone()))
            .expect("an address round succeeds");
        assert_eq!(
            sink.persisted.lock().unwrap().clone(),
            entries
                .iter()
                .map(P2pqkhAddressEntryFFI::from)
                .collect::<Vec<_>>()
        );
        drop(persister);
    }

    #[test]
    fn should_read_the_hosts_rows_into_the_wallets_address_book_on_load() {
        let funds = AddressFunds {
            nonce: 2,
            balance: 700,
            as_of_height: 40,
        };
        let unproven = entry(0, None, false);
        let proven = entry(1, Some(funds), true);
        let sink = Sink {
            stored: vec![
                P2pqkhAddressEntryFFI::from(&unproven),
                P2pqkhAddressEntryFFI::from(&proven),
            ],
            ..Sink::default()
        };
        let persister = attesting_persister(&sink);

        let book = persister.load_p2pqkh_addresses(&WALLET).expect("load");
        assert_eq!(book.len(), 2);
        assert_eq!(book.hash_at(unproven.slot), Some(unproven.hash));
        assert_eq!(book.funds_of(&unproven.hash), None);
        assert_eq!(book.funds_of(&proven.hash), Some(funds));
        assert!(book.has_unproven());
        assert_eq!(
            *sink.freed.lock().unwrap(),
            1,
            "the host's array is freed once"
        );
        drop(persister);
    }

    #[test]
    fn should_not_ask_the_host_for_rows_it_did_not_declare() {
        let sink = Sink {
            stored: vec![P2pqkhAddressEntryFFI::from(&entry(0, None, false))],
            ..Sink::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            with_wallet_list(&sink),
            PersistenceCapabilities::NONE,
            trio(),
        );

        let book = persister.load_p2pqkh_addresses(&WALLET).expect("load");
        assert!(book.is_empty());
        assert_eq!(*sink.loads.lock().unwrap(), 0);
        drop(persister);
    }

    #[test]
    fn should_fail_the_load_on_a_row_that_does_not_read() {
        let mut unreadable = P2pqkhAddressEntryFFI::from(&entry(0, None, false));
        unreadable.key_type = u8::MAX;
        let sink = Sink {
            stored: vec![unreadable],
            ..Sink::default()
        };
        let persister = attesting_persister(&sink);

        assert!(persister.load_p2pqkh_addresses(&WALLET).is_err());
        assert_eq!(*sink.freed.lock().unwrap(), 1);
        drop(persister);
    }

    #[test]
    fn should_fail_the_load_on_rows_that_disagree_on_an_address() {
        let first = P2pqkhAddressEntryFFI::from(&entry(0, None, false));
        let mut second = P2pqkhAddressEntryFFI::from(&entry(1, None, false));
        second.hash = first.hash;
        let sink = Sink {
            stored: vec![first, second],
            ..Sink::default()
        };
        let persister = attesting_persister(&sink);

        assert!(persister.load_p2pqkh_addresses(&WALLET).is_err());
        drop(persister);
    }

    unsafe extern "C" fn load_a_count_with_no_buffer(
        _ctx: *mut c_void,
        _wallet_id: *const u8,
        out_entries: *mut *const P2pqkhAddressEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        *out_entries = std::ptr::null();
        *out_count = 1;
        0
    }

    #[test]
    fn should_fail_the_load_when_the_host_reports_rows_without_a_buffer() {
        let sink = Sink::default();
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            with_wallet_list(&sink),
            DECLARED,
            PersistenceExtensionCallbacks {
                load_wallet_p2pqkh_addresses: Some(load_a_count_with_no_buffer),
                ..trio()
            },
        );

        assert!(persister.load_p2pqkh_addresses(&WALLET).is_err());
        drop(persister);
    }

    fn partial_trios() -> [PersistenceExtensionCallbacks; 3] {
        [
            PersistenceExtensionCallbacks {
                persist_p2pqkh_addresses: None,
                ..trio()
            },
            PersistenceExtensionCallbacks {
                load_wallet_p2pqkh_addresses: None,
                ..trio()
            },
            PersistenceExtensionCallbacks {
                load_wallet_p2pqkh_addresses_free: None,
                ..trio()
            },
        ]
    }

    /// The frozen vtable with one of the callbacks the capability needs
    /// taken out.
    fn incomplete_vtables(sink: &Sink) -> [PersistenceCallbacks; 5] {
        [
            PersistenceCallbacks {
                on_changeset_begin_fn: None,
                ..with_wallet_list(sink)
            },
            PersistenceCallbacks {
                on_changeset_end_fn: None,
                ..with_wallet_list(sink)
            },
            PersistenceCallbacks {
                on_persist_wallet_metadata_fn: None,
                ..with_wallet_list(sink)
            },
            PersistenceCallbacks {
                on_persist_account_registrations_fn: None,
                ..with_wallet_list(sink)
            },
            PersistenceCallbacks {
                on_load_wallet_list_fn: None,
                ..with_wallet_list(sink)
            },
        ]
    }

    #[test]
    fn should_fail_the_load_of_a_host_that_declares_what_it_cannot_be_attested() {
        let sink = Sink {
            stored: vec![P2pqkhAddressEntryFFI::from(&entry(0, None, false))],
            ..Sink::default()
        };
        let declared = DECLARED;
        let load = |callbacks, declared, extensions| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            )
            .load_p2pqkh_addresses(&WALLET)
        };

        for partial in partial_trios() {
            assert!(load(with_wallet_list(&sink), declared, partial).is_err());
            assert!(load(
                with_wallet_list(&sink),
                PersistenceCapabilities::NONE,
                partial
            )
            .expect("an undeclared host keeps the empty book")
            .is_empty());
        }
        for callbacks in incomplete_vtables(&sink) {
            assert!(load(callbacks, declared, trio()).is_err());
        }
        let undeclared_rounds = load(
            with_wallet_list(&sink),
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES,
            trio(),
        )
        .expect_err("the host did not declare atomic rounds");
        assert!(
            undeclared_rounds.to_string().contains("ATOMIC_CHANGESETS"),
            "the error names the missing declaration: {undeclared_rounds}"
        );
        assert_eq!(
            *sink.loads.lock().unwrap(),
            0,
            "no host that fails or did not declare is asked for rows"
        );
    }

    #[test]
    fn should_fail_a_wallet_load_that_would_not_reach_the_address_loader() {
        let sink = Sink::default();
        let load = |callbacks, declared, extensions| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            )
            .load()
        };

        // No wallet list callback: the load returns before any wallet.
        let no_wallet_list = || PersistenceCallbacks {
            on_load_wallet_list_fn: None,
            ..with_wallet_list(&sink)
        };
        assert!(load(no_wallet_list(), DECLARED, trio()).is_err());
        // No wallet in the list: no wallet's addresses are asked for.
        for partial in partial_trios() {
            assert!(load(with_wallet_list(&sink), DECLARED, partial).is_err());
        }
        assert!(load(
            with_wallet_list(&sink),
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES,
            trio()
        )
        .is_err());

        assert!(load(with_wallet_list(&sink), DECLARED, trio()).is_ok());
        assert!(load(no_wallet_list(), PersistenceCapabilities::NONE, trio()).is_ok());
    }

    #[test]
    fn should_give_a_reopened_wallet_its_stored_addresses() {
        let funds = AddressFunds {
            nonce: 2,
            balance: 700,
            as_of_height: 40,
        };
        let unproven = entry(0, None, false);
        let proven = entry(1, Some(funds), true);
        let sink = Sink {
            stored: vec![
                P2pqkhAddressEntryFFI::from(&unproven),
                P2pqkhAddressEntryFFI::from(&proven),
            ],
            ..Sink::default()
        };
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            PersistenceCallbacks {
                on_load_wallet_list_fn: Some(one_wallet),
                on_load_wallet_list_free_fn: Some(free_one_wallet),
                ..with_wallet_list(&sink)
            },
            DECLARED,
            trio(),
        );

        let snapshot = persister.load().expect("the wallet loads");

        assert_eq!(*sink.asked_for.lock().unwrap(), vec![WALLET]);
        let state = snapshot
            .platform_addresses
            .get(&WALLET)
            .expect("a wallet with no sync watermark still gets its addresses");
        assert_eq!(state.sync_height, 0);
        assert_eq!(state.p2pqkh.len(), 2);
        assert_eq!(state.p2pqkh.funds_of(&unproven.hash), None);
        assert_eq!(state.p2pqkh.funds_of(&proven.hash), Some(funds));
    }

    #[test]
    fn should_not_hand_an_empty_answer_without_an_array_to_the_free_slot() {
        let sink = Sink::default();

        // An empty `Vec` has a dangling, non-null pointer; the host of this
        // test answers with a null one.
        unsafe extern "C" fn load_nothing(
            ctx: *mut c_void,
            _wallet_id: *const u8,
            out_entries: *mut *const P2pqkhAddressEntryFFI,
            out_count: *mut usize,
        ) -> i32 {
            let sink = &*(ctx as *const Sink);
            *sink.loads.lock().unwrap() += 1;
            *out_entries = std::ptr::null();
            *out_count = 0;
            0
        }
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            with_wallet_list(&sink),
            DECLARED,
            PersistenceExtensionCallbacks {
                load_wallet_p2pqkh_addresses: Some(load_nothing),
                ..trio()
            },
        );

        assert!(persister
            .load_p2pqkh_addresses(&WALLET)
            .expect("an empty answer loads")
            .is_empty());
        assert_eq!(*sink.loads.lock().unwrap(), 1);
        assert_eq!(*sink.freed.lock().unwrap(), 0);
        drop(persister);
    }

    #[test]
    fn should_give_a_wallet_without_a_sync_watermark_its_stored_addresses() {
        let funds = AddressFunds {
            nonce: 2,
            balance: 700,
            as_of_height: 40,
        };
        let unproven = entry(0, None, false);
        let proven = entry(1, Some(funds), true);
        let mut book = P2pqkhAddressBook::default();
        for stored in [&unproven, &proven] {
            assert!(book.restore(stored.slot, stored.hash, stored.funds, stored.used));
        }

        let state = with_p2pqkh_addresses(None, book.clone())
            .expect("a wallet with stored addresses has state to restore");
        assert_eq!(state.sync_height, 0);
        assert_eq!(state.p2pqkh.funds_of(&unproven.hash), None);
        assert_eq!(state.p2pqkh.funds_of(&proven.hash), Some(funds));

        let watermarked = platform_wallet::PlatformAddressSyncStartState {
            sync_height: 90,
            ..Default::default()
        };
        let state = with_p2pqkh_addresses(Some(watermarked), book).expect("the watermark is kept");
        assert_eq!(state.sync_height, 90);
        assert_eq!(state.p2pqkh.len(), 2);

        assert!(with_p2pqkh_addresses(None, P2pqkhAddressBook::default()).is_none());
    }

    #[test]
    fn should_attest_p2pqkh_addresses_only_with_every_callback_and_the_declaration() {
        let sink = Sink::default();
        let attests = |callbacks, declared, extensions| {
            FFIPersister::new_with_persistence_capabilities_and_extensions(
                callbacks, declared, extensions,
            )
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
        };
        let declared = DECLARED;

        assert!(attests(with_wallet_list(&sink), declared, trio()));
        assert!(
            !attests(
                with_wallet_list(&sink),
                PersistenceCapabilities::NONE,
                trio()
            ),
            "the host must declare the bit"
        );
        assert!(
            !attests(
                with_wallet_list(&sink),
                PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES,
                trio()
            ),
            "the host must declare that its rounds are atomic"
        );
        for partial in partial_trios() {
            assert!(
                !attests(with_wallet_list(&sink), declared, partial),
                "the whole trio is required"
            );
        }
        for callbacks in incomplete_vtables(&sink) {
            assert!(
                !attests(callbacks, declared, trio()),
                "a new wallet and its first addresses are stored in one round, and read back \
                 with the wallet list"
            );
        }
    }
}
