//! C-ABI types for the shielded sync surface.
//!
//! Defined unconditionally — without the `shielded` Cargo feature
//! the `shielded_sync` module is omitted, but
//! [`EventHandlerCallbacks`](crate::event_handler::EventHandlerCallbacks)
//! still has to carry the `on_shielded_sync_completed_fn` slot so
//! the C struct layout doesn't drift between feature configurations.
//! The types here have no functional dependency on the shielded code
//! path; they're just `#[repr(C)]` data carriers.

use std::os::raw::c_char;

#[cfg(feature = "shielded")]
use platform_wallet::wallet::shielded::{
    IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus, UnresolvedShieldedTransfer,
};

/// Availability of a local ledger, independent of its numeric balance.
/// Interpret this status only after the snapshot function returns Success.
/// The default/reset value is empty allocation storage, not a ledger verdict.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedLocalBalanceStatusFFI {
    #[default]
    Unbound = 0,
    RestoreIncomplete = 1,
    Ready = 2,
}

/// Evidence backing an account's local balance. NoHistory zero is not a
/// successfully scanned or restored zero.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedBalanceSourceFFI {
    #[default]
    NoHistory = 0,
    Restored = 1,
    ScannedThisSession = 2,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedLocalAccountBalanceFFI {
    pub account_index: u32,
    pub spendable_credits: u64,
    /// Credits of the account's unspent notes held by payments that are not
    /// settled yet (`ShieldedLocalAccountBalance::reserved_credits`). Not in
    /// `spendable_credits`, and not gone.
    pub reserved_credits: u64,
    pub last_scanned_index: u64,
    /// Preserves the distinction between no watermark and an explicit zero.
    pub has_last_scanned_index: bool,
    pub source: ShieldedBalanceSourceFFI,
}

/// Owned snapshot. Free it exactly once with
/// `platform_wallet_manager_local_shielded_balance_snapshot_free`; that call
/// frees the flat account array and resets this value to its empty default.
/// After a non-Success result, the output is safe to free but its status and
/// numeric fields must not be interpreted as a successfully read ledger.
#[repr(C)]
#[derive(Debug)]
pub struct ShieldedLocalBalanceSnapshotFFI {
    pub status: ShieldedLocalBalanceStatusFFI,
    pub accounts: *const ShieldedLocalAccountBalanceFFI,
    pub accounts_count: usize,
}

impl Default for ShieldedLocalBalanceSnapshotFFI {
    fn default() -> Self {
        Self {
            status: ShieldedLocalBalanceStatusFFI::Unbound,
            accounts: std::ptr::null(),
            accounts_count: 0,
        }
    }
}

/// One account in a [`ShieldedBalanceUpdateFFI`].
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedBalanceAccountFFI {
    pub account_index: u32,
    /// Credits a send from this account can select now.
    pub spendable_credits: u64,
    /// Credits of the account's unspent notes held by payments that are not
    /// settled yet (`ShieldedLocalAccountBalance::reserved_credits`). Not in
    /// `spendable_credits`, and not gone: they are spent or spendable again
    /// once a shielded sync settles the payment. Show them next to the
    /// balance when not zero.
    pub reserved_credits: u64,
    /// Whether `spendable_credits` is a known amount for this account, as
    /// the wallet decides it (`ShieldedLocalAccountBalance::is_established`).
    /// When false the amount must not be shown as the account's balance. A
    /// host reads this flag and does not derive it from `source`.
    pub established: bool,
    pub last_scanned_index: u64,
    /// Preserves the distinction between no watermark and an explicit zero.
    pub has_last_scanned_index: bool,
    /// What backs the amount, for diagnostics.
    pub source: ShieldedBalanceSourceFFI,
}

