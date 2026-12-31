//! JNI bridge for the platform-wallet persistence callback vtable.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.PersistenceNative`
//! + `NativePersistenceBridge`.
//!
//! The vtable — a heap-boxed [`platform_wallet_ffi::PersistenceCallbacks`]
//! whose 32 slots are filled with the trampolines defined below, plus a
//! boxed [`KotlinPersistenceCtx`] holding the Kotlin `NativePersistenceBridge`
//! as a JNI `GlobalRef` — is built by [`build_vtable`] on the wallet-manager
//! creation path (`wallet_manager.rs`), which owns both boxes for the
//! manager's lifetime.
//!
//! ## Trampoline contract (every slot)
//!
//! 1. **Attach the thread.** Persistence callbacks fire on Tokio worker
//!    threads that ART knows nothing about, so each trampoline attaches
//!    via `JavaVM::attach_current_thread_as_daemon()`. The daemon variant
//!    means we never have to detach (ART reaps the attachment when the
//!    thread dies), which is correct for the pooled Tokio workers.
//! 2. **Never unwind.** The whole body runs under `catch_unwind`; a panic
//!    returns a non-zero error code (persist slots) or a null / default
//!    (load slots) instead of unwinding across the C ABI (UB).
//! 3. **Copy before returning.** Every Rust-owned pointer payload
//!    (`*const u8`, `*const c_char`, nested slices) is copied into JVM
//!    objects (`byte[]` / `String` / boxed longs) before the trampoline
//!    returns — the FFI pointers are valid only for the callback window.
//! 4. **Fail safe.** On any JNI error the trampoline clears the pending
//!    exception and returns non-zero so the round's `success` flag flips
//!    and `on_changeset_end` delivers the rollback.
//!
//! ## Load-callback allocation scheme
//!
//! The four shielded loaders + `on_load_wallet_list_fn` +
//! `on_get_core_tx_record_fn` require Rust to read arrays the *callee*
//! allocates, paired with a free callback. The upstream docs say "the
//! callee allocates, the caller frees via the free callback" — since both
//! the loader trampoline AND the free trampoline are ours, we make the
//! shim allocate the FFI structs (`Box::into_raw` on a boxed slice) and
//! the paired free trampoline reconstruct+drop that exact `Box`. Kotlin
//! only ever returns flat holder objects; it never touches native memory.
//!
//! Ownership invariant on partial failure: a load trampoline stages every
//! JNI read in owned Rust values (`Vec`s) first and mints the raw buffers
//! the paired free trampoline expects only after the *entire* load has
//! succeeded. An `ERR_JNI` return (whose free trampoline never runs)
//! therefore never strands a Rust-owned buffer.

#![allow(clippy::missing_safety_doc)]

use crate::chain_fork::{
    tramp_persist_chain_truncation, tramp_persist_wallet_changeset_instant_locks,
    FOLLOW_CHAIN_FORK_DESCRIPTOR, LOAD_CHAIN_FORK_ROWS_DESCRIPTOR,
    WALLET_CHANGESET_INSTANT_LOCKS_DESCRIPTOR,
};
use crate::dashpay_payments::{tramp_persist_dashpay_payments, PERSIST_DASHPAY_PAYMENT_DESCRIPTOR};
use crate::support::{guard, net_from_ord, read_jcstring, JVM};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::jstring;
use jni::JNIEnv;
use platform_wallet_ffi::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use platform_wallet_ffi::{platform_address_buffer, platform_address_bytes};
use platform_wallet_ffi::{
    AccountAddressPoolFFI, AccountBalanceChangeFFI, AccountChangeSetFFI, AccountSpecFFI,
    AddressBalanceEntryFFI, AssetLockEntryFFI, ContactIgnoredSenderFFI,
    ContactProfileRestoreEntryFFI, ContactRequestFFI, ContactRequestRemovalFFI,
    CoreAddressEntryFFI, CoreHistoryTransactionFFI, DashPayBackfillCoveredContactFFI,
    DpnsNameStateFFI, DpnsNameStateKeyFFI, IdentityEntryFFI, IdentityKeyEntryFFI,
    IdentityKeyRemovalFFI, IdentityKeyRestoreFFI, IdentityRestoreEntryFFI, InvitationEntryFFI,
    OutPointFFI, PaymentRestoreEntryFFI, PersistenceCallbacks, PersistenceCallbacksExtension,
    PlatformAddressFFI, PrivateContactRequestsPositionFFI, PrivateShieldedAddressFFI,
    ProviderSpecialTxRestoreEntryFFI, SpentOutPointFFI, SweepBatchFFI, TokenBalanceRemovalFFI,
    TokenBalanceUpsertFFI, TrackedMasternodeFFI, TransactionAccountingFFI, TransactionRecordFFI,
    UnconfirmedInputCoinFFI, UnconfirmedOutgoingTxRecordFFI, UnresolvedAssetLockTxRecordFFI,
    UtxoCreditVerdictFFI, UtxoEntryFFI, UtxoRestoreEntryFFI, WalletChangeSetFFI,
    WalletRestoreEntryFFI, PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN,
};
use std::ffi::{c_void, CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

#[cfg(feature = "shielded")]
use platform_wallet_ffi::shielded_persistence::{
    ShieldedActivityFFI, ShieldedActivityRestoreFFI, ShieldedNoteFFI, ShieldedNoteRestoreFFI,
    ShieldedNullifierSpentFFI, ShieldedOutgoingNoteFFI, ShieldedOutgoingNoteRestoreFFI,
    ShieldedSubwalletSyncStateFFI, ShieldedSyncedIndexFFI, ShieldedViewingKeyFFI,
    ShieldedViewingKeyRestoreFFI,
};

// ── Context ───────────────────────────────────────────────────────────

/// Boxed context handed to every trampoline via `callbacks.context`.
/// Holds the Kotlin bridge as a `GlobalRef` so it survives across the
/// vtable's lifetime and across threads. Ownership transfers to the
/// native manager at create (the vtable's `release_fn` is
/// [`release_persistence_ctx`]): Rust frees the box — and with it the
/// `GlobalRef` — exactly once, when the manager and every worker that
/// cloned its persister have dropped their references.
pub struct KotlinPersistenceCtx {
    pub(crate) bridge: GlobalRef,
}

impl KotlinPersistenceCtx {
    /// Box a Kotlin `NativePersistenceBridge` `GlobalRef` as the context a
    /// [`PersistenceCallbacks`] vtable points at. Used by the wallet-manager
    /// creation path (`wallet_manager.rs`), which builds the vtable via
    /// [`build_vtable`] and owns this context for the manager's lifetime.
    pub(crate) fn new(bridge: GlobalRef) -> Self {
        Self { bridge }
    }
}

// SAFETY: `GlobalRef` is Send + Sync (a JNI global reference is valid
// from any attached thread); the trampolines re-attach per call.
unsafe impl Send for KotlinPersistenceCtx {}
unsafe impl Sync for KotlinPersistenceCtx {}

// Bytecode names of the Kotlin bridge + load-holder classes. Documented
// here as the contract the trampolines resolve against; the trampolines
// themselves use JNI *virtual-method* dispatch on the bridge object and
// *field* reads on the holders (via their inline descriptors), so these
// names never need a `FindClass` and live only as reference.
//   NativePersistenceBridge   org/dashfoundation/dashsdk/ffi/NativePersistenceBridge
//   WalletRestoreData         org/dashfoundation/dashsdk/ffi/WalletRestoreData
//   AccountSpecData           org/dashfoundation/dashsdk/ffi/AccountSpecData
//   ShieldedNoteData          org/dashfoundation/dashsdk/ffi/ShieldedNoteData
//   ShieldedOutgoingNoteData  org/dashfoundation/dashsdk/ffi/ShieldedOutgoingNoteData
//   ShieldedSyncStateData     org/dashfoundation/dashsdk/ffi/ShieldedSyncStateData
//   ShieldedActivityData      org/dashfoundation/dashsdk/ffi/ShieldedActivityData
//   CoreTxRecordData          org/dashfoundation/dashsdk/ffi/CoreTxRecordData

/// Assemble the full persistence vtable (every slot named, wired or an
/// explicit `None`). `context` is the boxed [`KotlinPersistenceCtx`]
/// pointer.
pub(crate) fn build_vtable(context: *mut c_void) -> PersistenceCallbacks {
    PersistenceCallbacks {
        context,
        on_changeset_begin_fn: Some(tramp_changeset_begin),
        on_changeset_end_fn: Some(tramp_changeset_end),
        on_store_fn: Some(tramp_store),
        on_flush_fn: Some(tramp_flush),
        on_persist_address_balances_fn: Some(tramp_persist_address_balances),
        on_persist_wallet_changeset_fn: Some(tramp_persist_wallet_changeset),
        on_persist_sync_state_fn: Some(tramp_persist_sync_state),
        on_persist_account_registrations_fn: Some(tramp_persist_account_registrations),
        on_load_wallet_list_fn: Some(tramp_load_wallet_list),
        on_load_wallet_list_free_fn: Some(tramp_load_wallet_list_free),
        on_persist_wallet_metadata_fn: Some(tramp_persist_wallet_metadata),
        on_persist_account_address_pools_fn: Some(tramp_persist_account_address_pools),
        on_persist_identities_fn: Some(tramp_persist_identities),
        on_persist_identity_keys_fn: Some(tramp_persist_identity_keys),
        on_persist_token_balances_fn: Some(tramp_persist_token_balances),
        on_persist_contacts_fn: Some(tramp_persist_contacts),
        #[cfg(feature = "shielded")]
        on_persist_shielded_notes_fn: Some(tramp_persist_shielded_notes),
        #[cfg(feature = "shielded")]
        on_persist_shielded_nullifiers_spent_fn: Some(tramp_persist_shielded_nullifiers_spent),
        #[cfg(feature = "shielded")]
        on_persist_shielded_outgoing_notes_fn: Some(tramp_persist_shielded_outgoing_notes),
        #[cfg(feature = "shielded")]
        on_persist_shielded_synced_indices_fn: Some(tramp_persist_shielded_synced_indices),
        #[cfg(feature = "shielded")]
        on_persist_shielded_activity_fn: Some(tramp_persist_shielded_activity),
        #[cfg(feature = "shielded")]
        on_persist_shielded_viewing_keys_fn: Some(tramp_persist_shielded_viewing_keys),
        #[cfg(feature = "shielded")]
        on_load_shielded_viewing_keys_fn: Some(tramp_load_shielded_viewing_keys),
        #[cfg(feature = "shielded")]
        on_load_shielded_viewing_keys_free_fn: Some(tramp_load_shielded_viewing_keys_free),
        #[cfg(feature = "shielded")]
        on_load_shielded_notes_fn: Some(tramp_load_shielded_notes),
        #[cfg(feature = "shielded")]
        on_load_shielded_notes_free_fn: Some(tramp_load_shielded_notes_free),
        #[cfg(feature = "shielded")]
        on_load_shielded_outgoing_notes_fn: Some(tramp_load_shielded_outgoing_notes),
        #[cfg(feature = "shielded")]
        on_load_shielded_outgoing_notes_free_fn: Some(tramp_load_shielded_outgoing_notes_free),
        #[cfg(feature = "shielded")]
        on_load_shielded_sync_states_fn: Some(tramp_load_shielded_sync_states),
        #[cfg(feature = "shielded")]
        on_load_shielded_sync_states_free_fn: Some(tramp_load_shielded_sync_states_free),
        #[cfg(feature = "shielded")]
        on_load_shielded_activity_fn: Some(tramp_load_shielded_activity),
        #[cfg(feature = "shielded")]
        on_load_shielded_activity_free_fn: Some(tramp_load_shielded_activity_free),
        on_get_core_tx_record_fn: Some(tramp_get_core_tx_record),
        on_get_core_tx_record_free_fn: Some(tramp_get_core_tx_record_free),
        on_persist_asset_locks_fn: Some(tramp_persist_asset_locks),
        on_persist_invitations_fn: Some(tramp_persist_invitations),
        // Android hasn't wired transaction enumeration yet. `None` makes
        // `list_wallet_core_txids` return an empty list, so the sent-payment
        // reconstruction sweep finds nothing to match and records nothing —
        // Android keeps today's behaviour (a restored wallet shows no
        // pre-restore contact payments) rather than misreporting.
        on_list_wallet_core_txids_fn: None,
        on_list_wallet_core_txids_free_fn: None,
        // Taken out again for a bridge that inherits the no-op (see
        // `restrict_payment_writer`).
        on_persist_dashpay_payments_fn: Some(tramp_persist_dashpay_payments),
        release_fn: Some(release_persistence_ctx),
    }
}

/// Assemble the additive, size/version-tagged persistence callbacks. It shares
/// the legacy vtable's context and release hook; this value is copied by the
/// native manager during creation and owns nothing itself.
///
/// The sweep slot is wired only when the concrete `bridge` OVERRIDES
/// `onWalletChangesetTransactionsSwept` (see [`bridge_overrides`]). Rust
/// derives the effective `CORE_SWEEP_REMOVAL` capability from "slot present
/// AND bit declared", so a subclass that declares the bit without
/// overriding the method — a promise of removals its inherited no-op body
/// would silently swallow — never gets the slot, Rust strips the bit and the
/// sync watermark with it, and the round is refused one layer up instead of
/// advancing past a removal that never happened. Wiring the slot for every
/// subclass would make "slot present" prove nothing.
///
/// The DashPay backfill slot is likewise wired only when the bridge
/// OVERRIDES `onWalletChangesetHeader`, the callback that stores the cursor.
/// `on_persist_wallet_changeset_fn` is always wired, so Rust's "cursor
/// delivered" gate cannot tell a stored cursor from one handed to the
/// inherited no-op header. A bridge that persists the backfill record but
/// not the cursor would then commit coverage for a rewind while keeping the
/// old cursor, and that coverage would suppress the recovery scan after a
/// restart (dashpay/platform#4302 review). Without the slot the record is
/// never delivered and every launch re-runs the backfill: slow, never lossy.
///
/// It also needs the bridge to OVERRIDE `onWalletChangesetDashPayBackfill`
/// itself. The slot's presence is what `FFIPersister` reports as "this host
/// stores the record", and an inherited no-op would acknowledge the empty
/// record Rust sends to clear coverage the host handed back — so the
/// coverage would stay on disk while the wallet is published without it.
/// With the slot unwired that invalidation is refused instead, and the
/// publication fails closed.
///
/// The asset-lock operation-id pair is wired only when the bridge OVERRIDES
/// `onPersistAssetLockOperationId`, `onLoadAssetLockOperationId` and
/// `onPersistAssetLockUpsert`, the callback that keeps the row the id is
/// stored on. `FFIPersister` derives `ASSET_LOCK_OPERATION_IDS` from the two
/// slots, and a wallet drain reads "no row carries this id" as "not sent":
/// an inherited no-op store would acknowledge an id it never kept, and an
/// inherited load would answer "no id" for a lock that has one. Unwired, the
/// capability is not derived and a drain is refused before any Core funds
/// move.
///
/// The shielded-recipient pair is wired the same way, only when the bridge
/// OVERRIDES `onPersistAssetLockShieldedRecipient`,
/// `onLoadAssetLockShieldedRecipient` and `onPersistAssetLockUpsert`.
/// `FFIPersister` derives `ASSET_LOCK_SHIELDED_RECIPIENTS` from the two
/// slots: an inherited no-op load would answer "no recipient" for a lock
/// built to pay one, and a resume would then accept any recipient. Unwired,
/// the recipient is not persisted and a resume names it, as before the slots
/// existed.
///
/// The identity-recipient pair is wired the same way, only when the bridge
/// OVERRIDES `onPersistAssetLockIdentityRecipient`,
/// `onLoadAssetLockIdentityRecipient` and `onPersistAssetLockUpsert`.
/// `FFIPersister` derives `ASSET_LOCK_IDENTITY_RECIPIENTS` from the two
/// slots: an inherited no-op store would acknowledge an assignment it never
/// kept, and an inherited load would answer "no recipient" for a lock built
/// to pay one identity, so a resume would pay whichever identity it is
/// handed. Unwired, the wallet builds no unbound top-up lock and assigns no
/// recipient.
///
/// The Platform-address-recipients store is wired the same way, only when the
/// bridge OVERRIDES `onPersistAssetLockPlatformAddressRecipients`,
/// `onLoadAssetLockPlatformAddressRecipients` and `onPersistAssetLockUpsert`:
/// an inherited no-op store would acknowledge recipients it never kept, and
/// the lock would come back after a restart as an owned funding. Unwired, the
/// capability is not derived and an external Platform-address funding is
/// refused before anything is built. Its load is wired whenever the bridge
/// OVERRIDES it, whatever else it does: `FFIPersister` reads recipients
/// through any wired loader and refuses the ones a host without the
/// capability hands back, where an unwired loader would leave a stored
/// external payment looking like the wallet's own. A bridge that declares the
/// capability and whose loader could not be probed fails its load instead of
/// losing them.
///
/// The tracked-masternode trio is wired only when the bridge OVERRIDES
/// `onPersistTrackedMasternodes` and `onLoadTrackedMasternodes`.
/// `FFIPersister` derives `TRACKED_MASTERNODES` from the three slots: an
/// inherited no-op store would acknowledge a set it never kept, and the
/// masternodes a person tracked would be gone after a restart while the
/// host was told they are kept. Unwired, tracking stays session-scoped and
/// the capability says so.
///
/// The chain-fork slot is wired only when the bridge OVERRIDES
/// `onLoadChainForkRows` and `onFollowChainFork`: the slot alone tells Rust
/// that the store follows forks, and an inherited no-op would leave the
/// replaced blocks in it. The slot of the InstantSend locks needs its own
/// override too, as an inherited no-op would acknowledge a lock it forgets.
pub(crate) fn build_extension(env: &mut JNIEnv, bridge: &JObject) -> PersistenceCallbacksExtension {
    let loads_asset_lock_platform_address_recipients = bridge_overrides(
        env,
        bridge,
        "onLoadAssetLockPlatformAddressRecipients",
        LOAD_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
    );
    extension_for(BridgeOverrides {
        sweeps: bridge_overrides(
            env,
            bridge,
            "onWalletChangesetTransactionsSwept",
            WALLET_CHANGESET_SWEEPS_DESCRIPTOR,
        ),
        header: bridge_overrides(
            env,
            bridge,
            "onWalletChangesetHeader",
            WALLET_CHANGESET_HEADER_DESCRIPTOR,
        ),
        backfill: bridge_overrides(
            env,
            bridge,
            "onWalletChangesetDashPayBackfill",
            WALLET_CHANGESET_DASHPAY_BACKFILL_DESCRIPTOR,
        ),
        private_contact_scan_state: bridge_overrides(
            env,
            bridge,
            "onPersistPrivateContactScanState",
            PERSIST_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadPrivateContactScanState",
            LOAD_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadPrivateContactScanStateWallets",
            LOAD_PRIVATE_CONTACT_SCAN_STATE_WALLETS_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onPersistContactUpsert",
            CONTACT_UPSERT_DESCRIPTOR,
        ),
        asset_lock_operation_ids: bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockOperationId",
            PERSIST_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadAssetLockOperationId",
            LOAD_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockUpsert",
            ASSET_LOCK_UPSERT_DESCRIPTOR,
        ),
        asset_lock_shielded_recipients: bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockShieldedRecipient",
            PERSIST_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadAssetLockShieldedRecipient",
            LOAD_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockUpsert",
            ASSET_LOCK_UPSERT_DESCRIPTOR,
        ),
        asset_lock_identity_recipients: bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockIdentityRecipient",
            PERSIST_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadAssetLockIdentityRecipient",
            LOAD_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockUpsert",
            ASSET_LOCK_UPSERT_DESCRIPTOR,
        ),
        asset_lock_platform_address_recipients: bridge_overrides(
            env,
            bridge,
            "onPersistAssetLockPlatformAddressRecipients",
            PERSIST_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
        ) && loads_asset_lock_platform_address_recipients
            && bridge_overrides(
                env,
                bridge,
                "onPersistAssetLockUpsert",
                ASSET_LOCK_UPSERT_DESCRIPTOR,
            ),
        loads_asset_lock_platform_address_recipients,
        p2pqkh_addresses: bridge_overrides(
            env,
            bridge,
            "onPersistP2pqkhAddresses",
            PERSIST_P2PQKH_ADDRESSES_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadWalletP2pqkhAddresses",
            LOAD_WALLET_P2PQKH_ADDRESSES_DESCRIPTOR,
        ),
        tracked_masternodes: bridge_overrides(
            env,
            bridge,
            "onPersistTrackedMasternodes",
            PERSIST_TRACKED_MASTERNODES_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onLoadTrackedMasternodes",
            LOAD_TRACKED_MASTERNODES_DESCRIPTOR,
        ),
        chain_forks: bridge_overrides(
            env,
            bridge,
            "onLoadChainForkRows",
            LOAD_CHAIN_FORK_ROWS_DESCRIPTOR,
        ) && bridge_overrides(
            env,
            bridge,
            "onFollowChainFork",
            FOLLOW_CHAIN_FORK_DESCRIPTOR,
        ),
        instant_locks: bridge_overrides(
            env,
            bridge,
            "onWalletChangesetInstantLocks",
            WALLET_CHANGESET_INSTANT_LOCKS_DESCRIPTOR,
        ),
    })
}

/// Leave the account-registration and address-pool slots of `vtable` unwired
/// when the concrete `bridge` inherits `NativePersistenceBridge`'s
/// success-returning no-op for them (see [`bridge_overrides`]).
///
/// Those slots are how `FFIPersister` derives `ACCOUNT_ADDRESS_POOLS`, and a
/// contact's outbound-account marker is kept on disk only where that
/// capability holds
/// ([`persists_outbound_account_markers`](platform_wallet::changeset::persists_outbound_account_markers)).
/// An inherited no-op would acknowledge an account it never stored, so the
/// marker naming that account could be trusted after a restart beside the
/// previous one (dashpay/platform#4302 review). Unwired, the capability is not
/// derived, account writes are reported as unsupported rather than silently
/// dropped, and markers stay in memory.
pub(crate) fn restrict_account_writers(
    env: &mut JNIEnv,
    bridge: &JObject,
    vtable: &mut PersistenceCallbacks,
) {
    let registrations = bridge_overrides(
        env,
        bridge,
        "onPersistAccountRegistration",
        ACCOUNT_REGISTRATION_DESCRIPTOR,
    );
    let pools = bridge_overrides(
        env,
        bridge,
        "onPersistAccountAddressPoolEntry",
        ACCOUNT_ADDRESS_POOL_ENTRY_DESCRIPTOR,
    );
    gate_account_writers(vtable, registrations, pools);
}

/// The slot half of [`restrict_account_writers`].
fn gate_account_writers(vtable: &mut PersistenceCallbacks, registrations: bool, pools: bool) {
    if !registrations {
        vtable.on_persist_account_registrations_fn = None;
    }
    if !pools {
        vtable.on_persist_account_address_pools_fn = None;
    }
}

/// Leave the payments slot of `vtable` unwired when the concrete `bridge`
/// inherits `NativePersistenceBridge`'s no-op for it. `FFIPersister` derives
/// `DASHPAY_PAYMENTS` from the slot, and an inherited no-op would acknowledge
/// a verdict on a sent payment it never stored.
pub(crate) fn restrict_payment_writer(
    env: &mut JNIEnv,
    bridge: &JObject,
    vtable: &mut PersistenceCallbacks,
) {
    if !bridge_overrides(
        env,
        bridge,
        "onPersistDashpayPayment",
        PERSIST_DASHPAY_PAYMENT_DESCRIPTOR,
    ) {
        vtable.on_persist_dashpay_payments_fn = None;
    }
}

/// Which optional `NativePersistenceBridge` callbacks the concrete bridge
/// supplies its own body for (see [`bridge_overrides`]).
#[derive(Debug, Clone, Copy, Default)]
struct BridgeOverrides {
    /// `onWalletChangesetTransactionsSwept`.
    sweeps: bool,
    /// `onWalletChangesetHeader`, which carries the scan cursor.
    header: bool,
    /// `onWalletChangesetDashPayBackfill`, which stores the record.
    backfill: bool,
    /// `onPersistPrivateContactScanState`, `onLoadPrivateContactScanState`,
    /// `onLoadPrivateContactScanStateWallets` and `onPersistContactUpsert`:
    /// an inherited no-op store would
    /// acknowledge a read position it never kept, and a read position
    /// vouches for the contact requests read before it, which an inherited
    /// no-op contact upsert never keeps.
    private_contact_scan_state: bool,
    /// `onPersistAssetLockOperationId`, `onLoadAssetLockOperationId` and
    /// `onPersistAssetLockUpsert`: an operation id is stored on the asset
    /// lock's row, which an inherited no-op upsert never keeps.
    asset_lock_operation_ids: bool,
    /// `onPersistAssetLockShieldedRecipient`,
    /// `onLoadAssetLockShieldedRecipient` and `onPersistAssetLockUpsert`: a
    /// recipient is stored on the asset lock's row too.
    asset_lock_shielded_recipients: bool,
    /// `onPersistAssetLockIdentityRecipient`,
    /// `onLoadAssetLockIdentityRecipient` and `onPersistAssetLockUpsert`:
    /// the identity an unbound top-up pays is stored on the row as well.
    asset_lock_identity_recipients: bool,
    /// `onPersistAssetLockPlatformAddressRecipients`,
    /// `onLoadAssetLockPlatformAddressRecipients` and
    /// `onPersistAssetLockUpsert`: the Platform addresses an external funding
    /// pays are stored on the row as well.
    asset_lock_platform_address_recipients: bool,
    /// `onLoadAssetLockPlatformAddressRecipients` alone, whatever the bridge
    /// does with the store: recipients a store holds are never left unread.
    loads_asset_lock_platform_address_recipients: bool,
    /// `onPersistP2pqkhAddresses` and `onLoadWalletP2pqkhAddresses`: an
    /// inherited no-op store would acknowledge an address it never kept,
    /// and the wallet could not watch it after a restart.
    p2pqkh_addresses: bool,
    /// `onPersistTrackedMasternodes` and `onLoadTrackedMasternodes`: an
    /// inherited no-op store would acknowledge a tracked set it never kept.
    tracked_masternodes: bool,
    /// `onLoadChainForkRows` and `onFollowChainFork`.
    chain_forks: bool,
    /// `onWalletChangesetInstantLocks`.
    instant_locks: bool,
}

/// The extension slots wired for a bridge with `overrides` (see
/// [`build_extension`]).
fn extension_for(overrides: BridgeOverrides) -> PersistenceCallbacksExtension {
    PersistenceCallbacksExtension {
        on_persist_dpns_name_states_fn: Some(tramp_persist_dpns_name_states),
        on_persist_wallet_changeset_sweeps_fn: if overrides.sweeps {
            Some(tramp_persist_wallet_changeset_sweeps)
        } else {
            None
        },
        on_persist_wallet_changeset_chain_lock_height_fn: Some(
            tramp_persist_wallet_changeset_chain_lock_height,
        ),
        on_persist_wallet_dashpay_backfill_fn: if overrides.header && overrides.backfill {
            Some(tramp_persist_wallet_dashpay_backfill)
        } else {
            None
        },
        on_persist_private_contact_scan_state_fn: overrides
            .private_contact_scan_state
            .then_some(tramp_persist_private_contact_scan_state),
        on_load_private_contact_scan_state_fn: overrides
            .private_contact_scan_state
            .then_some(tramp_load_private_contact_scan_state),
        on_load_private_contact_scan_state_free_fn: overrides
            .private_contact_scan_state
            .then_some(tramp_load_private_contact_scan_state_free),
        on_load_private_contact_scan_state_wallets_fn: overrides
            .private_contact_scan_state
            .then_some(tramp_load_private_contact_scan_state_wallets),
        on_load_private_contact_scan_state_wallets_free_fn: overrides
            .private_contact_scan_state
            .then_some(tramp_load_private_contact_scan_state_wallets_free),
        on_persist_asset_lock_operation_id_fn: overrides
            .asset_lock_operation_ids
            .then_some(tramp_persist_asset_lock_operation_id),
        on_load_asset_lock_operation_id_fn: overrides
            .asset_lock_operation_ids
            .then_some(tramp_load_asset_lock_operation_id),
        on_persist_asset_lock_shielded_recipient_fn: overrides
            .asset_lock_shielded_recipients
            .then_some(tramp_persist_asset_lock_shielded_recipient),
        on_load_asset_lock_shielded_recipient_fn: overrides
            .asset_lock_shielded_recipients
            .then_some(tramp_load_asset_lock_shielded_recipient),
        on_persist_asset_lock_identity_recipient_fn: overrides
            .asset_lock_identity_recipients
            .then_some(tramp_persist_asset_lock_identity_recipient),
        on_load_asset_lock_identity_recipient_fn: overrides
            .asset_lock_identity_recipients
            .then_some(tramp_load_asset_lock_identity_recipient),
        on_persist_asset_lock_platform_address_recipients_fn: overrides
            .asset_lock_platform_address_recipients
            .then_some(tramp_persist_asset_lock_platform_address_recipients),
        on_load_asset_lock_platform_address_recipients_fn: overrides
            .loads_asset_lock_platform_address_recipients
            .then_some(tramp_load_asset_lock_platform_address_recipients),
        on_persist_p2pqkh_addresses_fn: overrides
            .p2pqkh_addresses
            .then_some(tramp_persist_p2pqkh_addresses),
        on_load_wallet_p2pqkh_addresses_fn: overrides
            .p2pqkh_addresses
            .then_some(tramp_load_wallet_p2pqkh_addresses),
        on_load_wallet_p2pqkh_addresses_free_fn: overrides
            .p2pqkh_addresses
            .then_some(tramp_load_wallet_p2pqkh_addresses_free),
        on_persist_tracked_masternodes_fn: overrides
            .tracked_masternodes
            .then_some(tramp_persist_tracked_masternodes),
        on_load_tracked_masternodes_fn: overrides
            .tracked_masternodes
            .then_some(tramp_load_tracked_masternodes),
        on_load_tracked_masternodes_free_fn: overrides
            .tracked_masternodes
            .then_some(tramp_load_tracked_masternodes_free),
        // Wired for every bridge: the base class's no-op body is exactly
        // the behaviour of a host without the slot (verdicts only ever
        // refine what the changeset callback writes), so there is no
        // capability to strip the way the sweep slot has.
        on_persist_wallet_changeset_utxo_verdicts_fn: Some(
            tramp_persist_wallet_changeset_utxo_verdicts,
        ),
        // Wired for every bridge for the same reason: the base class's
        // no-op body keeps the stored account balances at 0, exactly a host
        // without the slot, and no capability rests on it.
        on_persist_wallet_changeset_account_balances_fn: Some(
            tramp_persist_wallet_changeset_account_balances,
        ),
        // Wired for every bridge too: the base class stores no accounting
        // and answers the history read with "already backfilled", exactly a
        // host without the slots, and no capability rests on them.
        on_persist_transaction_accounting_fn: Some(tramp_persist_transaction_accounting),
        on_load_core_history_for_accounting_fn: Some(tramp_load_core_history_for_accounting),
        on_load_core_history_for_accounting_free_fn: Some(
            tramp_load_core_history_for_accounting_free,
        ),
        on_persist_core_history_accounted_fn: Some(tramp_persist_core_history_accounted),
        on_persist_chain_truncation_fn: overrides
            .chain_forks
            .then_some(tramp_persist_chain_truncation),
        on_persist_wallet_changeset_instant_locks_fn: overrides
            .instant_locks
            .then_some(tramp_persist_wallet_changeset_instant_locks),
        ..Default::default()
    }
}

/// Whether `bridge`'s concrete class — or any superclass strictly below
/// `NativePersistenceBridge` — declares the method `name` with the JNI
/// `descriptor` the trampoline calls. A Kotlin `override fun` is a declared
/// method of the overriding class, so walking `getDeclaredMethods()` up the
/// hierarchy until the abstract bridge answers "did a subclass supply its own
/// body". The descriptor has to match, not just the name: an overload such
/// as `onWalletChangesetHeader(walletId, height)` leaves the callback the
/// trampoline invokes inherited, and must not count. Any JNI failure counts
/// as "not overridden" (the pending exception is cleared): the consequence is
/// a slot left unwired, which Rust turns into a stripped capability — the
/// safe direction, never a silently swallowed write.
fn bridge_overrides(env: &mut JNIEnv, bridge: &JObject, name: &str, descriptor: &str) -> bool {
    fn class_name(env: &mut JNIEnv, class: &JObject) -> Result<String, jni::errors::Error> {
        let name: JString = env
            .call_method(class, "getName", "()Ljava/lang/String;", &[])?
            .l()?
            .into();
        let name = env.get_string(&name)?.to_str().map(str::to_owned);
        Ok(name.unwrap_or_default())
    }
    fn probe(
        env: &mut JNIEnv,
        bridge: &JObject,
        name: &str,
        descriptor: &str,
    ) -> Result<bool, jni::errors::Error> {
        let base = env.find_class("org/dashfoundation/dashsdk/ffi/NativePersistenceBridge")?;
        let mut class = env.get_object_class(bridge)?;
        loop {
            if env.is_same_object(&class, &base)? {
                return Ok(false);
            }
            let methods: JObjectArray = env
                .call_method(
                    &class,
                    "getDeclaredMethods",
                    "()[Ljava/lang/reflect/Method;",
                    &[],
                )?
                .l()?
                .into();
            let count = env.get_array_length(&methods)?;
            for i in 0..count {
                let method = env.get_object_array_element(&methods, i)?;
                let method_name: JString = env
                    .call_method(&method, "getName", "()Ljava/lang/String;", &[])?
                    .l()?
                    .into();
                let same_name = env
                    .get_string(&method_name)?
                    .to_str()
                    .map(|s| s == name)
                    .unwrap_or(false);
                if !same_name {
                    continue;
                }
                let params: JObjectArray = env
                    .call_method(&method, "getParameterTypes", "()[Ljava/lang/Class;", &[])?
                    .l()?
                    .into();
                let mut param_names = Vec::new();
                for p in 0..env.get_array_length(&params)? {
                    let param = env.get_object_array_element(&params, p)?;
                    param_names.push(class_name(env, &param)?);
                }
                let return_type = env
                    .call_method(&method, "getReturnType", "()Ljava/lang/Class;", &[])?
                    .l()?;
                let return_name = class_name(env, &return_type)?;
                if method_descriptor(&param_names, &return_name) == descriptor {
                    return Ok(true);
                }
            }
            let superclass = env
                .call_method(&class, "getSuperclass", "()Ljava/lang/Class;", &[])?
                .l()?;
            if superclass.is_null() {
                return Ok(false);
            }
            class = superclass.into();
        }
    }
    match probe(env, bridge, name, descriptor) {
        Ok(overridden) => overridden,
        Err(_) => {
            let _ = env.exception_clear();
            false
        }
    }
}

/// The JNI descriptor of a method whose parameter and return types
/// `Class.getName()` reports as `params` and `return_type` — `int`, `[B`,
/// `java.lang.String`, `[Ljava.lang.String;` and so on.
fn method_descriptor(params: &[String], return_type: &str) -> String {
    fn type_descriptor(name: &str) -> String {
        match name {
            "boolean" => "Z".to_owned(),
            "byte" => "B".to_owned(),
            "char" => "C".to_owned(),
            "short" => "S".to_owned(),
            "int" => "I".to_owned(),
            "long" => "J".to_owned(),
            "float" => "F".to_owned(),
            "double" => "D".to_owned(),
            "void" => "V".to_owned(),
            array if array.starts_with('[') => array.replace('.', "/"),
            class => format!("L{};", class.replace('.', "/")),
        }
    }
    let mut descriptor = String::from("(");
    for param in params {
        descriptor.push_str(&type_descriptor(param));
    }
    descriptor.push(')');
    descriptor.push_str(&type_descriptor(return_type));
    descriptor
}

/// `release_fn` for the persistence vtable: frees the boxed
/// [`KotlinPersistenceCtx`] when the native manager's last persister
/// reference drops. The FFI guarantees exactly one call, which may land
/// on any Rust thread — `GlobalRef`'s own `Drop` attaches that thread to
/// the JVM before deleting the reference, so no manual attach is needed
/// here.
///
/// # Safety
/// `context` must be the live boxed [`KotlinPersistenceCtx`] this vtable
/// was built around, never freed elsewhere.
unsafe extern "C" fn release_persistence_ctx(context: *mut c_void) {
    if !context.is_null() {
        drop(Box::from_raw(context as *mut KotlinPersistenceCtx));
    }
}

// ── Attach / invoke helpers ───────────────────────────────────────────

/// Error code returned by a persist trampoline when the JVM side cannot
/// be reached or a JNI call fails. Non-zero flips the round's success
/// flag so `on_changeset_end` rolls back.
const ERR_JNI: i32 = 1;

/// Attach the current (Tokio) thread and hand `f` the env + the bridge
/// object. Returns `ERR_JNI` on attach failure. Any pending exception
/// left by `f` is cleared and `ERR_JNI` returned.
///
/// # Safety
/// `context` must be a live `KotlinPersistenceCtx` pointer produced by
/// [`KotlinPersistenceCtx::new`] and installed via [`build_vtable`].
pub(crate) unsafe fn with_bridge<F>(context: *mut c_void, f: F) -> i32
where
    F: FnOnce(&mut JNIEnv, &JObject) -> Result<i32, jni::errors::Error>,
{
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(vm) = JVM.get() else {
            return ERR_JNI;
        };
        // jni 0.21's `attach_current_thread_as_daemon` hands back an owned
        // `JNIEnv` (the daemon attachment is reaped by ART on thread exit,
        // so there is no guard to keep alive / detach explicitly).
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return ERR_JNI;
        };
        let ctx = &*(context as *const KotlinPersistenceCtx);
        let bridge = ctx.bridge.as_obj();
        let env: &mut JNIEnv = &mut env;
        match env.with_local_frame(64, |env| f(env, bridge)) {
            Ok(code) => code,
            Err(_) => {
                let _ = env.exception_clear();
                ERR_JNI
            }
        }
    }));
    result.unwrap_or(ERR_JNI)
}

/// Like [`with_bridge`] but for load callbacks: returns `f`'s value or
/// `None` on any failure/panic, and clears pending exceptions.
///
/// # Safety
/// Same as [`with_bridge`].
unsafe fn with_bridge_load<T, F>(context: *mut c_void, f: F) -> Option<T>
where
    F: FnOnce(&mut JNIEnv, &JObject) -> Result<T, jni::errors::Error>,
{
    let result = catch_unwind(AssertUnwindSafe(|| {
        let vm = JVM.get()?;
        let mut env = vm.attach_current_thread_as_daemon().ok()?;
        let ctx = &*(context as *const KotlinPersistenceCtx);
        let bridge = ctx.bridge.as_obj();
        let env: &mut JNIEnv = &mut env;
        match env.with_local_frame(64, |env| f(env, bridge)) {
            Ok(v) => Some(v),
            Err(_) => {
                let _ = env.exception_clear();
                None
            }
        }
    }));
    result.unwrap_or(None)
}

/// Copy a 32-byte id pointer into a JVM `byte[]`.
pub(crate) fn id32<'l>(
    env: &JNIEnv<'l>,
    ptr: *const u8,
) -> Result<JByteArray<'l>, jni::errors::Error> {
    bytes(env, ptr, 32)
}