/// One wallet's local shielded balance state, pushed by
/// `on_shielded_balance_changed_fn` whenever it changes. Valid only for the
/// duration of the callback: `accounts` is borrowed and must be copied.
///
/// `revision` starts at 1 per wallet and strictly increases; a wallet's
/// updates arrive in revision order, so a host keeps the latest one and holds
/// no balance of its own.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ShieldedBalanceUpdateFFI {
    pub wallet_id: [u8; 32],
    pub revision: u64,
    pub status: ShieldedLocalBalanceStatusFFI,
    /// Spendable credits of the wallet's ordinary accounts, as the wallet
    /// computes them (`ShieldedLocalBalanceSnapshot::ordinary_balance`).
    /// Identity accounts are in `accounts` but not in this total. Zero unless
    /// `status` is Ready, and zero when the total does not fit in `u64`.
    ///
    /// It is the wallet's shielded balance only when
    /// `ordinary_balance_established` is true. When it is false the number is
    /// what is selectable locally so far and may be partial (one ordinary
    /// account restored with 100 and another with no history gives 100), so
    /// it must not be shown as the wallet's balance.
    pub ordinary_spendable_credits: u64,
    /// Credits of the wallet's ordinary accounts held by payments that are
    /// not settled yet: the total of the accounts' `reserved_credits`. Not in
    /// `ordinary_spendable_credits`. Zero unless `status` is Ready, and zero
    /// when either total does not fit in `u64`.
    pub ordinary_reserved_credits: u64,
    /// Whether `ordinary_spendable_credits` is a known balance: every
    /// ordinary account's ledger rests on a restored history or a completed
    /// scan. False for a ledger that holds no history yet (its zero is not a
    /// known zero) and for a total that does not fit in `u64`. Ready only;
    /// false otherwise.
    pub ordinary_balance_established: bool,
    /// Ready only: every bound account, identity accounts included. Borrowed
    /// for the callback; null when `accounts_count` is zero.
    pub accounts: *const ShieldedBalanceAccountFFI,
    pub accounts_count: usize,
}

impl Default for ShieldedBalanceUpdateFFI {
    fn default() -> Self {
        Self {
            wallet_id: [0; 32],
            revision: 0,
            status: ShieldedLocalBalanceStatusFFI::Unbound,
            ordinary_spendable_credits: 0,
            ordinary_reserved_credits: 0,
            ordinary_balance_established: false,
            accounts: std::ptr::null(),
            accounts_count: 0,
        }
    }
}

/// Cached Platform-to-shielded capacity for one payment account.
///
/// The Rust wallet planner computes every field from the same lexicographic
/// candidate set later used by the shield execution path, including the
/// versioned address-input cap. A normal no-capacity state is represented by
/// `can_shield == false`, not by an FFI error; the Success-coded result message
/// carries the optional explanation.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShieldedShieldPreflightFFI {
    pub can_shield: bool,
    pub account_balance_credits: u64,
    pub usable_balance_credits: u64,
    pub fee_reserve_credits: u64,
    pub max_shieldable_credits: u64,
}

/// The most notes a `ShieldedSpendPlanFFI` carries. This is the capacity of the
/// C layout, not a protocol limit: it matches the transition's action cap
/// (`max_shielded_transition_actions`) of every protocol version so far, and a
/// version that raises the cap must raise it too, which changes the layout.
/// Planning fails rather than shorten the list.
pub const SHIELDED_SPEND_PLAN_MAX_NOTES: usize = 16;

/// A shielded spend planned ahead of the spend
/// (`platform_wallet_manager_shielded_plan_spend`): the notes it selects, by
/// count, digest and nullifiers, and their exact fee. All amounts are credits.
///
/// `kind` is the spend's fee kind as `platform_wallet_shielded_estimate_fee`
/// numbers it: `0` transfer, `1` unshield, `2` withdrawal, `4` identity top-up.
/// Pass `digest` to the spend's `_with_plan` export to run exactly this plan:
/// it commits to the protocol version the fee was priced at, the kind (a
/// withdrawal's Core fee rate too), the amount, the fee and the selected notes.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShieldedSpendPlanFFI {
    pub kind: u8,
    /// The Core fee rate a withdrawal (kind `2`) was planned at, `0` for the
    /// other kinds. Pass the same rate to the withdraw `_with_plan` export:
    /// another rate refuses with `ErrorShieldedPlanChanged`.
    pub core_fee_per_byte: u32,
    /// What the spend reserves for the recipient: the amount sent, or for a
    /// withdrawal the reserve for Core, of which the Core fee is taken.
    pub amount: u64,
    /// What the recipient receives: `amount`, except for a withdrawal, where
    /// it is a quote at the plan's protocol version of the output the protocol
    /// pays: `amount` truncated to whole duffs at versions 12 and 13, minus the
    /// Core fee as well from 14. The spend checks `amount` and `fee`, not this:
    /// a withdrawal still queued when a later version pools it is paid at that
    /// version.
    pub recipient_amount: u64,
    /// The exact fee for the selected notes.
    pub fee: u64,
    /// The sum of the selected notes.
    pub total_input: u64,
    /// What leaves the pool: `amount + fee` (any rest returns as change).
    pub total_debited: u64,
    pub note_count: u32,
    pub digest: [u8; 32],
    /// The selected notes' nullifiers, sorted and without repeats. The first
    /// `note_count` entries are set, the rest are zero.
    pub nullifiers: [[u8; 32]; SHIELDED_SPEND_PLAN_MAX_NOTES],
}

/// Per-wallet outcome from a completed shielded sync pass.
///
/// Mirrors
/// [`PlatformAddressSyncWalletResultFFI`](crate::platform_address_sync::PlatformAddressSyncWalletResultFFI)
/// for the shielded path. The status fields encode three states:
///
/// - `success == true`: sync succeeded; the numeric fields are
///   meaningful and `error_message` is NULL.
/// - `skipped == true`: the wallet had no bound shielded sub-wallet
///   so the pass passed it over; `success` is false and
///   `error_message` is NULL.
/// - both flags `false` and `error_message != NULL`: the sync
///   itself failed.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ShieldedSyncWalletResultFFI {
    pub wallet_id: [u8; 32],
    /// `true` only on a successful sync.
    pub success: bool,
    /// `true` if the wallet had no bound shielded sub-wallet (so the
    /// pass simply skipped it). Mutually exclusive with `success`.
    pub skipped: bool,
    /// `true` when `success` is true but the pass was short-circuited
    /// by the caught-up cooldown — no SDK fetch / trial-decrypt /
    /// nullifier scan / balance read ran. When this flag is set,
    /// every numeric field on this struct is zero / default — the
    /// host should preserve its prior cached balance and counters
    /// rather than apply the payload. `false` for every pass that
    /// actually walked Platform.
    pub cooldown_skip: bool,
    /// New decrypted notes detected this pass.
    pub new_notes: u32,
    /// Total encrypted notes scanned (decrypted + skipped).
    pub total_scanned: u64,
    /// Notes newly detected as spent this pass.
    pub newly_spent: u32,
    /// Unspent shielded balance of the wallet's ordinary accounts after the
    /// pass: what a send from those accounts can spend. Identity accounts,
    /// which the wallet binds and scans too, are left out
    /// (`ShieldedSyncSummary::ordinary_balance_total`).
    pub balance: u64,
    /// NUL-terminated UTF-8 error message; valid until the callback
    /// returns. NULL on success and skipped wallets.
    pub error_message: *const c_char,
}

impl Default for ShieldedSyncWalletResultFFI {
    fn default() -> Self {
        Self {
            wallet_id: [0; 32],
            success: false,
            skipped: false,
            cooldown_skip: false,
            new_notes: 0,
            total_scanned: 0,
            newly_spent: 0,
            balance: 0,
            error_message: std::ptr::null(),
        }
    }
}