/// Copy `len` bytes from `ptr` (or 0 bytes when null) into a JVM `byte[]`.
fn bytes<'l>(
    env: &JNIEnv<'l>,
    ptr: *const u8,
    len: usize,
) -> Result<JByteArray<'l>, jni::errors::Error> {
    if ptr.is_null() || len == 0 {
        return env.new_byte_array(0);
    }
    // SAFETY: caller guarantees `ptr` is readable for `len` bytes for the
    // callback window.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    env.byte_array_from_slice(slice)
}

/// Copy a NUL-terminated C string into a JVM `String`; null → "".
pub(crate) fn cstr<'l>(
    env: &JNIEnv<'l>,
    ptr: *const c_char,
) -> Result<JString<'l>, jni::errors::Error> {
    if ptr.is_null() {
        return env.new_string("");
    }
    // SAFETY: caller guarantees the string is valid for the callback window.
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    env.new_string(s)
}

/// Copy a NUL-terminated C string into an optional JVM `String`; null → JVM null.
pub(crate) fn cstr_opt<'l>(
    env: &JNIEnv<'l>,
    ptr: *const c_char,
) -> Result<JObject<'l>, jni::errors::Error> {
    if ptr.is_null() {
        return Ok(JObject::null());
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    Ok(env.new_string(s)?.into())
}

/// Copy `len` bytes into an optional JVM `byte[]`; null → JVM null.
fn bytes_opt<'l>(
    env: &JNIEnv<'l>,
    ptr: *const u8,
    len: usize,
) -> Result<JObject<'l>, jni::errors::Error> {
    if ptr.is_null() {
        return Ok(JObject::null());
    }
    Ok(bytes(env, ptr, len)?.into())
}

/// A profile payment address as an optional JVM `byte[]`: the fixed buffer
/// when `present`, JVM null otherwise.
fn address_opt<'l>(
    env: &JNIEnv<'l>,
    present: bool,
    address: &[u8],
) -> Result<JObject<'l>, jni::errors::Error> {
    if !present {
        return Ok(JObject::null());
    }
    Ok(env.byte_array_from_slice(address)?.into())
}

/// `NativePersistenceBridge.onPersistIdentityUpsert`. The own DashPay
/// profile's three payment addresses ride last as nullable `byte[]`s
/// (Core, Platform, shielded); null means the profile publishes none.
const IDENTITY_UPSERT_DESCRIPTOR: &str =
    "([B[BJJZIBZ[B[Ljava/lang/String;[JZLjava/lang/String;Ljava/lang/String;\
     Ljava/lang/String;[BZ[BZLjava/lang/String;[B[B[B)I";

/// `NativePersistenceBridge.onPersistContactProfileDelta`. The contact
/// profile's three payment addresses ride last as nullable `byte[]`s.
const CONTACT_PROFILE_DELTA_DESCRIPTOR: &str =
    "([B[B[BZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;\
     [BZ[BZLjava/lang/String;J[B[B[B)I";

// ── Bracketing + notification slots ───────────────────────────────────

unsafe extern "C" fn tramp_changeset_begin(context: *mut c_void, wallet_id: *const u8) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(bridge, "onChangesetBegin", "([B)I", &[(&wid).into()])?
            .i()
    })
}

unsafe extern "C" fn tramp_changeset_end(
    context: *mut c_void,
    wallet_id: *const u8,
    success: bool,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(
            bridge,
            "onChangesetEnd",
            "([BZ)I",
            &[(&wid).into(), JValue::Bool(success as u8)],
        )?
        .i()
    })
}

unsafe extern "C" fn tramp_store(context: *mut c_void, wallet_id: *const u8) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(bridge, "onStore", "([B)I", &[(&wid).into()])?
            .i()
    })
}

unsafe extern "C" fn tramp_flush(context: *mut c_void, wallet_id: *const u8) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(bridge, "onFlush", "([B)I", &[(&wid).into()])?
            .i()
    })
}

// ── Address balances ──────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_address_balances(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const AddressBalanceEntryFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let slice = slice_or_empty(entries, count);
        for e in slice {
            let code = env.with_local_frame(16, |env| {
                let PlatformAddressFFI { address_type, hash } = e.address;
                let hash_arr = env.byte_array_from_slice(&hash)?;
                env.call_method(
                    bridge,
                    "onPersistAddressBalance",
                    "([BB[BJIIIJ)I",
                    &[
                        (&wid).into(),
                        JValue::Byte(address_type as i8),
                        (&hash_arr).into(),
                        JValue::Long(e.balance as i64),
                        JValue::Int(e.nonce as i32),
                        JValue::Int(e.account_index as i32),
                        JValue::Int(e.address_index as i32),
                        JValue::Long(e.as_of_height as i64),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── Sync state ────────────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_sync_state(
    context: *mut c_void,
    wallet_id: *const u8,
    sync_height: u64,
    sync_timestamp: u64,
    last_known_recent_block: u64,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(
            bridge,
            "onPersistSyncState",
            "([BJJJ)I",
            &[
                (&wid).into(),
                JValue::Long(sync_height as i64),
                JValue::Long(sync_timestamp as i64),
                JValue::Long(last_known_recent_block as i64),
            ],
        )?
        .i()
    })
}

// ── Wallet metadata ───────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_wallet_metadata(
    context: *mut c_void,
    wallet_id: *const u8,
    network: platform_wallet_ffi::FFINetwork,
    wallet_group_id: *const u8,
    birth_height: u32,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let gid = id32(env, wallet_group_id)?;
        env.call_method(
            bridge,
            "onPersistWalletMetadata",
            "([BI[BI)I",
            &[
                (&wid).into(),
                JValue::Int(network as i32),
                (&gid).into(),
                JValue::Int(birth_height as i32),
            ],
        )?
        .i()
    })
}

// ── Account registrations ─────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_account_registrations(
    context: *mut c_void,
    wallet_id: *const u8,
    specs: *const AccountSpecFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for s in slice_or_empty(specs, count) {
            let code = env.with_local_frame(16, |env| {
                call_persist_account_registration(env, bridge, &wid, s)
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

fn call_persist_account_registration(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    s: &AccountSpecFFI,
) -> Result<i32, jni::errors::Error> {
    let user = env.byte_array_from_slice(&s.user_identity_id)?;
    let friend = env.byte_array_from_slice(&s.friend_identity_id)?;
    let xpub = bytes(env, s.account_xpub_bytes, s.account_xpub_bytes_len)?;
    env.call_method(
        bridge,
        "onPersistAccountRegistration",
        ACCOUNT_REGISTRATION_DESCRIPTOR,
        &[
            wid.into(),
            JValue::Byte(s.type_tag as i8),
            JValue::Byte(s.standard_tag as i8),
            JValue::Int(s.index as i32),
            JValue::Int(s.registration_index as i32),
            JValue::Int(s.key_class as i32),
            (&user).into(),
            (&friend).into(),
            (&xpub).into(),
        ],
    )?
    .i()
}

// ── Account address pools ─────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_account_address_pools(
    context: *mut c_void,
    wallet_id: *const u8,
    pools: *const AccountAddressPoolFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for pool in slice_or_empty(pools, count) {
            let spec = &pool.account;
            let addrs = slice_or_empty(pool.addresses_ptr, pool.addresses_count);
            for a in addrs {
                let code = env.with_local_frame(32, |env| {
                    let user = env.byte_array_from_slice(&spec.user_identity_id)?;
                    let friend = env.byte_array_from_slice(&spec.friend_identity_id)?;
                    // Typed key (#4127): exactly `public_key_len` leading
                    // bytes are meaningful (33 ECDSA / 48 BLS / 32 EdDSA;
                    // 0 = none). Forward only the meaningful bytes — the
                    // Kotlin blob stays self-describing by length.
                    let pk_len = (a.public_key_len as usize).min(a.public_key.len());
                    let pubkey = env.byte_array_from_slice(&a.public_key[..pk_len])?;
                    let base58 = cstr(env, a.address_base58)?;
                    let path = cstr(env, a.derivation_path)?;
                    env.call_method(
                        bridge,
                        "onPersistAccountAddressPoolEntry",
                        ACCOUNT_ADDRESS_POOL_ENTRY_DESCRIPTOR,
                        &[
                            (&wid).into(),
                            JValue::Byte(spec.type_tag as i8),
                            JValue::Byte(spec.standard_tag as i8),
                            JValue::Int(spec.index as i32),
                            JValue::Int(spec.registration_index as i32),
                            JValue::Int(spec.key_class as i32),
                            (&user).into(),
                            (&friend).into(),
                            JValue::Byte(pool.pool_type_tag as i8),
                            (&pubkey).into(),
                            JValue::Bool(u8::from(a.public_key_len > 0)),
                            JValue::Byte(a.pool_type_tag as i8),
                            JValue::Int(a.address_index as i32),
                            JValue::Bool(a.is_used as u8),
                            (&base58).into(),
                            (&path).into(),
                        ],
                    )?
                    .i()
                })?;
                if code != 0 {
                    return Ok(code);
                }
            }
        }
        Ok(0)
    })
}

// ── Wallet (core) changeset ───────────────────────────────────────────

unsafe extern "C" fn tramp_persist_wallet_changeset(
    context: *mut c_void,
    wallet_id: *const u8,
    changeset: *const WalletChangeSetFFI,
) -> i32 {
    with_bridge(context, |env, bridge| {
        if changeset.is_null() {
            return Ok(0);
        }
        let cs = &*changeset;
        let wid = id32(env, wallet_id)?;

        // Header (chain + balance + chainlock bytes).
        let (synced_height, has_synced) = if cs.has_chain {
            (cs.chain.synced_height, cs.chain.has_synced_height)
        } else {
            (0, false)
        };
        let cl_bytes = bytes(
            env,
            cs.last_applied_chain_lock_bytes,
            cs.last_applied_chain_lock_bytes_len,
        )?;
        let code = env
            .call_method(
                bridge,
                "onWalletChangesetHeader",
                WALLET_CHANGESET_HEADER_DESCRIPTOR,
                &[
                    (&wid).into(),
                    JValue::Bool(has_synced as u8),
                    JValue::Int(if has_synced {
                        jint_height(synced_height)?
                    } else {
                        0
                    }),
                    JValue::Bool(cs.has_balance as u8),
                    JValue::Long(cs.balance.confirmed_delta),
                    JValue::Long(cs.balance.unconfirmed_delta),
                    JValue::Long(cs.balance.immature_delta),
                    JValue::Long(cs.balance.locked_delta),
                    (&cl_bytes).into(),
                ],
            )?
            .i()?;
        if code != 0 {
            return Ok(code);
        }

        for acc in slice_or_empty(cs.accounts, cs.accounts_count) {
            let code =
                env.with_local_frame(32, |env| persist_changeset_account(env, bridge, &wid, acc))?;
            if code != 0 {
                return Ok(code);
            }
        }

        Ok(0)
    })
}

/// Extension-callback trampoline for the round's sweep batches. These used
/// to ride at the tail of [`WalletChangeSetFFI`]; they now arrive through
/// `PersistenceCallbacksExtension`'s size-negotiated sweep slot (the bare
/// changeset pointer cannot prove to a consumer that its producer allocated
/// a tail field — see the layout note on that struct). Round order, as
/// `store()` in `rs-platform-wallet-ffi` fires it: the changeset callback
/// (`tramp_persist_wallet_changeset`: header, then every account slice),
/// then the chainlock-height slot, then this one — so the Kotlin bridge sees
/// records, then the finality boundary, then removals.
///
/// One bridge call per batch, in order: a later sweep can keep a coin spent
/// that an earlier one freed, and only replaying them in sequence preserves
/// that. The Kotlin handler buffers the calls and applies them in the same
/// order at the round's end, so the ordering holds there too. The batch
/// count is not bounded by this ABI, so — as with the account loop in the
/// changeset trampoline — each batch's marshalling and call runs inside its
/// own local frame; without it the per-batch arrays would pile up in the
/// trampoline's own frame across every batch, and a large enough round can
/// exhaust ART's local-reference table before the callback ever returns.
unsafe extern "C" fn tramp_persist_wallet_changeset_sweeps(
    context: *mut c_void,
    wallet_id: *const u8,
    sweeps: *const SweepBatchFFI,
    sweeps_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for batch in slice_or_empty(sweeps, sweeps_count) {
            let code = env.with_local_frame(8, |env| {
                persist_changeset_sweep_batch(env, bridge, &wid, batch)
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

/// Descriptor of `NativePersistenceBridge.onWalletChangesetTransactionsSwept`:
/// `(walletId, txids, txidCount, supersededBy, releasedOutpoints,
/// releasedOutpointCount, hasWinnerMinedHeight, winnerMinedHeight)`. Txids
/// and released outpoints are shipped as ONE flat `byte[]` each (32·N and
/// 36·N bytes) plus a count — the same packing `persist_changeset_transaction`
/// uses for `inputOutpoints`, sliced with `copyOfRange` on the Kotlin side
/// — rather than a `byte[][]` with one JVM allocation per element; the
/// loser count is network-influenced and this projection runs synchronously
/// inside the atomic persistence callback. The single winner rides as one
/// 32-byte array, and the winner's mined height as a `(Z, I)` pair like the
/// header's `(hasSyncedHeight, syncedHeight)`, not a sentinel.
const WALLET_CHANGESET_SWEEPS_DESCRIPTOR: &str = "([B[BI[B[BIZI)I";

/// `onWalletChangesetHeader`'s descriptor, shared by the `call_method` site,
/// the descriptor table and the override probe that gates the DashPay
/// backfill slot on it, so the three cannot drift apart.
const WALLET_CHANGESET_HEADER_DESCRIPTOR: &str = "([BZIZJJJJ[B)I";

/// `onPersistAccountRegistration`'s descriptor, shared by the `call_method`
/// site, the descriptor table and the override probe in
/// [`restrict_account_writers`].
const ACCOUNT_REGISTRATION_DESCRIPTOR: &str = "([BBBIII[B[B[B)I";

/// `onPersistAccountAddressPoolEntry`'s descriptor, shared the same way.
const ACCOUNT_ADDRESS_POOL_ENTRY_DESCRIPTOR: &str =
    "([BBBIII[B[BB[BZBIZLjava/lang/String;Ljava/lang/String;)I";

unsafe fn persist_changeset_sweep_batch(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    batch: &SweepBatchFFI,
) -> Result<i32, jni::errors::Error> {
    let txids = slice_or_empty(batch.txids, batch.txids_count);
    let mut packed_txids = Vec::with_capacity(txids.len() * 32);
    for txid in txids {
        packed_txids.extend_from_slice(txid);
    }
    let txids_arr = env.byte_array_from_slice(&packed_txids)?;
    let winner = env.byte_array_from_slice(&batch.superseded_by)?;
    // Released outpoints ride as 36-byte keys (raw txid + a little-endian
    // vout, `pack_outpoint_key`), the shape the handler stores them in.
    let released = slice_or_empty(batch.released_outpoints, batch.released_outpoints_count);
    let mut packed_released = Vec::with_capacity(released.len() * 36);
    for outpoint in released {
        packed_released.extend_from_slice(&pack_outpoint_key(outpoint));
    }
    let released_arr = env.byte_array_from_slice(&packed_released)?;
    // The winner's finality context: its mined height for a block-context
    // sweep, absent for an InstantSend-locked winner still waiting to be
    // mined. The handler keys a pending-input tombstone's LIFETIME on it,
    // never its existence: every non-released input keeps a durable claim
    // in either context, stamped and collectible at the chainlock finality
    // boundary when the winner mined, unstamped and held until resolved by
    // proof (funding arrival, a later block-context re-stamp, or a release)
    // when it did not.
    env.call_method(
        bridge,
        "onWalletChangesetTransactionsSwept",
        WALLET_CHANGESET_SWEEPS_DESCRIPTOR,
        &[
            wid.into(),
            (&txids_arr).into(),
            JValue::Int(txids.len() as i32),
            (&winner).into(),
            (&released_arr).into(),
            JValue::Int(released.len() as i32),
            JValue::Bool(batch.has_winner_mined_height as u8),
            JValue::Int(if batch.has_winner_mined_height {
                jint_height(batch.winner_mined_height)?
            } else {
                0
            }),
        ],
    )?
    .i()
}

/// Deliver the round's numeric chainlock height (see
/// `PersistWalletChangesetChainLockHeightFn`), between the changeset callback
/// and the sweep batches. One scalar, one call — the bincode chainlock blob
/// on the header call is opaque to Kotlin, and this is the half of the
/// tombstone-collection boundary `min(chainlockHeight, syncedHeight)` the
/// handler cannot otherwise know.
unsafe extern "C" fn tramp_persist_wallet_changeset_chain_lock_height(
    context: *mut c_void,
    wallet_id: *const u8,
    chain_lock_height: u32,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(
            bridge,
            "onWalletChangesetChainLockHeight",
            "([BI)I",
            &[(&wid).into(), JValue::Int(jint_height(chain_lock_height)?)],
        )?
        .i()
    })
}

/// Wire size of one covered contact in the flat `covered` array handed to
/// `onWalletChangesetDashPayBackfill` and read back from
/// `WalletRestoreData.dashPayBackfillCovered`: owner (32) ‖ contact (32) ‖
/// `accountIndex` (u32) ‖ `coveredFrom` (u32), both little-endian. The same
/// layout as
/// `DashPayBackfillRecord::covered_bytes`, so the handler can store the array
/// as one opaque blob and hand it straight back at load.
const DASHPAY_BACKFILL_COVERED_ENTRY_LEN: usize = 32 + 32 + 4 + 4;

/// Descriptor of `NativePersistenceBridge.onWalletChangesetDashPayBackfill`:
/// `(walletId, floor, rewoundFrom, covered, coveredCount)`. The cover set is
/// shipped as ONE flat `byte[]` of `72·N` bytes plus a count, the same packing
/// the sweep slot uses for its txids, rather than one JVM allocation per
/// contact — a contact-heavy wallet records hundreds.
const WALLET_CHANGESET_DASHPAY_BACKFILL_DESCRIPTOR: &str = "([BII[BI)I";

/// Deliver the wallet's DashPay backfill record (see
/// `PersistWalletDashPayBackfillFn`) — the durable half of the coreHeight
/// rescan guard (dashpay/platform#4302). Whole-record semantics: the handler
/// replaces what it holds on the wallet row.
unsafe extern "C" fn tramp_persist_wallet_dashpay_backfill(
    context: *mut c_void,
    wallet_id: *const u8,
    floor: u32,
    rewound_from: u32,
    covered: *const DashPayBackfillCoveredContactFFI,
    covered_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let entries = slice_or_empty(covered, covered_count);
        let mut packed = Vec::with_capacity(entries.len() * DASHPAY_BACKFILL_COVERED_ENTRY_LEN);
        for entry in entries {
            packed.extend_from_slice(&entry.owner_identity_id);
            packed.extend_from_slice(&entry.contact_identity_id);
            packed.extend_from_slice(&entry.account_index.to_le_bytes());
            packed.extend_from_slice(&entry.covered_from.to_le_bytes());
        }
        let packed_arr = env.byte_array_from_slice(&packed)?;
        let count = i32::try_from(entries.len())
            .map_err(|_| jni::errors::Error::JniCall(jni::errors::JniError::InvalidArguments))?;
        env.call_method(
            bridge,
            "onWalletChangesetDashPayBackfill",
            WALLET_CHANGESET_DASHPAY_BACKFILL_DESCRIPTOR,
            &[
                (&wid).into(),
                JValue::Int(jint_height(floor)?),
                JValue::Int(jint_height(rewound_from)?),
                (&packed_arr).into(),
                JValue::Int(count),
            ],
        )?
        .i()
    })
}

/// Packed `byte[]` row widths of the private contact request scan state, the
/// same flat packing the backfill cover set uses: a read position is
/// `identityId ‖ position (u64 LE) ‖ keyFingerprint ‖ unresolved (0 or 1)`,
/// a shielded address
/// `ownerId ‖ contactId ‖ address`, an address removal `ownerId ‖
/// contactId`, a cleared identity its id.
pub(crate) const PRIVATE_POSITION_ENTRY_LEN: usize = 32 + 8 + 32 + 1;
pub(crate) const PRIVATE_ADDRESS_ENTRY_LEN: usize = 32 + 32 + 43;
pub(crate) const PRIVATE_ADDRESS_REMOVAL_ENTRY_LEN: usize = 32 + 32;

/// Descriptor of `NativePersistenceBridge.onPersistPrivateContactScanState`:
/// `(walletId, positions, addresses, removedAddresses, clearedIdentities)`.
const PERSIST_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR: &str = "([B[B[B[B[B)I";

/// Descriptor of `NativePersistenceBridge.onLoadPrivateContactScanState`:
/// `(walletId) -> [positions, addresses]`.
const LOAD_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR: &str = "([B)[[B";

/// Descriptor of `NativePersistenceBridge.onLoadPrivateContactScanStateWallets`:
/// `() -> walletIds`, the 32-byte ids packed back to back.
const LOAD_PRIVATE_CONTACT_SCAN_STATE_WALLETS_DESCRIPTOR: &str = "()[B";

fn pack_private_positions(rows: &[PrivateContactRequestsPositionFFI]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(rows.len() * PRIVATE_POSITION_ENTRY_LEN);
    for row in rows {
        packed.extend_from_slice(&row.identity_id);
        packed.extend_from_slice(&row.position.to_le_bytes());
        packed.extend_from_slice(&row.key_fingerprint);
        packed.push(u8::from(row.private_payments_unresolved));
    }
    packed
}

fn pack_private_addresses(rows: &[PrivateShieldedAddressFFI]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(rows.len() * PRIVATE_ADDRESS_ENTRY_LEN);
    for row in rows {
        packed.extend_from_slice(&row.owner_id);
        packed.extend_from_slice(&row.contact_id);
        packed.extend_from_slice(&row.address);
    }
    packed
}

/// The rows packed in `packed`, or `None` when its length is not a whole
/// number of rows.
fn unpack_private_positions(packed: &[u8]) -> Option<Vec<PrivateContactRequestsPositionFFI>> {
    let (rows, rest) = packed.as_chunks::<PRIVATE_POSITION_ENTRY_LEN>();
    if !rest.is_empty() {
        return None;
    }
    rows.iter()
        .map(|row| {
            Some(PrivateContactRequestsPositionFFI {
                identity_id: row[..32].try_into().ok()?,
                position: u64::from_le_bytes(row[32..40].try_into().ok()?),
                key_fingerprint: row[40..72].try_into().ok()?,
                private_payments_unresolved: match row[72] {
                    0 => false,
                    1 => true,
                    _ => return None,
                },
            })
        })
        .collect()
}

/// The rows packed in `packed`, or `None` when its length is not a whole
/// number of rows.
fn unpack_private_addresses(packed: &[u8]) -> Option<Vec<PrivateShieldedAddressFFI>> {
    let (rows, rest) = packed.as_chunks::<PRIVATE_ADDRESS_ENTRY_LEN>();
    if !rest.is_empty() {
        return None;
    }
    rows.iter()
        .map(|row| {
            Some(PrivateShieldedAddressFFI {
                owner_id: row[..32].try_into().ok()?,
                contact_id: row[32..64].try_into().ok()?,
                address: row[64..].try_into().ok()?,
            })
        })
        .collect()
}

/// Deliver a round's private contact request scan state (see
/// `PersistPrivateContactScanStateFn`) as four packed arrays.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn tramp_persist_private_contact_scan_state(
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
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let positions = env.byte_array_from_slice(&pack_private_positions(slice_or_empty(
            positions,
            positions_count,
        )))?;
        let addresses = env.byte_array_from_slice(&pack_private_addresses(slice_or_empty(
            addresses,
            addresses_count,
        )))?;
        let removed_rows = slice_or_empty(removed_addresses, removed_addresses_count);
        let mut removed =
            Vec::with_capacity(removed_rows.len() * PRIVATE_ADDRESS_REMOVAL_ENTRY_LEN);
        for row in removed_rows {
            removed.extend_from_slice(&row.owner_id);
            removed.extend_from_slice(&row.contact_id);
        }
        let removed = env.byte_array_from_slice(&removed)?;
        let cleared: Vec<u8> = slice_or_empty(cleared_identities, cleared_identities_count)
            .iter()
            .flatten()
            .copied()
            .collect();
        let cleared = env.byte_array_from_slice(&cleared)?;
        env.call_method(
            bridge,
            "onPersistPrivateContactScanState",
            PERSIST_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
            &[
                (&wid).into(),
                (&positions).into(),
                (&addresses).into(),
                (&removed).into(),
                (&cleared).into(),
            ],
        )?
        .i()
    })
}

/// Packed width of one `P2pqkh` platform address row of
/// `NativePersistenceBridge.onPersistP2pqkhAddresses` and
/// `onLoadWalletP2pqkhAddresses`, little-endian: `accountIndex (u32) ‖
/// keyClass (u32) ‖ addressIndex (u32) ‖ keyType (u8) ‖ used (0 or 1) ‖
/// hasFunds (0 or 1) ‖ nonce (u32) ‖ balance (u64) ‖ asOfHeight (u64) ‖
/// hash (32)`.
pub(crate) const P2PQKH_ADDRESS_ENTRY_LEN: usize = 4 + 4 + 4 + 1 + 1 + 1 + 4 + 8 + 8 + 32;

/// Descriptor of `NativePersistenceBridge.onPersistP2pqkhAddresses`:
/// `(walletId, entries) -> int`.
const PERSIST_P2PQKH_ADDRESSES_DESCRIPTOR: &str = "([B[B)I";

/// Descriptor of `NativePersistenceBridge.onLoadWalletP2pqkhAddresses`:
/// `(walletId) -> entries`.
const LOAD_WALLET_P2PQKH_ADDRESSES_DESCRIPTOR: &str = "([B)[B";

fn pack_p2pqkh_addresses(entries: &[P2pqkhAddressEntryFFI]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(entries.len() * P2PQKH_ADDRESS_ENTRY_LEN);
    for entry in entries {
        packed.extend_from_slice(&entry.account_index.to_le_bytes());
        packed.extend_from_slice(&entry.key_class.to_le_bytes());
        packed.extend_from_slice(&entry.address_index.to_le_bytes());
        packed.push(entry.key_type);
        packed.push(u8::from(entry.used));
        packed.push(u8::from(entry.has_funds));
        packed.extend_from_slice(&entry.nonce.to_le_bytes());
        packed.extend_from_slice(&entry.balance.to_le_bytes());
        packed.extend_from_slice(&entry.as_of_height.to_le_bytes());
        packed.extend_from_slice(&entry.hash);
    }
    packed
}

/// The rows packed in `packed`, or `None` when its length is not a whole
/// number of rows or a flag byte is neither 0 nor 1.
fn unpack_p2pqkh_addresses(packed: &[u8]) -> Option<Vec<P2pqkhAddressEntryFFI>> {
    let (rows, rest) = packed.as_chunks::<P2PQKH_ADDRESS_ENTRY_LEN>();
    if !rest.is_empty() {
        return None;
    }
    let flag = |byte: u8| match byte {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    rows.iter()
        .map(|row| {
            Some(P2pqkhAddressEntryFFI {
                account_index: u32::from_le_bytes(row[0..4].try_into().ok()?),
                key_class: u32::from_le_bytes(row[4..8].try_into().ok()?),
                address_index: u32::from_le_bytes(row[8..12].try_into().ok()?),
                key_type: row[12],
                used: flag(row[13])?,
                has_funds: flag(row[14])?,
                nonce: u32::from_le_bytes(row[15..19].try_into().ok()?),
                balance: u64::from_le_bytes(row[19..27].try_into().ok()?),
                as_of_height: u64::from_le_bytes(row[27..35].try_into().ok()?),
                hash: row[35..67].try_into().ok()?,
            })
        })
        .collect()
}

/// Deliver a round's `P2pqkh` platform addresses (see
/// `PersistP2pqkhAddressesFn`) as one packed array. A null buffer that
/// claims entries fails the round rather than storing none.
unsafe extern "C" fn tramp_persist_p2pqkh_addresses(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const P2pqkhAddressEntryFFI,
    entries_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let rows = slice_or_fail(entries, entries_count)?;
        let packed = env.byte_array_from_slice(&pack_p2pqkh_addresses(rows))?;
        env.call_method(
            bridge,
            "onPersistP2pqkhAddresses",
            PERSIST_P2PQKH_ADDRESSES_DESCRIPTOR,
            &[(&wid).into(), (&packed).into()],
        )?
        .i()
    })
}

/// Hand Rust every `P2pqkh` platform address the store holds for a wallet
/// (see `LoadWalletP2pqkhAddressesFn`). The rows are staged in an owned
/// buffer and minted as a raw array only once the whole read succeeded; a
/// failed read, an exception or a malformed array returns `ERR_JNI`, which
/// fails the load rather than restoring a wallet that does not watch them.
unsafe extern "C" fn tramp_load_wallet_p2pqkh_addresses(
    context: *mut c_void,
    wallet_id: *const u8,
    out_entries: *mut *const P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) -> i32 {
    *out_entries = ptr::null();
    *out_count = 0;
    let loaded = with_bridge_load(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let packed: JByteArray = env
            .call_method(
                bridge,
                "onLoadWalletP2pqkhAddresses",
                LOAD_WALLET_P2PQKH_ADDRESSES_DESCRIPTOR,
                &[(&wid).into()],
            )?
            .l()?
            .into();
        env.convert_byte_array(&packed)
    });
    let Some(packed) = loaded else {
        return ERR_JNI;
    };
    let Some(rows) = unpack_p2pqkh_addresses(&packed) else {
        return ERR_JNI;
    };
    if !rows.is_empty() {
        *out_count = rows.len();
        *out_entries = Box::into_raw(rows.into_boxed_slice()) as *const _;
    }
    0
}

/// Release the array [`tramp_load_wallet_p2pqkh_addresses`] minted.
unsafe extern "C" fn tramp_load_wallet_p2pqkh_addresses_free(
    _context: *mut c_void,
    entries: *const P2pqkhAddressEntryFFI,
    count: usize,
) {
    if !entries.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            entries.cast_mut(),
            count,
        )));
    }
}

/// Descriptor of `NativePersistenceBridge.onPersistTrackedMasternodes`:
/// `(network, proTxHashes, labels, addedAts, snapshots) -> int`. The
/// proTxHashes ride as ONE flat `byte[]` of 32-byte wire-order hashes, the
/// labels as a `String[]` with a null for a masternode without one, the
/// tracked-at times as a `long[]` and the snapshot documents as a
/// `String[]`, all N long.
const PERSIST_TRACKED_MASTERNODES_DESCRIPTOR: &str =
    "(Ljava/lang/String;[B[Ljava/lang/String;[J[Ljava/lang/String;)I";

/// Descriptor of `NativePersistenceBridge.onLoadTrackedMasternodes`:
/// `(network) -> rows`.
const LOAD_TRACKED_MASTERNODES_DESCRIPTOR: &str =
    "(Ljava/lang/String;)[Lorg/dashfoundation/dashsdk/ffi/TrackedMasternodeData;";

/// One tracked masternode read from a Kotlin `TrackedMasternodeData`, owned
/// until the whole load succeeded ([`seal_tracked_masternodes`]).
struct TrackedMasternodeStaged {
    pro_tx_hash: [u8; 32],
    label: Option<CString>,
    added_at: u64,
    snapshot_json: CString,
}

/// The rows [`tramp_load_tracked_masternodes`] lends Rust. Each string is a
/// raw `CString` from here on, reclaimed by
/// [`tramp_load_tracked_masternodes_free`], so mint them only once the whole
/// load succeeded.
fn seal_tracked_masternodes(staged: Vec<TrackedMasternodeStaged>) -> Vec<TrackedMasternodeFFI> {
    staged
        .into_iter()
        .map(|row| TrackedMasternodeFFI {
            pro_tx_hash: row.pro_tx_hash,
            label: opt_cstring_into_raw(row.label),
            added_at: row.added_at,
            snapshot_json: row.snapshot_json.into_raw() as *const c_char,
        })
        .collect()
}

/// Replace the stored tracked-masternode set of `network` with `rows` (see
/// `PersistTrackedMasternodesFn`): one bridge call for the whole set, which
/// is what the host stores in place of the one it holds. The network crosses
/// as Rust names it. A null array that claims rows fails the write rather
/// than storing an empty set, and so does a row without its snapshot.
unsafe extern "C" fn tramp_persist_tracked_masternodes(
    context: *mut c_void,
    network: *const c_char,
    rows: *const TrackedMasternodeFFI,
    rows_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        if network.is_null() {
            return Err(jni::errors::Error::NullPtr("tracked masternode network"));
        }
        let rows = slice_or_fail(rows, rows_count)?;
        let count = i32::try_from(rows.len())
            .map_err(|_| jni::errors::Error::JniCall(jni::errors::JniError::InvalidArguments))?;
        let network = cstr(env, network)?;
        let mut hashes = Vec::with_capacity(rows.len() * 32);
        let mut added_ats = Vec::with_capacity(rows.len());
        for row in rows {
            hashes.extend_from_slice(&row.pro_tx_hash);
            // Unix seconds as their bit pattern.
            added_ats.push(row.added_at as i64);
        }
        let hashes = env.byte_array_from_slice(&hashes)?;
        let added_at_array = env.new_long_array(count)?;
        env.set_long_array_region(&added_at_array, 0, &added_ats)?;
        let string_class = env.find_class("java/lang/String")?;
        let labels = env.new_object_array(count, &string_class, JObject::null())?;
        let snapshots = env.new_object_array(count, &string_class, JObject::null())?;
        for (i, row) in rows.iter().enumerate() {
            if row.snapshot_json.is_null() {
                return Err(jni::errors::Error::NullPtr("tracked masternode snapshot"));
            }
            // A frame per row: the set must not pile up local refs.
            env.with_local_frame(4, |env| -> Result<(), jni::errors::Error> {
                let label = cstr_opt(env, row.label)?;
                env.set_object_array_element(&labels, i as i32, &label)?;
                let snapshot = cstr(env, row.snapshot_json)?;
                env.set_object_array_element(&snapshots, i as i32, &snapshot)
            })?;
        }
        env.call_method(
            bridge,
            "onPersistTrackedMasternodes",
            PERSIST_TRACKED_MASTERNODES_DESCRIPTOR,
            &[
                (&network).into(),
                (&hashes).into(),
                (&labels).into(),
                (&added_at_array).into(),
                (&snapshots).into(),
            ],
        )?
        .i()
    })
}

/// Hand Rust the tracked masternodes the store holds for `network` (see
/// `LoadTrackedMasternodesFn`). The rows are staged in owned values and
/// minted as raw strings only once the whole read succeeded; a failed read,
/// an exception, a proTxHash that is not 32 bytes or a row without its
/// snapshot returns `ERR_JNI`, which fails the load.
unsafe extern "C" fn tramp_load_tracked_masternodes(
    context: *mut c_void,
    network: *const c_char,
    out_rows: *mut *const TrackedMasternodeFFI,
    out_count: *mut usize,
) -> i32 {
    *out_rows = ptr::null();
    *out_count = 0;
    if network.is_null() {
        return ERR_JNI;
    }
    let staged = with_bridge_load(context, |env, bridge| {
        let network = cstr(env, network)?;
        let array: JObjectArray = env
            .call_method(
                bridge,
                "onLoadTrackedMasternodes",
                LOAD_TRACKED_MASTERNODES_DESCRIPTOR,
                &[(&network).into()],
            )?
            .l()?
            .into();
        let count = env.get_array_length(&array)?;
        let mut staged = Vec::with_capacity(count as usize);
        for i in 0..count {
            staged.push(env.with_local_frame(
                8,
                |env| -> Result<TrackedMasternodeStaged, jni::errors::Error> {
                    let holder = env.get_object_array_element(&array, i)?;
                    let hash = env.get_field(&holder, "proTxHash", "[B")?.l()?;
                    if hash.is_null() {
                        return Err(jni::errors::Error::NullPtr("tracked masternode proTxHash"));
                    }
                    Ok(TrackedMasternodeStaged {
                        pro_tx_hash: read_id32_field(env, &holder, "proTxHash")?,
                        label: read_opt_cstring_field(env, &holder, "label")?,
                        // Unix seconds as their bit pattern.
                        added_at: env.get_field(&holder, "addedAt", "J")?.j()? as u64,
                        snapshot_json: read_req_cstring_field(env, &holder, "snapshotJson")?,
                    })
                },
            )?);
        }
        Ok(staged)
    });
    let Some(staged) = staged else {
        return ERR_JNI;
    };
    (*out_rows, *out_count) = vec_into_raw(seal_tracked_masternodes(staged));
    0
}

/// Release the rows [`tramp_load_tracked_masternodes`] minted, with their
/// strings.
unsafe extern "C" fn tramp_load_tracked_masternodes_free(
    _context: *mut c_void,
    rows: *const TrackedMasternodeFFI,
    count: usize,
) {
    free_boxed_slice(rows, count, |row| {
        // SAFETY: minted by `seal_tracked_masternodes` and freed only here.
        unsafe {
            free_raw_cstring(row.label);
            free_raw_cstring(row.snapshot_json);
        }
    });
}

/// Descriptor of `NativePersistenceBridge.onWalletChangesetUtxoVerdicts`:
/// `(walletId, outpoints, verdicts, spentAtHeights, count)`. Outpoints ride
/// as ONE flat `byte[]` of 36-byte keys (`pack_outpoint_key`, the shape the
/// handler stores them in), the verdict codes as one `byte[]` and the
/// observed-spent heights as one `int[]`, all N long — the same flat packing
/// as the sweep batches, since the count is chain-controlled and this runs
/// inside the atomic persistence callback.
const WALLET_CHANGESET_UTXO_VERDICTS_DESCRIPTOR: &str = "([B[B[B[II)I";

/// Deliver the round's credit verdicts (see
/// `PersistWalletChangesetUtxoVerdictsFn`): every `Received` / `Change`
/// output of the round's records the engine did NOT credit, with the
/// reason. Fired by `store()` inside the begin/end bracket BEFORE the
/// changeset callback and only on rounds that carry a verdict, so the
/// handler has them in hand when the round's `utxos_added` entries arrive.
/// One bridge call for the whole set, in the slot's outpoint order.
unsafe extern "C" fn tramp_persist_wallet_changeset_utxo_verdicts(
    context: *mut c_void,
    wallet_id: *const u8,
    verdicts: *const UtxoCreditVerdictFFI,
    verdicts_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        // A null buffer that claims entries fails the round: read as "no
        // verdicts", it would let the round's `utxos_added` persist a coin
        // without the veto the producer meant to deliver.
        let entries = slice_or_fail(verdicts, verdicts_count)?;
        let mut packed_outpoints = Vec::with_capacity(entries.len() * 36);
        let mut codes = Vec::with_capacity(entries.len());
        let mut heights = Vec::with_capacity(entries.len());
        for entry in entries {
            packed_outpoints.extend_from_slice(&pack_outpoint_key(&entry.outpoint));
            codes.push(entry.verdict);
            heights.push(jint_height(entry.spent_at_height)?);
        }
        let outpoints_arr = env.byte_array_from_slice(&packed_outpoints)?;
        let codes_arr = env.byte_array_from_slice(&codes)?;
        let heights_arr = env.new_int_array(heights.len() as i32)?;
        env.set_int_array_region(&heights_arr, 0, &heights)?;
        env.call_method(
            bridge,
            "onWalletChangesetUtxoVerdicts",
            WALLET_CHANGESET_UTXO_VERDICTS_DESCRIPTOR,
            &[
                (&wid).into(),
                (&outpoints_arr).into(),
                (&codes_arr).into(),
                (&heights_arr).into(),
                JValue::Int(entries.len() as i32),
            ],
        )?
        .i()
    })
}