// Constructors only used by the feature-gated event-handler dispatch.
// Annotated rather than feature-gated at the impl level so the type
// can stay unconditional but the helpers don't generate dead-code
// warnings on no-shielded builds.
#[cfg(feature = "shielded")]
impl ShieldedSyncWalletResultFFI {
    pub(crate) fn skipped(wallet_id: [u8; 32]) -> Self {
        Self {
            wallet_id,
            skipped: true,
            ..Self::default()
        }
    }

    pub(crate) fn err(wallet_id: [u8; 32], error_ptr: *const c_char) -> Self {
        Self {
            wallet_id,
            error_message: error_ptr,
            ..Self::default()
        }
    }
}

/// One durable identity-funded shield recovery record, scoped by the requested
/// wallet id plus `account_index` and `activity_id`. Optional values are absent
/// when the signed record cannot be read. The zero payload of an absent value
/// must not be interpreted as its actual value.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ShieldedIdentityDebitRecoveryRecordFFI {
    pub account_index: u32,
    pub activity_id: [u8; 32],
    pub has_identity_id: bool,
    pub identity_id: [u8; 32],
    pub has_nonce: bool,
    pub nonce: u64,
    pub has_amount: bool,
    pub amount: u64,
    /// 0 Retrying, 1 Parked, 2 Unknown (explicitly abandoned).
    /// This is distinct from the activity-history status tag.
    pub status: u8,
}

#[cfg(feature = "shielded")]
impl From<IdentityDebitRecoveryRecord> for ShieldedIdentityDebitRecoveryRecordFFI {
    fn from(record: IdentityDebitRecoveryRecord) -> Self {
        Self {
            account_index: record.account_index,
            activity_id: record.activity_id,
            has_identity_id: record.identity_id.is_some(),
            identity_id: record.identity_id.unwrap_or_default(),
            has_nonce: record.nonce.is_some(),
            nonce: record.nonce.unwrap_or_default(),
            has_amount: record.amount.is_some(),
            amount: record.amount.unwrap_or_default(),
            status: match record.status {
                IdentityDebitRecoveryStatus::Retrying => 0,
                IdentityDebitRecoveryStatus::Parked => 1,
                IdentityDebitRecoveryStatus::Unknown => 2,
            },
        }
    }
}

/// One shielded transfer whose outcome is not known, as
/// `platform_wallet_manager_shielded_transfer_hold` lists it: it is being
/// sent, or it may have been sent and no proof of its outcome has arrived.
/// An optional value is absent when the wallet cannot read it; the zero
/// payload of an absent value must not be read as its value.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ShieldedUnresolvedTransferFFI {
    /// The shielded account whose notes it spends.
    pub account_index: u32,
    /// The id of its row in the shielded history.
    pub activity_id: [u8; 32],
    /// Whether `recipient` is set. When it is not, the transfer is counted as
    /// paying anyone.
    pub has_recipient: bool,
    /// The raw Orchard address it pays.
    pub recipient: [u8; 43],
    pub has_amount: bool,
    /// The amount it pays, in credits.
    pub amount: u64,
    pub has_fee: bool,
    /// Its fee, in credits.
    pub fee: u64,
    pub has_started_at_ms: bool,
    /// When the wallet recorded it, in milliseconds since the epoch.
    pub started_at_ms: u64,
    /// How far the re-broadcasts of it have come: 0 until a shielded sync
    /// claimed the first one. Not a number of sendings: the first ones move
    /// it one by one, and after those a sync can send once and move it past
    /// several it missed.
    pub rebroadcasts: u32,
}

#[cfg(feature = "shielded")]
impl From<UnresolvedShieldedTransfer> for ShieldedUnresolvedTransferFFI {
    fn from(transfer: UnresolvedShieldedTransfer) -> Self {
        Self {
            account_index: transfer.account_index,
            activity_id: transfer.activity_id,
            has_recipient: transfer.recipient.is_some(),
            recipient: transfer.recipient.unwrap_or([0; 43]),
            has_amount: transfer.amount.is_some(),
            amount: transfer.amount.unwrap_or_default(),
            has_fee: transfer.fee.is_some(),
            fee: transfer.fee.unwrap_or_default(),
            has_started_at_ms: transfer.started_at_ms.is_some(),
            started_at_ms: transfer.started_at_ms.unwrap_or_default(),
            rebroadcasts: transfer.rebroadcasts,
        }
    }
}

#[cfg(all(test, feature = "shielded"))]
mod transfer_hold_tests {
    use super::ShieldedUnresolvedTransferFFI;
    use platform_wallet::wallet::shielded::UnresolvedShieldedTransfer;

    #[test]
    fn should_carry_every_field_of_an_unresolved_transfer() {
        let ffi = ShieldedUnresolvedTransferFFI::from(UnresolvedShieldedTransfer {
            account_index: u32::MAX,
            activity_id: [7; 32],
            recipient: Some([9; 43]),
            amount: Some(u64::MAX),
            fee: Some(5),
            started_at_ms: Some(1_700_000_000_000),
            rebroadcasts: 3,
        });
        assert_eq!(ffi.account_index, u32::MAX);
        assert_eq!(ffi.activity_id, [7; 32]);
        assert!(ffi.has_recipient && ffi.has_amount && ffi.has_fee && ffi.has_started_at_ms);
        assert_eq!(ffi.recipient, [9; 43]);
        assert_eq!(ffi.amount, u64::MAX);
        assert_eq!(ffi.fee, 5);
        assert_eq!(ffi.started_at_ms, 1_700_000_000_000);
        assert_eq!(ffi.rebroadcasts, 3);
    }

    #[test]
    fn should_mark_what_an_unresolved_transfer_does_not_say_as_absent() {
        let ffi = ShieldedUnresolvedTransferFFI::from(UnresolvedShieldedTransfer {
            account_index: 2,
            activity_id: [7; 32],
            recipient: None,
            amount: None,
            fee: None,
            started_at_ms: None,
            rebroadcasts: 0,
        });
        assert_eq!(ffi.account_index, 2);
        assert!(!ffi.has_recipient);
        assert!(!ffi.has_amount);
        assert!(!ffi.has_fee);
        assert!(!ffi.has_started_at_ms);
    }
}

#[cfg(all(test, feature = "shielded"))]
mod recovery_tests {
    use super::ShieldedIdentityDebitRecoveryRecordFFI;
    use platform_wallet::wallet::shielded::{
        IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus,
    };

    #[test]
    fn should_preserve_unreadable_record_scope_without_fabricating_fields() {
        let ffi = ShieldedIdentityDebitRecoveryRecordFFI::from(IdentityDebitRecoveryRecord {
            account_index: 9,
            activity_id: [7; 32],
            identity_id: None,
            nonce: None,
            amount: None,
            status: IdentityDebitRecoveryStatus::Parked,
        });
        assert_eq!(ffi.account_index, 9);
        assert_eq!(ffi.activity_id, [7; 32]);
        assert!(!ffi.has_identity_id);
        assert!(!ffi.has_nonce);
        assert!(!ffi.has_amount);
        assert_eq!(ffi.status, 1);
    }

    #[test]
    fn should_preserve_maximum_values_and_unknown_after_abandonment() {
        let ffi = ShieldedIdentityDebitRecoveryRecordFFI::from(IdentityDebitRecoveryRecord {
            account_index: u32::MAX,
            activity_id: [7; 32],
            identity_id: Some([8; 32]),
            nonce: Some(u64::MAX),
            amount: Some(u64::MAX),
            status: IdentityDebitRecoveryStatus::Unknown,
        });
        assert_eq!(ffi.account_index, u32::MAX);
        assert!(ffi.has_identity_id && ffi.has_nonce && ffi.has_amount);
        assert_eq!(ffi.identity_id, [8; 32]);
        assert_eq!(ffi.nonce, u64::MAX);
        assert_eq!(ffi.amount, u64::MAX);
        assert_eq!(ffi.status, 2);
    }
}