/// Descriptor of `NativePersistenceBridge.onWalletChangesetAccountBalance`:
/// `(walletId, accountIndex, typeTag, standardTag, registrationIndex,
/// keyClass, userIdentityId, friendIdentityId, confirmed, unconfirmed,
/// immature, locked)`. The account tuple is the one
/// `onWalletChangesetAccountBegin` takes, in the same order, so the handler
/// finds the row the changeset callback upserts.
const WALLET_CHANGESET_ACCOUNT_BALANCE_DESCRIPTOR: &str = "([BIBBII[B[BJJJJ)I";

/// Deliver the round's account balances (see
/// `PersistWalletChangesetAccountBalancesFn`): one bridge call per account,
/// in the slot's order, stopping at the first non-zero return. Fired by
/// `store()` inside the begin/end bracket right after the changeset
/// callback, only on rounds that carry balances. A wallet has a handful of
/// such accounts, so a call each costs less than a packed array the
/// handler would have to unpack.
unsafe extern "C" fn tramp_persist_wallet_changeset_account_balances(
    context: *mut c_void,
    wallet_id: *const u8,
    balances: *const AccountBalanceChangeFFI,
    balances_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for row in slice_or_fail(balances, balances_count)? {
            let code = env.with_local_frame(8, |env| {
                let user = env.byte_array_from_slice(&row.user_identity_id)?;
                let friend = env.byte_array_from_slice(&row.friend_identity_id)?;
                env.call_method(
                    bridge,
                    "onWalletChangesetAccountBalance",
                    WALLET_CHANGESET_ACCOUNT_BALANCE_DESCRIPTOR,
                    &[
                        (&wid).into(),
                        JValue::Int(row.index as i32),
                        JValue::Byte(row.type_tag as u8 as i8),
                        JValue::Byte(row.standard_tag as u8 as i8),
                        JValue::Int(row.registration_index as i32),
                        JValue::Int(row.key_class as i32),
                        (&user).into(),
                        (&friend).into(),
                        JValue::Long(row.confirmed as i64),
                        JValue::Long(row.unconfirmed as i64),
                        JValue::Long(row.immature as i64),
                        JValue::Long(row.locked as i64),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

/// Descriptor of `NativePersistenceBridge.onPersistTransactionAccounting`:
/// `(walletId, txids, netAmounts, directions, fees, hasFees, count)`. The
/// txids ride as ONE flat `byte[]` of 32-byte wire-order ids and every other
/// column as its own array, all N long: the backfill sends a wallet's whole
/// unaccounted history in one call.
const PERSIST_TRANSACTION_ACCOUNTING_DESCRIPTOR: &str = "([B[B[J[I[J[ZI)I";

/// Descriptor of `NativePersistenceBridge.onLoadCoreHistoryForAccounting`:
/// the stored bodies of a wallet's transactions without its accounting row,
/// or null once its backfill is recorded as complete.
const LOAD_CORE_HISTORY_FOR_ACCOUNTING_DESCRIPTOR: &str = "([B)[[B";

/// Descriptor of `NativePersistenceBridge.onPersistCoreHistoryAccounted`.
const PERSIST_CORE_HISTORY_ACCOUNTED_DESCRIPTOR: &str = "([B)I";

/// One wallet's accounting rows as the parallel columns
/// `onPersistTransactionAccounting` takes.
#[derive(Debug, Default, PartialEq, Eq)]
struct TransactionAccountingColumns {
    /// 32 wire-order bytes per row.
    txids: Vec<u8>,
    net_amounts: Vec<i64>,
    directions: Vec<i32>,
    /// `u64` duffs as their bit pattern; meaningful only where `has_fees`.
    fees: Vec<i64>,
    has_fees: Vec<u8>,
}

impl From<&[TransactionAccountingFFI]> for TransactionAccountingColumns {
    fn from(rows: &[TransactionAccountingFFI]) -> Self {
        let mut columns = Self::default();
        for row in rows {
            columns.txids.extend_from_slice(&row.txid);
            columns.net_amounts.push(row.net_amount);
            columns.directions.push(row.direction as i32);
            columns.fees.push(row.fee as i64);
            columns.has_fees.push(u8::from(row.has_fee));
        }
        columns
    }
}

/// Deliver one wallet's own accounting of its transactions (see
/// `PersistTransactionAccountingFn`): inside a round, after the changeset
/// callback, or inside the load-time backfill's own round. One bridge call
/// for the whole set.
unsafe extern "C" fn tramp_persist_transaction_accounting(
    context: *mut c_void,
    wallet_id: *const u8,
    rows: *const TransactionAccountingFFI,
    rows_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let rows = slice_or_fail(rows, rows_count)?;
        let columns = TransactionAccountingColumns::from(rows);
        let count = rows.len() as i32;
        let txids = env.byte_array_from_slice(&columns.txids)?;
        let net_amounts = env.new_long_array(count)?;
        env.set_long_array_region(&net_amounts, 0, &columns.net_amounts)?;
        let directions = env.new_int_array(count)?;
        env.set_int_array_region(&directions, 0, &columns.directions)?;
        let fees = env.new_long_array(count)?;
        env.set_long_array_region(&fees, 0, &columns.fees)?;
        let has_fees = env.new_boolean_array(count)?;
        env.set_boolean_array_region(&has_fees, 0, &columns.has_fees)?;
        env.call_method(
            bridge,
            "onPersistTransactionAccounting",
            PERSIST_TRANSACTION_ACCOUNTING_DESCRIPTOR,
            &[
                (&wid).into(),
                (&txids).into(),
                (&net_amounts).into(),
                (&directions).into(),
                (&fees).into(),
                (&has_fees).into(),
                JValue::Int(count),
            ],
        )?
        .i()
    })
}

/// Hand Rust the stored bodies its load-time accounting backfill has not
/// covered yet (see `LoadCoreHistoryForAccountingFn`). A null answer says the
/// wallet is backfilled. A stored transaction without a body crosses as an
/// empty one, which Rust counts as undecodable and so retries at the next
/// load. An exception returns `ERR_JNI`, which fails the backfill, never the
/// wallet load.
unsafe extern "C" fn tramp_load_core_history_for_accounting(
    context: *mut c_void,
    wallet_id: *const u8,
    out_backfilled: *mut bool,
    out_rows: *mut *const CoreHistoryTransactionFFI,
    out_count: *mut usize,
) -> i32 {
    *out_backfilled = false;
    *out_rows = ptr::null();
    *out_count = 0;
    let loaded = with_bridge_load(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let answer = env
            .call_method(
                bridge,
                "onLoadCoreHistoryForAccounting",
                LOAD_CORE_HISTORY_FOR_ACCOUNTING_DESCRIPTOR,
                &[(&wid).into()],
            )?
            .l()?;
        if answer.is_null() {
            return Ok(None);
        }
        let array: JObjectArray = answer.into();
        let count = env.get_array_length(&array)?;
        let mut bodies = Vec::with_capacity(count as usize);
        for i in 0..count {
            // A frame per body: a long history must not pile up local refs.
            bodies.push(
                env.with_local_frame(4, |env| -> Result<Vec<u8>, jni::errors::Error> {
                    let body: JByteArray = env.get_object_array_element(&array, i)?.into();
                    env.convert_byte_array(&body)
                })?,
            );
        }
        Ok(Some(bodies))
    });
    match loaded {
        None => ERR_JNI,
        Some(None) => {
            *out_backfilled = true;
            0
        }
        Some(Some(bodies)) => {
            (*out_rows, *out_count) = vec_into_raw(core_history_rows(bodies));
            0
        }
    }
}

/// The rows [`tramp_load_core_history_for_accounting`] lends Rust, one per
/// body. Each body is a raw buffer from here on, so mint them only once the
/// whole load succeeded.
fn core_history_rows(bodies: Vec<Vec<u8>>) -> Vec<CoreHistoryTransactionFFI> {
    bodies
        .into_iter()
        .map(|body| {
            let (tx_bytes, tx_bytes_len) = vec_into_raw(body);
            CoreHistoryTransactionFFI {
                tx_bytes,
                tx_bytes_len,
            }
        })
        .collect()
}

/// Release the rows [`tramp_load_core_history_for_accounting`] minted, with
/// their bodies.
unsafe extern "C" fn tramp_load_core_history_for_accounting_free(
    _context: *mut c_void,
    rows: *const CoreHistoryTransactionFFI,
    count: usize,
) {
    free_boxed_slice(rows, count, |row| {
        // SAFETY: minted by `core_history_rows` and freed only here.
        unsafe { free_raw_bytes(row.tx_bytes, row.tx_bytes_len) };
    });
}

/// Record that a wallet's accounting backfill covered its whole stored
/// history (see `PersistCoreHistoryAccountedFn`), in the backfill's round
/// after its rows.
unsafe extern "C" fn tramp_persist_core_history_accounted(
    context: *mut c_void,
    wallet_id: *const u8,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        env.call_method(
            bridge,
            "onPersistCoreHistoryAccounted",
            PERSIST_CORE_HISTORY_ACCOUNTED_DESCRIPTOR,
            &[(&wid).into()],
        )?
        .i()
    })
}

/// Hand Rust a wallet's stored scan state (see
/// `LoadPrivateContactScanStateFn`). The rows are staged in owned buffers
/// and minted as raw arrays only once the whole read succeeded; a failed
/// read, an exception or a malformed array returns `ERR_JNI`, which fails
/// the load rather than reading the store from its start.
unsafe extern "C" fn tramp_load_private_contact_scan_state(
    context: *mut c_void,
    wallet_id: *const u8,
    out_positions: *mut *const PrivateContactRequestsPositionFFI,
    out_positions_count: *mut usize,
    out_addresses: *mut *const PrivateShieldedAddressFFI,
    out_addresses_count: *mut usize,
) -> i32 {
    *out_positions = ptr::null();
    *out_positions_count = 0;
    *out_addresses = ptr::null();
    *out_addresses_count = 0;
    let loaded = with_bridge_load(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let arrays: JObjectArray = env
            .call_method(
                bridge,
                "onLoadPrivateContactScanState",
                LOAD_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
                &[(&wid).into()],
            )?
            .l()?
            .into();
        if env.get_array_length(&arrays)? != 2 {
            return Err(jni::errors::Error::JniCall(
                jni::errors::JniError::InvalidArguments,
            ));
        }
        let positions: JByteArray = env.get_object_array_element(&arrays, 0)?.into();
        let addresses: JByteArray = env.get_object_array_element(&arrays, 1)?.into();
        Ok((
            env.convert_byte_array(&positions)?,
            env.convert_byte_array(&addresses)?,
        ))
    });
    let Some((positions, addresses)) = loaded else {
        return ERR_JNI;
    };
    let (Some(positions), Some(addresses)) = (
        unpack_private_positions(&positions),
        unpack_private_addresses(&addresses),
    ) else {
        return ERR_JNI;
    };
    if !positions.is_empty() {
        *out_positions_count = positions.len();
        *out_positions = Box::into_raw(positions.into_boxed_slice()) as *const _;
    }
    if !addresses.is_empty() {
        *out_addresses_count = addresses.len();
        *out_addresses = Box::into_raw(addresses.into_boxed_slice()) as *const _;
    }
    0
}

/// Hand Rust the ids of every wallet the store keeps scan state for (see
/// `LoadPrivateContactScanStateWalletsFn`), a removed wallet whose marked
/// records outlived it included, from one packed array of 32-byte ids. A
/// failed read, an exception or an array that is not a whole number of ids
/// returns `ERR_JNI`, which fails the load.
unsafe extern "C" fn tramp_load_private_contact_scan_state_wallets(
    context: *mut c_void,
    out_wallet_ids: *mut *const [u8; 32],
    out_wallet_ids_count: *mut usize,
) -> i32 {
    *out_wallet_ids = ptr::null();
    *out_wallet_ids_count = 0;
    let loaded = with_bridge_load(context, |env, bridge| {
        let packed: JByteArray = env
            .call_method(
                bridge,
                "onLoadPrivateContactScanStateWallets",
                LOAD_PRIVATE_CONTACT_SCAN_STATE_WALLETS_DESCRIPTOR,
                &[],
            )?
            .l()?
            .into();
        env.convert_byte_array(&packed)
    });
    let Some(packed) = loaded else {
        return ERR_JNI;
    };
    let Some(ids) = unpack_wallet_ids(&packed) else {
        return ERR_JNI;
    };
    if !ids.is_empty() {
        *out_wallet_ids_count = ids.len();
        *out_wallet_ids = Box::into_raw(ids.into_boxed_slice()) as *const _;
    }
    0
}

/// The 32-byte ids packed back to back in `packed`, or `None` when it is not
/// a whole number of them.
fn unpack_wallet_ids(packed: &[u8]) -> Option<Vec<[u8; 32]>> {
    let (ids, rest) = packed.as_chunks::<32>();
    rest.is_empty().then(|| ids.to_vec())
}

/// Release the array [`tramp_load_private_contact_scan_state_wallets`] minted.
unsafe extern "C" fn tramp_load_private_contact_scan_state_wallets_free(
    _context: *mut c_void,
    wallet_ids: *const [u8; 32],
    wallet_ids_count: usize,
) {
    if !wallet_ids.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            wallet_ids.cast_mut(),
            wallet_ids_count,
        )));
    }
}

/// Release the arrays [`tramp_load_private_contact_scan_state`] minted.
unsafe extern "C" fn tramp_load_private_contact_scan_state_free(
    _context: *mut c_void,
    positions: *const PrivateContactRequestsPositionFFI,
    positions_count: usize,
    addresses: *const PrivateShieldedAddressFFI,
    addresses_count: usize,
) {
    if !positions.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            positions.cast_mut(),
            positions_count,
        )));
    }
    if !addresses.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            addresses.cast_mut(),
            addresses_count,
        )));
    }
}

unsafe fn persist_changeset_account(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    acc: &AccountChangeSetFFI,
) -> Result<i32, jni::errors::Error> {
    let user = env.byte_array_from_slice(&acc.user_identity_id)?;
    let friend = env.byte_array_from_slice(&acc.friend_identity_id)?;
    let code = env
        .call_method(
            bridge,
            "onWalletChangesetAccountBegin",
            "([BIBBII[B[BIZIZ)I",
            &[
                wid.into(),
                JValue::Int(acc.account_index as i32),
                JValue::Byte(acc.type_tag as u8 as i8),
                JValue::Byte(acc.standard_tag as u8 as i8),
                JValue::Int(acc.registration_index as i32),
                JValue::Int(acc.key_class as i32),
                (&user).into(),
                (&friend).into(),
                JValue::Int(acc.external_highest_used),
                JValue::Bool(acc.has_external_highest_used as u8),
                JValue::Int(acc.internal_highest_used),
                JValue::Bool(acc.has_internal_highest_used as u8),
            ],
        )?
        .i()?;
    if code != 0 {
        return Ok(code);
    }

    // Transactions before their UTXOs — matches the Swift bridge's
    // `applyAccountChangeset` order (transactions, then utxos_added, then
    // utxos_spent). Parity, not a guard: the handler tolerates either order
    // (`onWalletChangesetUtxoAdded` writes a stub parent row when no record
    // exists yet, and the record's later upsert overwrites it), so nothing
    // on the Kotlin side depends on this sequence.
    for t in slice_or_empty(acc.transactions, acc.transactions_count) {
        let code = env.with_local_frame(40, |env| {
            persist_changeset_transaction(env, bridge, wid, acc, t)
        })?;
        if code != 0 {
            return Ok(code);
        }
    }
    for u in slice_or_empty(acc.utxos_added, acc.utxos_added_count) {
        let code =
            env.with_local_frame(24, |env| persist_changeset_utxo_added(env, bridge, wid, u))?;
        if code != 0 {
            return Ok(code);
        }
    }
    for s in slice_or_empty(acc.utxos_spent, acc.utxos_spent_count) {
        let code =
            env.with_local_frame(16, |env| persist_changeset_utxo_spent(env, bridge, wid, s))?;
        if code != 0 {
            return Ok(code);
        }
    }

    env.call_method(
        bridge,
        "onWalletChangesetAccountEnd",
        "([BI)I",
        &[wid.into(), JValue::Int(acc.account_index as i32)],
    )?
    .i()
}

unsafe fn persist_changeset_utxo_added(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    u: &UtxoEntryFFI,
) -> Result<i32, jni::errors::Error> {
    let txid = env.byte_array_from_slice(&u.outpoint.txid)?;
    let addr = cstr(env, u.address)?;
    let spk = bytes(env, u.script_pubkey, u.script_pubkey_len)?;
    env.call_method(
        bridge,
        "onWalletChangesetUtxoAdded",
        "([B[BIJLjava/lang/String;[BIZZZZ)I",
        &[
            wid.into(),
            (&txid).into(),
            JValue::Int(u.outpoint.vout as i32),
            JValue::Long(u.amount as i64),
            (&addr).into(),
            (&spk).into(),
            JValue::Int(u.height as i32),
            JValue::Bool(u.is_coinbase as u8),
            JValue::Bool(u.is_confirmed as u8),
            JValue::Bool(u.is_instantlocked as u8),
            JValue::Bool(u.is_locked as u8),
        ],
    )?
    .i()
}

unsafe fn persist_changeset_utxo_spent(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    s: &SpentOutPointFFI,
) -> Result<i32, jni::errors::Error> {
    let txid = env.byte_array_from_slice(&s.outpoint.txid)?;
    let spending = env.byte_array_from_slice(&s.spending_txid)?;
    env.call_method(
        bridge,
        "onWalletChangesetUtxoSpent",
        "([B[BI[B)I",
        &[
            wid.into(),
            (&txid).into(),
            JValue::Int(s.outpoint.vout as i32),
            (&spending).into(),
        ],
    )?
    .i()
}

const WALLET_CHANGESET_TRANSACTION_DESCRIPTOR: &str =
    "([B[B[BII[BIILjava/lang/String;IJJZLjava/lang/String;J[BIBBIII[B[BIZ)I";

unsafe fn persist_changeset_transaction(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    account: &AccountChangeSetFFI,
    t: &TransactionRecordFFI,
) -> Result<i32, jni::errors::Error> {
    let txid = env.byte_array_from_slice(&t.txid)?;
    let tx_data = bytes(env, t.tx_data, t.tx_data_len)?;
    let block_hash = env.byte_array_from_slice(&t.block_hash)?;
    let tx_type = cstr(env, t.transaction_type)?;
    let label = cstr(env, t.label)?;
    // Input outpoints (one per tx input, in vin order; empty for coinbase).
    // Flattened 36-byte keys (see `pack_outpoint_key`), so the pending-input
    // join key matches with no per-element conversion on the Kotlin side.
    // Dropping these is what left a spend-before-funding output restorable
    // as spendable (CORE-06).
    let ops = slice_or_empty(t.input_outpoints, t.input_outpoints_count);
    let mut packed = Vec::with_capacity(ops.len() * 36);
    for op in ops {
        packed.extend_from_slice(&pack_outpoint_key(op));
    }
    let input_outpoints = env.byte_array_from_slice(&packed)?;
    let input_outpoint_count = ops.len() as i32;
    let user_identity_id = env.byte_array_from_slice(&account.user_identity_id)?;
    let friend_identity_id = env.byte_array_from_slice(&account.friend_identity_id)?;
    env.call_method(
        bridge,
        "onWalletChangesetTransaction",
        WALLET_CHANGESET_TRANSACTION_DESCRIPTOR,
        &[
            wid.into(),
            (&txid).into(),
            (&tx_data).into(),
            JValue::Int(t.context as i32),
            JValue::Int(t.block_height as i32),
            (&block_hash).into(),
            JValue::Int(t.block_timestamp as i32),
            JValue::Int(t.direction as i32),
            (&tx_type).into(),
            JValue::Int(t.transaction_type_kind as i32),
            JValue::Long(t.net_amount),
            JValue::Long(t.fee as i64),
            JValue::Bool(t.has_fee as u8),
            (&label).into(),
            JValue::Long(t.first_seen as i64),
            (&input_outpoints).into(),
            JValue::Int(input_outpoint_count),
            JValue::Byte(account.type_tag as u8 as i8),
            JValue::Byte(account.standard_tag as u8 as i8),
            JValue::Int(account.account_index as i32),
            JValue::Int(account.registration_index as i32),
            JValue::Int(account.key_class as i32),
            (&user_identity_id).into(),
            (&friend_identity_id).into(),
            JValue::Int(t.block_position as i32),
            JValue::Bool(t.has_block_position as u8),
        ],
    )?
    .i()
}

// ── Identities ────────────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_identities(
    context: *mut c_void,
    wallet_id: *const u8,
    upserts_ptr: *const IdentityEntryFFI,
    upserts_count: usize,
    removed_ptr: *const [u8; 32],
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(upserts_ptr, upserts_count) {
            let code =
                env.with_local_frame(64, |env| persist_identity_upsert(env, bridge, &wid, e))?;
            if code != 0 {
                return Ok(code);
            }
        }
        for id in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(16, |env| {
                let idb = env.byte_array_from_slice(id)?;
                env.call_method(
                    bridge,
                    "onPersistIdentityRemoval",
                    "([B[B)I",
                    &[(&wid).into(), (&idb).into()],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── DPNS marketplace name state ──────────────────────────────────────

unsafe extern "C" fn tramp_persist_dpns_name_states(
    context: *mut c_void,
    wallet_id: *const u8,
    rows_ptr: *const DpnsNameStateFFI,
    rows_count: usize,
    removed_ptr: *const DpnsNameStateKeyFFI,
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for row in slice_or_empty(rows_ptr, rows_count) {
            let code = env.with_local_frame(32, |env| {
                let document_id = env.byte_array_from_slice(&row.document_id)?;
                let identity_id = env.byte_array_from_slice(&row.wallet_identity_id)?;
                let counterparty_id = env.byte_array_from_slice(&row.counterparty_id)?;
                let label = cstr(env, row.label)?;
                let normalized_label = cstr(env, row.normalized_label)?;
                let parent = cstr(env, row.normalized_parent_domain_name)?;
                env.call_method(
                    bridge,
                    "onPersistDpnsNameState",
                    "([B[B[BZ[BLjava/lang/String;Ljava/lang/String;Ljava/lang/String;ZJBJJJJ)I",
                    &[
                        (&wid).into(),
                        (&document_id).into(),
                        (&identity_id).into(),
                        JValue::Bool(row.has_counterparty as u8),
                        (&counterparty_id).into(),
                        (&label).into(),
                        (&normalized_label).into(),
                        (&parent).into(),
                        JValue::Bool(row.has_price as u8),
                        JValue::Long(row.price as i64),
                        JValue::Byte(row.status as i8),
                        JValue::Long(row.created_at_ms as i64),
                        JValue::Long(row.updated_at_ms as i64),
                        JValue::Long(row.transferred_at_ms as i64),
                        JValue::Long(row.last_synced_at_ms as i64),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        for key in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(8, |env| {
                let document_id = env.byte_array_from_slice(&key.document_id)?;
                let identity_id = env.byte_array_from_slice(&key.wallet_identity_id)?;
                env.call_method(
                    bridge,
                    "onRemoveDpnsNameState",
                    "([B[B[B)I",
                    &[(&wid).into(), (&document_id).into(), (&identity_id).into()],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

unsafe fn persist_identity_upsert(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    e: &IdentityEntryFFI,
) -> Result<i32, jni::errors::Error> {
    let identity_id = env.byte_array_from_slice(&e.identity_id)?;
    let identity_wallet_id = env.byte_array_from_slice(&e.wallet_id)?;

    // DPNS labels: *const *const c_char → String[]; acquired-at parallel u64[].
    let string_cls = env.find_class("java/lang/String")?;
    let empty = env.new_string("")?;
    let dpns_arr = env.new_object_array(e.dpns_names_count as i32, &string_cls, &empty)?;
    let mut acquired: Vec<i64> = Vec::with_capacity(e.dpns_names_count);
    if !e.dpns_names.is_null() {
        let name_ptrs = std::slice::from_raw_parts(e.dpns_names, e.dpns_names_count);
        for (i, &nptr) in name_ptrs.iter().enumerate() {
            env.with_local_frame(4, |env| {
                let s = cstr(env, nptr)?;
                env.set_object_array_element(&dpns_arr, i as i32, &s)
            })?;
        }
    }
    if !e.dpns_names_acquired_at.is_null() {
        let ts = std::slice::from_raw_parts(e.dpns_names_acquired_at, e.dpns_names_count);
        acquired.extend(ts.iter().map(|&t| t as i64));
    } else {
        acquired.resize(e.dpns_names_count, 0);
    }
    let acquired_arr = env.new_long_array(e.dpns_names_count as i32)?;
    if !acquired.is_empty() {
        env.set_long_array_region(&acquired_arr, 0, &acquired)?;
    }

    let display = cstr_opt(env, e.dashpay_profile_display_name)?;
    let bio = cstr_opt(env, e.dashpay_profile_bio)?;
    let avatar_url = cstr_opt(env, e.dashpay_profile_avatar_url)?;
    let public_message = cstr_opt(env, e.dashpay_profile_public_message)?;
    let avatar_hash = env.byte_array_from_slice(&e.dashpay_profile_avatar_hash)?;
    let avatar_fp = env.byte_array_from_slice(&e.dashpay_profile_avatar_fingerprint)?;
    let core_address = address_opt(
        env,
        e.dashpay_profile_core_payment_address_present,
        &e.dashpay_profile_core_payment_address,
    )?;
    let platform_address = address_opt(
        env,
        e.dashpay_profile_platform_payment_address_present,
        platform_address_bytes(
            &e.dashpay_profile_platform_payment_address,
            e.dashpay_profile_platform_payment_address_len,
        ),
    )?;
    let shielded_address = address_opt(
        env,
        e.dashpay_profile_shielded_address_present,
        &e.dashpay_profile_shielded_address,
    )?;

    let code = env
        .call_method(
            bridge,
            "onPersistIdentityUpsert",
            IDENTITY_UPSERT_DESCRIPTOR,
            &[
                wid.into(),
                (&identity_id).into(),
                JValue::Long(e.balance as i64),
                JValue::Long(e.revision as i64),
                JValue::Bool(e.identity_index_is_some as u8),
                JValue::Int(e.identity_index as i32),
                JValue::Byte(e.status as i8),
                JValue::Bool(e.wallet_id_is_some as u8),
                (&identity_wallet_id).into(),
                (&dpns_arr).into(),
                (&acquired_arr).into(),
                JValue::Bool(e.dashpay_profile_present as u8),
                (&display).into(),
                (&bio).into(),
                (&avatar_url).into(),
                (&avatar_hash).into(),
                JValue::Bool(e.dashpay_profile_avatar_hash_present as u8),
                (&avatar_fp).into(),
                JValue::Bool(e.dashpay_profile_avatar_fingerprint_present as u8),
                (&public_message).into(),
                (&core_address).into(),
                (&platform_address).into(),
                (&shielded_address).into(),
            ],
        )?
        .i()?;
    if code != 0 {
        return Ok(code);
    }

    // The wallet keeps no own profile for the identity any more: its stored
    // row must go too, or a later load hands the old profile back.
    if e.dashpay_profile_removed {
        let code = env
            .call_method(
                bridge,
                "onPersistDashpayProfileRemoval",
                "([B[B)I",
                &[wid.into(), (&identity_id).into()],
            )?
            .i()?;
        if code != 0 {
            return Ok(code);
        }
    }

    // Cached contact profiles riding the identity entry
    // (`IdentityEntryFFI::contact_profiles`): one bridge call per row so
    // the flat args stay manageable, mirroring the per-delta contacts
    // callbacks. `is_present == true` upserts the Room row;
    // `is_present == false` is a tombstone — the contact removed their
    // on-chain profile and the persisted row must be DELETED (an
    // upsert-only pipeline would show the stale name/avatar forever).
    for row in slice_or_empty(e.contact_profiles, e.contact_profiles_count) {
        let code = env.with_local_frame(16, |env| {
            let contact_id = env.byte_array_from_slice(&row.contact_id)?;
            let display = cstr_opt(env, row.display_name)?;
            let bio = cstr_opt(env, row.bio)?;
            let avatar_url = cstr_opt(env, row.avatar_url)?;
            let public_message = cstr_opt(env, row.public_message)?;
            let avatar_hash = env.byte_array_from_slice(&row.avatar_hash)?;
            let avatar_fp = env.byte_array_from_slice(&row.avatar_fingerprint)?;
            let core_address = address_opt(
                env,
                row.core_payment_address_present,
                &row.core_payment_address,
            )?;
            let platform_address = address_opt(
                env,
                row.platform_payment_address_present,
                platform_address_bytes(
                    &row.platform_payment_address,
                    row.platform_payment_address_len,
                ),
            )?;
            let shielded_address =
                address_opt(env, row.shielded_address_present, &row.shielded_address)?;
            env.call_method(
                bridge,
                "onPersistContactProfileDelta",
                CONTACT_PROFILE_DELTA_DESCRIPTOR,
                &[
                    wid.into(),
                    (&identity_id).into(),
                    (&contact_id).into(),
                    JValue::Bool(row.is_present as u8),
                    (&display).into(),
                    (&bio).into(),
                    (&avatar_url).into(),
                    (&avatar_hash).into(),
                    JValue::Bool(row.avatar_hash_present as u8),
                    (&avatar_fp).into(),
                    JValue::Bool(row.avatar_fingerprint_present as u8),
                    (&public_message).into(),
                    JValue::Long(row.checked_at_ms as i64),
                    (&core_address).into(),
                    (&platform_address).into(),
                    (&shielded_address).into(),
                ],
            )?
            .i()
        })?;
        if code != 0 {
            return Ok(code);
        }
    }
    Ok(0)
}

// ── Identity keys ─────────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_identity_keys(
    context: *mut c_void,
    wallet_id: *const u8,
    upserts_ptr: *const IdentityKeyEntryFFI,
    upserts_count: usize,
    removed_ptr: *const IdentityKeyRemovalFFI,
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(upserts_ptr, upserts_count) {
            let code =
                env.with_local_frame(32, |env| persist_identity_key_upsert(env, bridge, &wid, e))?;
            if code != 0 {
                return Ok(code);
            }
        }
        for r in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(16, |env| {
                let idb = env.byte_array_from_slice(&r.identity_id)?;
                env.call_method(
                    bridge,
                    "onPersistIdentityKeyRemoval",
                    "([B[BI)I",
                    &[(&wid).into(), (&idb).into(), JValue::Int(r.key_id as i32)],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

/// `onPersistIdentityKeyUpsert`'s JNI descriptor. The trailing `ZJZJ` is the
/// key usage limits pair (`hasTotalBudget`, `totalBudget`, `hasExpiresAt`,
/// `expiresAt`). Bound at the `call_method` site and in
/// [`BRIDGE_METHOD_TABLE`] so the two cannot drift: the smoke test resolves
/// the table up front, while the call site only resolves when a key is
/// first persisted.
const IDENTITY_KEY_UPSERT_DESCRIPTOR: &str = "([B[BIBBBZZJ[B[BZ[BZIIB[BLjava/lang/String;ZJZJ)I";

unsafe fn persist_identity_key_upsert(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    e: &IdentityKeyEntryFFI,
) -> Result<i32, jni::errors::Error> {
    let identity_id = env.byte_array_from_slice(&e.identity_id)?;
    let pk_data = bytes(env, e.public_key_data_ptr, e.public_key_data_len)?;
    let pk_hash = env.byte_array_from_slice(&e.public_key_hash)?;
    let key_wallet_id = env.byte_array_from_slice(&e.wallet_id)?;
    let cb_id = env.byte_array_from_slice(&e.contract_bounds_id)?;
    let cb_doctype = cstr_opt(env, e.contract_bounds_document_type)?;
    env.call_method(
        bridge,
        "onPersistIdentityKeyUpsert",
        IDENTITY_KEY_UPSERT_DESCRIPTOR,
        &[
            wid.into(),
            (&identity_id).into(),
            JValue::Int(e.key_id as i32),
            JValue::Byte(e.purpose as i8),
            JValue::Byte(e.security_level as i8),
            JValue::Byte(e.key_type as i8),
            JValue::Bool(e.read_only as u8),
            JValue::Bool(e.disabled_at_is_some as u8),
            JValue::Long(e.disabled_at as i64),
            (&pk_data).into(),
            (&pk_hash).into(),
            JValue::Bool(e.wallet_id_is_some as u8),
            (&key_wallet_id).into(),
            JValue::Bool(e.derivation_indices_is_some as u8),
            JValue::Int(e.identity_index as i32),
            JValue::Int(e.key_index as i32),
            JValue::Byte(e.contract_bounds_kind as i8),
            (&cb_id).into(),
            (&cb_doctype).into(),
            JValue::Bool(e.total_budget_is_some as u8),
            JValue::Long(e.total_budget as i64),
            JValue::Bool(e.expires_at_is_some as u8),
            JValue::Long(e.expires_at as i64),
        ],
    )?
    .i()
}

// ── Token balances ────────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_token_balances(
    context: *mut c_void,
    wallet_id: *const u8,
    upserts_ptr: *const TokenBalanceUpsertFFI,
    upserts_count: usize,
    removed_ptr: *const TokenBalanceRemovalFFI,
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for u in slice_or_empty(upserts_ptr, upserts_count) {
            let code = env.with_local_frame(16, |env| {
                let iid = env.byte_array_from_slice(&u.identity_id)?;
                let tid = env.byte_array_from_slice(&u.token_id)?;
                env.call_method(
                    bridge,
                    "onPersistTokenBalanceUpsert",
                    "([B[B[BJ)I",
                    &[
                        (&wid).into(),
                        (&iid).into(),
                        (&tid).into(),
                        JValue::Long(u.balance as i64),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        for r in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(16, |env| {
                let iid = env.byte_array_from_slice(&r.identity_id)?;
                let tid = env.byte_array_from_slice(&r.token_id)?;
                env.call_method(
                    bridge,
                    "onPersistTokenBalanceRemoval",
                    "([B[B[B)I",
                    &[(&wid).into(), (&iid).into(), (&tid).into()],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── Contacts ──────────────────────────────────────────────────────────

unsafe extern "C" fn tramp_persist_contacts(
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
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for c in slice_or_empty(upserts_ptr, upserts_count) {
            let code =
                env.with_local_frame(48, |env| persist_contact_upsert(env, bridge, &wid, c))?;
            if code != 0 {
                return Ok(code);
            }
        }
        for r in slice_or_empty(removed_sent_ptr, removed_sent_count) {
            let code = env.with_local_frame(16, |env| {
                persist_contact_removal(env, bridge, &wid, r, "onPersistContactRemovalSent")
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        for r in slice_or_empty(removed_incoming_ptr, removed_incoming_count) {
            let code = env.with_local_frame(16, |env| {
                persist_contact_removal(env, bridge, &wid, r, "onPersistContactRemovalIncoming")
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        // Per-sender ignore deltas: `is_ignored == true` persists the
        // ignored-sender row (an ignore); `false` deletes it (an
        // un-ignore). POD rows — the Kotlin handler copies what it keeps.
        for g in slice_or_empty(ignored_ptr, ignored_count) {
            let code = env.with_local_frame(16, |env| {
                let owner = env.byte_array_from_slice(&g.owner_id)?;
                let sender = env.byte_array_from_slice(&g.sender_id)?;
                env.call_method(
                    bridge,
                    "onPersistContactIgnored",
                    "([B[B[BZ)I",
                    &[
                        (&wid).into(),
                        (&owner).into(),
                        (&sender).into(),
                        JValue::Bool(g.is_ignored as u8),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

unsafe fn persist_contact_upsert(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    c: &ContactRequestFFI,
) -> Result<i32, jni::errors::Error> {
    let owner = env.byte_array_from_slice(&c.owner_id)?;
    let contact = env.byte_array_from_slice(&c.contact_id)?;
    let epk = bytes(env, c.encrypted_public_key, c.encrypted_public_key_len)?;
    let label = bytes_opt(
        env,
        c.encrypted_account_label,
        c.encrypted_account_label_len,
    )?;
    let proof = bytes_opt(env, c.auto_accept_proof, c.auto_accept_proof_len)?;
    // Established-row metadata (contactInfo alias/note/hidden, the
    // contact's decrypted account label, the broken-channel flag and the
    // DIP-15 accepted accounts) — null / false / empty on pending rows.
    let alias = cstr_opt(env, c.alias)?;
    let note = cstr_opt(env, c.note)?;
    let contact_account_label = cstr_opt(env, c.contact_account_label)?;
    let accepted = int_array(env, c.accepted_accounts, c.accepted_accounts_len)?;
    env.call_method(
        bridge,
        "onPersistContactUpsert",
        CONTACT_UPSERT_DESCRIPTOR,
        &[
            wid.into(),
            (&owner).into(),
            (&contact).into(),
            JValue::Bool(c.is_outgoing as u8),
            JValue::Int(c.sender_key_index as i32),
            JValue::Int(c.recipient_key_index as i32),
            JValue::Int(c.account_reference as i32),
            (&epk).into(),
            (&label).into(),
            (&proof).into(),
            JValue::Int(c.core_height_created_at as i32),
            JValue::Long(c.created_at as i64),
            JValue::Bool(c.payment_channel_broken as u8),
            (&alias).into(),
            (&note).into(),
            JValue::Bool(c.is_hidden as u8),
            (&contact_account_label).into(),
            (&accepted).into(),
            JValue::Bool(c.has_external_account_reference as u8),
            JValue::Int(if c.has_external_account_reference {
                c.external_account_reference as i32
            } else {
                0
            }),
        ],
    )?
    .i()
}

/// Descriptor of `NativePersistenceBridge.onPersistContactUpsert`. The
/// trailing `(Z, I)` pair is `EstablishedContact::external_account_reference`
/// as `(hasExternalAccountReference, externalAccountReference)` — the marker
/// whose loss across restart rebuilt every outbound contact account on every
/// launch (dashpay/platform#4302).
const CONTACT_UPSERT_DESCRIPTOR: &str =
    "([B[B[BZIII[B[B[BIJZLjava/lang/String;Ljava/lang/String;ZLjava/lang/String;[IZI)I";

/// Copy `len` `u32`s from `ptr` (or 0 when null) into a JVM `int[]`
/// (bit-pattern cast — DIP-15 account indices never exceed `i32::MAX`
/// in practice, and the Kotlin side reads them back with the same cast).
fn int_array<'l>(
    env: &JNIEnv<'l>,
    ptr: *const u32,
    len: usize,
) -> Result<jni::objects::JIntArray<'l>, jni::errors::Error> {
    let arr = env.new_int_array(len as i32)?;
    if !ptr.is_null() && len > 0 {
        // SAFETY: caller guarantees `ptr` points to `len` u32s for the
        // callback window.
        let values: Vec<i32> = unsafe { std::slice::from_raw_parts(ptr, len) }
            .iter()
            .map(|&v| v as i32)
            .collect();
        env.set_int_array_region(&arr, 0, &values)?;
    }
    Ok(arr)
}

unsafe fn persist_contact_removal(
    env: &mut JNIEnv,
    bridge: &JObject,
    wid: &JByteArray,
    r: &ContactRequestRemovalFFI,
    method: &str,
) -> Result<i32, jni::errors::Error> {
    let owner = env.byte_array_from_slice(&r.owner_id)?;
    let contact = env.byte_array_from_slice(&r.contact_id)?;
    env.call_method(
        bridge,
        method,
        "([B[B[B)I",
        &[wid.into(), (&owner).into(), (&contact).into()],
    )?
    .i()
}

// ── Asset locks ───────────────────────────────────────────────────────

/// Descriptor of `NativePersistenceBridge.onPersistAssetLockUpsert`.
const ASSET_LOCK_UPSERT_DESCRIPTOR: &str = "([B[B[BIBIJB[B)I";

/// Descriptor of `NativePersistenceBridge.onPersistAssetLockOperationId`:
/// `(walletId, outPoint, operationId)`.
const PERSIST_ASSET_LOCK_OPERATION_ID_DESCRIPTOR: &str = "([B[B[B)I";

/// Descriptor of `NativePersistenceBridge.onLoadAssetLockOperationId`:
/// `(walletId, outPoint) -> operationId`, JVM null when the row has none.
const LOAD_ASSET_LOCK_OPERATION_ID_DESCRIPTOR: &str = "([B[B)[B";

/// Descriptor of `NativePersistenceBridge.onPersistAssetLockShieldedRecipient`:
/// `(walletId, outPoint, recipientRaw43)`.
const PERSIST_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR: &str = "([B[B[B)I";

/// Descriptor of `NativePersistenceBridge.onLoadAssetLockShieldedRecipient`:
/// `(walletId, outPoint) -> recipientRaw43`, JVM null when the row has none.
const LOAD_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR: &str = "([B[B)[B";

/// Width of a raw Orchard recipient address (`SHIELDED_RECIPIENT_SIZE`).
const ASSET_LOCK_SHIELDED_RECIPIENT_LEN: usize = 43;

/// Descriptor of `NativePersistenceBridge.onPersistAssetLockIdentityRecipient`:
/// `(walletId, outPoint, identityId)`.
const PERSIST_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR: &str = "([B[B[B)I";

/// Descriptor of `NativePersistenceBridge.onLoadAssetLockIdentityRecipient`:
/// `(walletId, outPoint) -> identityId`, JVM null when the row has none.
const LOAD_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR: &str = "([B[B)[B";

/// Width of an identity id.
const ASSET_LOCK_IDENTITY_RECIPIENT_LEN: usize = 32;

/// Descriptor of
/// `NativePersistenceBridge.onPersistAssetLockPlatformAddressRecipients`:
/// `(walletId, outPoint, recipients)`.
const PERSIST_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR: &str = "([B[B[B)I";

/// Descriptor of
/// `NativePersistenceBridge.onLoadAssetLockPlatformAddressRecipients`:
/// `(walletId, outPoint) -> recipients`, JVM null when the row has none.
const LOAD_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR: &str = "([B[B)[B";

/// Width of an asset-lock operation id (a UUID's bytes).
const ASSET_LOCK_OPERATION_ID_LEN: usize = 16;

/// Width of a raw outpoint: the txid in wire order, then the vout.
const RAW_OUT_POINT_LEN: usize = 36;

/// Associate an operation id with a tracked asset lock (see
/// `PersistAssetLockOperationIdFn`). Fires after the lock's upsert, inside
/// the same round, so the row and its id commit or roll back together.
unsafe extern "C" fn tramp_persist_asset_lock_operation_id(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    operation_id: *const u8,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let out_point = bytes(env, out_point, RAW_OUT_POINT_LEN)?;
        let operation_id = bytes(env, operation_id, ASSET_LOCK_OPERATION_ID_LEN)?;
        env.call_method(
            bridge,
            "onPersistAssetLockOperationId",
            PERSIST_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
            &[(&wid).into(), (&out_point).into(), (&operation_id).into()],
        )?
        .i()
    })
}

/// Whether a non-null array an asset-lock sidecar load
/// (`onLoadAssetLockOperationId`, `onLoadAssetLockShieldedRecipient`,
/// `onLoadAssetLockIdentityRecipient`) returned has the value's width. JVM null is "this lock has none"; an
/// array of any other length is a malformed row, which fails the load and
/// is never copied.
fn sidecar_length_accepted<const N: usize>(length: i32) -> bool {
    usize::try_from(length) == Ok(N)
}

/// Call the bridge's `(walletId, outPoint) -> ByteArray?` sidecar load
/// `method` for one restored asset lock: `Ok(None)` when the row has no
/// value, else its bytes. `Err` for a thrown exception (an unreadable store, a
/// row that is gone) or a value whose length `accepted` refuses, judged before
/// any of it is copied; the caller then fails the whole load.
///
/// # Safety
/// `wallet_id` and `out_point` must be readable for 32 and 36 bytes, as the
/// FFI load slots promise.
unsafe fn read_asset_lock_sidecar(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    method: &str,
    descriptor: &str,
    accepted: impl Fn(i32) -> bool,
) -> Result<Option<Vec<u8>>, ()> {
    with_bridge_load(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let out_point = bytes(env, out_point, RAW_OUT_POINT_LEN)?;
        let returned = env
            .call_method(
                bridge,
                method,
                descriptor,
                &[(&wid).into(), (&out_point).into()],
            )?
            .l()?;
        if returned.is_null() {
            return Ok(Ok(None));
        }
        let returned: JByteArray = returned.into();
        // The length first: a malformed value is refused without copying it.
        if !accepted(env.get_array_length(&returned)?) {
            return Ok(Err(()));
        }
        env.convert_byte_array(&returned)
            .map(|value| Ok(Some(value)))
    })
    .unwrap_or(Err(()))
}

/// [`read_asset_lock_sidecar`] of an `N`-byte value, handed to Rust through a
/// fixed-width load slot. Any failure returns `ERR_JNI`, which fails the whole
/// load.
///
/// # Safety
/// `wallet_id` and `out_point` must be readable for 32 and 36 bytes,
/// `out_value` writable for `N` bytes, as the FFI load slots promise.
unsafe fn load_asset_lock_sidecar<const N: usize>(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_value: *mut u8,
    method: &str,
    descriptor: &str,
) -> i32 {
    // A caller that cannot receive the answer gets a failed load, never a
    // value read as absent.
    if out_found.is_null() || out_value.is_null() {
        return ERR_JNI;
    }
    *out_found = false;
    let loaded = read_asset_lock_sidecar(
        context,
        wallet_id,
        out_point,
        method,
        descriptor,
        sidecar_length_accepted::<N>,
    );
    match loaded {
        Ok(Some(value)) => {
            ptr::copy_nonoverlapping(value.as_ptr(), out_value, N);
            *out_found = true;
            0
        }
        Ok(None) => 0,
        Err(()) => ERR_JNI,
    }
}

/// Read a restored asset lock's operation id (see
/// `LoadAssetLockOperationIdFn`). A failed or malformed read fails the whole
/// load: an id read as absent would let a drain's status report "not sent"
/// for a lock that was dispatched.
unsafe extern "C" fn tramp_load_asset_lock_operation_id(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_operation_id: *mut u8,
) -> i32 {
    load_asset_lock_sidecar::<ASSET_LOCK_OPERATION_ID_LEN>(
        context,
        wallet_id,
        out_point,
        out_found,
        out_operation_id,
        "onLoadAssetLockOperationId",
        LOAD_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
    )
}

/// Associate the Orchard recipient of a shielded funding with its tracked
/// asset lock (see `PersistAssetLockShieldedRecipientFn`). Fires after the
/// lock's upsert, inside the same round, so the row and its recipient commit
/// or roll back together.
unsafe extern "C" fn tramp_persist_asset_lock_shielded_recipient(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    recipient_raw_43: *const u8,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let out_point = bytes(env, out_point, RAW_OUT_POINT_LEN)?;
        let recipient = bytes(env, recipient_raw_43, ASSET_LOCK_SHIELDED_RECIPIENT_LEN)?;
        env.call_method(
            bridge,
            "onPersistAssetLockShieldedRecipient",
            PERSIST_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
            &[(&wid).into(), (&out_point).into(), (&recipient).into()],
        )?
        .i()
    })
}

/// Read a restored asset lock's shielded recipient (see
/// `LoadAssetLockShieldedRecipientFn`). A failed or malformed read fails the
/// whole load: a recipient read as absent would let a resume pay whatever
/// recipient its caller names.
unsafe extern "C" fn tramp_load_asset_lock_shielded_recipient(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_recipient_raw_43: *mut u8,
) -> i32 {
    load_asset_lock_sidecar::<ASSET_LOCK_SHIELDED_RECIPIENT_LEN>(
        context,
        wallet_id,
        out_point,
        out_found,
        out_recipient_raw_43,
        "onLoadAssetLockShieldedRecipient",
        LOAD_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
    )
}

/// Store the identity an unbound top-up pays on its tracked asset lock (see
/// `PersistAssetLockIdentityRecipientFn`). Fires after the lock's upsert in
/// the same round, or alone in a recipient-only assignment round; either
/// way the row and its recipient commit or roll back together. The bridge's
/// non-zero return (no row, or the row records another identity) fails the
/// round.
unsafe extern "C" fn tramp_persist_asset_lock_identity_recipient(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    identity_id_32: *const u8,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let out_point = bytes(env, out_point, RAW_OUT_POINT_LEN)?;
        let identity = bytes(env, identity_id_32, ASSET_LOCK_IDENTITY_RECIPIENT_LEN)?;
        env.call_method(
            bridge,
            "onPersistAssetLockIdentityRecipient",
            PERSIST_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
            &[(&wid).into(), (&out_point).into(), (&identity).into()],
        )?
        .i()
    })
}

/// Read a restored asset lock's identity recipient (see
/// `LoadAssetLockIdentityRecipientFn`). A failed or malformed read fails the
/// whole load: a recipient read as absent would let a resume pay whatever
/// identity its caller names.
unsafe extern "C" fn tramp_load_asset_lock_identity_recipient(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_identity_id_32: *mut u8,
) -> i32 {
    load_asset_lock_sidecar::<ASSET_LOCK_IDENTITY_RECIPIENT_LEN>(
        context,
        wallet_id,
        out_point,
        out_found,
        out_identity_id_32,
        "onLoadAssetLockIdentityRecipient",
        LOAD_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
    )
}

/// Whether a Platform-address recipient record of `length` bytes is one the
/// wallet can have written and fits a buffer of `capacity` bytes. JVM null is
/// "this lock has none"; an empty array is a malformed row, like an over-long
/// one.
fn platform_address_recipients_length_accepted(length: i32, capacity: usize) -> bool {
    usize::try_from(length).is_ok_and(|length| {
        (1..=PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN.min(capacity))
            .contains(&length)
    })
}

/// Store the Platform addresses an external Platform-address funding pays on
/// its tracked asset lock (see `PersistAssetLockPlatformAddressRecipientsFn`):
/// the wallet's own opaque record, handed over as given. Fires after the
/// lock's upsert in the same round, so the row and its recipients commit or
/// roll back together. The bridge's non-zero return (no row, or the row
/// records others) fails the round.
unsafe extern "C" fn tramp_persist_asset_lock_platform_address_recipients(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    recipients: *const u8,
    recipients_len: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let out_point = bytes(env, out_point, RAW_OUT_POINT_LEN)?;
        let recipients = bytes(env, recipients, recipients_len)?;
        env.call_method(
            bridge,
            "onPersistAssetLockPlatformAddressRecipients",
            PERSIST_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
            &[(&wid).into(), (&out_point).into(), (&recipients).into()],
        )?
        .i()
    })
}

/// Read a restored asset lock's Platform-address recipients (see
/// `LoadAssetLockPlatformAddressRecipientsFn`). A failed or malformed read
/// fails the whole load: recipients read as absent would let a resume return
/// someone else's payment to this wallet.
unsafe extern "C" fn tramp_load_asset_lock_platform_address_recipients(
    context: *mut c_void,
    wallet_id: *const u8,
    out_point: *const u8,
    out_found: *mut bool,
    out_recipients: *mut u8,
    recipients_capacity: usize,
    out_recipients_len: *mut usize,
) -> i32 {
    // A caller that cannot receive the answer gets a failed load, never
    // recipients read as absent.
    if out_found.is_null() || out_recipients.is_null() || out_recipients_len.is_null() {
        return ERR_JNI;
    }
    *out_found = false;
    *out_recipients_len = 0;
    let loaded = read_asset_lock_sidecar(
        context,
        wallet_id,
        out_point,
        "onLoadAssetLockPlatformAddressRecipients",
        LOAD_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
        |length| platform_address_recipients_length_accepted(length, recipients_capacity),
    );
    match loaded {
        Ok(Some(value)) => {
            ptr::copy_nonoverlapping(value.as_ptr(), out_recipients, value.len());
            *out_recipients_len = value.len();
            *out_found = true;
            0
        }
        Ok(None) => 0,
        Err(()) => ERR_JNI,
    }
}

unsafe extern "C" fn tramp_persist_asset_locks(
    context: *mut c_void,
    wallet_id: *const u8,
    upserts_ptr: *const AssetLockEntryFFI,
    upserts_count: usize,
    removed_ptr: *const [u8; 36],
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(upserts_ptr, upserts_count) {
            let code = env.with_local_frame(24, |env| {
                let outpoint = env.byte_array_from_slice(&e.out_point)?;
                let tx = bytes(env, e.transaction_bytes, e.transaction_bytes_len)?;
                let proof = bytes_opt(env, e.proof_bytes, e.proof_bytes_len)?;
                env.call_method(
                    bridge,
                    "onPersistAssetLockUpsert",
                    ASSET_LOCK_UPSERT_DESCRIPTOR,
                    &[
                        (&wid).into(),
                        (&outpoint).into(),
                        (&tx).into(),
                        JValue::Int(e.account_index as i32),
                        JValue::Byte(e.funding_type as i8),
                        JValue::Int(e.identity_index as i32),
                        JValue::Long(e.amount_duffs as i64),
                        JValue::Byte(e.status as i8),
                        (&proof).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        for op in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(16, |env| {
                let opb = env.byte_array_from_slice(op)?;
                env.call_method(
                    bridge,
                    "onPersistAssetLockRemoval",
                    "([B[B)I",
                    &[(&wid).into(), (&opb).into()],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── Invitations (DIP-13) ──────────────────────────────────────────────

/// One bridge call per `InvitationEntryFFI` upsert / per removed outpoint,
/// mirroring [`tramp_persist_asset_locks`]. Every field is POD, so there are
/// no owned buffers to marshal. A non-zero Kotlin return fails the round —
/// `create_invitation` treats an unrecorded invitation row as a hard error
/// (a funded voucher without a durable record is invisible and
/// unreclaimable), so failures must propagate, never be swallowed.
unsafe extern "C" fn tramp_persist_invitations(
    context: *mut c_void,
    wallet_id: *const u8,
    upserts_ptr: *const InvitationEntryFFI,
    upserts_count: usize,
    removed_ptr: *const [u8; 36],
    removed_count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(upserts_ptr, upserts_count) {
            let code = env.with_local_frame(16, |env| {
                let outpoint = env.byte_array_from_slice(&e.out_point)?;
                env.call_method(
                    bridge,
                    "onPersistInvitationUpsert",
                    "([B[BIJIIZI)I",
                    &[
                        (&wid).into(),
                        (&outpoint).into(),
                        JValue::Int(e.funding_index as i32),
                        JValue::Long(e.amount_duffs as i64),
                        JValue::Int(e.expiry_unix as i32),
                        JValue::Int(e.created_at_secs as i32),
                        JValue::Bool(u8::from(e.has_inviter != 0)),
                        JValue::Int(i32::from(e.status)),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        for op in slice_or_empty(removed_ptr, removed_count) {
            let code = env.with_local_frame(16, |env| {
                let opb = env.byte_array_from_slice(op)?;
                env.call_method(
                    bridge,
                    "onPersistInvitationRemoval",
                    "([B[B)I",
                    &[(&wid).into(), (&opb).into()],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── Shielded persist ──────────────────────────────────────────────────

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_notes(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedNoteFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(entries, count) {
            let code = env.with_local_frame(24, |env| {
                let nwid = env.byte_array_from_slice(&e.wallet_id)?;
                let cmx = env.byte_array_from_slice(&e.cmx)?;
                let nullifier = env.byte_array_from_slice(&e.nullifier)?;
                let note_data = bytes(env, e.note_data_ptr, e.note_data_len)?;
                env.call_method(
                    bridge,
                    "onPersistShieldedNote",
                    "([B[BIJ[B[BJBJ[B)I",
                    &[
                        (&wid).into(),
                        (&nwid).into(),
                        JValue::Int(e.account_index as i32),
                        JValue::Long(e.position as i64),
                        (&cmx).into(),
                        (&nullifier).into(),
                        JValue::Long(e.block_height as i64),
                        JValue::Byte(e.is_spent as i8),
                        JValue::Long(e.value as i64),
                        (&note_data).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_nullifiers_spent(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedNullifierSpentFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(entries, count) {
            let code = env.with_local_frame(16, |env| {
                let nwid = env.byte_array_from_slice(&e.wallet_id)?;
                let nullifier = env.byte_array_from_slice(&e.nullifier)?;
                env.call_method(
                    bridge,
                    "onPersistShieldedNullifierSpent",
                    "([B[BI[B)I",
                    &[
                        (&wid).into(),
                        (&nwid).into(),
                        JValue::Int(e.account_index as i32),
                        (&nullifier).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_outgoing_notes(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedOutgoingNoteFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(entries, count) {
            let code = env.with_local_frame(24, |env| {
                let nwid = env.byte_array_from_slice(&e.wallet_id)?;
                let cmx = env.byte_array_from_slice(&e.cmx)?;
                let recipient = env.byte_array_from_slice(&e.recipient)?;
                let memo = bytes(env, e.memo_ptr, e.memo_len)?;
                env.call_method(
                    bridge,
                    "onPersistShieldedOutgoingNote",
                    "([B[BI[B[BJJ[B)I",
                    &[
                        (&wid).into(),
                        (&nwid).into(),
                        JValue::Int(e.account_index as i32),
                        (&cmx).into(),
                        (&recipient).into(),
                        JValue::Long(e.value as i64),
                        JValue::Long(e.block_height as i64),
                        (&memo).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_synced_indices(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedSyncedIndexFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(entries, count) {
            let code = env.with_local_frame(16, |env| {
                let nwid = env.byte_array_from_slice(&e.wallet_id)?;
                env.call_method(
                    bridge,
                    "onPersistShieldedSyncedIndex",
                    "([B[BIJ)I",
                    &[
                        (&wid).into(),
                        (&nwid).into(),
                        JValue::Int(e.account_index as i32),
                        JValue::Long(e.last_synced_index as i64),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_activity(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedActivityFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for e in slice_or_empty(entries, count) {
            let code = env.with_local_frame(32, |env| {
                let nwid = env.byte_array_from_slice(&e.wallet_id)?;
                let entry_id = env.byte_array_from_slice(&e.entry_id)?;
                let identity_id = env.byte_array_from_slice(&e.identity_id)?;
                let counterparty = bytes(env, e.counterparty_ptr, e.counterparty_len)?;
                let memo = bytes(env, e.memo_ptr, e.memo_len)?;
                let cmxs = bytes(env, e.note_cmxs_ptr, e.note_cmxs_count.saturating_mul(32))?;
                let nullifiers = bytes(
                    env,
                    e.spent_nullifiers_ptr,
                    e.spent_nullifiers_count.saturating_mul(32),
                )?;
                env.call_method(
                    bridge,
                    "onPersistShieldedActivity",
                    "([B[BI[BBBBJJZJZJ[BZ[B[B[B[B)I",
                    &[
                        (&wid).into(),
                        (&nwid).into(),
                        JValue::Int(e.account_index as i32),
                        (&entry_id).into(),
                        JValue::Byte(e.kind_tag as i8),
                        JValue::Byte(e.direction as i8),
                        JValue::Byte(e.status as i8),
                        JValue::Long(e.amount as i64),
                        JValue::Long(e.fee as i64),
                        JValue::Bool((e.has_fee != 0) as u8),
                        JValue::Long(e.block_height as i64),
                        JValue::Bool((e.has_block_height != 0) as u8),
                        JValue::Long(e.created_at_ms as i64),
                        (&identity_id).into(),
                        JValue::Bool((e.has_identity_id != 0) as u8),
                        (&counterparty).into(),
                        (&memo).into(),
                        (&cmxs).into(),
                        (&nullifiers).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_persist_shielded_viewing_keys(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const ShieldedViewingKeyFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for entry in slice_or_empty(entries, count) {
            let code = env.with_local_frame(16, |env| {
                let key_wallet_id = env.byte_array_from_slice(&entry.wallet_id)?;
                let fvk = env.byte_array_from_slice(&entry.fvk_bytes)?;
                env.call_method(
                    bridge,
                    "onPersistShieldedViewingKey",
                    "([B[BI[B)I",
                    &[
                        (&wid).into(),
                        (&key_wallet_id).into(),
                        JValue::Int(entry.account_index as i32),
                        (&fvk).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

// ── Load: wallet list ─────────────────────────────────────────────────

/// Staged wallet-list row: all JNI reads land in owned Rust memory, so a
/// mid-load failure drops plain `Vec`s and never strands a raw buffer.
/// [`seal_wallet_entries`] mints the raw pointers once the whole load
/// succeeded.
#[derive(Default)]
struct WalletRestoreStaged {
    /// FFI row with `accounts` / `identities` / `platform_address_balances`
    /// / `utxos` still null / 0 until sealed.
    entry: WalletRestoreEntryFFI,
    specs: Vec<AccountSpecStaged>,
    identities: Vec<IdentityRestoreStaged>,
    /// Cached platform-address balances. `AddressBalanceEntryFFI` is
    /// `Copy` POD (the `hash` is an inline `[u8; 20]`), so the whole row
    /// stages as a plain owned `Vec` and the raw pointer minted at seal is
    /// freed with a single `free_raw_slice` — no nested buffers, mirroring
    /// the flat `ignored_senders` array.
    platform_address_balances: Vec<AddressBalanceEntryFFI>,
    /// Unspent Core UTXOs. Each row carries an owned `script_pubkey`
    /// buffer (variable length), so it stages like the account xpubs —
    /// per-row buffer pointer minted at seal, freed row-by-row before
    /// the array itself (CORE-06).
    utxos: Vec<UtxoRestoreStaged>,
    /// Persisted Core address pools. Each pool owns a nested `Vec` of
    /// address rows, and each row owns two `CString`s
    /// (`address_base58` / `derivation_path`); the raw pointers are minted
    /// at seal (nested address arrays + per-row strings) and freed in the
    /// same nested order (strings → inner array → outer array) by
    /// [`tramp_load_wallet_list_free`].
    core_address_pools: Vec<CoreAddressPoolStaged>,
    /// Tracked asset locks. Each row owns a `transaction_bytes` buffer
    /// (always non-empty) and an optional `proof_bytes` buffer (empty →
    /// minted null / 0 at seal); the per-row buffers are minted before the
    /// array itself and freed row-by-row before the array, mirroring the
    /// account-xpub / UTXO-script discipline.
    tracked_asset_locks: Vec<TrackedAssetLockStaged>,
    /// Unresolved asset-lock funding-tx records. Each row owns a `tx_bytes`
    /// buffer (the FFI field is `*mut u8`); minted per row before the array
    /// and freed row-by-row before the array.
    unresolved_asset_lock_tx_records: Vec<UnresolvedTxRecordStaged>,
    /// Sends no block holds yet, for the load to apply and broadcast again.
    unconfirmed_outgoing_tx_records: Vec<UnconfirmedTxRecordStaged>,
    /// The wallet's other unconfirmed transactions, which the load only reads.
    unconfirmed_related_tx_records: Vec<UnconfirmedTxRecordStaged>,
    /// The store's rows for the coins the transactions of both lists spend. No
    /// nested pointers.
    unconfirmed_input_coins: Vec<UnconfirmedInputCoinFFI>,
    /// Provider special transactions. Each row owns consensus transaction
    /// bytes; pointers are minted only after the complete wallet load stages.
    provider_special_txs: Vec<ProviderSpecialTxStaged>,
    /// Bincode-encoded persisted `last_applied_chain_lock`. Empty vec →
    /// minted null / 0 at seal (no chainlock persisted). A single flat
    /// buffer, freed with one `free_raw_bytes`.
    last_applied_chain_lock: Vec<u8>,
    /// The DashPay backfill record's cover set. `Copy` POD like the
    /// platform-address balances: minted in one shot at seal, freed with a
    /// single `free_raw_slice`. The record's scalars and presence flag ride
    /// on `entry` directly.
    dashpay_backfill_covered: Vec<DashPayBackfillCoveredContactFFI>,
}

/// Staged account spec: FFI struct with a null xpub pointer plus the
/// owned xpub bytes.
struct AccountSpecStaged {
    /// FFI spec with `account_xpub_bytes` still null / 0 until sealed.
    spec: AccountSpecFFI,
    xpub: Vec<u8>,
}

/// Staged unspent-UTXO row: FFI struct with a null `script_pubkey`
/// pointer plus the owned script bytes (CORE-06 restore path).
struct UtxoRestoreStaged {
    /// FFI row with `script_pubkey` still null / 0 until sealed.
    entry: UtxoRestoreEntryFFI,
    script: Vec<u8>,
}

/// Staged Core on-chain address row: FFI struct with both C-string
/// pointers (`address_base58` / `derivation_path`) still null until
/// sealed, plus the owned `CString`s that back them. Both strings are
/// REQUIRED on the platform-wallet load path (`address_info_from_ffi`
/// rejects a null for either), so they stage as plain `CString`s (not
/// `Option`) and mint via `CString::into_raw` at seal.
struct CoreAddressRowStaged {
    /// FFI row with `address_base58` / `derivation_path` still null until
    /// sealed.
    entry: CoreAddressEntryFFI,
    address: CString,
    path: CString,
}

/// Staged Core address pool: FFI struct with its nested address-row
/// pointer (`addresses_ptr`) still null / 0 until sealed, plus the owned
/// per-row staging. The `account` `AccountSpecFFI` carries a null xpub on
/// this path (the loader ignores it — the account already re-derives the
/// xpub from `accounts`), so there is nothing owned for the xpub to free.
struct CoreAddressPoolStaged {
    /// FFI pool with `addresses_ptr` / `addresses_count` still null / 0
    /// until sealed.
    entry: AccountAddressPoolFFI,
    rows: Vec<CoreAddressRowStaged>,
}

/// Staged tracked asset-lock row: FFI struct with both variable-length
/// pointers (`transaction_bytes` / `proof_bytes`) still null / 0 until
/// sealed, plus the owned byte buffers that back them. `transaction_bytes`
/// is always non-empty (the Kotlin builder drops empty-tx rows before they
/// reach here); `proof` is empty until the lock IS/Chain-locks, so an empty
/// `proof` vec mints null / 0 (an absent optional) at seal.
struct TrackedAssetLockStaged {
    /// FFI row with `transaction_bytes` / `proof_bytes` still null / 0
    /// until sealed.
    entry: AssetLockEntryFFI,
    tx: Vec<u8>,
    proof: Vec<u8>,
}

/// Staged unresolved asset-lock funding-tx record: FFI struct with its
/// `tx_bytes` pointer still null / 0 until sealed, plus the owned
/// consensus-bytes buffer. Note the FFI field is `*mut u8` (not `*const`),
/// so seal casts the `vec_into_raw` pointer to `*mut u8`.
struct UnresolvedTxRecordStaged {
    /// FFI row with `tx_bytes` still null / 0 until sealed.
    entry: UnresolvedAssetLockTxRecordFFI,
    tx: Vec<u8>,
}

/// Staged unconfirmed transaction: `tx_bytes` stays null / 0 until sealed.
struct UnconfirmedTxRecordStaged {
    entry: UnconfirmedOutgoingTxRecordFFI,
    tx: Vec<u8>,
}

/// Staged provider-special transaction row with owned consensus bytes.
struct ProviderSpecialTxStaged {
    entry: ProviderSpecialTxRestoreEntryFFI,
    tx: Vec<u8>,
}

fn seal_provider_special_txs(
    staged: Vec<ProviderSpecialTxStaged>,
) -> (*const ProviderSpecialTxRestoreEntryFFI, usize) {
    let rows = staged
        .into_iter()
        .map(|ProviderSpecialTxStaged { mut entry, tx }| {
            let (tx_ptr, tx_len) = vec_into_raw(tx);
            entry.tx_bytes = tx_ptr as *mut u8;
            entry.tx_bytes_len = tx_len;
            entry
        })
        .collect();
    vec_into_raw(rows)
}

unsafe fn free_provider_special_txs(
    entries: *const ProviderSpecialTxRestoreEntryFFI,
    count: usize,
) {
    if entries.is_null() || count == 0 {
        return;
    }
    let rows: Box<[ProviderSpecialTxRestoreEntryFFI]> = Box::from_raw(
        std::ptr::slice_from_raw_parts_mut(entries as *mut ProviderSpecialTxRestoreEntryFFI, count),
    );
    for row in rows.iter() {
        free_raw_bytes(row.tx_bytes as *const u8, row.tx_bytes_len);
    }
    drop(rows);
}

/// Staged identity-restore row: FFI struct with `keys` / `contacts` /
/// `ignored_senders` / `payments` / `contact_profiles` /
/// `dashpay_profile` still null / 0 until sealed, plus the owned per-row
/// staging. `dpns_names` is sealed the same way; `contested_dpns_names` is
/// left null / 0 (not yet ported).
struct IdentityRestoreStaged {
    /// FFI entry with the nested arrays still null / 0 until sealed.
    entry: IdentityRestoreEntryFFI,
    /// Labels of the names the identity owns.
    dpns_names: Vec<CString>,
    keys: Vec<IdentityKeyRestoreStaged>,
    contacts: Vec<ContactRestoreStaged>,
    /// Bare 32-byte ignored-sender ids (per-sender mute) — POD, minted
    /// as a flat `[u8; 32]` array at seal.
    ignored_senders: Vec<[u8; 32]>,
    payments: Vec<PaymentRestoreStaged>,
    contact_profiles: Vec<ContactProfileRestoreStaged>,
    /// The profile the identity publishes itself, when one is stored.
    dashpay_profile: Option<ContactProfileRestoreStaged>,
}

/// Staged DashPay payment-history row: FFI struct with `txid` / `memo`
/// still null until sealed, plus the owned strings that back them.
/// Rehydrates the managed identity's `dashpay_payments` map — without it
/// *Sent* entries (and their memos) vanish on every relaunch because the
/// reconcile sweep can only re-derive *Received* entries from UTXOs.
struct PaymentRestoreStaged {
    /// FFI row with `txid` / `memo` still null until sealed.
    row: PaymentRestoreEntryFFI,
    /// The txid map key. Always present on a persisted row.
    txid: CString,
    memo: Option<CString>,
}

/// Staged cached contact-profile row: FFI struct with the four optional
/// c-strings still null until sealed, plus the owned strings. Only
/// **present** profiles are persisted (tombstones delete the Room row),
/// so every staged row rehydrates as a present cache entry. The identity's
/// own stored profile is staged as one such row too.
struct ContactProfileRestoreStaged {
    /// FFI row with the string fields still null until sealed.
    row: ContactProfileRestoreEntryFFI,
    display_name: Option<CString>,
    bio: Option<CString>,
    avatar_url: Option<CString>,
    public_message: Option<CString>,
}

impl ContactProfileRestoreStaged {
    /// Mint the row's strings; [`free_profile_restore_strings`] reclaims them.
    fn seal(self) -> ContactProfileRestoreEntryFFI {
        let mut row = self.row;
        row.display_name = opt_cstring_into_raw(self.display_name);
        row.bio = opt_cstring_into_raw(self.bio);
        row.avatar_url = opt_cstring_into_raw(self.avatar_url);
        row.public_message = opt_cstring_into_raw(self.public_message);
        row
    }
}

/// Reclaim the strings [`ContactProfileRestoreStaged::seal`] minted.
unsafe fn free_profile_restore_strings(row: &ContactProfileRestoreEntryFFI) {
    free_raw_cstring(row.display_name);
    free_raw_cstring(row.bio);
    free_raw_cstring(row.avatar_url);
    free_raw_cstring(row.public_message);
}

/// Staged DashPay contact-restore row: FFI struct with every pointer
/// field still null / 0 until sealed, plus the owned buffers that back
/// them. Mirrors the Swift `buildIdentityRestoreBuffer` contact block:
/// empty byte `Vec`s map back to `(null, 0)` (absent optionals), `None`
/// strings stay null, and `accepted_accounts` mints a `u32` buffer.
struct ContactRestoreStaged {
    /// FFI row with `encrypted_public_key` / `encrypted_account_label` /
    /// `auto_accept_proof` / `alias` / `note` / `contact_account_label` /
    /// `accepted_accounts` still null / 0 until sealed.
    row: ContactRequestFFI,
    encrypted_public_key: Vec<u8>,
    encrypted_account_label: Vec<u8>,
    auto_accept_proof: Vec<u8>,
    alias: Option<CString>,
    note: Option<CString>,
    contact_account_label: Option<CString>,
    accepted_accounts: Vec<u32>,
}

/// Staged identity-public-key row: FFI struct with a null `data` pointer
/// and null `contract_bounds_document_type` pointer, plus the owned
/// buffers that back them. `doc_type` is `Some` only for
/// `contract_bounds_kind == 2`.
struct IdentityKeyRestoreStaged {
    /// FFI key with `data` / `contract_bounds_document_type` still
    /// null / 0 until sealed.
    key: IdentityKeyRestoreFFI,
    data: Vec<u8>,
    doc_type: Option<CString>,
}

/// Mint the raw FFI pointers for a fully staged wallet list. Infallible:
/// runs only after every JNI read succeeded; every pointer minted here is
/// freed by [`tramp_load_wallet_list_free`].
fn seal_wallet_entries(staged: Vec<WalletRestoreStaged>) -> Vec<WalletRestoreEntryFFI> {
    staged
        .into_iter()
        .map(
            |WalletRestoreStaged {
                 mut entry,
                 specs,
                 identities,
                 platform_address_balances,
                 utxos,
                 core_address_pools,
                 tracked_asset_locks,
                 unresolved_asset_lock_tx_records,
                 unconfirmed_outgoing_tx_records,
                 unconfirmed_related_tx_records,
                 unconfirmed_input_coins,
                 provider_special_txs,
                 last_applied_chain_lock,
                 dashpay_backfill_covered,
             }| {
                // Flat POD array — no nested owned buffers, so the whole
                // `Vec<AddressBalanceEntryFFI>` mints in one shot and
                // `tramp_load_wallet_list_free` reclaims it with a single
                // `free_raw_slice`.
                (
                    entry.platform_address_balances,
                    entry.platform_address_balances_count,
                ) = vec_into_raw(platform_address_balances);

                let specs: Vec<AccountSpecFFI> = specs
                    .into_iter()
                    .map(|AccountSpecStaged { mut spec, xpub }| {
                        (spec.account_xpub_bytes, spec.account_xpub_bytes_len) = vec_into_raw(xpub);
                        spec
                    })
                    .collect();
                (entry.accounts, entry.accounts_count) = vec_into_raw(specs);

                // Unspent Core UTXOs — mint each row's script buffer,
                // then the array (CORE-06; freed row-by-row in
                // `tramp_load_wallet_list_free`, mirroring the account
                // xpub discipline).
                let utxos: Vec<UtxoRestoreEntryFFI> = utxos
                    .into_iter()
                    .map(|UtxoRestoreStaged { mut entry, script }| {
                        (entry.script_pubkey, entry.script_pubkey_len) = vec_into_raw(script);
                        entry
                    })
                    .collect();
                (entry.utxos, entry.utxos_count) = vec_into_raw(utxos);

                // Persisted Core address pools — mint each pool's nested
                // address-row array (each row's two required C-strings
                // first, via `CString::into_raw`), then the pool array
                // itself. Freed in the reverse nested order
                // (strings → inner array → outer array) in
                // `tramp_load_wallet_list_free`.
                let core_address_pools: Vec<AccountAddressPoolFFI> = core_address_pools
                    .into_iter()
                    .map(|CoreAddressPoolStaged { mut entry, rows }| {
                        let rows: Vec<CoreAddressEntryFFI> = rows
                            .into_iter()
                            .map(
                                |CoreAddressRowStaged {
                                     mut entry,
                                     address,
                                     path,
                                 }| {
                                    // Both strings are required (the loader
                                    // rejects null); `into_raw` hands
                                    // ownership to the FFI row, reclaimed
                                    // via `CString::from_raw` in the free
                                    // path.
                                    entry.address_base58 = address.into_raw() as *const c_char;
                                    entry.derivation_path = path.into_raw() as *const c_char;
                                    entry
                                },
                            )
                            .collect();
                        (entry.addresses_ptr, entry.addresses_count) = vec_into_raw(rows);
                        entry
                    })
                    .collect();
                (entry.core_address_pools, entry.core_address_pools_count) =
                    vec_into_raw(core_address_pools);

                // Tracked asset locks — mint each row's `transaction_bytes`
                // buffer (always non-empty) and its optional `proof_bytes`
                // buffer (empty proof → null / 0, an absent optional), then
                // the array. Freed row-by-row before the array in
                // `tramp_load_wallet_list_free`, mirroring the UTXO-script
                // discipline.
                let tracked_asset_locks: Vec<AssetLockEntryFFI> = tracked_asset_locks
                    .into_iter()
                    .map(
                        |TrackedAssetLockStaged {
                             mut entry,
                             tx,
                             proof,
                         }| {
                            (entry.transaction_bytes, entry.transaction_bytes_len) =
                                vec_into_raw(tx);
                            (entry.proof_bytes, entry.proof_bytes_len) = vec_into_raw(proof);
                            entry
                        },
                    )
                    .collect();
                (entry.tracked_asset_locks, entry.tracked_asset_locks_count) =
                    vec_into_raw(tracked_asset_locks);

                // Unresolved asset-lock funding-tx records — mint each row's
                // `tx_bytes` buffer (the FFI field is `*mut u8`, so cast the
                // `vec_into_raw` `*const u8` to `*mut u8`), then the array.
                let unresolved_asset_lock_tx_records: Vec<UnresolvedAssetLockTxRecordFFI> =
                    unresolved_asset_lock_tx_records
                        .into_iter()
                        .map(|UnresolvedTxRecordStaged { mut entry, tx }| {
                            let (tx_ptr, tx_len) = vec_into_raw(tx);
                            entry.tx_bytes = tx_ptr as *mut u8;
                            entry.tx_bytes_len = tx_len;
                            entry
                        })
                        .collect();
                (
                    entry.unresolved_asset_lock_tx_records,
                    entry.unresolved_asset_lock_tx_records_count,
                ) = vec_into_raw(unresolved_asset_lock_tx_records);

                (
                    entry.unconfirmed_outgoing_tx_records,
                    entry.unconfirmed_outgoing_tx_records_count,
                ) = seal_unconfirmed_tx_records(unconfirmed_outgoing_tx_records);
                (
                    entry.unconfirmed_related_tx_records,
                    entry.unconfirmed_related_tx_records_count,
                ) = seal_unconfirmed_tx_records(unconfirmed_related_tx_records);
                (
                    entry.unconfirmed_input_coins,
                    entry.unconfirmed_input_coins_count,
                ) = vec_into_raw(unconfirmed_input_coins);

                // Provider special transactions — mint each consensus-byte
                // buffer before the outer POD array. The matching free path
                // reclaims row buffers first, then the array.
                (entry.provider_special_txs, entry.provider_special_txs_count) =
                    seal_provider_special_txs(provider_special_txs);

                // Persisted last-applied chainlock — a single flat buffer
                // (empty → null / 0, no chainlock persisted).
                (
                    entry.last_applied_chain_lock_bytes,
                    entry.last_applied_chain_lock_bytes_len,
                ) = vec_into_raw(last_applied_chain_lock);

                // DashPay backfill cover set — flat POD array, one mint, one
                // `free_raw_slice` (see `tramp_load_wallet_list_free`).
                (
                    entry.dashpay_backfill_covered,
                    entry.dashpay_backfill_covered_count,
                ) = vec_into_raw(dashpay_backfill_covered);

                // Identities: mint each identity's nested key / contact /
                // ignored-sender arrays first, then the identity array
                // itself. Every pointer minted here is reclaimed by
                // `tramp_load_wallet_list_free`.
                let identities: Vec<IdentityRestoreEntryFFI> = identities
                    .into_iter()
                    .map(
                        |IdentityRestoreStaged {
                             mut entry,
                             dpns_names,
                             keys,
                             contacts,
                             ignored_senders,
                             payments,
                             contact_profiles,
                             dashpay_profile,
                         }| {
                            let dpns_names: Vec<*const c_char> = dpns_names
                                .into_iter()
                                .map(|label| label.into_raw() as *const c_char)
                                .collect();
                            (entry.dpns_names, entry.dpns_names_count) = vec_into_raw(dpns_names);

                            let keys: Vec<IdentityKeyRestoreFFI> = keys
                                .into_iter()
                                .map(
                                    |IdentityKeyRestoreStaged {
                                         mut key,
                                         data,
                                         doc_type,
                                     }| {
                                        (key.data, key.data_len) = vec_into_raw(data);
                                        // Only kind==2 carried a doc-type; `into_raw`
                                        // hands ownership to the FFI struct, reclaimed
                                        // via `CString::from_raw` in the free path.
                                        key.contract_bounds_document_type =
                                            opt_cstring_into_raw(doc_type);
                                        key
                                    },
                                )
                                .collect();
                            (entry.keys, entry.keys_count) = vec_into_raw(keys);

                            let contacts: Vec<ContactRequestFFI> = contacts
                                .into_iter()
                                .map(
                                    |ContactRestoreStaged {
                                         mut row,
                                         encrypted_public_key,
                                         encrypted_account_label,
                                         auto_accept_proof,
                                         alias,
                                         note,
                                         contact_account_label,
                                         accepted_accounts,
                                     }| {
                                        (row.encrypted_public_key, row.encrypted_public_key_len) =
                                            vec_into_raw(encrypted_public_key);
                                        (
                                            row.encrypted_account_label,
                                            row.encrypted_account_label_len,
                                        ) = vec_into_raw(encrypted_account_label);
                                        (row.auto_accept_proof, row.auto_accept_proof_len) =
                                            vec_into_raw(auto_accept_proof);
                                        row.alias = opt_cstring_into_raw(alias);
                                        row.note = opt_cstring_into_raw(note);
                                        row.contact_account_label =
                                            opt_cstring_into_raw(contact_account_label);
                                        (row.accepted_accounts, row.accepted_accounts_len) =
                                            vec_into_raw(accepted_accounts);
                                        row
                                    },
                                )
                                .collect();
                            (entry.contacts, entry.contacts_count) = vec_into_raw(contacts);
                            (entry.ignored_senders, entry.ignored_senders_count) =
                                vec_into_raw(ignored_senders);

                            let payments: Vec<PaymentRestoreEntryFFI> = payments
                                .into_iter()
                                .map(
                                    |PaymentRestoreStaged {
                                         mut row,
                                         txid,
                                         memo,
                                     }| {
                                        row.txid = txid.into_raw() as *const c_char;
                                        row.memo = opt_cstring_into_raw(memo);
                                        row
                                    },
                                )
                                .collect();
                            (entry.payments, entry.payments_count) = vec_into_raw(payments);

                            let contact_profiles: Vec<ContactProfileRestoreEntryFFI> =
                                contact_profiles
                                    .into_iter()
                                    .map(ContactProfileRestoreStaged::seal)
                                    .collect();
                            (entry.contact_profiles, entry.contact_profiles_count) =
                                vec_into_raw(contact_profiles);
                            entry.dashpay_profile = dashpay_profile
                                .map_or(ptr::null(), |profile| {
                                    Box::into_raw(Box::new(profile.seal())).cast_const()
                                });
                            entry
                        },
                    )
                    .collect();
                (entry.identities, entry.identities_count) = vec_into_raw(identities);

                entry
            },
        )
        .collect()
}

unsafe extern "C" fn tramp_load_wallet_list(
    context: *mut c_void,
    out_entries: *mut *const WalletRestoreEntryFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let holders = env
            .call_method(
                bridge,
                "onLoadWalletList",
                "()[Lorg/dashfoundation/dashsdk/ffi/WalletRestoreData;",
                &[],
            )?
            .l()?;
        let arr: jni::objects::JObjectArray = holders.into();
        let len = env.get_array_length(&arr)? as usize;
        let mut out: Vec<WalletRestoreStaged> = Vec::with_capacity(len);
        for i in 0..len {
            let entry = env.with_local_frame(
                64,
                |env| -> Result<WalletRestoreStaged, jni::errors::Error> {
                    let h = env.get_object_array_element(&arr, i as i32)?;
                    build_wallet_restore_entry(env, &h)
                },
            )?;
            out.push(entry);
        }
        Ok(out)
    });

    match built {
        Some(staged) => {
            let entries = seal_wallet_entries(staged);
            let count = entries.len();
            let boxed = entries.into_boxed_slice();
            let ptr = Box::into_raw(boxed) as *const WalletRestoreEntryFFI;
            *out_entries = ptr;
            *out_count = count;
            0
        }
        None => {
            *out_entries = ptr::null();
            *out_count = 0;
            ERR_JNI
        }
    }
}

/// Rebuild one wallet row from a Kotlin `WalletRestoreData` into a
/// [`WalletRestoreStaged`] (owned buffers only; raw pointers are minted by
/// [`seal_wallet_entries`] and freed in [`tramp_load_wallet_list_free`]).
/// `identities`, `platform_address_balances` (re-seeds the provider
/// balance map + ADDR-09 height pins on cold start; see
/// [`build_platform_address_balances`]), `utxos` (re-seeds the funds
/// accounts' UTXO maps + Core balance; CORE-06, see
/// [`build_utxo_restore_entries`]), `core_address_pools` (re-seeds each
/// funds account's `AddressPool` so out-of-window restored addresses keep
/// their derivation-path mapping — the core-to-core-signing fix; see
/// [`build_core_address_pools`]), `tracked_asset_locks` (re-seeds the
/// `unused_asset_locks` map so an interrupted registration / top-up resumes
/// from its persisted status; see [`build_tracked_asset_locks`]),
/// `unresolved_asset_lock_tx_records` (re-seeds the in-memory transactions
/// map so a still-`Broadcast` lock's chain-locked block can cascade-promote;
/// see [`build_unresolved_asset_lock_tx_records`]),
/// `unconfirmed_outgoing_tx_records` (the sends the load applies and
/// broadcasts again), `unconfirmed_related_tx_records` and
/// `unconfirmed_input_coins` (what the load reads to leave out a send that can
/// never confirm; see [`build_unconfirmed_tx_records`]), and
/// `last_applied_chain_lock_bytes` (stamps the persisted chainlock onto the
/// restored metadata so the asset-lock-resume CL-from-metadata fallback can
/// fire at launch) ARE ALL rehydrated.
fn build_wallet_restore_entry(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<WalletRestoreStaged, jni::errors::Error> {
    let wallet_id = read_id32_field(env, holder, "walletId")?;
    let network_ord = env.get_field(holder, "network", "I")?.i()?;
    let platform_sync_height = env.get_field(holder, "platformSyncHeight", "J")?.j()? as u64;
    let platform_sync_timestamp = env.get_field(holder, "platformSyncTimestamp", "J")?.j()? as u64;
    let platform_last_known = env
        .get_field(holder, "platformLastKnownRecentBlock", "J")?
        .j()? as u64;
    let birth_height = env.get_field(holder, "birthHeight", "I")?.i()? as u32;
    let synced_height = env.get_field(holder, "syncedHeight", "I")?.i()? as u32;
    let last_processed_height = env.get_field(holder, "lastProcessedHeight", "I")?.i()? as u32;
    let last_synced = env.get_field(holder, "lastSynced", "J")?.j()? as u64;

    // accounts.
    let specs_obj = env
        .get_field(
            holder,
            "accountSpecs",
            "[Lorg/dashfoundation/dashsdk/ffi/AccountSpecData;",
        )?
        .l()?;
    let specs_arr: jni::objects::JObjectArray = specs_obj.into();
    let specs_len = env.get_array_length(&specs_arr)? as usize;
    let mut specs: Vec<AccountSpecStaged> = Vec::with_capacity(specs_len);
    for i in 0..specs_len {
        let spec = env.with_local_frame(32, |env| {
            let s = env.get_object_array_element(&specs_arr, i as i32)?;
            build_account_spec(env, &s)
        })?;
        specs.push(spec);
    }

    // identities (each carrying its public keys).
    let ids_obj = env
        .get_field(
            holder,
            "identities",
            "[Lorg/dashfoundation/dashsdk/ffi/IdentityRestoreData;",
        )?
        .l()?;
    let ids_arr: jni::objects::JObjectArray = ids_obj.into();
    let ids_len = env.get_array_length(&ids_arr)? as usize;
    let mut identities: Vec<IdentityRestoreStaged> = Vec::with_capacity(ids_len);
    for i in 0..ids_len {
        let id = env.with_local_frame(64, |env| {
            let h = env.get_object_array_element(&ids_arr, i as i32)?;
            build_identity_restore(env, &h)
        })?;
        identities.push(id);
    }

    // Cached platform-address balances (re-seed the provider balance map
    // + ADDR-09 `as_of_height` pins on cold start; see SH-06). Staged as
    // owned POD; the raw pointer is minted at seal.
    let platform_address_balances = build_platform_address_balances(env, holder)?;

    // Unspent Core UTXOs (re-seed the funds accounts' UTXO maps + the
    // Core balance on cold start; see CORE-06). Each row's script buffer
    // stays owned until seal.
    let utxos = build_utxo_restore_entries(env, holder)?;

    // Persisted Core address pools (re-seed each funds account's
    // `AddressPool` so out-of-window restored addresses keep their
    // derivation-path mapping; without it a restored UTXO on such an
    // address can't be signed after a cold restart). Each row's two
    // required C-strings stay owned until seal.
    let core_address_pools = build_core_address_pools(env, holder)?;

    // Tracked asset locks (re-seed the `unused_asset_locks` map so an
    // identity registration / top-up funding flow killed mid-flight resumes
    // from its latest persisted status; see the drop-Consumed filter in the
    // platform-wallet `build_unused_asset_locks`). Each row's transaction /
    // proof buffers stay owned until seal.
    let tracked_asset_locks = build_tracked_asset_locks(env, holder)?;

    // Unresolved asset-lock funding-tx records (re-seed the in-memory
    // transactions map so the next chain-lock event can cascade-promote a
    // still-`Broadcast` lock whose block was already chain-locked). Each
    // row's tx buffer stays owned until seal.
    let unresolved_asset_lock_tx_records = build_unresolved_asset_lock_tx_records(env, holder)?;

    let unconfirmed_outgoing_tx_records =
        build_unconfirmed_tx_records(env, holder, "unconfirmedOutgoingTxRecords")?;
    let unconfirmed_related_tx_records =
        build_unconfirmed_tx_records(env, holder, "unconfirmedRelatedTxRecords")?;
    let unconfirmed_input_coins = build_unconfirmed_input_coins(env, holder)?;

    // Provider special transactions (ProRegTx / ProUpServTx / ProUpRegTx /
    // ProUpRevTx). Consensus decoding and malformed-row skipping remain in
    // platform-wallet; JNI only preserves the byte/context envelope.
    let provider_special_txs = build_provider_special_txs(env, holder)?;

    // Persisted last-applied chainlock (bincode `ChainLock`) — stamped onto
    // the restored metadata so the asset-lock-resume CL-from-metadata
    // fallback can fire at launch. Empty → null / 0 at seal.
    let last_applied_chain_lock = read_bytes_field_vec(env, holder, "lastAppliedChainLockBytes")?;

    // Persisted DashPay backfill record (dashpay/platform#4302) — the
    // durable half of the coreHeight rescan guard. A blob that is not a
    // whole number of entries is read as NO record rather than a shorter
    // cover set: a contact missing from the set costs one redundant rewind,
    // a contact wrongly present is never backfilled again.
    let (
        has_dashpay_backfill,
        dashpay_backfill_floor,
        dashpay_backfill_rewound_from,
        dashpay_backfill_covered,
    ) = build_dashpay_backfill_restore(env, holder)?;

    let entry = WalletRestoreEntryFFI {
        wallet_id,
        network: net_from_ord(network_ord),
        accounts: ptr::null(),
        accounts_count: 0,
        platform_address_balances: ptr::null(),
        platform_address_balances_count: 0,
        platform_sync_height,
        platform_sync_timestamp,
        platform_last_known_recent_block: platform_last_known,
        identities: ptr::null(),
        identities_count: 0,
        birth_height,
        synced_height,
        last_processed_height,
        last_synced,
        utxos: ptr::null(),
        utxos_count: 0,
        tracked_asset_locks: ptr::null(),
        tracked_asset_locks_count: 0,
        unresolved_asset_lock_tx_records: ptr::null(),
        unresolved_asset_lock_tx_records_count: 0,
        unconfirmed_outgoing_tx_records: ptr::null(),
        unconfirmed_outgoing_tx_records_count: 0,
        unconfirmed_related_tx_records: ptr::null(),
        unconfirmed_related_tx_records_count: 0,
        unconfirmed_input_coins: ptr::null(),
        unconfirmed_input_coins_count: 0,
        core_address_pools: ptr::null(),
        core_address_pools_count: 0,
        last_applied_chain_lock_bytes: ptr::null(),
        last_applied_chain_lock_bytes_len: 0,
        provider_special_txs: ptr::null(),
        provider_special_txs_count: 0,
        has_dashpay_backfill,
        dashpay_backfill_floor,
        dashpay_backfill_rewound_from,
        dashpay_backfill_covered: ptr::null(),
        dashpay_backfill_covered_count: 0,
    };
    Ok(WalletRestoreStaged {
        entry,
        specs,
        identities,
        platform_address_balances,
        utxos,
        core_address_pools,
        tracked_asset_locks,
        unresolved_asset_lock_tx_records,
        unconfirmed_outgoing_tx_records,
        unconfirmed_related_tx_records,
        unconfirmed_input_coins,
        provider_special_txs,
        last_applied_chain_lock,
        dashpay_backfill_covered,
    })
}

/// Read the Kotlin `WalletRestoreData.dashPayBackfill*` fields: the presence
/// flag, the two scalars, and the cover set unpacked from its flat
/// `72·N`-byte blob (see [`DASHPAY_BACKFILL_COVERED_ENTRY_LEN`]) into staged
/// [`DashPayBackfillCoveredContactFFI`] rows. A blob whose length is not a
/// whole number of entries yields `(false, 0, 0, [])` — no record — and a
/// `warn`, never a partial cover set.
fn build_dashpay_backfill_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<(bool, u32, u32, Vec<DashPayBackfillCoveredContactFFI>), jni::errors::Error> {
    let present = env.get_field(holder, "hasDashPayBackfill", "Z")?.z()?;
    if !present {
        return Ok((false, 0, 0, Vec::new()));
    }
    let floor = env.get_field(holder, "dashPayBackfillFloor", "I")?.i()?;
    let rewound_from = env
        .get_field(holder, "dashPayBackfillRewoundFrom", "I")?
        .i()?;
    let blob = read_bytes_field_vec(env, holder, "dashPayBackfillCovered")?;
    if floor < 0
        || rewound_from < 0
        || !blob
            .len()
            .is_multiple_of(DASHPAY_BACKFILL_COVERED_ENTRY_LEN)
    {
        log::warn!(
            "load: malformed DashPay backfill record on the wallet row (floor={floor}, \
             rewound_from={rewound_from}, blob_len={}); reading as no record",
            blob.len()
        );
        return Ok((false, 0, 0, Vec::new()));
    }
    let (chunks, _) = blob.as_chunks::<DASHPAY_BACKFILL_COVERED_ENTRY_LEN>();
    let covered = chunks
        .iter()
        .map(|chunk| {
            let mut owner_identity_id = [0u8; 32];
            let mut contact_identity_id = [0u8; 32];
            let mut account_index = [0u8; 4];
            let mut height = [0u8; 4];
            owner_identity_id.copy_from_slice(&chunk[..32]);
            contact_identity_id.copy_from_slice(&chunk[32..64]);
            account_index.copy_from_slice(&chunk[64..68]);
            height.copy_from_slice(&chunk[68..72]);
            DashPayBackfillCoveredContactFFI {
                owner_identity_id,
                contact_identity_id,
                account_index: u32::from_le_bytes(account_index),
                covered_from: u32::from_le_bytes(height),
            }
        })
        .collect();
    Ok((true, floor as u32, rewound_from as u32, covered))
}

/// Read the Kotlin `WalletRestoreData.utxos` array into staged
/// [`UtxoRestoreStaged`] rows (CORE-06 restore path). Empty / null field
/// → empty vec (staged as `(null, 0)` at seal).
///
/// Each holder is a `UtxoRestoreData`. The leading account-tag block
/// mirrors `AccountSpecData` (identity ids via the optional-id32 read —
/// ordinary accounts persist them empty); `prevTxid` is a fixed 32-byte
/// read (the Kotlin builder pre-drops wrong-length rows for the same
/// abort-on-corrupt rationale as the SH-06 hash filter); `scriptPubKey`
/// stages as an owned byte `Vec` whose pointer is minted at seal. The
/// platform-wallet load side routes each row into the matching funds
/// account and recomputes balances (`update_balance`). Mirror of the
/// Swift `buildUtxoRestoreBuffer`.
fn build_utxo_restore_entries(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<UtxoRestoreStaged>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "utxos",
            "[Lorg/dashfoundation/dashsdk/ffi/UtxoRestoreData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<UtxoRestoreStaged> = Vec::with_capacity(len);
    for i in 0..len {
        let staged =
            env.with_local_frame(32, |env| -> Result<UtxoRestoreStaged, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;
                let type_tag = env.get_field(&h, "typeTag", "B")?.b()? as u8;
                let standard_tag = env.get_field(&h, "standardTag", "B")?.b()? as u8;
                let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                let registration_index = env.get_field(&h, "registrationIndex", "I")?.i()? as u32;
                let key_class = env.get_field(&h, "keyClass", "I")?.i()? as u32;
                let user_identity_id = read_optional_id32_field(env, &h, "userIdentityId")?;
                let friend_identity_id = read_optional_id32_field(env, &h, "friendIdentityId")?;
                let prev_txid = read_bytes_field_fixed::<32>(env, &h, "prevTxid")?;
                let vout = env.get_field(&h, "vout", "I")?.i()? as u32;
                let value_duffs = env.get_field(&h, "valueDuffs", "J")?.j()? as u64;
                let script = read_bytes_field_vec(env, &h, "scriptPubKey")?;
                let height = env.get_field(&h, "height", "I")?.i()? as u32;
                let is_coinbase = env.get_field(&h, "isCoinbase", "Z")?.z()?;
                let is_confirmed = env.get_field(&h, "isConfirmed", "Z")?.z()?;
                let is_instantlocked = env.get_field(&h, "isInstantLocked", "Z")?.z()?;
                let is_locked = env.get_field(&h, "isLocked", "Z")?.z()?;
                // Kotlin carries the store's unsigned columns as `Int`; a
                // negative value is a corrupt row, read as "no evidence".
                let parent_context =
                    u32::try_from(env.get_field(&h, "parentContext", "I")?.i()?).unwrap_or(0);
                let parent_block_height =
                    u32::try_from(env.get_field(&h, "parentBlockHeight", "I")?.i()?).unwrap_or(0);
                Ok(UtxoRestoreStaged {
                    entry: UtxoRestoreEntryFFI {
                        type_tag,
                        standard_tag,
                        account_index,
                        registration_index,
                        key_class,
                        user_identity_id,
                        friend_identity_id,
                        prev_txid,
                        vout,
                        value_duffs,
                        script_pubkey: ptr::null(),
                        script_pubkey_len: 0,
                        height,
                        is_coinbase,
                        is_confirmed,
                        is_instantlocked,
                        is_locked,
                        parent_context,
                        parent_block_height,
                    },
                    script,
                })
            })?;
        out.push(staged);
    }
    Ok(out)
}

/// Read the Kotlin `WalletRestoreData.coreAddressPools` array into staged
/// [`CoreAddressPoolStaged`] rows. Empty / null field → empty vec (staged
/// as `(null, 0)` at seal).
///
/// Each holder is a `CoreAddressPoolRestoreData`; its nested `account` is
/// read via the shared [`build_account_spec`] reader (the account xpub is
/// staged empty and minted null at seal — the platform-wallet loader
/// ignores the xpub on this path). Each `CoreAddressRestoreData` row reads
/// the 33-byte `publicKey` (zero-filled and `has_public_key = false` when
/// absent / not exactly 33 bytes, matching the Swift
/// `publicKey.count == 33` rule) plus the two REQUIRED strings
/// (`addressBase58` / `derivationPath`) into owned `CString`s — a null or
/// interior-NUL for either aborts the whole load, because the loader
/// (`address_info_from_ffi`) rejects a null and an address without its
/// derivation path is exactly the row that breaks core-to-core signing
/// after cold restart. Mirror of the Swift `buildCoreAddressPoolBuffer`.
fn build_core_address_pools(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<CoreAddressPoolStaged>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "coreAddressPools",
            "[Lorg/dashfoundation/dashsdk/ffi/CoreAddressPoolRestoreData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<CoreAddressPoolStaged> = Vec::with_capacity(len);
    for i in 0..len {
        let staged = env.with_local_frame(
            32,
            |env| -> Result<CoreAddressPoolStaged, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;

                // The account tuple — reuse the shared spec reader. The
                // staged xpub is discarded (the pool's `account` carries a
                // null xpub; the loader ignores it), so only the spec is
                // kept.
                let account_obj = env
                    .get_field(
                        &h,
                        "account",
                        "Lorg/dashfoundation/dashsdk/ffi/AccountSpecData;",
                    )?
                    .l()?;
                let AccountSpecStaged { mut spec, xpub: _ } =
                    build_account_spec(env, &account_obj)?;
                // Kept explicit for the reader: the pool never carries an
                // xpub, so it stays null / 0 (already the value
                // `build_account_spec` leaves it at pre-seal).
                spec.account_xpub_bytes = ptr::null();
                spec.account_xpub_bytes_len = 0;

                let pool_type_tag = env.get_field(&h, "poolTypeTag", "B")?.b()? as u8;

                let rows_obj = env
                    .get_field(
                        &h,
                        "addresses",
                        "[Lorg/dashfoundation/dashsdk/ffi/CoreAddressRestoreData;",
                    )?
                    .l()?;
                let rows_arr: jni::objects::JObjectArray = rows_obj.into();
                let rows_len = env.get_array_length(&rows_arr)? as usize;
                let mut rows: Vec<CoreAddressRowStaged> = Vec::with_capacity(rows_len);
                for j in 0..rows_len {
                    let row = env.with_local_frame(
                        16,
                        |env| -> Result<CoreAddressRowStaged, jni::errors::Error> {
                            let r = env.get_object_array_element(&rows_arr, j as i32)?;
                            let pk_bytes = read_bytes_field_vec(env, &r, "publicKey")?;
                            // Typed key (#4127): the stored blob length is
                            // self-describing — 33 ECDSA / 48 BLS / 32
                            // EdDSA; anything else is treated as "no key"
                            // (matching the FFI decode contract that a
                            // (len, tag) mismatch means no key).
                            let mut public_key = [0u8; 48];
                            let (public_key_len, key_type_tag): (u8, u8) = match pk_bytes.len() {
                                33 => (33, 0), // ECDSA
                                48 => (48, 1), // BLS
                                32 => (32, 2), // EdDSA
                                _ => (0, 0),
                            };
                            if public_key_len > 0 {
                                public_key[..pk_bytes.len()].copy_from_slice(&pk_bytes);
                            }
                            let address_index = env.get_field(&r, "addressIndex", "I")?.i()? as u32;
                            let is_used = env.get_field(&r, "isUsed", "Z")?.z()?;
                            // Both required — a null / interior-NUL aborts
                            // the load (the loader rejects a null and a row
                            // missing its path is the signing-break case).
                            let address = read_req_cstring_field(env, &r, "addressBase58")?;
                            let path = read_req_cstring_field(env, &r, "derivationPath")?;
                            Ok(CoreAddressRowStaged {
                                entry: CoreAddressEntryFFI {
                                    public_key,
                                    public_key_len,
                                    key_type_tag,
                                    pool_type_tag,
                                    address_index,
                                    is_used,
                                    address_base58: ptr::null(),
                                    derivation_path: ptr::null(),
                                },
                                address,
                                path,
                            })
                        },
                    )?;
                    rows.push(row);
                }

                Ok(CoreAddressPoolStaged {
                    entry: AccountAddressPoolFFI {
                        account: spec,
                        pool_type_tag,
                        addresses_ptr: ptr::null(),
                        addresses_count: 0,
                    },
                    rows,
                })
            },
        )?;
        out.push(staged);
    }
    Ok(out)
}

/// Read the Kotlin `WalletRestoreData.trackedAssetLocks` array into staged
/// [`TrackedAssetLockStaged`] rows. Empty / null field → empty vec (staged
/// as `(null, 0)` at seal).
///
/// Each holder is a `TrackedAssetLockRestoreData`. `outPoint` is a fixed
/// 36-byte read (the Kotlin builder pre-drops malformed outpoints, so a
/// wrong-length value here is a corrupt row and aborts the load, the same
/// abort-on-corrupt rationale as the UTXO `prevTxid`). `transactionBytes`
/// and `proofBytes` stage as owned byte `Vec`s whose pointers are minted at
/// seal (an empty `proofBytes` → null / 0, an absent optional; the Kotlin
/// builder already dropped empty-tx rows). `fundingType` / `status` are read
/// as `B` → `u8`. The platform-wallet load side (`build_unused_asset_locks`)
/// is the sole status filter — it skips `Consumed` rows itself — so this
/// reader carries every row through. Mirror of the Swift
/// `buildAssetLockRestoreBuffer`.
fn build_tracked_asset_locks(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<TrackedAssetLockStaged>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "trackedAssetLocks",
            "[Lorg/dashfoundation/dashsdk/ffi/TrackedAssetLockRestoreData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<TrackedAssetLockStaged> = Vec::with_capacity(len);
    for i in 0..len {
        let staged = env.with_local_frame(
            32,
            |env| -> Result<TrackedAssetLockStaged, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;
                let out_point = read_bytes_field_fixed::<36>(env, &h, "outPoint")?;
                let tx = read_bytes_field_vec(env, &h, "transactionBytes")?;
                let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                let funding_type = env.get_field(&h, "fundingType", "B")?.b()? as u8;
                let identity_index = env.get_field(&h, "identityIndex", "I")?.i()? as u32;
                let amount_duffs = env.get_field(&h, "amountDuffs", "J")?.j()? as u64;
                let status = env.get_field(&h, "status", "B")?.b()? as u8;
                let proof = read_bytes_field_vec(env, &h, "proofBytes")?;
                Ok(TrackedAssetLockStaged {
                    entry: AssetLockEntryFFI {
                        out_point,
                        transaction_bytes: ptr::null(),
                        transaction_bytes_len: 0,
                        account_index,
                        funding_type,
                        identity_index,
                        amount_duffs,
                        status,
                        proof_bytes: ptr::null(),
                        proof_bytes_len: 0,
                    },
                    tx,
                    proof,
                })
            },
        )?;
        out.push(staged);
    }
    Ok(out)
}

/// Read the Kotlin `WalletRestoreData.unresolvedAssetLockTxRecords` array
/// into staged [`UnresolvedTxRecordStaged`] rows. Empty / null field →
/// empty vec (staged as `(null, 0)` at seal).
///
/// Each holder is an `UnresolvedAssetLockTxRecordData`. `txBytes` stages as
/// an owned byte `Vec` whose pointer is minted at seal (the FFI field is
/// `*mut u8`, cast at seal). `blockHash` is a fixed 32-byte read that
/// tolerates an empty value (`ByteArray(0)` → zero-fill), matching the
/// Swift `hash.count == 32` guard. Mirror of the Swift
/// `buildUnresolvedAssetLockTxRecordBuffer`.
fn build_unresolved_asset_lock_tx_records(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<UnresolvedTxRecordStaged>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "unresolvedAssetLockTxRecords",
            "[Lorg/dashfoundation/dashsdk/ffi/UnresolvedAssetLockTxRecordData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<UnresolvedTxRecordStaged> = Vec::with_capacity(len);
    for i in 0..len {
        let staged = env.with_local_frame(
            32,
            |env| -> Result<UnresolvedTxRecordStaged, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;
                let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                let tx = read_bytes_field_vec(env, &h, "txBytes")?;
                let context_raw = env.get_field(&h, "contextRaw", "I")?.i()? as u32;
                let block_height = env.get_field(&h, "blockHeight", "I")?.i()? as u32;
                // Tolerant fixed read: an empty `blockHash` (Mempool /
                // InstantSend rows carry none) zero-fills, matching the
                // Swift `hash.count == 32` guard; any other non-32 length
                // still aborts the load.
                let block_hash = read_bytes_field_fixed_or_empty::<32>(env, &h, "blockHash")?;
                let block_timestamp = env.get_field(&h, "blockTimestamp", "J")?.j()? as u64;
                let first_seen = env.get_field(&h, "firstSeen", "J")?.j()? as u64;
                Ok(UnresolvedTxRecordStaged {
                    entry: UnresolvedAssetLockTxRecordFFI {
                        account_index,
                        tx_bytes: ptr::null_mut(),
                        tx_bytes_len: 0,
                        context_raw,
                        block_height,
                        block_hash,
                        block_timestamp,
                        first_seen,
                    },
                    tx,
                })
            },
        )?;
        out.push(staged);
    }
    Ok(out)
}

/// Read `field` of the Kotlin `WalletRestoreData`, one of its two arrays of
/// unconfirmed transactions, into owned staging. The bytes are not decoded
/// here: `platform-wallet-ffi` drops a record that does not hash to its txid,
/// leaves out a send that can never confirm and puts a send before those that
/// spend its change.
fn build_unconfirmed_tx_records(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Vec<UnconfirmedTxRecordStaged>, jni::errors::Error> {
    build_rows(
        env,
        holder,
        field,
        "[Lorg/dashfoundation/dashsdk/ffi/UnconfirmedOutgoingTxRecordData;",
        build_unconfirmed_outgoing_tx_record,
    )
}

/// Read the Kotlin `WalletRestoreData.unconfirmedInputCoins` array.
fn build_unconfirmed_input_coins(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<UnconfirmedInputCoinFFI>, jni::errors::Error> {
    build_rows(
        env,
        holder,
        "unconfirmedInputCoins",
        "[Lorg/dashfoundation/dashsdk/ffi/UnconfirmedInputCoinData;",
        build_unconfirmed_input_coin,
    )
}

/// Read every object of `holder`'s array `field` with `read`, each in a local
/// frame of its own.
fn build_rows<T>(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
    descriptor: &str,
    read: fn(&mut JNIEnv, &JObject) -> Result<T, jni::errors::Error>,
) -> Result<Vec<T>, jni::errors::Error> {
    let arr: JObjectArray = env.get_field(holder, field, descriptor)?.l()?.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(env.with_local_frame(16, |env| {
            let row = env.get_object_array_element(&arr, i as i32)?;
            read(env, &row)
        })?);
    }
    Ok(out)
}

fn build_unconfirmed_outgoing_tx_record(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<UnconfirmedTxRecordStaged, jni::errors::Error> {
    let txid = read_id32_field(env, holder, "txid")?;
    let tx = read_bytes_field_vec(env, holder, "txBytes")?;
    let first_seen = env.get_field(holder, "firstSeen", "J")?.j()? as u64;
    Ok(UnconfirmedTxRecordStaged {
        entry: UnconfirmedOutgoingTxRecordFFI {
            txid,
            tx_bytes: ptr::null_mut(),
            tx_bytes_len: 0,
            first_seen,
        },
        tx,
    })
}

fn build_unconfirmed_input_coin(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<UnconfirmedInputCoinFFI, jni::errors::Error> {
    Ok(UnconfirmedInputCoinFFI {
        outpoint: read_bytes_field_fixed::<36>(env, holder, "outpoint")?,
        spending_txid: read_bytes_field_fixed::<32>(env, holder, "spendingTxid")?,
        spender_context: env.get_field(holder, "spenderContext", "I")?.i()? as u32,
        spender_block_height: env.get_field(holder, "spenderBlockHeight", "I")?.i()? as u32,
    })
}

/// Mint the row buffers and the array of staged unconfirmed transactions.
/// [`free_unconfirmed_tx_records`] takes them back.
fn seal_unconfirmed_tx_records(
    staged: Vec<UnconfirmedTxRecordStaged>,
) -> (*const UnconfirmedOutgoingTxRecordFFI, usize) {
    let records: Vec<UnconfirmedOutgoingTxRecordFFI> = staged
        .into_iter()
        .map(|UnconfirmedTxRecordStaged { mut entry, tx }| {
            let (tx_ptr, tx_len) = vec_into_raw(tx);
            entry.tx_bytes = tx_ptr as *mut u8;
            entry.tx_bytes_len = tx_len;
            entry
        })
        .collect();
    vec_into_raw(records)
}

/// # Safety
/// `records` and `count` must come from [`seal_unconfirmed_tx_records`] and be
/// freed once.
unsafe fn free_unconfirmed_tx_records(
    records: *const UnconfirmedOutgoingTxRecordFFI,
    count: usize,
) {
    free_boxed_slice(records, count, |record| {
        free_raw_bytes(record.tx_bytes, record.tx_bytes_len)
    });
}

/// Read Kotlin provider-special restore rows into owned staging. The
/// transaction bytes are not decoded here: the shared restore path remains
/// the consensus authority and deliberately diagnoses/skips malformed rows.
fn build_provider_special_txs(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<ProviderSpecialTxStaged>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "providerSpecialTxs",
            "[Lorg/dashfoundation/dashsdk/ffi/ProviderSpecialTxRestoreData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let staged = env.with_local_frame(
            24,
            |env| -> Result<ProviderSpecialTxStaged, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;
                let tx = read_bytes_field_vec(env, &h, "txBytes")?;
                let context_raw = env.get_field(&h, "contextRaw", "I")?.i()? as u32;
                let block_height = env.get_field(&h, "blockHeight", "I")?.i()? as u32;
                let block_hash = read_bytes_field_fixed_or_empty::<32>(env, &h, "blockHash")?;
                let block_timestamp = env.get_field(&h, "blockTimestamp", "J")?.j()? as u64;
                let block_position = env.get_field(&h, "blockPosition", "I")?.i()? as u32;
                let has_block_position = env.get_field(&h, "hasBlockPosition", "Z")?.z()?;
                let first_seen = env.get_field(&h, "firstSeen", "J")?.j()? as u64;
                Ok(ProviderSpecialTxStaged {
                    entry: ProviderSpecialTxRestoreEntryFFI {
                        tx_bytes: ptr::null_mut(),
                        tx_bytes_len: 0,
                        context_raw,
                        block_height,
                        block_hash,
                        block_timestamp,
                        block_position,
                        has_block_position,
                        first_seen,
                    },
                    tx,
                })
            },
        )?;
        out.push(staged);
    }
    Ok(out)
}

/// Read the Kotlin `WalletRestoreData.platformAddressBalances` array into
/// an owned `Vec<AddressBalanceEntryFFI>` (the `#4019` layout carrying
/// `as_of_height`). Empty / null field → empty vec (staged as `(null, 0)`
/// at seal).
///
/// Each holder is a `PlatformAddressBalanceRestoreData`; the 20-byte
/// `addressHash` is read fixed-length (a wrong length aborts the whole
/// load — the same altered-key rationale as the id fields, and the reason
/// the Kotlin builder pre-drops non-20-byte hashes). `asOfHeight` is the
/// persisted `lastSeenHeight` height pin and MUST round-trip unchanged, or
/// the ADDR-09 double-count gate re-opens (SH-06). Mirror of the Swift
/// `loadCachedBalances` → `AddressBalanceEntryFFI` buffer path.
fn build_platform_address_balances(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<Vec<AddressBalanceEntryFFI>, jni::errors::Error> {
    let arr_obj = env
        .get_field(
            holder,
            "platformAddressBalances",
            "[Lorg/dashfoundation/dashsdk/ffi/PlatformAddressBalanceRestoreData;",
        )?
        .l()?;
    if arr_obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = arr_obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<AddressBalanceEntryFFI> = Vec::with_capacity(len);
    for i in 0..len {
        let e = env.with_local_frame(
            16,
            |env| -> Result<AddressBalanceEntryFFI, jni::errors::Error> {
                let h = env.get_object_array_element(&arr, i as i32)?;
                let address_type = env.get_field(&h, "addressType", "B")?.b()? as u8;
                let hash = read_bytes_field_fixed::<20>(env, &h, "addressHash")?;
                let balance = env.get_field(&h, "balance", "J")?.j()? as u64;
                let nonce = env.get_field(&h, "nonce", "I")?.i()? as u32;
                let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                let address_index = env.get_field(&h, "addressIndex", "I")?.i()? as u32;
                let as_of_height = env.get_field(&h, "asOfHeight", "J")?.j()? as u64;
                Ok(AddressBalanceEntryFFI {
                    address: PlatformAddressFFI { address_type, hash },
                    balance,
                    nonce,
                    account_index,
                    address_index,
                    as_of_height,
                })
            },
        )?;
        out.push(e);
    }
    Ok(out)
}

/// Rebuild one identity-restore row from a Kotlin `IdentityRestoreData`
/// into an [`IdentityRestoreStaged`]. Public-key `data` buffers and the
/// contract-bounds doc-type C-string stay owned here (empty vec / `None`
/// respectively when absent); the raw buffers the wallet-list free
/// trampoline frees are minted by [`seal_wallet_entries`] only once the
/// whole load succeeded. The contested DPNS array is left null / 0.
fn build_identity_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<IdentityRestoreStaged, jni::errors::Error> {
    let identity_id = read_id32_field(env, holder, "identityId")?;
    let balance = env.get_field(holder, "balance", "J")?.j()? as u64;
    let revision = env.get_field(holder, "revision", "J")?.j()? as u64;
    let identity_index = env.get_field(holder, "identityIndex", "I")?.i()? as u32;
    let status = env.get_field(holder, "status", "B")?.b()? as u8;
    let dpns_names = read_cstring_array_field(env, holder, "dpnsNames")?;

    let keys_obj = env
        .get_field(
            holder,
            "keys",
            "[Lorg/dashfoundation/dashsdk/ffi/IdentityKeyRestoreData;",
        )?
        .l()?;
    let keys_arr: jni::objects::JObjectArray = keys_obj.into();
    let keys_len = env.get_array_length(&keys_arr)? as usize;
    let mut keys: Vec<IdentityKeyRestoreStaged> = Vec::with_capacity(keys_len);
    for i in 0..keys_len {
        let k = env.with_local_frame(32, |env| {
            let h = env.get_object_array_element(&keys_arr, i as i32)?;
            build_identity_key_restore(env, &h)
        })?;
        keys.push(k);
    }

    // DashPay contact rows — pending + established requests (with their
    // contactInfo metadata), assembled from the Room
    // `DashpayContactRequestEntity` rows Kotlin-side. Mirror of the
    // Swift `buildIdentityRestoreBuffer` contact block.
    let contacts_obj = env
        .get_field(
            holder,
            "contacts",
            "[Lorg/dashfoundation/dashsdk/ffi/ContactRequestRestoreData;",
        )?
        .l()?;
    let contacts_arr: jni::objects::JObjectArray = contacts_obj.into();
    let contacts_len = env.get_array_length(&contacts_arr)? as usize;
    let mut contacts: Vec<ContactRestoreStaged> = Vec::with_capacity(contacts_len);
    for i in 0..contacts_len {
        let c = env.with_local_frame(48, |env| {
            let h = env.get_object_array_element(&contacts_arr, i as i32)?;
            build_contact_restore(env, &h)
        })?;
        contacts.push(c);
    }

    // DashPay ignored senders (per-sender mute, local-only) — restores
    // the `ignored_senders` set so a previously-ignored sender doesn't
    // resurface after a relaunch when their still-on-platform immutable
    // contactRequest documents re-ingest on the next sweep.
    let ignored_senders = read_id32_array_field(env, holder, "ignoredSenders")?;

    // DashPay payment history — restores the `dashpay_payments` map so
    // *Sent* entries (with their user-entered memos) survive relaunch;
    // the reconcile sweep can only re-derive *Received* entries. Mirror
    // of the Swift `buildIdentityRestoreBuffer` payments block.
    let payments_obj = env
        .get_field(
            holder,
            "payments",
            "[Lorg/dashfoundation/dashsdk/ffi/PaymentRestoreData;",
        )?
        .l()?;
    let payments_arr: jni::objects::JObjectArray = payments_obj.into();
    let payments_len = env.get_array_length(&payments_arr)? as usize;
    let mut payments: Vec<PaymentRestoreStaged> = Vec::with_capacity(payments_len);
    for i in 0..payments_len {
        let p = env.with_local_frame(16, |env| {
            let h = env.get_object_array_element(&payments_arr, i as i32)?;
            build_payment_restore(env, &h)
        })?;
        payments.push(p);
    }

    // Cached contact profiles — restores the `contact_profiles` map so
    // the contacts/requests UI shows names + avatars immediately after
    // relaunch instead of raw identity ids until the next profile sweep.
    // Only present profiles are persisted, so every row rehydrates as a
    // present cache entry.
    let profiles_obj = env
        .get_field(
            holder,
            "contactProfiles",
            "[Lorg/dashfoundation/dashsdk/ffi/ContactProfileRestoreData;",
        )?
        .l()?;
    let profiles_arr: jni::objects::JObjectArray = profiles_obj.into();
    let profiles_len = env.get_array_length(&profiles_arr)? as usize;
    let mut contact_profiles: Vec<ContactProfileRestoreStaged> = Vec::with_capacity(profiles_len);
    for i in 0..profiles_len {
        let cp = env.with_local_frame(16, |env| {
            let h = env.get_object_array_element(&profiles_arr, i as i32)?;
            build_contact_profile_restore(env, &h)
        })?;
        contact_profiles.push(cp);
    }

    // The profile the identity publishes itself, so that the wallet knows it
    // before the first DashPay sync. Null when Room holds none.
    let own_profile = env
        .get_field(
            holder,
            "dashpayProfile",
            "Lorg/dashfoundation/dashsdk/ffi/ContactProfileRestoreData;",
        )?
        .l()?;
    let dashpay_profile = if own_profile.is_null() {
        None
    } else {
        Some(env.with_local_frame(16, |env| build_contact_profile_restore(env, &own_profile))?)
    };

    let entry = IdentityRestoreEntryFFI {
        identity_id,
        balance,
        revision,
        identity_index,
        status,
        dpns_names: ptr::null(),
        dpns_names_count: 0,
        contested_dpns_names: ptr::null(),
        contested_dpns_names_count: 0,
        keys: ptr::null(),
        keys_count: 0,
        contacts: ptr::null(),
        contacts_count: 0,
        payments: ptr::null(),
        payments_count: 0,
        ignored_senders: ptr::null(),
        ignored_senders_count: 0,
        contact_profiles: ptr::null(),
        contact_profiles_count: 0,
        dashpay_profile: ptr::null(),
    };
    Ok(IdentityRestoreStaged {
        entry,
        dpns_names,
        keys,
        contacts,
        ignored_senders,
        payments,
        contact_profiles,
        dashpay_profile,
    })
}

/// Rebuild one DashPay payment-history row from a Kotlin
/// `PaymentRestoreData` into a [`PaymentRestoreStaged`]. The txid / memo
/// strings stay owned here; [`seal_wallet_entries`] mints the raw
/// pointers only once the whole load succeeded and
/// [`tramp_load_wallet_list_free`] reclaims them.
fn build_payment_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<PaymentRestoreStaged, jni::errors::Error> {
    // txid is non-null on the Kotlin class and pre-filtered non-empty by
    // the load path (the restore fold inserts whatever key it is given —
    // an empty txid would land as an "" map key, not be skipped). An
    // interior NUL (impossible for a hex txid) degrades to an empty
    // string here rather than aborting the whole load.
    let txid = read_opt_cstring_field(env, holder, "txid")?
        .unwrap_or_else(|| CString::new("").expect("empty CString"));
    let counterparty_id = read_id32_field(env, holder, "counterpartyId")?;
    let amount_duffs = env.get_field(holder, "amountDuffs", "J")?.j()? as u64;
    let direction_raw = env.get_field(holder, "directionRaw", "B")?.b()? as u8;
    let status_raw = env.get_field(holder, "statusRaw", "B")?.b()? as u8;
    let memo = read_opt_cstring_field(env, holder, "memo")?;
    Ok(PaymentRestoreStaged {
        row: PaymentRestoreEntryFFI {
            txid: ptr::null(),
            counterparty_id,
            amount_duffs,
            direction_raw,
            status_raw,
            memo: ptr::null(),
        },
        txid,
        memo,
    })
}

/// Rebuild one cached contact-profile row from a Kotlin
/// `ContactProfileRestoreData` into a [`ContactProfileRestoreStaged`].
/// The four optional strings stay owned here; [`seal_wallet_entries`]
/// mints the raw pointers and [`tramp_load_wallet_list_free`] reclaims
/// them. The avatar hash / fingerprint presence flags derive from the
/// nullable Kotlin byte arrays (null ⇒ absent), mirroring the Swift
/// restore block's gating.
fn build_contact_profile_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<ContactProfileRestoreStaged, jni::errors::Error> {
    let contact_id = read_id32_field(env, holder, "contactId")?;
    let display_name = read_opt_cstring_field(env, holder, "displayName")?;
    let bio = read_opt_cstring_field(env, holder, "bio")?;
    let avatar_url = read_opt_cstring_field(env, holder, "avatarUrl")?;
    let public_message = read_opt_cstring_field(env, holder, "publicMessage")?;
    let checked_at_ms = env.get_field(holder, "checkedAtMs", "J")?.j()? as u64;

    let hash_vec = read_bytes_field_vec(env, holder, "avatarHash")?;
    let (avatar_hash, avatar_hash_present) = match <[u8; 32]>::try_from(hash_vec.as_slice()) {
        Ok(h) => (h, true),
        Err(_) => ([0u8; 32], false),
    };
    let fp_vec = read_bytes_field_vec(env, holder, "avatarFingerprint")?;
    let (avatar_fingerprint, avatar_fingerprint_present) =
        match <[u8; 8]>::try_from(fp_vec.as_slice()) {
            Ok(f) => (f, true),
            Err(_) => ([0u8; 8], false),
        };
    // A stored address of any other length restores as absent; the wallet
    // decides at restore whether the bytes it gets are an address
    // (`normalize_persisted_profile`).
    let (core_payment_address, core_payment_address_present) =
        fixed_bytes::<21>(&read_bytes_field_vec(env, holder, "corePaymentAddress")?);
    // The Platform address is 21 or 33 bytes by its type, so it rides at its
    // own length.
    let (platform_payment_address, platform_payment_address_len, platform_payment_address_present) =
        platform_address_buffer(Some(&read_bytes_field_vec(
            env,
            holder,
            "platformPaymentAddress",
        )?));
    let (shielded_address, shielded_address_present) =
        fixed_bytes::<43>(&read_bytes_field_vec(env, holder, "shieldedAddress")?);

    Ok(ContactProfileRestoreStaged {
        row: ContactProfileRestoreEntryFFI {
            contact_id,
            display_name: ptr::null(),
            bio: ptr::null(),
            avatar_url: ptr::null(),
            avatar_hash,
            avatar_hash_present,
            avatar_fingerprint,
            avatar_fingerprint_present,
            core_payment_address,
            core_payment_address_present,
            platform_payment_address,
            platform_payment_address_present,
            platform_payment_address_len,
            shielded_address,
            shielded_address_present,
            public_message: ptr::null(),
            checked_at_ms,
        },
        display_name,
        bio,
        avatar_url,
        public_message,
    })
}

/// Copy `bytes` into a fixed `N`-byte buffer with its presence flag; any
/// other length is absent with a zeroed buffer, the shape the restore FFI
/// struct carries.
fn fixed_bytes<const N: usize>(bytes: &[u8]) -> ([u8; N], bool) {
    match <[u8; N]>::try_from(bytes) {
        Ok(buffer) => (buffer, true),
        Err(_) => ([0; N], false),
    }
}

/// Rebuild one DashPay contact row from a Kotlin `ContactRequestRestoreData`
/// into a [`ContactRestoreStaged`]. Byte payloads and metadata strings stay
/// owned here (empty vec / `None` when absent); [`seal_wallet_entries`]
/// mints the raw buffers only once the whole load succeeded and
/// [`tramp_load_wallet_list_free`] reclaims them.
fn build_contact_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<ContactRestoreStaged, jni::errors::Error> {
    let owner_id = read_id32_field(env, holder, "ownerIdentityId")?;
    let contact_id = read_id32_field(env, holder, "contactIdentityId")?;
    let is_outgoing = env.get_field(holder, "isOutgoing", "Z")?.z()?;
    let sender_key_index = env.get_field(holder, "senderKeyIndex", "I")?.i()? as u32;
    let recipient_key_index = env.get_field(holder, "recipientKeyIndex", "I")?.i()? as u32;
    let account_reference = env.get_field(holder, "accountReference", "I")?.i()? as u32;
    let encrypted_public_key = read_bytes_field_vec(env, holder, "encryptedPublicKey")?;
    let encrypted_account_label = read_bytes_field_vec(env, holder, "encryptedAccountLabel")?;
    let auto_accept_proof = read_bytes_field_vec(env, holder, "autoAcceptProof")?;
    let core_height_created_at = env.get_field(holder, "coreHeightCreatedAt", "I")?.i()? as u32;
    let created_at = env.get_field(holder, "createdAtMillis", "J")?.j()? as u64;
    let payment_channel_broken = env.get_field(holder, "paymentChannelBroken", "Z")?.z()?;
    let alias = read_opt_cstring_field(env, holder, "alias")?;
    let note = read_opt_cstring_field(env, holder, "note")?;
    let is_hidden = env.get_field(holder, "isHidden", "Z")?.z()?;
    let contact_account_label = read_opt_cstring_field(env, holder, "contactAccountLabel")?;
    let accepted_accounts = read_u32_array_field(env, holder, "acceptedAccounts")?;
    let has_external_account_reference = env
        .get_field(holder, "hasExternalAccountReference", "Z")?
        .z()?;
    let external_account_reference = if has_external_account_reference {
        env.get_field(holder, "externalAccountReference", "I")?
            .i()? as u32
    } else {
        0
    };

    let row = ContactRequestFFI {
        owner_id,
        contact_id,
        is_outgoing,
        sender_key_index,
        recipient_key_index,
        account_reference,
        encrypted_public_key: ptr::null(),
        encrypted_public_key_len: 0,
        encrypted_account_label: ptr::null(),
        encrypted_account_label_len: 0,
        auto_accept_proof: ptr::null(),
        auto_accept_proof_len: 0,
        core_height_created_at,
        created_at,
        payment_channel_broken,
        alias: ptr::null(),
        note: ptr::null(),
        is_hidden,
        contact_account_label: ptr::null(),
        accepted_accounts: ptr::null(),
        accepted_accounts_len: 0,
        has_external_account_reference,
        external_account_reference,
        // The Kotlin host does not store a contact request's shielded address
        // yet (neither the ciphertext nor what the wallet read from it), so a
        // restore hands the wallet none.
        encrypted_shielded_address: ptr::null(),
        encrypted_shielded_address_len: 0,
        has_contact_shielded_address: false,
        contact_shielded_address: [0u8; 43],
    };
    Ok(ContactRestoreStaged {
        row,
        encrypted_public_key,
        encrypted_account_label,
        auto_accept_proof,
        alias,
        note,
        contact_account_label,
        accepted_accounts,
    })
}

/// Rebuild one identity-public-key row from a Kotlin
/// `IdentityKeyRestoreData` into an [`IdentityKeyRestoreStaged`]. The
/// public-key `data` bytes and the optional contract-bounds doc-type
/// C-string stay owned here; both raw pointers are minted by
/// [`seal_wallet_entries`] and reclaimed by [`tramp_load_wallet_list_free`].
fn build_identity_key_restore(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<IdentityKeyRestoreStaged, jni::errors::Error> {
    let key_id = env.get_field(holder, "keyId", "I")?.i()? as u32;
    let key_type = env.get_field(holder, "keyType", "B")?.b()? as u8;
    let purpose = env.get_field(holder, "purpose", "B")?.b()? as u8;
    let security_level = env.get_field(holder, "securityLevel", "B")?.b()? as u8;
    let read_only = env.get_field(holder, "readOnly", "Z")?.z()?;
    let data = read_bytes_field_vec(env, holder, "data")?;
    let contract_bounds_kind = env.get_field(holder, "contractBoundsKind", "B")?.b()? as u8;
    // `contractBoundsId` is 32 bytes for kinds 1, 2 and 3, empty for kind 0 — the
    // optional-id reader maps the empty sentinel to the all-zero id.
    let contract_bounds_id = read_optional_id32_field(env, holder, "contractBoundsId")?;
    // Doc-type C-string only meaningful for kind 2; read as a nullable
    // Java String. Interior NULs (impossible for a DPP document-type name)
    // would fail `CString::new` — degrade to `None` rather than fail the load.
    let doc_type = read_opt_cstring_field(env, holder, "contractBoundsDocumentType")?;
    // Usage limits (protocol version 14): a limited key must restore as limited.
    let total_budget_is_some = env.get_field(holder, "totalBudgetIsSome", "Z")?.z()?;
    let total_budget = env.get_field(holder, "totalBudget", "J")?.j()? as u64;
    let expires_at_is_some = env.get_field(holder, "expiresAtIsSome", "Z")?.z()?;
    let expires_at = env.get_field(holder, "expiresAt", "J")?.j()? as u64;
    // A disabled key must restore as disabled, or the wallet would sign with it.
    let disabled_at_is_some = env.get_field(holder, "disabledAtIsSome", "Z")?.z()?;
    let disabled_at = env.get_field(holder, "disabledAt", "J")?.j()? as u64;

    let key = IdentityKeyRestoreFFI {
        key_id,
        key_type,
        purpose,
        security_level,
        read_only,
        data: ptr::null(),
        data_len: 0,
        contract_bounds_kind,
        contract_bounds_id,
        contract_bounds_document_type: ptr::null(),
        total_budget_is_some,
        total_budget,
        expires_at_is_some,
        expires_at,
        disabled_at_is_some,
        disabled_at,
    };
    Ok(IdentityKeyRestoreStaged {
        key,
        data,
        doc_type,
    })
}

/// Read an optional Java `String?` field into an owned `CString` (null →
/// `None`; a malformed string or an interior NUL fails the load, as it does
/// in [`read_req_cstring_field`], rather than dropping the value). Used for
/// the optional text of restored rows: payment txid and memo, contact-profile
/// and contact-request text, and the identity-key contract-bounds doc type.
/// The `CString` is later handed to the FFI struct via `into_raw` and
/// reclaimed with `CString::from_raw` in the free path.
fn read_opt_cstring_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Option<CString>, jni::errors::Error> {
    let obj = env.get_field(holder, field, "Ljava/lang/String;")?.l()?;
    if obj.is_null() {
        return Ok(None);
    }
    read_jcstring(env, &JString::from(obj))
        .map(Some)
        .map_err(|e| {
            log::error!("load: optional string field `{field}` {e}");
            e.into()
        })
}

/// Read a REQUIRED Java `String` field into an owned `CString`. Unlike
/// [`read_opt_cstring_field`], a null value or an interior NUL fails the
/// whole load (surfaced as `ERR_JNI` by the load trampoline): the two
/// Core-address strings (`addressBase58` / `derivation_path`) are both
/// mandatory on the platform-wallet load path (`address_info_from_ffi`
/// rejects a null for either), and a restored address without its
/// derivation path is exactly the row that breaks core-to-core signing
/// after a cold restart — dropping it silently would defeat the fix.
fn read_req_cstring_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<CString, jni::errors::Error> {
    let obj = env.get_field(holder, field, "Ljava/lang/String;")?.l()?;
    if obj.is_null() {
        log::error!("load: required string field `{field}` is null");
        return Err(jni::errors::Error::WrongJValueType(
            "non-null String",
            "null",
        ));
    }
    read_jcstring(env, &JString::from(obj)).map_err(|e| {
        log::error!("load: required string field `{field}` {e}");
        e.into()
    })
}

/// Rebuild one account spec from a Kotlin `AccountSpecData` into an
/// [`AccountSpecStaged`]. The xpub stays an owned `Vec<u8>` here; the raw
/// buffer the wallet-list free trampoline frees is minted by
/// [`seal_wallet_entries`] only once the whole load succeeded.
fn build_account_spec(
    env: &mut JNIEnv,
    holder: &JObject,
) -> Result<AccountSpecStaged, jni::errors::Error> {
    let type_tag = env.get_field(holder, "typeTag", "B")?.b()? as u8;
    let standard_tag = env.get_field(holder, "standardTag", "B")?.b()? as u8;
    let index = env.get_field(holder, "index", "I")?.i()? as u32;
    let registration_index = env.get_field(holder, "registrationIndex", "I")?.i()? as u32;
    let key_class = env.get_field(holder, "keyClass", "I")?.i()? as u32;
    let user_identity_id = read_optional_id32_field(env, holder, "userIdentityId")?;
    let friend_identity_id = read_optional_id32_field(env, holder, "friendIdentityId")?;
    let xpub = read_bytes_field_vec(env, holder, "accountXpubBytes")?;
    Ok(AccountSpecStaged {
        spec: AccountSpecFFI {
            type_tag,
            standard_tag,
            index,
            registration_index,
            key_class,
            user_identity_id,
            friend_identity_id,
            account_xpub_bytes: ptr::null(),
            account_xpub_bytes_len: 0,
        },
        xpub,
    })
}

/// Free everything [`tramp_load_wallet_list`] allocated.
unsafe extern "C" fn tramp_load_wallet_list_free(
    _context: *mut c_void,
    entries: *const WalletRestoreEntryFFI,
    count: usize,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if entries.is_null() || count == 0 {
            return;
        }
        let boxed: Box<[WalletRestoreEntryFFI]> = Box::from_raw(
            std::ptr::slice_from_raw_parts_mut(entries as *mut WalletRestoreEntryFFI, count),
        );
        for e in boxed.iter() {
            // Cached platform-address balances — flat POD slice minted by
            // `seal_wallet_entries` (`AddressBalanceEntryFFI` is `Copy`
            // with an inline `[u8; 20]` hash, no nested buffers).
            free_raw_slice(
                e.platform_address_balances,
                e.platform_address_balances_count,
            );

            // accounts + nested xpub buffers.
            if !e.accounts.is_null() && e.accounts_count > 0 {
                let specs: Box<[AccountSpecFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.accounts as *mut AccountSpecFFI,
                        e.accounts_count,
                    ));
                for s in specs.iter() {
                    free_raw_bytes(s.account_xpub_bytes, s.account_xpub_bytes_len);
                }
                drop(specs);
            }

            // Unspent Core UTXOs + nested script buffers (CORE-06) —
            // mirrors exactly what `seal_wallet_entries` minted.
            if !e.utxos.is_null() && e.utxos_count > 0 {
                let utxos: Box<[UtxoRestoreEntryFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.utxos as *mut UtxoRestoreEntryFFI,
                        e.utxos_count,
                    ));
                for u in utxos.iter() {
                    free_raw_bytes(u.script_pubkey, u.script_pubkey_len);
                }
                drop(utxos);
            }

            // Persisted Core address pools + nested address-row arrays and
            // each row's two required C-strings — mirrors exactly what
            // `seal_wallet_entries` minted. Free order matches the UTXO
            // discipline: each row's strings first, then the inner
            // `[CoreAddressEntryFFI]` array, then the outer
            // `[AccountAddressPoolFFI]` array. The pool's `account`
            // `AccountSpecFFI` carries a null xpub on this path (never
            // minted), so there is nothing to reclaim for it.
            if !e.core_address_pools.is_null() && e.core_address_pools_count > 0 {
                let pools: Box<[AccountAddressPoolFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.core_address_pools as *mut AccountAddressPoolFFI,
                        e.core_address_pools_count,
                    ));
                for pool in pools.iter() {
                    if !pool.addresses_ptr.is_null() && pool.addresses_count > 0 {
                        let rows: Box<[CoreAddressEntryFFI]> =
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                pool.addresses_ptr as *mut CoreAddressEntryFFI,
                                pool.addresses_count,
                            ));
                        for row in rows.iter() {
                            free_raw_cstring(row.address_base58);
                            free_raw_cstring(row.derivation_path);
                        }
                        drop(rows);
                    }
                }
                drop(pools);
            }

            // Tracked asset locks + nested transaction / proof buffers —
            // mirrors exactly what `seal_wallet_entries` minted. Free each
            // row's two byte buffers first, then the array. `free_raw_bytes`
            // no-ops on the null `proof_bytes` of a not-yet-proven lock.
            if !e.tracked_asset_locks.is_null() && e.tracked_asset_locks_count > 0 {
                let locks: Box<[AssetLockEntryFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.tracked_asset_locks as *mut AssetLockEntryFFI,
                        e.tracked_asset_locks_count,
                    ));
                for l in locks.iter() {
                    free_raw_bytes(l.transaction_bytes, l.transaction_bytes_len);
                    free_raw_bytes(l.proof_bytes, l.proof_bytes_len);
                }
                drop(locks);
            }

            // Unresolved asset-lock funding-tx records + nested tx buffers —
            // mirrors exactly what `seal_wallet_entries` minted. The FFI
            // `tx_bytes` field is `*mut u8`; `free_raw_bytes` takes a
            // `*const u8`, so cast on the way in. Free each row's buffer
            // first, then the array.
            if !e.unresolved_asset_lock_tx_records.is_null()
                && e.unresolved_asset_lock_tx_records_count > 0
            {
                let recs: Box<[UnresolvedAssetLockTxRecordFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.unresolved_asset_lock_tx_records as *mut UnresolvedAssetLockTxRecordFFI,
                        e.unresolved_asset_lock_tx_records_count,
                    ));
                for r in recs.iter() {
                    free_raw_bytes(r.tx_bytes as *const u8, r.tx_bytes_len);
                }
                drop(recs);
            }

            // Unconfirmed transactions + nested tx buffers, and the coin rows.
            free_unconfirmed_tx_records(
                e.unconfirmed_outgoing_tx_records,
                e.unconfirmed_outgoing_tx_records_count,
            );
            free_unconfirmed_tx_records(
                e.unconfirmed_related_tx_records,
                e.unconfirmed_related_tx_records_count,
            );
            free_raw_slice(e.unconfirmed_input_coins, e.unconfirmed_input_coins_count);

            // Provider special transactions + nested consensus-byte buffers.
            free_provider_special_txs(e.provider_special_txs, e.provider_special_txs_count);

            // Persisted last-applied chainlock — a single flat buffer.
            free_raw_bytes(
                e.last_applied_chain_lock_bytes,
                e.last_applied_chain_lock_bytes_len,
            );

            // DashPay backfill cover set — flat POD slice, one mint at seal.
            free_raw_slice(e.dashpay_backfill_covered, e.dashpay_backfill_covered_count);

            // identities + nested key / contact / ignored-sender /
            // payment / contact-profile arrays (each key's `data` buffer +
            // contract-bounds doc-type C-string; each contact's three byte
            // payloads, three metadata C-strings and `accepted_accounts`
            // u32 buffer; each payment's txid/memo C-strings; each contact
            // profile's four optional C-strings; each DPNS label). Mirrors
            // exactly what `seal_wallet_entries` minted. The
            // contested_dpns_names array is never minted (staged null / 0),
            // so there is nothing to reclaim for it.
            if !e.identities.is_null() && e.identities_count > 0 {
                let idents: Box<[IdentityRestoreEntryFFI]> =
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        e.identities as *mut IdentityRestoreEntryFFI,
                        e.identities_count,
                    ));
                for ident in idents.iter() {
                    free_boxed_slice(ident.dpns_names, ident.dpns_names_count, |label| {
                        free_raw_cstring(*label)
                    });
                    if !ident.keys.is_null() && ident.keys_count > 0 {
                        let keys: Box<[IdentityKeyRestoreFFI]> =
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                ident.keys as *mut IdentityKeyRestoreFFI,
                                ident.keys_count,
                            ));
                        for k in keys.iter() {
                            free_raw_bytes(k.data, k.data_len);
                            // Reclaim the doc-type C-string handed to the
                            // FFI struct via `CString::into_raw` in
                            // `seal_wallet_entries` (only kind==2 keys have
                            // a non-null pointer).
                            free_raw_cstring(k.contract_bounds_document_type);
                        }
                        drop(keys);
                    }
                    if !ident.contacts.is_null() && ident.contacts_count > 0 {
                        let contacts: Box<[ContactRequestFFI]> =
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                ident.contacts as *mut ContactRequestFFI,
                                ident.contacts_count,
                            ));
                        for c in contacts.iter() {
                            free_raw_bytes(c.encrypted_public_key, c.encrypted_public_key_len);
                            free_raw_bytes(
                                c.encrypted_account_label,
                                c.encrypted_account_label_len,
                            );
                            free_raw_bytes(c.auto_accept_proof, c.auto_accept_proof_len);
                            free_raw_cstring(c.alias);
                            free_raw_cstring(c.note);
                            free_raw_cstring(c.contact_account_label);
                            free_raw_slice(c.accepted_accounts, c.accepted_accounts_len);
                        }
                        drop(contacts);
                    }
                    // Flat POD array of 32-byte sender ids — no nested
                    // buffers, just the boxed slice itself.
                    free_raw_slice(ident.ignored_senders, ident.ignored_senders_count);
                    if !ident.payments.is_null() && ident.payments_count > 0 {
                        let payments: Box<[PaymentRestoreEntryFFI]> =
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                ident.payments as *mut PaymentRestoreEntryFFI,
                                ident.payments_count,
                            ));
                        for p in payments.iter() {
                            free_raw_cstring(p.txid);
                            free_raw_cstring(p.memo);
                        }
                        drop(payments);
                    }
                    if !ident.contact_profiles.is_null() && ident.contact_profiles_count > 0 {
                        let profiles: Box<[ContactProfileRestoreEntryFFI]> =
                            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                                ident.contact_profiles as *mut ContactProfileRestoreEntryFFI,
                                ident.contact_profiles_count,
                            ));
                        for cp in profiles.iter() {
                            free_profile_restore_strings(cp);
                        }
                        drop(profiles);
                    }
                    if !ident.dashpay_profile.is_null() {
                        let profile = Box::from_raw(ident.dashpay_profile.cast_mut());
                        free_profile_restore_strings(&profile);
                    }
                }
                drop(idents);
            }
        }
        drop(boxed);
    }));
}

// ── Load: shielded ────────────────────────────────────────────────────

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_viewing_keys(
    context: *mut c_void,
    out_entries: *mut *const ShieldedViewingKeyRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let arr: jni::objects::JObjectArray = env
            .call_method(
                bridge,
                "onLoadShieldedViewingKeys",
                "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedViewingKeyData;",
                &[],
            )?
            .l()?
            .into();
        let len = env.get_array_length(&arr)? as usize;
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let entry = env.with_local_frame(
                16,
                |env| -> Result<ShieldedViewingKeyRestoreFFI, jni::errors::Error> {
                    let holder = env.get_object_array_element(&arr, i as i32)?;
                    Ok(ShieldedViewingKeyRestoreFFI {
                        wallet_id: read_id32_field(env, &holder, "walletId")?,
                        account_index: env.get_field(&holder, "accountIndex", "I")?.i()? as u32,
                        fvk_bytes: read_bytes_field_fixed::<96>(env, &holder, "fvkBytes")?,
                    })
                },
            )?;
            out.push(entry);
        }
        Ok(out)
    });
    finish_load(built, out_entries, out_count)
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_viewing_keys_free(
    _context: *mut c_void,
    entries: *const ShieldedViewingKeyRestoreFFI,
    count: usize,
) {
    free_boxed_slice(entries, count, |_| {});
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_notes(
    context: *mut c_void,
    out_entries: *mut *const ShieldedNoteRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let arr: jni::objects::JObjectArray = env
            .call_method(
                bridge,
                "onLoadShieldedNotes",
                "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedNoteData;",
                &[],
            )?
            .l()?
            .into();
        let len = env.get_array_length(&arr)? as usize;
        // Staged rows: raw buffers are minted only after every JNI read
        // succeeded, so a mid-load failure drops owned Vecs and leaks nothing.
        let mut out: Vec<(ShieldedNoteRestoreFFI, Vec<u8>)> = Vec::with_capacity(len);
        for i in 0..len {
            let entry = env.with_local_frame(
                64,
                |env| -> Result<(ShieldedNoteRestoreFFI, Vec<u8>), jni::errors::Error> {
                    let h = env.get_object_array_element(&arr, i as i32)?;
                    let wallet_id = read_id32_field(env, &h, "walletId")?;
                    let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                    let position = env.get_field(&h, "position", "J")?.j()? as u64;
                    let cmx = read_id32_field(env, &h, "cmx")?;
                    let nullifier = read_id32_field(env, &h, "nullifier")?;
                    let block_height = env.get_field(&h, "blockHeight", "J")?.j()? as u64;
                    let is_spent = env.get_field(&h, "isSpent", "B")?.b()? as u8;
                    let value = env.get_field(&h, "value", "J")?.j()? as u64;
                    let note_data = read_bytes_field_vec(env, &h, "noteData")?;
                    Ok((
                        ShieldedNoteRestoreFFI {
                            wallet_id,
                            account_index,
                            position,
                            cmx,
                            nullifier,
                            block_height,
                            is_spent,
                            value,
                            note_data_ptr: ptr::null(),
                            note_data_len: 0,
                        },
                        note_data,
                    ))
                },
            )?;
            out.push(entry);
        }
        Ok(out)
    });
    // Seal: every raw buffer minted here is freed by
    // [`tramp_load_shielded_notes_free`].
    let sealed = built.map(|rows| {
        rows.into_iter()
            .map(|(mut e, note_data)| {
                (e.note_data_ptr, e.note_data_len) = vec_into_raw(note_data);
                e
            })
            .collect()
    });
    finish_load(sealed, out_entries, out_count)
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_notes_free(
    _context: *mut c_void,
    entries: *const ShieldedNoteRestoreFFI,
    count: usize,
) {
    free_boxed_slice(entries, count, |e| {
        free_raw_bytes(e.note_data_ptr, e.note_data_len)
    });
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_outgoing_notes(
    context: *mut c_void,
    out_entries: *mut *const ShieldedOutgoingNoteRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let arr: jni::objects::JObjectArray = env
            .call_method(
                bridge,
                "onLoadShieldedOutgoingNotes",
                "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedOutgoingNoteData;",
                &[],
            )?
            .l()?
            .into();
        let len = env.get_array_length(&arr)? as usize;
        // Staged rows: raw buffers are minted only after every JNI read
        // succeeded, so a mid-load failure drops owned Vecs and leaks nothing.
        let mut out: Vec<(ShieldedOutgoingNoteRestoreFFI, Vec<u8>)> = Vec::with_capacity(len);
        for i in 0..len {
            let entry = env.with_local_frame(
                64,
                |env| -> Result<(ShieldedOutgoingNoteRestoreFFI, Vec<u8>), jni::errors::Error> {
                    let h = env.get_object_array_element(&arr, i as i32)?;
                    let wallet_id = read_id32_field(env, &h, "walletId")?;
                    let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                    let cmx = read_id32_field(env, &h, "cmx")?;
                    let recipient = read_bytes_field_fixed::<43>(env, &h, "recipient")?;
                    let value = env.get_field(&h, "value", "J")?.j()? as u64;
                    let block_height = env.get_field(&h, "blockHeight", "J")?.j()? as u64;
                    let memo = read_bytes_field_vec(env, &h, "memo")?;
                    Ok((
                        ShieldedOutgoingNoteRestoreFFI {
                            wallet_id,
                            account_index,
                            cmx,
                            recipient,
                            value,
                            block_height,
                            memo_ptr: ptr::null(),
                            memo_len: 0,
                        },
                        memo,
                    ))
                },
            )?;
            out.push(entry);
        }
        Ok(out)
    });
    // Seal: every raw buffer minted here is freed by
    // [`tramp_load_shielded_outgoing_notes_free`].
    let sealed = built.map(|rows| {
        rows.into_iter()
            .map(|(mut e, memo)| {
                (e.memo_ptr, e.memo_len) = vec_into_raw(memo);
                e
            })
            .collect()
    });
    finish_load(sealed, out_entries, out_count)
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_outgoing_notes_free(
    _context: *mut c_void,
    entries: *const ShieldedOutgoingNoteRestoreFFI,
    count: usize,
) {
    free_boxed_slice(entries, count, |e| free_raw_bytes(e.memo_ptr, e.memo_len));
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_sync_states(
    context: *mut c_void,
    out_entries: *mut *const ShieldedSubwalletSyncStateFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let arr: jni::objects::JObjectArray = env
            .call_method(
                bridge,
                "onLoadShieldedSyncStates",
                "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedSyncStateData;",
                &[],
            )?
            .l()?
            .into();
        let len = env.get_array_length(&arr)? as usize;
        let mut out: Vec<ShieldedSubwalletSyncStateFFI> = Vec::with_capacity(len);
        for i in 0..len {
            let entry = env.with_local_frame(
                32,
                |env| -> Result<ShieldedSubwalletSyncStateFFI, jni::errors::Error> {
                    let h = env.get_object_array_element(&arr, i as i32)?;
                    let wallet_id = read_id32_field(env, &h, "walletId")?;
                    let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                    let last_synced_index = env.get_field(&h, "lastSyncedIndex", "J")?.j()? as u64;
                    Ok(ShieldedSubwalletSyncStateFFI {
                        wallet_id,
                        account_index,
                        last_synced_index,
                    })
                },
            )?;
            out.push(entry);
        }
        Ok(out)
    });
    finish_load(built, out_entries, out_count)
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_sync_states_free(
    _context: *mut c_void,
    entries: *const ShieldedSubwalletSyncStateFFI,
    count: usize,
) {
    free_boxed_slice(entries, count, |_| {});
}

/// Owned staging for the four variable-length buffers of one shielded
/// activity row; raw pointers are minted only after the whole load
/// succeeded, so a mid-load failure drops plain `Vec`s and leaks nothing.
#[cfg(feature = "shielded")]
struct ShieldedActivityBuffersStaged {
    counterparty: Vec<u8>,
    memo: Vec<u8>,
    note_cmxs: Vec<u8>,
    spent_nullifiers: Vec<u8>,
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_activity(
    context: *mut c_void,
    out_entries: *mut *const ShieldedActivityRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    let built = with_bridge_load(context, |env, bridge| {
        let arr: jni::objects::JObjectArray = env
            .call_method(
                bridge,
                "onLoadShieldedActivity",
                "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedActivityData;",
                &[],
            )?
            .l()?
            .into();
        let len = env.get_array_length(&arr)? as usize;
        type StagedActivity = (ShieldedActivityRestoreFFI, ShieldedActivityBuffersStaged);
        let mut out: Vec<StagedActivity> = Vec::with_capacity(len);
        for i in 0..len {
            let entry =
                env.with_local_frame(80, |env| -> Result<StagedActivity, jni::errors::Error> {
                    let h = env.get_object_array_element(&arr, i as i32)?;
                    let wallet_id = read_id32_field(env, &h, "walletId")?;
                    let account_index = env.get_field(&h, "accountIndex", "I")?.i()? as u32;
                    let entry_id = read_id32_field(env, &h, "entryId")?;
                    let kind_tag = env.get_field(&h, "kindTag", "B")?.b()? as u8;
                    let direction = env.get_field(&h, "direction", "B")?.b()? as u8;
                    let status = env.get_field(&h, "status", "B")?.b()? as u8;
                    let amount = env.get_field(&h, "amount", "J")?.j()? as u64;
                    let fee = env.get_field(&h, "fee", "J")?.j()? as u64;
                    let has_fee = env.get_field(&h, "hasFee", "Z")?.z()? as u8;
                    let block_height = env.get_field(&h, "blockHeight", "J")?.j()? as u64;
                    let has_block_height = env.get_field(&h, "hasBlockHeight", "Z")?.z()? as u8;
                    let created_at_ms = env.get_field(&h, "createdAtMs", "J")?.j()? as u64;
                    let has_identity_id = env.get_field(&h, "hasIdentityId", "Z")?.z()? as u8;
                    let identity_id = if has_identity_id != 0 {
                        read_id32_field(env, &h, "identityId")?
                    } else {
                        [0u8; 32]
                    };
                    let buffers = ShieldedActivityBuffersStaged {
                        counterparty: read_bytes_field_vec(env, &h, "counterparty")?,
                        memo: read_bytes_field_vec(env, &h, "memo")?,
                        note_cmxs: read_bytes_field_vec(env, &h, "noteCmxs")?,
                        spent_nullifiers: read_bytes_field_vec(env, &h, "spentNullifiers")?,
                    };
                    Ok((
                        ShieldedActivityRestoreFFI {
                            wallet_id,
                            account_index,
                            entry_id,
                            kind_tag,
                            direction,
                            status,
                            amount,
                            fee,
                            has_fee,
                            block_height,
                            has_block_height,
                            created_at_ms,
                            // TODO(kotlin-shielded-chain-order): the Kotlin
                            // store doesn't persist the scan deriver's
                            // chain-order key yet (the persist bridge doesn't
                            // carry it either), so "absent" is the honest
                            // restore value — the Rust sort falls back to the
                            // deterministic id order for these rows.
                            min_note_position: 0,
                            has_min_note_position: 0,
                            identity_id,
                            has_identity_id,
                            counterparty_ptr: ptr::null(),
                            counterparty_len: 0,
                            memo_ptr: ptr::null(),
                            memo_len: 0,
                            note_cmxs_ptr: ptr::null(),
                            note_cmxs_count: 0,
                            spent_nullifiers_ptr: ptr::null(),
                            spent_nullifiers_count: 0,
                        },
                        buffers,
                    ))
                })?;
            out.push(entry);
        }
        Ok(out)
    });
    // Seal: every raw buffer minted here is freed by
    // [`tramp_load_shielded_activity_free`].
    let sealed = built.map(|rows| {
        rows.into_iter()
            .map(|(mut e, bufs)| {
                (e.counterparty_ptr, e.counterparty_len) = vec_into_raw(bufs.counterparty);
                (e.memo_ptr, e.memo_len) = vec_into_raw(bufs.memo);
                (e.note_cmxs_ptr, e.note_cmxs_count) = vec_into_raw_32byte_items(bufs.note_cmxs);
                (e.spent_nullifiers_ptr, e.spent_nullifiers_count) =
                    vec_into_raw_32byte_items(bufs.spent_nullifiers);
                e
            })
            .collect()
    });
    finish_load(sealed, out_entries, out_count)
}

/// `Vec<u8>` of packed 32-byte items → `(*const u8, item_count)`. The free
/// trampoline reconstructs a `count * 32`-byte allocation, so any ragged
/// tail is trimmed to keep the allocation exactly that size.
#[cfg(feature = "shielded")]
fn vec_into_raw_32byte_items(mut bytes: Vec<u8>) -> (*const u8, usize) {
    let count = bytes.len() / 32;
    bytes.truncate(count * 32);
    let (ptr, _len) = vec_into_raw(bytes);
    (ptr, count)
}

#[cfg(feature = "shielded")]
unsafe extern "C" fn tramp_load_shielded_activity_free(
    _context: *mut c_void,
    entries: *const ShieldedActivityRestoreFFI,
    count: usize,
) {
    free_boxed_slice(entries, count, |e| {
        free_raw_bytes(e.counterparty_ptr, e.counterparty_len);
        free_raw_bytes(e.memo_ptr, e.memo_len);
        free_raw_bytes(e.note_cmxs_ptr, e.note_cmxs_count.saturating_mul(32));
        free_raw_bytes(
            e.spent_nullifiers_ptr,
            e.spent_nullifiers_count.saturating_mul(32),
        );
    });
}

// ── get_core_tx_record ────────────────────────────────────────────────

unsafe extern "C" fn tramp_get_core_tx_record(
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
) -> i32 {
    // Defaults: not found.
    *out_found = false;
    *out_tx_bytes = ptr::null();
    *out_tx_bytes_len = 0;

    let record = with_bridge_load(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let tid = id32(env, txid)?;
        let obj = env
            .call_method(
                bridge,
                "onGetCoreTxRecord",
                "([B[B)Lorg/dashfoundation/dashsdk/ffi/CoreTxRecordData;",
                &[(&wid).into(), (&tid).into()],
            )?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let context_kind = env.get_field(&obj, "contextKind", "B")?.b()? as u8;
        let block_height = env.get_field(&obj, "blockHeight", "I")?.i()? as u32;
        let block_hash = read_id32_field(env, &obj, "blockHash")?;
        let block_timestamp = env.get_field(&obj, "blockTimestamp", "I")?.i()? as u32;
        // Staged as an owned Vec: the raw buffer is minted only in the
        // all-reads-succeeded arm below, so a JNI failure leaks nothing.
        let tx_bytes = read_bytes_field_vec(env, &obj, "txBytes")?;
        Ok(Some((
            context_kind,
            block_height,
            block_hash,
            block_timestamp,
            tx_bytes,
        )))
    });

    match record {
        // JNI failure — treated as a transient miss (return non-zero so
        // the Rust proof flow surfaces None).
        None => ERR_JNI,
        Some(None) => {
            // No row for this txid.
            0
        }
        Some(Some((kind, height, hash, ts, tx_bytes))) => {
            *out_found = true;
            *out_context_kind = kind;
            *out_block_height = height;
            *out_block_timestamp = ts;
            if !out_block_hash.is_null() {
                ptr::copy_nonoverlapping(hash.as_ptr(), out_block_hash, 32);
            }
            // Raw buffer minted only now; freed by
            // [`tramp_get_core_tx_record_free`].
            (*out_tx_bytes, *out_tx_bytes_len) = vec_into_raw(tx_bytes);
            0
        }
    }
}

unsafe extern "C" fn tramp_get_core_tx_record_free(
    _context: *mut c_void,
    tx_bytes: *const u8,
    tx_bytes_len: usize,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        free_raw_bytes(tx_bytes, tx_bytes_len);
    }));
}

// ── Shared low-level helpers ──────────────────────────────────────────

/// Build a `&[T]` from a raw `(ptr, count)` pair, treating null as empty.
///
/// # Safety
/// `ptr` must point to `count` valid `T`s (or be null with `count == 0`).
pub(crate) unsafe fn slice_or_empty<'a, T>(ptr: *const T, count: usize) -> &'a [T] {
    if ptr.is_null() || count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, count)
    }
}

/// As [`slice_or_empty`], except that a null pointer with a non-zero
/// count is an error rather than an empty slice — for a slot whose entries
/// must not be dropped silently (`with_bridge` maps the error to
/// `ERR_JNI`, failing the round).
///
/// # Safety
/// A non-null `ptr` must be readable for `count` elements for the callback
/// window.
pub(crate) unsafe fn slice_or_fail<'a, T>(
    ptr: *const T,
    count: usize,
) -> Result<&'a [T], jni::errors::Error> {
    if ptr.is_null() && count > 0 {
        return Err(jni::errors::Error::NullPtr("a non-empty callback slice"));
    }
    Ok(slice_or_empty(ptr, count))
}

/// Pack an [`OutPointFFI`] into the 36-byte key (raw txid ‖ little-endian
/// vout) the Kotlin handler stores outpoints under — byte-identical to
/// Kotlin's `makeOutpoint` (and Swift's). This is the join key sweep
/// releases use to find additive-path rows, so every packing site routes
/// through here rather than re-inlining the layout.
/// A block height for a JNI `I` slot. Heights are `u32` on the Rust side
/// and `Int` on the Kotlin side; a value past `i32::MAX` would wrap
/// negative and be read as "absent" (or as a bogus boundary) by a handler
/// that has no way to tell. Unreachable for any real chain height, so it
/// is refused rather than reinterpreted: the round fails closed
/// (`with_bridge` maps the error to `ERR_JNI`).
pub(crate) fn jint_height(height: u32) -> Result<i32, jni::errors::Error> {
    i32::try_from(height)
        .map_err(|_| jni::errors::Error::JniCall(jni::errors::JniError::InvalidArguments))
}

pub(crate) fn pack_outpoint_key(outpoint: &OutPointFFI) -> [u8; 36] {
    let mut key = [0u8; 36];
    key[..32].copy_from_slice(&outpoint.txid);
    key[32..].copy_from_slice(&outpoint.vout.to_le_bytes());
    key
}

/// `Vec<T>` → `(*const T, len)`; empty vec yields `(null, 0)`. A non-null
/// pointer is a leaked `Box<[T]>` the matching load-free trampoline
/// reconstructs and drops — mint it only once the whole load succeeded.
fn vec_into_raw<T>(v: Vec<T>) -> (*const T, usize) {
    if v.is_empty() {
        (ptr::null(), 0)
    } else {
        let len = v.len();
        (Box::into_raw(v.into_boxed_slice()) as *const T, len)
    }
}

/// Free a `Box<[u8]>` buffer minted by [`vec_into_raw`]. No-op on null/0.
unsafe fn free_raw_bytes(ptr: *const u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            ptr as *mut u8,
            len,
        )));
    }
}

/// Free a `Box<[T]>` buffer minted by [`vec_into_raw`] (non-`u8` element
/// types — `u32` accepted-account buffers, `[u8; 32]` ignored-sender
/// arrays). No-op on null/0.
unsafe fn free_raw_slice<T>(ptr: *const T, len: usize) {
    if !ptr.is_null() && len > 0 {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            ptr as *mut T,
            len,
        )));
    }
}

/// Hand an optional owned `CString` to an FFI struct field (`None` →
/// null). The paired [`free_raw_cstring`] reclaims it via
/// `CString::from_raw` — mint only once the whole load succeeded.
fn opt_cstring_into_raw(c: Option<CString>) -> *const c_char {
    match c {
        Some(c) => c.into_raw() as *const c_char,
        None => ptr::null(),
    }
}

/// Reclaim a C string minted by [`opt_cstring_into_raw`]. No-op on null.
unsafe fn free_raw_cstring(ptr: *const c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr as *mut c_char));
    }
}

/// Reconstruct a `Box<[T]>` from a load-callback allocation, run
/// `per_entry` for each element (to free its nested buffers), then drop it.
unsafe fn free_boxed_slice<T>(ptr: *const T, count: usize, per_entry: impl Fn(&T)) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ptr.is_null() || count == 0 {
            return;
        }
        let boxed: Box<[T]> =
            Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr as *mut T, count));
        for e in boxed.iter() {
            per_entry(e);
        }
        drop(boxed);
    }));
}

/// Common tail for load trampolines: publish the boxed vec or signal miss.
///
/// # Safety
/// `out_entries` and `out_count` must be valid for writes.
#[cfg_attr(not(feature = "shielded"), allow(dead_code))]
unsafe fn finish_load<T>(
    built: Option<Vec<T>>,
    out_entries: *mut *const T,
    out_count: *mut usize,
) -> i32 {
    match built {
        Some(v) => {
            let (ptr, count) = vec_into_raw(v);
            *out_entries = ptr;
            *out_count = count;
            0
        }
        None => {
            *out_entries = ptr::null();
            *out_count = 0;
            ERR_JNI
        }
    }
}

/// Read a `ByteArray` field into a fixed `[u8; 32]`. Null stays the
/// all-zero absent sentinel; any other length fails the load (see
/// [`read_bytes_field_fixed`]).
fn read_id32_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<[u8; 32], jni::errors::Error> {
    read_bytes_field_fixed::<32>(env, holder, field)
}

/// Read an OPTIONAL 32-byte id field where the Kotlin holder uses a
/// non-null `ByteArray(0)` as the absent sentinel (e.g. the DashPay
/// `userIdentityId`/`friendIdentityId` on ordinary accounts). Empty and
/// null both map to the all-zero id; any other non-32 length still
/// fails the load.
fn read_optional_id32_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<[u8; 32], jni::errors::Error> {
    let obj = env.get_field(holder, field, "[B")?.l()?;
    if obj.is_null() {
        return Ok([0u8; 32]);
    }
    let arr: JByteArray = obj.into();
    if env.get_array_length(&arr)? == 0 {
        return Ok([0u8; 32]);
    }
    read_bytes_field_fixed::<32>(env, holder, field)
}

fn read_bytes_field_fixed<const N: usize>(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<[u8; N], jni::errors::Error> {
    let obj = env.get_field(holder, field, "[B")?.l()?;
    let mut out = [0u8; N];
    if obj.is_null() {
        return Ok(out);
    }
    let arr: JByteArray = obj.into();
    let len = env.get_array_length(&arr)? as usize;
    // Any wrong length — including ByteArray(0) — must fail the load
    // (surfaced as ERR_JNI by the load trampoline): zero-padding or
    // truncating would silently rehydrate the row under an altered key.
    // Fields with a legitimate empty absent sentinel go through
    // read_optional_id32_field instead.
    if len != N {
        log::error!("load: field `{field}` expected {N} bytes, got {len}");
        return Err(jni::errors::Error::WrongJValueType(
            "byte[] of expected fixed length",
            "byte[] of mismatched length",
        ));
    }
    let mut buf = vec![0i8; N];
    env.get_byte_array_region(&arr, 0, &mut buf)?;
    for (i, b) in buf.iter().enumerate() {
        out[i] = *b as u8;
    }
    Ok(out)
}

/// Read a `ByteArray` field into a fixed `[u8; N]`, tolerating an ABSENT
/// value (null or `ByteArray(0)` → all-zero fill). Any other non-`N` length
/// still fails the load (same altered-key rationale as
/// [`read_bytes_field_fixed`]). Used for fields whose empty value is a
/// legitimate "no hash" sentinel — e.g. the `blockHash` on a Mempool /
/// InstantSend unresolved-asset-lock record (mirror of the Swift
/// `hash.count == 32` guard, which likewise leaves the FFI field zeroed
/// when the persisted hash is absent).
fn read_bytes_field_fixed_or_empty<const N: usize>(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<[u8; N], jni::errors::Error> {
    let obj = env.get_field(holder, field, "[B")?.l()?;
    let mut out = [0u8; N];
    if obj.is_null() {
        return Ok(out);
    }
    let arr: JByteArray = obj.into();
    let len = env.get_array_length(&arr)? as usize;
    if len == 0 {
        return Ok(out);
    }
    if len != N {
        log::error!("load: field `{field}` expected {N} or 0 bytes, got {len}");
        return Err(jni::errors::Error::WrongJValueType(
            "byte[] of expected fixed length",
            "byte[] of mismatched length",
        ));
    }
    let mut buf = vec![0i8; N];
    env.get_byte_array_region(&arr, 0, &mut buf)?;
    for (i, b) in buf.iter().enumerate() {
        out[i] = *b as u8;
    }
    Ok(out)
}

/// Read an `IntArray` field into an owned `Vec<u32>` (bit-pattern cast —
/// inverse of the persist-side [`int_array`] projection); null / empty →
/// empty vec.
pub(crate) fn read_u32_array_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Vec<u32>, jni::errors::Error> {
    let obj = env.get_field(holder, field, "[I")?.l()?;
    if obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JIntArray = obj.into();
    let len = env.get_array_length(&arr)? as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0i32; len];
    env.get_int_array_region(&arr, 0, &mut buf)?;
    Ok(buf.into_iter().map(|v| v as u32).collect())
}

/// Read an `Array<String>` field into owned `CString`s. A null element or an
/// interior NUL fails the load, as in [`read_req_cstring_field`].
fn read_cstring_array_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Vec<CString>, jni::errors::Error> {
    let arr: jni::objects::JObjectArray = env
        .get_field(holder, field, "[Ljava/lang/String;")?
        .l()?
        .into();
    let len = env.get_array_length(&arr)?;
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        out.push(
            env.with_local_frame(4, |env| -> Result<CString, jni::errors::Error> {
                let element = JString::from(env.get_object_array_element(&arr, i)?);
                read_jcstring(env, &element).map_err(|e| {
                    log::error!("load: field `{field}`[{i}] {e}");
                    e.into()
                })
            })?,
        );
    }
    Ok(out)
}

/// Read an `Array<ByteArray>` field of 32-byte ids into an owned
/// `Vec<[u8; 32]>`; a null field → empty vec. Any element that is not
/// exactly 32 bytes fails the load (same altered-key rationale as
/// [`read_bytes_field_fixed`]).
fn read_id32_array_field(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Vec<[u8; 32]>, jni::errors::Error> {
    let obj = env.get_field(holder, field, "[[B")?.l()?;
    if obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: jni::objects::JObjectArray = obj.into();
    let len = env.get_array_length(&arr)? as usize;
    let mut out: Vec<[u8; 32]> = Vec::with_capacity(len);
    for i in 0..len {
        let id = env.with_local_frame(4, |env| -> Result<[u8; 32], jni::errors::Error> {
            let element = env.get_object_array_element(&arr, i as i32)?;
            let bytes: JByteArray = element.into();
            let blen = env.get_array_length(&bytes)? as usize;
            if blen != 32 {
                log::error!("load: field `{field}`[{i}] expected 32 bytes, got {blen}");
                return Err(jni::errors::Error::WrongJValueType(
                    "byte[] of expected fixed length",
                    "byte[] of mismatched length",
                ));
            }
            let mut buf = [0i8; 32];
            env.get_byte_array_region(&bytes, 0, &mut buf)?;
            let mut id = [0u8; 32];
            for (dst, src) in id.iter_mut().zip(buf.iter()) {
                *dst = *src as u8;
            }
            Ok(id)
        })?;
        out.push(id);
    }
    Ok(out)
}

/// Read a `ByteArray` field into an owned `Vec<u8>`; null / empty → empty
/// vec. Load trampolines stage variable-length fields through this and
/// mint the raw buffer via [`vec_into_raw`] (which maps empty back to
/// `(null, 0)`) only after the whole load succeeded.
pub(crate) fn read_bytes_field_vec(
    env: &mut JNIEnv,
    holder: &JObject,
    field: &str,
) -> Result<Vec<u8>, jni::errors::Error> {
    let obj = env.get_field(holder, field, "[B")?.l()?;
    if obj.is_null() {
        return Ok(Vec::new());
    }
    let arr: JByteArray = obj.into();
    let len = env.get_array_length(&arr)? as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0i8; len];
    env.get_byte_array_region(&arr, 0, &mut buf)?;
    Ok(buf.into_iter().map(|b| b as u8).collect())
}

// ── Bridge-descriptor verification ────────────────────────────────────

/// Every `(name, JNI descriptor)` pair the trampolines above resolve
/// against [`NativePersistenceBridge`] via virtual dispatch. `call_method`
/// resolves each pair only when its slot first *fires*, so a drifted
/// descriptor is a runtime failure at that moment — for the invitation
/// upsert that would be mid-way through a live, funded `create_invitation`.
/// [`nativeVerifyPersistenceBridgeDescriptors`] resolves the whole table up
/// front instead; keep this table in sync with the `call_method` sites.
const BRIDGE_METHOD_TABLE: &[(&str, &str)] = &[
    (
        "onPersistDashpayPayment",
        PERSIST_DASHPAY_PAYMENT_DESCRIPTOR,
    ),
    ("onLoadChainForkRows", LOAD_CHAIN_FORK_ROWS_DESCRIPTOR),
    ("onFollowChainFork", FOLLOW_CHAIN_FORK_DESCRIPTOR),
    (
        "onWalletChangesetInstantLocks",
        WALLET_CHANGESET_INSTANT_LOCKS_DESCRIPTOR,
    ),
    ("persistenceCapabilitiesVersion", "()I"),
    ("persistenceCapabilitiesBits", "()J"),
    ("onChangesetBegin", "([B)I"),
    ("onChangesetEnd", "([BZ)I"),
    ("onStore", "([B)I"),
    ("onFlush", "([B)I"),
    ("onPersistAddressBalance", "([BB[BJIIIJ)I"),
    ("onPersistSyncState", "([BJJJ)I"),
    ("onPersistWalletMetadata", "([BI[BI)I"),
    (
        "onPersistAccountRegistration",
        ACCOUNT_REGISTRATION_DESCRIPTOR,
    ),
    (
        "onPersistAccountAddressPoolEntry",
        ACCOUNT_ADDRESS_POOL_ENTRY_DESCRIPTOR,
    ),
    (
        "onWalletChangesetHeader",
        WALLET_CHANGESET_HEADER_DESCRIPTOR,
    ),
    ("onWalletChangesetAccountBegin", "([BIBBII[B[BIZIZ)I"),
    ("onWalletChangesetAccountEnd", "([BI)I"),
    (
        "onWalletChangesetUtxoAdded",
        "([B[BIJLjava/lang/String;[BIZZZZ)I",
    ),
    ("onWalletChangesetUtxoSpent", "([B[BI[B)I"),
    (
        "onWalletChangesetTransaction",
        WALLET_CHANGESET_TRANSACTION_DESCRIPTOR,
    ),
    // Missing from this table let a sweep-round-only descriptor drift pass
    // the smoke check and surface only when a live sweep first called it —
    // right where a failed round freezes the wallet's watermark. The same
    // constant is bound at the `call_method` site in
    // `persist_changeset_sweep_batch`, so the two cannot drift.
    (
        "onWalletChangesetTransactionsSwept",
        WALLET_CHANGESET_SWEEPS_DESCRIPTOR,
    ),
    // Same drift risk as the sweeps descriptor above: this slot fires on
    // chainlock-advancing rounds only, so a stale descriptor would surface
    // exactly when the first real chainlock crossed. Must track the
    // literal at the `call_method` site in
    // `tramp_persist_wallet_changeset_chain_lock_height`.
    ("onWalletChangesetChainLockHeight", "([BI)I"),
    // Same drift risk again: this slot fires only on rounds that carry a
    // credit verdict. The same constant is bound at the `call_method` site
    // in `tramp_persist_wallet_changeset_utxo_verdicts`.
    (
        "onWalletChangesetUtxoVerdicts",
        WALLET_CHANGESET_UTXO_VERDICTS_DESCRIPTOR,
    ),
    // Fires only on rounds that carry account balances. The same constant
    // is bound at the `call_method` site in
    // `tramp_persist_wallet_changeset_account_balances`.
    (
        "onWalletChangesetAccountBalance",
        WALLET_CHANGESET_ACCOUNT_BALANCE_DESCRIPTOR,
    ),
    // A drifted accounting descriptor would leave every transaction's own
    // side of a payment "unavailable" with nothing but a log line.
    (
        "onPersistTransactionAccounting",
        PERSIST_TRANSACTION_ACCOUNTING_DESCRIPTOR,
    ),
    (
        "onLoadCoreHistoryForAccounting",
        LOAD_CORE_HISTORY_FOR_ACCOUNTING_DESCRIPTOR,
    ),
    (
        "onPersistCoreHistoryAccounted",
        PERSIST_CORE_HISTORY_ACCOUNTED_DESCRIPTOR,
    ),
    (
        "onWalletChangesetDashPayBackfill",
        WALLET_CHANGESET_DASHPAY_BACKFILL_DESCRIPTOR,
    ),
    // Wired only for a bridge that overrides both (`bridge_overrides`), so a
    // drifted descriptor would silently drop the slots and the capability.
    (
        "onPersistPrivateContactScanState",
        PERSIST_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
    ),
    (
        "onLoadPrivateContactScanState",
        LOAD_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR,
    ),
    (
        "onLoadPrivateContactScanStateWallets",
        LOAD_PRIVATE_CONTACT_SCAN_STATE_WALLETS_DESCRIPTOR,
    ),
    ("onPersistIdentityUpsert", IDENTITY_UPSERT_DESCRIPTOR),
    ("onPersistIdentityRemoval", "([B[B)I"),
    ("onPersistDashpayProfileRemoval", "([B[B)I"),
    (
        "onPersistContactProfileDelta",
        CONTACT_PROFILE_DELTA_DESCRIPTOR,
    ),
    ("onPersistIdentityKeyUpsert", IDENTITY_KEY_UPSERT_DESCRIPTOR),
    ("onPersistIdentityKeyRemoval", "([B[BI)I"),
    ("onPersistTokenBalanceUpsert", "([B[B[BJ)I"),
    ("onPersistTokenBalanceRemoval", "([B[B[B)I"),
    ("onPersistContactIgnored", "([B[B[BZ)I"),
    ("onPersistContactUpsert", CONTACT_UPSERT_DESCRIPTOR),
    ("onPersistContactRemovalSent", "([B[B[B)I"),
    ("onPersistContactRemovalIncoming", "([B[B[B)I"),
    ("onPersistAssetLockUpsert", ASSET_LOCK_UPSERT_DESCRIPTOR),
    ("onPersistAssetLockRemoval", "([B[B)I"),
    // Wired only for a bridge that overrides both (`bridge_overrides`), so a
    // drifted descriptor would silently drop the slots, the capability and
    // with it every wallet drain.
    (
        "onPersistAssetLockOperationId",
        PERSIST_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
    ),
    (
        "onLoadAssetLockOperationId",
        LOAD_ASSET_LOCK_OPERATION_ID_DESCRIPTOR,
    ),
    // Wired the same way; a drifted descriptor would silently drop the
    // recipient slots and the capability.
    (
        "onPersistAssetLockShieldedRecipient",
        PERSIST_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
    ),
    (
        "onLoadAssetLockShieldedRecipient",
        LOAD_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR,
    ),
    // Wired the same way; a drifted descriptor would silently drop the
    // identity-recipient slots, the capability and every unbound top-up.
    (
        "onPersistAssetLockIdentityRecipient",
        PERSIST_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
    ),
    (
        "onLoadAssetLockIdentityRecipient",
        LOAD_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR,
    ),
    // Wired the same way; a drifted descriptor would silently drop the
    // recipient slots, the capability and every external Platform-address
    // funding.
    (
        "onPersistAssetLockPlatformAddressRecipients",
        PERSIST_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
    ),
    (
        "onLoadAssetLockPlatformAddressRecipients",
        LOAD_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR,
    ),
    // Wired the same way; a drifted descriptor would silently drop the
    // P2PQKH address slots and the capability, and with them every address.
    (
        "onPersistP2pqkhAddresses",
        PERSIST_P2PQKH_ADDRESSES_DESCRIPTOR,
    ),
    (
        "onLoadWalletP2pqkhAddresses",
        LOAD_WALLET_P2PQKH_ADDRESSES_DESCRIPTOR,
    ),
    // Wired the same way; a drifted descriptor would silently drop the
    // tracked-masternode slots and the capability, and tracking would end
    // with the process.
    (
        "onPersistTrackedMasternodes",
        PERSIST_TRACKED_MASTERNODES_DESCRIPTOR,
    ),
    (
        "onLoadTrackedMasternodes",
        LOAD_TRACKED_MASTERNODES_DESCRIPTOR,
    ),
    ("onPersistInvitationUpsert", "([B[BIJIIZI)I"),
    ("onPersistInvitationRemoval", "([B[B)I"),
    #[cfg(feature = "shielded")]
    ("onPersistShieldedNote", "([B[BIJ[B[BJBJ[B)I"),
    #[cfg(feature = "shielded")]
    ("onPersistShieldedNullifierSpent", "([B[BI[B)I"),
    #[cfg(feature = "shielded")]
    ("onPersistShieldedOutgoingNote", "([B[BI[B[BJJ[B)I"),
    #[cfg(feature = "shielded")]
    ("onPersistShieldedSyncedIndex", "([B[BIJ)I"),
    #[cfg(feature = "shielded")]
    (
        "onPersistShieldedActivity",
        "([B[BI[BBBBJJZJZJ[BZ[B[B[B[B)I",
    ),
    #[cfg(feature = "shielded")]
    ("onPersistShieldedViewingKey", "([B[BI[B)I"),
    (
        "onLoadWalletList",
        "()[Lorg/dashfoundation/dashsdk/ffi/WalletRestoreData;",
    ),
    #[cfg(feature = "shielded")]
    (
        "onLoadShieldedViewingKeys",
        "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedViewingKeyData;",
    ),
    #[cfg(feature = "shielded")]
    (
        "onLoadShieldedNotes",
        "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedNoteData;",
    ),
    #[cfg(feature = "shielded")]
    (
        "onLoadShieldedOutgoingNotes",
        "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedOutgoingNoteData;",
    ),
    #[cfg(feature = "shielded")]
    (
        "onLoadShieldedSyncStates",
        "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedSyncStateData;",
    ),
    #[cfg(feature = "shielded")]
    (
        "onLoadShieldedActivity",
        "()[Lorg/dashfoundation/dashsdk/ffi/ShieldedActivityData;",
    ),
    (
        "onGetCoreTxRecord",
        "([B[B)Lorg/dashfoundation/dashsdk/ffi/CoreTxRecordData;",
    ),
];

/// Resolve every [`BRIDGE_METHOD_TABLE`] pair against the concrete class of
/// `bridge`. Returns `null` when every slot resolves; otherwise a
/// `"name descriptor"` string naming the first unresolvable slot. Exists so
/// the instrumented test suite can pin the Rust↔Kotlin descriptor lockstep
/// up front instead of discovering a drift when a slot first fires at
/// runtime.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativeVerifyPersistenceBridgeDescriptors(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(class) = env.get_object_class(&bridge) else {
            return env
                .new_string("<unresolvable bridge class>")
                .map(|s| s.into_raw())
                .unwrap_or(ptr::null_mut());
        };
        for (name, descriptor) in BRIDGE_METHOD_TABLE {
            if env.get_method_id(&class, *name, *descriptor).is_err() {
                let _ = env.exception_clear();
                return env
                    .new_string(format!("{name} {descriptor}"))
                    .map(|s| s.into_raw())
                    .unwrap_or(ptr::null_mut());
            }
        }
        ptr::null_mut()
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use dashcore::blockdata::transaction::special_transaction::provider_update_service::ProviderUpdateServicePayload;
    use dashcore::consensus::{deserialize, serialize};
    use dashcore::transaction::TransactionPayload;
    use dashcore::{ScriptBuf, Transaction, Txid};

    use super::*;

    #[test]
    fn should_restore_only_exact_length_profile_addresses() {
        assert_eq!(fixed_bytes::<21>(&[0x11; 21]), ([0x11; 21], true));
        assert_eq!(fixed_bytes::<43>(&[0x22; 43]), ([0x22; 43], true));
        assert_eq!(fixed_bytes::<21>(&[]), ([0; 21], false));
        assert_eq!(fixed_bytes::<21>(&[0x33; 20]), ([0; 21], false));
        assert_eq!(fixed_bytes::<43>(&[0x33; 21]), ([0; 43], false));
    }

    const BRIDGE_KT: &str = include_str!(
        "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/NativePersistenceBridge.kt"
    );

    /// Name and type of every field the Kotlin class `class` declares; `end` is the line that
    /// closes it.
    fn declared_fields(class: &str, end: &str) -> BTreeMap<&'static str, &'static str> {
        BRIDGE_KT
            .split_once(&format!("class {class}("))
            .and_then(|(_, rest)| rest.split_once(&format!("\n{end}\n")))
            .map(|(class, _)| class)
            .expect("the class is declared")
            .split("@JvmField ")
            .skip(1)
            .map(|field| {
                let field = field
                    .strip_prefix("val ")
                    .or_else(|| field.strip_prefix("var "))
                    .expect("a `val` or a `var`");
                let (name, rest) = field.split_once(':').expect("`name: Type`");
                let kind = rest
                    .trim_start()
                    .split(|c: char| !c.is_alphanumeric())
                    .next()
                    .expect("a type");
                (name, kind)
            })
            .collect()
    }

    /// Name and type of every field `reader`, a function of this file, reads from its `holder`.
    fn read_fields(reader: &str) -> BTreeMap<&'static str, &'static str> {
        include_str!("persistence.rs")
            .split_once(&format!("fn {reader}("))
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| body)
            .expect("the reader is in this file")
            .split("holder, \"")
            .skip(1)
            .map(|call| {
                let mut parts = call.split('"');
                let name = parts.next().expect("a field name");
                // `get_field` names the JVM type next; the helpers read one type each.
                let kind = match parts
                    .nth(1)
                    .filter(|_| call[name.len()..].starts_with("\", \""))
                {
                    Some("I") => "Int",
                    Some("B") => "Byte",
                    Some("Z") => "Boolean",
                    Some("J") => "Long",
                    Some(other) => panic!("no Kotlin type known for {other}"),
                    None if name == "contractBoundsDocumentType" => "String",
                    None => "ByteArray",
                };
                (name, kind)
            })
            .collect()
    }

    /// The key row is read field by field, by name: a field the Kotlin class has and
    /// [`build_identity_key_restore`] does not read is dropped without an error (a disabled key
    /// came back active that way), and one it reads under another name or type fails the whole
    /// load, but only on a device.
    #[test]
    fn should_read_every_field_of_the_kotlin_key_restore_row() {
        let declared = declared_fields("IdentityKeyRestoreData", "}");
        assert_eq!(read_fields("build_identity_key_restore"), declared);
        assert_eq!(declared.get("disabledAtIsSome"), Some(&"Boolean"));
        assert_eq!(declared.get("disabledAt"), Some(&"Long"));
    }

    #[test]
    fn should_read_every_field_of_the_kotlin_unconfirmed_transaction_rows() {
        for (class, fields, reader) in [
            (
                "UnconfirmedOutgoingTxRecordData",
                3,
                "build_unconfirmed_outgoing_tx_record",
            ),
            (
                "UnconfirmedInputCoinData",
                4,
                "build_unconfirmed_input_coin",
            ),
        ] {
            let declared = declared_fields(class, ")");
            assert_eq!(declared.len(), fields);
            assert_eq!(read_fields(reader), declared);
        }
        for array in [
            "unconfirmedOutgoingTxRecords: Array<UnconfirmedOutgoingTxRecordData>",
            "unconfirmedRelatedTxRecords: Array<UnconfirmedOutgoingTxRecordData>",
            "unconfirmedInputCoins: Array<UnconfirmedInputCoinData>",
        ] {
            assert!(BRIDGE_KT.contains(&format!("@JvmField var {array}")));
        }
    }

    /// Staged sends reach the loader through the real seal and free functions: the change spend
    /// after the send it depends on, whatever order the host gave them in, and without the two
    /// that can never confirm.
    #[test]
    fn should_hand_staged_unconfirmed_sends_to_the_loader() {
        use dashcore::{OutPoint, TxIn, TxOut};
        use platform_wallet::changeset::PlatformWalletPersistence;
        use platform_wallet_ffi::asset_lock_persistence::outpoint_to_bytes;
        use platform_wallet_ffi::persistence::FFIPersister;

        fn coin(byte: u8) -> OutPoint {
            OutPoint::new(Txid::from_byte_array([byte; 32]), 0)
        }
        fn send(inputs: &[OutPoint], value: u64) -> Transaction {
            Transaction {
                version: 1,
                lock_time: 0,
                input: inputs
                    .iter()
                    .map(|previous_output| TxIn {
                        previous_output: *previous_output,
                        ..Default::default()
                    })
                    .collect(),
                output: vec![TxOut {
                    value,
                    script_pubkey: ScriptBuf::new(),
                }],
                special_transaction_payload: None,
            }
        }
        fn sends() -> [Transaction; 2] {
            let parent = send(&[coin(1)], 50_000);
            let child = send(&[OutPoint::new(parent.txid(), 0)], 40_000);
            [parent, child]
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            out_entries: *mut *const WalletRestoreEntryFFI,
            out_count: *mut usize,
        ) -> i32 {
            let [parent, child] = sends();
            // One of the two coins of `lost`, and the coin of `dropped`, went to the winner.
            let lost = send(&[coin(2), coin(3)], 30_000);
            let dropped = send(&[coin(4)], 20_000);
            let built_on_dropped = send(&[OutPoint::new(dropped.txid(), 0)], 10_000);
            let taken = |coin: OutPoint| UnconfirmedInputCoinFFI {
                outpoint: outpoint_to_bytes(&coin),
                spending_txid: [9; 32],
                spender_context: 2, // in a block
                spender_block_height: 101,
            };
            let staged = |tx: &Transaction| UnconfirmedTxRecordStaged {
                entry: UnconfirmedOutgoingTxRecordFFI {
                    txid: *tx.txid().as_byte_array(),
                    tx_bytes: ptr::null_mut(),
                    tx_bytes_len: 0,
                    first_seen: 1_700_000_000,
                },
                tx: serialize(tx),
            };
            let entries = seal_wallet_entries(vec![WalletRestoreStaged {
                entry: WalletRestoreEntryFFI {
                    wallet_id: [42; 32],
                    ..Default::default()
                },
                specs: Vec::new(),
                identities: Vec::new(),
                platform_address_balances: Vec::new(),
                utxos: Vec::new(),
                core_address_pools: Vec::new(),
                tracked_asset_locks: Vec::new(),
                unresolved_asset_lock_tx_records: Vec::new(),
                unconfirmed_outgoing_tx_records: [&child, &lost, &built_on_dropped, &parent]
                    .map(staged)
                    .into(),
                unconfirmed_related_tx_records: vec![staged(&dropped)],
                unconfirmed_input_coins: vec![
                    UnconfirmedInputCoinFFI {
                        outpoint: outpoint_to_bytes(&coin(2)),
                        spending_txid: *lost.txid().as_byte_array(),
                        spender_context: 0,
                        spender_block_height: 0,
                    },
                    taken(coin(3)),
                    taken(coin(4)),
                ],
                provider_special_txs: Vec::new(),
                last_applied_chain_lock: Vec::new(),
                dashpay_backfill_covered: Vec::new(),
            }]);
            (*out_entries, *out_count) = vec_into_raw(entries);
            0
        }

        let loaded = FFIPersister::new(PersistenceCallbacks {
            on_load_wallet_list_fn: Some(load),
            on_load_wallet_list_free_fn: Some(tramp_load_wallet_list_free),
            ..Default::default()
        })
        .load()
        .expect("the wallet loads");
        assert_eq!(loaded.wallets[&[42; 32]].unconfirmed_outgoing_txs, sends());
    }

    #[test]
    fn should_append_the_three_payment_addresses_to_the_profile_descriptors() {
        let compact = |d: &str| d.split_whitespace().collect::<String>();
        assert!(compact(IDENTITY_UPSERT_DESCRIPTOR).ends_with("Ljava/lang/String;[B[B[B)I"));
        assert!(compact(CONTACT_PROFILE_DELTA_DESCRIPTOR).ends_with("Ljava/lang/String;J[B[B[B)I"));
        assert!(!IDENTITY_UPSERT_DESCRIPTOR.contains(' '));
        assert!(!CONTACT_PROFILE_DELTA_DESCRIPTOR.contains(' '));
    }

    fn valid_provider_transaction() -> Transaction {
        let payload = ProviderUpdateServicePayload {
            version: 1,
            mn_type: None,
            pro_tx_hash: Txid::from_byte_array([7u8; 32]),
            service_address: dashcore::sml::masternode_list_entry::MasternodeNetInfo::Legacy(
                std::net::SocketAddr::new(
                    std::net::Ipv6Addr::from(42u128.to_le_bytes()).into(),
                    19_999,
                ),
            ),
            script_payout: ScriptBuf::new(),
            inputs_hash: [3u8; 32].into(),
            platform_node_id: None,
            platform_p2p_port: None,
            platform_http_port: None,
            payload_sig: [0u8; 96].into(),
        };
        Transaction {
            version: 3,
            lock_time: 0,
            input: Vec::new(),
            output: Vec::new(),
            special_transaction_payload: Some(
                TransactionPayload::ProviderUpdateServicePayloadType(payload),
            ),
        }
    }

    fn staged(tx: Vec<u8>) -> ProviderSpecialTxStaged {
        ProviderSpecialTxStaged {
            entry: ProviderSpecialTxRestoreEntryFFI {
                tx_bytes: ptr::null_mut(),
                tx_bytes_len: 0,
                context_raw: 2,
                block_height: 900,
                block_hash: [9u8; 32],
                block_timestamp: 1_700_000_000,
                block_position: 5,
                has_block_position: true,
                first_seen: 1_699_999_999,
            },
            tx,
        }
    }

    #[test]
    fn transaction_callback_descriptor_carries_account_and_block_position() {
        assert_eq!(
            WALLET_CHANGESET_TRANSACTION_DESCRIPTOR,
            "([B[B[BII[BIILjava/lang/String;IJJZLjava/lang/String;J[BIBBIII[B[BIZ)I"
        );
    }

    /// A height past `i32::MAX` must refuse the call, never wrap into a
    /// negative `Int` the handler would read as absent or as a bogus
    /// collection boundary.
    /// The override probe compares the reflected descriptor, not the name: an
    /// overload of `onWalletChangesetHeader` leaves the callback the
    /// trampoline invokes inherited, so it must not wire the backfill slot.
    #[test]
    fn the_override_probe_matches_the_called_descriptor_not_an_overload() {
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let header = names(&[
            "[B", "boolean", "int", "boolean", "long", "long", "long", "long", "[B",
        ]);
        assert_eq!(
            method_descriptor(&header, "int"),
            WALLET_CHANGESET_HEADER_DESCRIPTOR,
            "the real override resolves to the descriptor the trampoline calls"
        );
        assert_ne!(
            method_descriptor(&names(&["[B", "int"]), "int"),
            WALLET_CHANGESET_HEADER_DESCRIPTOR,
            "an overload is not the callback"
        );
        let sweeps = names(&["[B", "[B", "int", "[B", "[B", "int", "boolean", "int"]);
        assert_eq!(
            method_descriptor(&sweeps, "int"),
            WALLET_CHANGESET_SWEEPS_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["java.lang.String", "[Ljava.lang.String;"]), "void"),
            "(Ljava/lang/String;[Ljava/lang/String;)V"
        );
    }

    /// The backfill slot needs both callbacks a bridge supplies its own body
    /// for. One that inherits the no-op `onWalletChangesetHeader` stores no
    /// cursor, so coverage would land beside a cursor that never moved. One
    /// that inherits the no-op `onWalletChangesetDashPayBackfill` stores no
    /// record, yet would acknowledge the invalidation of coverage it handed
    /// back on load. Left unwired, `FFIPersister` reports that the host does
    /// not store the record and refuses that invalidation, so the publication
    /// fails closed (dashpay/platform#4302 review). The sweep slot keeps its
    /// own probe.
    #[test]
    fn the_backfill_slot_is_wired_only_for_a_bridge_that_stores_cursor_and_record() {
        for (header, backfill, wired) in [
            (false, false, false),
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header,
                backfill,
                private_contact_scan_state: false,
                asset_lock_operation_ids: false,
                asset_lock_shielded_recipients: false,
                asset_lock_identity_recipients: false,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: false,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(
                extension.on_persist_wallet_dashpay_backfill_fn.is_some(),
                wired,
                "header overridden: {header}, backfill overridden: {backfill}"
            );
        }
        let sweeps_only = extension_for(BridgeOverrides {
            sweeps: true,
            header: false,
            backfill: false,
            private_contact_scan_state: false,
            asset_lock_operation_ids: false,
            asset_lock_shielded_recipients: false,
            asset_lock_identity_recipients: false,
            asset_lock_platform_address_recipients: false,
            loads_asset_lock_platform_address_recipients: false,
            p2pqkh_addresses: false,
            tracked_masternodes: false,
            ..Default::default()
        });
        assert!(sweeps_only.on_persist_wallet_changeset_sweeps_fn.is_some());
        assert!(sweeps_only.on_persist_wallet_dashpay_backfill_fn.is_none());
    }

    #[test]
    fn should_wire_the_fork_and_lock_slots_only_for_a_bridge_that_overrides_them() {
        for (chain_forks, instant_locks) in [(false, false), (true, false), (false, true)] {
            let extension = extension_for(BridgeOverrides {
                chain_forks,
                instant_locks,
                ..Default::default()
            });
            assert_eq!(
                extension.on_persist_chain_truncation_fn.is_some(),
                chain_forks
            );
            assert_eq!(
                extension
                    .on_persist_wallet_changeset_instant_locks_fn
                    .is_some(),
                instant_locks
            );
        }
    }

    /// The scan-state trio is wired only for a bridge that implements both
    /// its store and its load; one that inherits either gets none of it, so
    /// `FFIPersister` does not attest the capability and each launch reads
    /// the private store from its start.
    #[test]
    fn the_scan_state_slots_are_wired_only_for_a_bridge_that_stores_and_loads_it() {
        for wired in [false, true] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header: false,
                backfill: false,
                private_contact_scan_state: wired,
                asset_lock_operation_ids: false,
                asset_lock_shielded_recipients: false,
                asset_lock_identity_recipients: false,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: false,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(
                extension.on_persist_private_contact_scan_state_fn.is_some(),
                wired
            );
            assert_eq!(
                extension.on_load_private_contact_scan_state_fn.is_some(),
                wired
            );
            assert_eq!(
                extension
                    .on_load_private_contact_scan_state_free_fn
                    .is_some(),
                wired
            );
            assert_eq!(
                extension
                    .on_load_private_contact_scan_state_wallets_fn
                    .is_some(),
                wired
            );
            assert_eq!(
                extension
                    .on_load_private_contact_scan_state_wallets_free_fn
                    .is_some(),
                wired
            );
        }
        assert_eq!(
            unpack_wallet_ids(&[[1u8; 32], [2u8; 32]].concat()),
            Some(vec![[1u8; 32], [2u8; 32]])
        );
        assert_eq!(unpack_wallet_ids(&[]), Some(vec![]));
        assert_eq!(
            unpack_wallet_ids(&[0u8; 33]),
            None,
            "not a whole number of ids"
        );
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[B", "[B", "[B"]), "int"),
            PERSIST_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&[]), "[B"),
            LOAD_PRIVATE_CONTACT_SCAN_STATE_WALLETS_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B"]), "[[B"),
            LOAD_PRIVATE_CONTACT_SCAN_STATE_DESCRIPTOR
        );
    }

    /// The operation-id pair is wired together or not at all: `FFIPersister`
    /// derives `ASSET_LOCK_OPERATION_IDS` from both slots, and a bridge that
    /// inherits either no-op must not attest it.
    #[test]
    fn should_wire_the_operation_id_slots_only_for_a_bridge_that_stores_and_loads_them() {
        for wired in [false, true] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header: false,
                backfill: false,
                private_contact_scan_state: false,
                asset_lock_operation_ids: wired,
                asset_lock_shielded_recipients: false,
                asset_lock_identity_recipients: false,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: false,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(
                extension.on_persist_asset_lock_operation_id_fn.is_some(),
                wired
            );
            assert_eq!(
                extension.on_load_asset_lock_operation_id_fn.is_some(),
                wired
            );
            // The shielded-recipient sidecar is a separate capability this
            // bridge does not implement.
            assert!(extension
                .on_persist_asset_lock_shielded_recipient_fn
                .is_none());
            assert!(extension.on_load_asset_lock_shielded_recipient_fn.is_none());
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[B"]), "int"),
            PERSIST_ASSET_LOCK_OPERATION_ID_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B", "[B"]), "[B"),
            LOAD_ASSET_LOCK_OPERATION_ID_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(
                &names(&["[B", "[B", "[B", "int", "byte", "int", "long", "byte", "[B"]),
                "int"
            ),
            ASSET_LOCK_UPSERT_DESCRIPTOR
        );
    }

    /// The shielded-recipient pair is wired together or not at all, and
    /// apart from the operation-id pair: `FFIPersister` derives
    /// `ASSET_LOCK_SHIELDED_RECIPIENTS` from both slots, and a bridge that
    /// inherits either no-op must not attest it.
    #[test]
    fn should_wire_the_shielded_recipient_slots_only_for_a_bridge_that_stores_and_loads_them() {
        for wired in [false, true] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header: false,
                backfill: false,
                private_contact_scan_state: false,
                asset_lock_operation_ids: false,
                asset_lock_shielded_recipients: wired,
                asset_lock_identity_recipients: false,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: false,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(
                extension
                    .on_persist_asset_lock_shielded_recipient_fn
                    .is_some(),
                wired
            );
            assert_eq!(
                extension.on_load_asset_lock_shielded_recipient_fn.is_some(),
                wired
            );
            assert!(extension.on_persist_asset_lock_operation_id_fn.is_none());
            assert!(extension.on_load_asset_lock_operation_id_fn.is_none());
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[B"]), "int"),
            PERSIST_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B", "[B"]), "[B"),
            LOAD_ASSET_LOCK_SHIELDED_RECIPIENT_DESCRIPTOR
        );
    }

    /// The identity-recipient pair is wired together or not at all, and
    /// apart from the other sidecars; `FFIPersister` attests
    /// `ASSET_LOCK_IDENTITY_RECIPIENTS` (declared by the host) only with both
    /// slots wired, since an inherited no-op store would acknowledge an
    /// assignment it never kept and an inherited load would read every row as
    /// paying no one.
    #[test]
    fn should_wire_the_identity_recipient_slots_only_for_a_bridge_that_stores_and_loads_them() {
        use platform_wallet_ffi::manager::effective_persistence_capabilities;
        use platform_wallet_ffi::{
            PersistenceCapabilitiesFFI, PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS as IDENTITY,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE,
        };
        let declared = PersistenceCapabilitiesFFI {
            version: PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS
                | PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE
                | PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS
                | IDENTITY,
        };
        for wired in [false, true] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header: false,
                backfill: false,
                private_contact_scan_state: false,
                asset_lock_operation_ids: false,
                asset_lock_shielded_recipients: false,
                asset_lock_identity_recipients: wired,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: false,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(
                extension
                    .on_persist_asset_lock_identity_recipient_fn
                    .is_some(),
                wired
            );
            assert_eq!(
                extension.on_load_asset_lock_identity_recipient_fn.is_some(),
                wired
            );
            assert!(extension.on_persist_asset_lock_operation_id_fn.is_none());
            assert!(extension
                .on_persist_asset_lock_shielded_recipient_fn
                .is_none());

            let mut vtable = build_vtable(ptr::null_mut());
            // `release_fn` must not run on the null context.
            vtable.release_fn = None;
            let bits =
                unsafe { effective_persistence_capabilities(vtable, &declared, &extension) }.bits();
            assert_eq!(bits & IDENTITY != 0, wired);
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[B"]), "int"),
            PERSIST_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B", "[B"]), "[B"),
            LOAD_ASSET_LOCK_IDENTITY_RECIPIENT_DESCRIPTOR
        );
    }

    /// The Platform-address-recipient store is wired only for a bridge that
    /// supplies every callback it depends on, and `FFIPersister` attests
    /// `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS` only with it wired and both
    /// the capability and atomic rounds declared: the row and its recipients
    /// arrive in separate callbacks. The load is wired whenever the bridge
    /// has one, so recipients a store holds are never left unread.
    #[test]
    fn should_wire_the_platform_address_recipient_slots_only_for_a_bridge_that_supplies_them() {
        use platform_wallet_ffi::manager::effective_persistence_capabilities;
        use platform_wallet_ffi::{
            PersistenceCapabilitiesFFI, PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS as RECIPIENTS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS as ATOMIC,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE,
        };
        for (stores, loads, declared, attested) in [
            (false, false, ATOMIC | RECIPIENTS, false),
            (false, true, ATOMIC | RECIPIENTS, false),
            (true, true, ATOMIC | RECIPIENTS, true),
            (true, true, RECIPIENTS, false),
            (true, true, ATOMIC, false),
        ] {
            let extension = extension_for(BridgeOverrides {
                asset_lock_platform_address_recipients: stores,
                loads_asset_lock_platform_address_recipients: loads,
                ..BridgeOverrides::default()
            });
            assert_eq!(
                extension
                    .on_persist_asset_lock_platform_address_recipients_fn
                    .is_some(),
                stores
            );
            assert_eq!(
                extension
                    .on_load_asset_lock_platform_address_recipients_fn
                    .is_some(),
                loads
            );
            assert!(extension
                .on_persist_asset_lock_identity_recipient_fn
                .is_none());

            let declared = PersistenceCapabilitiesFFI {
                version: PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
                reserved: 0,
                bits: declared
                    | PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE
                    | PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_ASSET_LOCKS,
            };
            let mut vtable = build_vtable(ptr::null_mut());
            // `release_fn` must not run on the null context.
            vtable.release_fn = None;
            let bits =
                unsafe { effective_persistence_capabilities(vtable, &declared, &extension) }.bits();
            assert_eq!(
                bits & RECIPIENTS != 0,
                attested,
                "stores {stores}, loads {loads}, declared {:#x}",
                declared.bits
            );
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[B"]), "int"),
            PERSIST_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B", "[B"]), "[B"),
            LOAD_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_DESCRIPTOR
        );
    }

    /// A loaded recipient record is accepted only at a length the wallet can
    /// have written and the caller's buffer holds; any other fails the load
    /// before the array is copied.
    #[test]
    fn should_accept_loaded_platform_address_recipients_only_within_the_record_bounds() {
        const MAX: usize = PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN;
        let accepted = platform_address_recipients_length_accepted;
        for length in [1, 25, 5371, MAX as i32] {
            assert!(accepted(length, MAX), "length {length}");
        }
        for length in [0, -1, MAX as i32 + 1, i32::MAX] {
            assert!(!accepted(length, MAX), "length {length}");
            assert!(!accepted(length, usize::MAX), "length {length}");
        }
        assert!(accepted(30, 30));
        assert!(!accepted(31, 30));
    }

    /// A caller that cannot receive the recipients gets a failed load, never
    /// a success that reads as a lock without any.
    #[test]
    fn should_fail_a_platform_address_recipients_load_without_an_output() {
        let wallet_id = [0u8; 32];
        let out_point = [0u8; RAW_OUT_POINT_LEN];
        let mut found = false;
        let mut buffer = [0u8; 64];
        let mut len = 0usize;
        let (found, value, len) = (
            &mut found as *mut bool,
            buffer.as_mut_ptr(),
            &mut len as *mut usize,
        );
        for (found, value, len) in [
            (ptr::null_mut(), value, len),
            (found, ptr::null_mut(), len),
            (found, value, ptr::null_mut()),
        ] {
            let code = unsafe {
                tramp_load_asset_lock_platform_address_recipients(
                    ptr::null_mut(),
                    wallet_id.as_ptr(),
                    out_point.as_ptr(),
                    found,
                    value,
                    64,
                    len,
                )
            };
            assert_eq!(code, ERR_JNI);
        }
    }

    /// The `P2pqkh` address trio is wired only for a bridge that stores and
    /// loads them; `FFIPersister` attests `PLATFORM_P2PQKH_ADDRESSES`
    /// (declared by the host) only with it wired, since an inherited no-op
    /// store would acknowledge an address it never kept.
    #[test]
    fn should_wire_the_p2pqkh_address_slots_only_for_a_bridge_that_stores_and_loads_them() {
        use platform_wallet_ffi::manager::effective_persistence_capabilities;
        use platform_wallet_ffi::{
            PersistenceCapabilitiesFFI, PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES as P2PQKH,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE,
        };
        let declared = PersistenceCapabilitiesFFI {
            version: PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ATOMIC_CHANGESETS
                | PLATFORM_WALLET_PERSISTENCE_CAPABILITY_WALLET_RESTORE
                | P2PQKH,
        };
        for wired in [false, true] {
            let extension = extension_for(BridgeOverrides {
                sweeps: false,
                header: false,
                backfill: false,
                private_contact_scan_state: false,
                asset_lock_operation_ids: false,
                asset_lock_shielded_recipients: false,
                asset_lock_identity_recipients: false,
                asset_lock_platform_address_recipients: false,
                loads_asset_lock_platform_address_recipients: false,
                p2pqkh_addresses: wired,
                tracked_masternodes: false,
                ..Default::default()
            });
            assert_eq!(extension.on_persist_p2pqkh_addresses_fn.is_some(), wired);
            assert_eq!(
                extension.on_load_wallet_p2pqkh_addresses_fn.is_some(),
                wired
            );
            assert_eq!(
                extension.on_load_wallet_p2pqkh_addresses_free_fn.is_some(),
                wired
            );

            let mut vtable = build_vtable(ptr::null_mut());
            // `release_fn` must not run on the null context.
            vtable.release_fn = None;
            let bits =
                unsafe { effective_persistence_capabilities(vtable, &declared, &extension) }.bits();
            assert_eq!(bits & P2PQKH != 0, wired);
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B"]), "int"),
            PERSIST_P2PQKH_ADDRESSES_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B"]), "[B"),
            LOAD_WALLET_P2PQKH_ADDRESSES_DESCRIPTOR
        );
    }

    /// The tracked-masternode trio is wired only for a bridge that stores
    /// and loads the set; `FFIPersister` attests `TRACKED_MASTERNODES`
    /// (declared by the host) only with all three wired, since an inherited
    /// no-op store would acknowledge a set it never kept.
    #[test]
    fn should_wire_the_tracked_masternode_slots_only_for_a_bridge_that_stores_and_loads_them() {
        use platform_wallet_ffi::manager::effective_persistence_capabilities;
        use platform_wallet_ffi::{
            PersistenceCapabilitiesFFI, PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
            PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_MASTERNODES as TRACKED,
        };
        for (declared_bits, wired, attested) in [
            (TRACKED, false, false),
            (0, true, false),
            (TRACKED, true, true),
        ] {
            let declared = PersistenceCapabilitiesFFI {
                version: PLATFORM_WALLET_PERSISTENCE_CAPABILITIES_VERSION,
                reserved: 0,
                bits: declared_bits,
            };
            let extension = extension_for(BridgeOverrides {
                tracked_masternodes: wired,
                ..Default::default()
            });
            assert_eq!(extension.on_persist_tracked_masternodes_fn.is_some(), wired);
            assert_eq!(extension.on_load_tracked_masternodes_fn.is_some(), wired);
            assert_eq!(
                extension.on_load_tracked_masternodes_free_fn.is_some(),
                wired
            );

            let mut vtable = build_vtable(ptr::null_mut());
            // `release_fn` must not run on the null context.
            vtable.release_fn = None;
            let bits =
                unsafe { effective_persistence_capabilities(vtable, &declared, &extension) }.bits();
            assert_eq!(
                bits & TRACKED != 0,
                attested,
                "declared: {declared_bits:#x}, wired: {wired}"
            );
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(
                &names(&[
                    "java.lang.String",
                    "[B",
                    "[Ljava.lang.String;",
                    "[J",
                    "[Ljava.lang.String;",
                ]),
                "int"
            ),
            PERSIST_TRACKED_MASTERNODES_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(
                &names(&["java.lang.String"]),
                "[Lorg.dashfoundation.dashsdk.ffi.TrackedMasternodeData;"
            ),
            LOAD_TRACKED_MASTERNODES_DESCRIPTOR
        );
    }

    /// The rows lent to Rust carry what was staged, a missing label as null,
    /// and the free trampoline reclaims every string.
    #[test]
    fn should_lend_and_reclaim_the_tracked_masternode_rows() {
        let staged = vec![
            TrackedMasternodeStaged {
                pro_tx_hash: [7u8; 32],
                label: Some(CString::new("my node").expect("no NUL")),
                added_at: 1_700_000_000,
                snapshot_json: CString::new("{\"v\":1}").expect("no NUL"),
            },
            TrackedMasternodeStaged {
                pro_tx_hash: [8u8; 32],
                label: None,
                added_at: u64::MAX,
                snapshot_json: CString::new("{}").expect("no NUL"),
            },
        ];
        let (rows, count) = vec_into_raw(seal_tracked_masternodes(staged));
        assert_eq!(count, 2);
        {
            // SAFETY: minted just above, freed below.
            let lent = unsafe { std::slice::from_raw_parts(rows, count) };
            assert_eq!(lent[0].pro_tx_hash, [7u8; 32]);
            assert_eq!(
                unsafe { CStr::from_ptr(lent[0].label) }.to_str(),
                Ok("my node")
            );
            assert_eq!(lent[0].added_at, 1_700_000_000);
            assert_eq!(
                unsafe { CStr::from_ptr(lent[0].snapshot_json) }.to_str(),
                Ok("{\"v\":1}")
            );
            assert!(lent[1].label.is_null());
            assert_eq!(lent[1].added_at, u64::MAX);
        }
        unsafe { tramp_load_tracked_masternodes_free(ptr::null_mut(), rows, count) };
        // Nothing to free is a no-op.
        unsafe { tramp_load_tracked_masternodes_free(ptr::null_mut(), ptr::null(), 0) };
    }

    /// A load of no tracked masternodes hands Rust no array.
    #[test]
    fn should_hand_over_no_array_for_an_empty_tracked_masternode_set() {
        let (rows, count) = vec_into_raw(seal_tracked_masternodes(Vec::new()));
        assert!(rows.is_null());
        assert_eq!(count, 0);
    }

    /// A `P2pqkh` address row survives the packing both ways, flags and
    /// little-endian figures included.
    #[test]
    fn should_round_trip_a_p2pqkh_address_row() {
        let rows = vec![
            P2pqkhAddressEntryFFI {
                account_index: 0x0102_0304,
                key_class: 7,
                address_index: 9,
                key_type: 5,
                used: true,
                has_funds: true,
                nonce: 0xAABB_CCDD,
                balance: u64::MAX - 1,
                as_of_height: 42,
                hash: [0x11; 32],
            },
            P2pqkhAddressEntryFFI {
                account_index: 0,
                key_class: 0,
                address_index: 1,
                key_type: 12,
                used: false,
                has_funds: false,
                nonce: 0,
                balance: 0,
                as_of_height: 0,
                hash: [0x22; 32],
            },
        ];
        let packed = pack_p2pqkh_addresses(&rows);
        assert_eq!(packed.len(), 2 * P2PQKH_ADDRESS_ENTRY_LEN);
        assert_eq!(&packed[..4], &0x0102_0304u32.to_le_bytes());
        assert_eq!(unpack_p2pqkh_addresses(&packed), Some(rows));
        assert_eq!(unpack_p2pqkh_addresses(&[]), Some(Vec::new()));
    }

    /// A loaded array that is not a whole number of rows, or whose flag byte
    /// is neither 0 nor 1, fails the load.
    #[test]
    fn should_refuse_a_malformed_p2pqkh_address_array() {
        let row = P2pqkhAddressEntryFFI {
            account_index: 0,
            key_class: 0,
            address_index: 0,
            key_type: 5,
            used: false,
            has_funds: false,
            nonce: 0,
            balance: 0,
            as_of_height: 0,
            hash: [0; 32],
        };
        let mut packed = pack_p2pqkh_addresses(&[row]);
        assert!(unpack_p2pqkh_addresses(&packed[..packed.len() - 1]).is_none());
        packed[13] = 2;
        assert!(unpack_p2pqkh_addresses(&packed).is_none());
    }

    /// A loaded identity recipient is accepted only at 32 bytes; any other
    /// length fails the load before the array is copied.
    #[test]
    fn should_accept_a_loaded_identity_recipient_only_at_32_bytes() {
        let accepted = sidecar_length_accepted::<ASSET_LOCK_IDENTITY_RECIPIENT_LEN>;
        assert!(accepted(32));
        for length in [0, 31, 33, 43, -1, i32::MAX] {
            assert!(!accepted(length), "length {length}");
        }
    }

    /// A loaded operation id is accepted only at 16 bytes; any other length
    /// fails the load before the array is copied.
    #[test]
    fn should_accept_a_loaded_operation_id_only_at_sixteen_bytes() {
        let accepted = sidecar_length_accepted::<ASSET_LOCK_OPERATION_ID_LEN>;
        assert!(accepted(16));
        for length in [0, 15, 17, -1, i32::MAX] {
            assert!(!accepted(length), "length {length}");
        }
    }

    /// A loaded shielded recipient is accepted only at 43 bytes; any other
    /// length fails the load before the array is copied.
    #[test]
    fn should_accept_a_loaded_shielded_recipient_only_at_43_bytes() {
        let accepted = sidecar_length_accepted::<ASSET_LOCK_SHIELDED_RECIPIENT_LEN>;
        assert!(accepted(43));
        for length in [0, 42, 44, -1, i32::MAX] {
            assert!(!accepted(length), "length {length}");
        }
        assert!(!accepted(16), "an operation id is not a recipient");
    }

    /// A read position and a shielded address survive the packed arrays the
    /// bridge stores and hands back, a full-width position included; an
    /// array that is not a whole number of rows is refused.
    #[test]
    fn the_scan_state_rows_round_trip_through_their_packed_arrays() {
        let positions = [
            PrivateContactRequestsPositionFFI {
                identity_id: [7; 32],
                position: u64::MAX,
                key_fingerprint: [3; 32],
                private_payments_unresolved: true,
            },
            PrivateContactRequestsPositionFFI {
                identity_id: [8; 32],
                position: 12,
                key_fingerprint: [4; 32],
                private_payments_unresolved: false,
            },
        ];
        let addresses = [PrivateShieldedAddressFFI {
            owner_id: [7; 32],
            contact_id: [5; 32],
            address: [9; 43],
        }];
        let packed = pack_private_positions(&positions);
        assert_eq!(packed.len(), 2 * PRIVATE_POSITION_ENTRY_LEN);
        assert_eq!(
            unpack_private_positions(&packed).as_deref(),
            Some(&positions[..])
        );
        let packed = pack_private_addresses(&addresses);
        assert_eq!(packed.len(), PRIVATE_ADDRESS_ENTRY_LEN);
        assert_eq!(
            unpack_private_addresses(&packed).as_deref(),
            Some(&addresses[..])
        );
        assert_eq!(unpack_private_positions(&[]).as_deref(), Some(&[][..]));
        assert!(unpack_private_positions(&[0; PRIVATE_POSITION_ENTRY_LEN + 1]).is_none());
        let mut bad_marker = pack_private_positions(&positions[..1]);
        bad_marker[72] = 2;
        assert!(
            unpack_private_positions(&bad_marker).is_none(),
            "a marker byte other than 0 or 1 is not a row"
        );
        assert!(unpack_private_addresses(&[0; PRIVATE_ADDRESS_ENTRY_LEN - 1]).is_none());
    }

    /// A bridge inheriting the no-op account writers gets neither account
    /// slot, so `FFIPersister` cannot derive `ACCOUNT_ADDRESS_POOLS` and does
    /// not keep outbound-account markers on disk; one implementing both keeps
    /// both slots.
    #[test]
    fn account_writer_slots_follow_the_bridges_overrides() {
        for (registrations, pools) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut vtable = build_vtable(std::ptr::null_mut());
            gate_account_writers(&mut vtable, registrations, pools);
            assert_eq!(
                vtable.on_persist_account_registrations_fn.is_some(),
                registrations
            );
            assert_eq!(vtable.on_persist_account_address_pools_fn.is_some(), pools);
            // `release_fn` must not run on the null context when this drops.
            vtable.release_fn = None;
        }
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(
                &names(&["[B", "byte", "byte", "int", "int", "int", "[B", "[B", "[B"]),
                "int"
            ),
            ACCOUNT_REGISTRATION_DESCRIPTOR
        );
    }

    /// The probe has to recognise a real `onWalletChangesetDashPayBackfill`
    /// override by the descriptor the trampoline calls.
    #[test]
    fn the_backfill_probe_matches_the_called_descriptor() {
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "int", "int", "[B", "int"]), "int"),
            WALLET_CHANGESET_DASHPAY_BACKFILL_DESCRIPTOR
        );
    }

    #[test]
    fn a_height_past_i32_max_is_refused_rather_than_wrapped() {
        assert_eq!(jint_height(0).unwrap(), 0);
        assert_eq!(jint_height(i32::MAX as u32).unwrap(), i32::MAX);
        assert!(jint_height(i32::MAX as u32 + 1).is_err());
        assert!(jint_height(u32::MAX).is_err());
    }

    #[test]
    fn a_null_verdict_buffer_that_claims_entries_fails_the_round() {
        let none: *const UtxoCreditVerdictFFI = ptr::null();
        assert!(unsafe { slice_or_fail(none, 0) }.unwrap().is_empty());
        assert!(unsafe { slice_or_fail(none, 2) }.is_err());
        let values = [7u8, 8];
        assert_eq!(
            unsafe { slice_or_fail(values.as_ptr(), 2) }.unwrap(),
            &values
        );
    }

    #[test]
    fn sweeps_callback_descriptor_ships_flat_arrays_and_an_explicit_height_pair() {
        // walletId, packed txids + count, winner, packed released outpoints
        // + count, (hasWinnerMinedHeight, winnerMinedHeight) — must match
        // `NativePersistenceBridge.onWalletChangesetTransactionsSwept`.
        assert_eq!(WALLET_CHANGESET_SWEEPS_DESCRIPTOR, "([B[BI[B[BIZI)I");
    }

    #[test]
    fn account_balance_callback_descriptor_names_the_account_like_account_begin() {
        // walletId, then the account tuple in `onWalletChangesetAccountBegin`'s
        // order, then confirmed, unconfirmed, immature, locked. Must match
        // `NativePersistenceBridge.onWalletChangesetAccountBalance`.
        assert_eq!(
            WALLET_CHANGESET_ACCOUNT_BALANCE_DESCRIPTOR,
            "([BIBBII[B[BJJJJ)I"
        );
    }

    /// Must match `NativePersistenceBridge.onPersistTransactionAccounting`,
    /// `onLoadCoreHistoryForAccounting` and `onPersistCoreHistoryAccounted`.
    #[test]
    fn should_name_the_accounting_callbacks_by_their_kotlin_signatures() {
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            method_descriptor(&names(&["[B", "[B", "[J", "[I", "[J", "[Z", "int"]), "int"),
            PERSIST_TRANSACTION_ACCOUNTING_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B"]), "[[B"),
            LOAD_CORE_HISTORY_FOR_ACCOUNTING_DESCRIPTOR
        );
        assert_eq!(
            method_descriptor(&names(&["[B"]), "int"),
            PERSIST_CORE_HISTORY_ACCOUNTED_DESCRIPTOR
        );
    }

    /// Rust runs the backfill only for a host with all four slots and the
    /// begin/end pair, so a missing one would silently leave a store's older
    /// transactions without accounting.
    #[test]
    fn should_wire_every_accounting_slot_for_every_bridge() {
        let extension = extension_for(BridgeOverrides {
            sweeps: false,
            header: false,
            backfill: false,
            private_contact_scan_state: false,
            asset_lock_operation_ids: false,
            asset_lock_shielded_recipients: false,
            asset_lock_identity_recipients: false,
            asset_lock_platform_address_recipients: false,
            loads_asset_lock_platform_address_recipients: false,
            p2pqkh_addresses: false,
            tracked_masternodes: false,
            ..Default::default()
        });
        assert!(extension.on_persist_transaction_accounting_fn.is_some());
        assert!(extension.on_load_core_history_for_accounting_fn.is_some());
        assert!(extension
            .on_load_core_history_for_accounting_free_fn
            .is_some());
        assert!(extension.on_persist_core_history_accounted_fn.is_some());
        let callbacks = build_vtable(ptr::null_mut());
        assert!(callbacks.on_changeset_begin_fn.is_some());
        assert!(callbacks.on_changeset_end_fn.is_some());
    }

    /// Two wallets' rows for one txid keep their own sign, direction and fee;
    /// an unknown fee stays distinct from a zero one, and a fee past
    /// `i64::MAX` keeps its bits.
    #[test]
    fn should_pack_accounting_rows_into_parallel_columns() {
        let rows = [
            TransactionAccountingFFI {
                txid: [1; 32],
                net_amount: -1_022_600,
                direction: 1,
                fee: 22_600,
                has_fee: true,
            },
            TransactionAccountingFFI {
                txid: [2; 32],
                net_amount: 1_000_000,
                direction: 0,
                fee: 0,
                has_fee: false,
            },
            TransactionAccountingFFI {
                txid: [3; 32],
                net_amount: i64::MIN,
                direction: 3,
                fee: u64::MAX,
                has_fee: true,
            },
        ];
        assert_eq!(
            TransactionAccountingColumns::from(&rows[..]),
            TransactionAccountingColumns {
                txids: [[1u8; 32], [2; 32], [3; 32]].concat(),
                net_amounts: vec![-1_022_600, 1_000_000, i64::MIN],
                directions: vec![1, 0, 3],
                fees: vec![22_600, 0, -1],
                has_fees: vec![1, 0, 1],
            }
        );
    }

    /// The history loan crosses one row per body, a stub's empty body
    /// included, and its free trampoline takes back exactly what was minted.
    #[test]
    fn should_lend_and_reclaim_the_history_bodies() {
        let (rows, count) = vec_into_raw(core_history_rows(vec![vec![1, 2, 3], Vec::new()]));
        assert_eq!(count, 2);
        let lent = unsafe { slice_or_empty(rows, count) };
        assert_eq!(
            unsafe { slice_or_empty(lent[0].tx_bytes, lent[0].tx_bytes_len) },
            &[1, 2, 3]
        );
        assert!(lent[1].tx_bytes.is_null());
        assert_eq!(lent[1].tx_bytes_len, 0);
        unsafe { tramp_load_core_history_for_accounting_free(ptr::null_mut(), rows, count) };
        // What Rust calls after an answer without rows.
        unsafe { tramp_load_core_history_for_accounting_free(ptr::null_mut(), ptr::null(), 0) };
    }

    #[test]
    fn utxo_verdicts_callback_descriptor_ships_flat_arrays_and_a_count() {
        // walletId, packed 36-byte outpoints, verdict codes, observed-spent
        // heights, count — must match
        // `NativePersistenceBridge.onWalletChangesetUtxoVerdicts`.
        assert_eq!(WALLET_CHANGESET_UTXO_VERDICTS_DESCRIPTOR, "([B[B[B[II)I");
    }

    #[test]
    fn vtable_layout_remains_independent_of_capability_declaration() {
        let callbacks = build_vtable(ptr::null_mut());
        assert!(callbacks.on_changeset_begin_fn.is_some());
        assert!(callbacks.on_changeset_end_fn.is_some());
        assert!(callbacks.on_persist_invitations_fn.is_some());
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn viewing_key_callbacks_are_wired_as_a_paired_fixed_size_contract() {
        let callbacks = build_vtable(ptr::null_mut());
        assert!(callbacks.on_persist_shielded_viewing_keys_fn.is_some());
        assert!(callbacks.on_load_shielded_viewing_keys_fn.is_some());
        assert!(callbacks.on_load_shielded_viewing_keys_free_fn.is_some());

        let rows = vec![ShieldedViewingKeyRestoreFFI {
            wallet_id: [4u8; 32],
            account_index: 7,
            fvk_bytes: [9u8; 96],
        }];
        let (rows, count) = vec_into_raw(rows);
        let restored = unsafe { &*rows };
        assert_eq!(restored.wallet_id, [4u8; 32]);
        assert_eq!(restored.account_index, 7);
        assert_eq!(restored.fvk_bytes, [9u8; 96]);
        unsafe { tramp_load_shielded_viewing_keys_free(ptr::null_mut(), rows, count) };
    }

    #[test]
    fn provider_special_owned_seal_round_trips_valid_consensus_bytes_and_frees() {
        let expected = valid_provider_transaction();
        let (ptr, count) = seal_provider_special_txs(vec![staged(serialize(&expected))]);
        assert_eq!(count, 1);
        let row = unsafe { &*ptr };
        let bytes = unsafe { std::slice::from_raw_parts(row.tx_bytes, row.tx_bytes_len) };
        let decoded: Transaction = deserialize(bytes).expect("valid provider transaction");
        assert_eq!(decoded, expected);
        assert_eq!(row.block_position, 5);
        assert!(row.has_block_position);
        unsafe { free_provider_special_txs(ptr, count) };
    }

    #[test]
    fn provider_special_owned_seal_preserves_malformed_bytes_for_shared_skip_logic() {
        let malformed = vec![0x01, 0x02, 0x03];
        let (ptr, count) = seal_provider_special_txs(vec![staged(malformed.clone())]);
        let row = unsafe { &*ptr };
        let bytes = unsafe { std::slice::from_raw_parts(row.tx_bytes, row.tx_bytes_len) };
        assert_eq!(bytes, malformed);
        assert!(deserialize::<Transaction>(bytes).is_err());
        unsafe { free_provider_special_txs(ptr, count) };
    }

    fn staged_profile(name: &str) -> ContactProfileRestoreStaged {
        let text = |text: &str| Some(CString::new(text).unwrap());
        // Integers, booleans and raw pointers only, so all-zero is a valid row.
        let mut row: ContactProfileRestoreEntryFFI = unsafe { std::mem::zeroed() };
        row.platform_payment_address = [0x5A; 33];
        row.platform_payment_address_len = 33;
        row.platform_payment_address_present = true;
        ContactProfileRestoreStaged {
            row,
            display_name: text(name),
            bio: None,
            avatar_url: text("https://example.com/a.png"),
            public_message: text("gm"),
        }
    }

    fn staged_identity(own: Option<ContactProfileRestoreStaged>) -> IdentityRestoreStaged {
        IdentityRestoreStaged {
            // Integers and raw pointers only, as above.
            entry: unsafe { std::mem::zeroed() },
            dpns_names: Vec::new(),
            keys: Vec::new(),
            contacts: Vec::new(),
            ignored_senders: Vec::new(),
            payments: Vec::new(),
            contact_profiles: vec![staged_profile("Bob")],
            dashpay_profile: own,
        }
    }

    /// The identity's own profile is handed over beside its contacts' profiles, as null when Room
    /// holds none, and the free callback takes both back.
    #[test]
    fn should_hand_over_the_own_profile_and_take_it_back() {
        let entries = seal_wallet_entries(vec![WalletRestoreStaged {
            identities: vec![
                staged_identity(Some(staged_profile("Alice"))),
                staged_identity(None),
            ],
            ..Default::default()
        }]);
        let (entries, count) = vec_into_raw(entries);
        unsafe {
            let text = |text: *const c_char| std::ffi::CStr::from_ptr(text).to_str().unwrap();
            let identities = slice_or_empty((*entries).identities, (*entries).identities_count);
            let own = identities[0]
                .dashpay_profile
                .as_ref()
                .expect("an own profile");
            assert_eq!(text(own.display_name), "Alice");
            assert!(own.bio.is_null());
            assert_eq!(text(own.avatar_url), "https://example.com/a.png");
            assert_eq!(text(own.public_message), "gm");
            assert_eq!(own.platform_payment_address, [0x5A; 33]);
            assert_eq!(own.platform_payment_address_len, 33);
            assert_eq!(identities[0].contact_profiles_count, 1);
            assert_eq!(text((*identities[0].contact_profiles).display_name), "Bob");
            assert!(identities[1].dashpay_profile.is_null());

            tramp_load_wallet_list_free(ptr::null_mut(), entries, count);
        }
    }

    /// The field and the method are found by name and type, and only on a device: hold both to
    /// the Kotlin declarations here.
    #[test]
    fn should_name_the_own_profile_as_the_kotlin_bridge_declares_it() {
        const BRIDGE_KT: &str = include_str!(
            "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/NativePersistenceBridge.kt"
        );
        assert!(
            BRIDGE_KT.contains("@JvmField var dashpayProfile: ContactProfileRestoreData? = null")
        );
        assert!(BRIDGE_KT.contains(
            "open fun onPersistDashpayProfileRemoval(walletId: ByteArray, identityId: ByteArray): Int"
        ));
    }
}
