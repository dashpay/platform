//! FFI bindings for the shielded spend pipeline (transitions
//! 15/16/17/19/20 — shield, transfer, unshield, withdraw,
//! identity-create-from-pool — plus 22, identity top-up from the pool,
//! 26 and 27, token shielded transfer and token unshield to an identity with a
//! pool-paid fee (plus their local fee preview), and 28, token purchase from
//! the pool).
//!
//! Transitions 16/17/19 sign with the bound shielded wallet's
//! Orchard `SpendAuthorizingKey`, which lives on the
//! `OrchardKeySet` cached after [`platform_wallet_manager_bind_shielded`].
//! No host-side `Signer<PlatformAddress>` is required — the host
//! only supplies the recipient + amount (+ core fee rate for
//! withdrawal) and the resulting Halo 2 proof + state transition
//! is built and broadcast on the Rust side.
//!
//! Transition 20 (`identity_create_from_pool` — Shielded→new
//! identity) additionally takes the new identity's public keys plus
//! a host-supplied `Signer<IdentityPublicKey>` for the per-key
//! proofs-of-possession (mirroring address-funded identity
//! registration). The Orchard spend authority is still the bound
//! wallet's own `SpendAuthorizingKey`; only the new identity keys'
//! PoP signatures come from the host signer.
//!
//! Transition 15 (`shield` — Platform→Shielded) additionally
//! takes a host-supplied `Signer<PlatformAddress>` because the
//! input addresses' ECDSA signatures live in the host keychain.
//! Per-input nonces are fetched from Platform inside
//! [`ShieldedWallet::shield`] before building.
//!
//! Type 18 (`shield_from_asset_lock` — Core L1→Shielded) is wired
//! through [`platform_wallet_manager_shielded_fund_from_asset_lock`]
//! and its resume sibling further down. Both follow the
//! address-funding signer pattern: the asset-lock-proof signature
//! is produced by a `MnemonicResolverHandle` so the raw key never
//! crosses the FFI boundary.
//!
//! Feature-gated behind `shielded`. The accompanying
//! [`platform_wallet_shielded_warm_up_prover`] entry-point is
//! also defined here so hosts can pre-build the Halo 2 proving
//! key on a background thread at app startup.
//!
//! [`ShieldedWallet`]: platform_wallet::wallet::shielded::ShieldedWallet
//! [`ShieldedWallet::shield`]: platform_wallet::wallet::shielded::ShieldedWallet::shield

use std::ffi::CStr;
use std::os::raw::{c_char, c_void};
use std::sync::Arc;

use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::shielded::ShieldedMemo;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::ProtocolError;
use key_wallet::bip32::ChildIndex;
use platform_wallet::wallet::asset_lock::AssetLockFunding;
use platform_wallet::wallet::shielded::note_selection::{
    estimate_shield_from_identity_fee, ShieldedFeeKind, ShieldedSpendAmount, ShieldedSpendKind,
    ShieldedSpendPlan,
};
use platform_wallet::wallet::shielded::operations::token_shielded_purchase_availability;
use platform_wallet::wallet::shielded::{
    CachedOrchardProver, SeedPoolOutcome, ShieldedTokenPurchaseAvailability,
    ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome, TokenPoolSpendKind,
};
use platform_wallet::{panicked_payment_class, PaymentDelivery, PlatformWalletError, Written};
use rs_sdk_ffi::{
    MnemonicResolverCoreSigner, MnemonicResolverHandle, SignerHandle, VTableSigner,
    DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX,
};

use crate::asset_lock::fee_ceiling;
use crate::asset_lock::{observer_ref, AssetLockBuiltCallback, AssetLockBuiltFn};
use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::identity_registration_with_signer::{decode_identity_pubkeys, IdentityPubkeyFFI};
use crate::platform_address_types::decode_platform_address_destination;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, run_blocking_to_end, runtime};
use crate::shielded_sync::map_shielded_error;
use crate::shielded_types::{
    ShieldedIdentityDebitRecoveryRecordFFI, ShieldedShieldPreflightFFI, ShieldedSpendPlanFFI,
    ShieldedUnresolvedTransferFFI, SHIELDED_SPEND_PLAN_MAX_NOTES,
};
use crate::types::read_identifier;
use crate::unwrap_result_or_return;
use crate::wait_result::{guarded_write, keep, WritePanic};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

/// The storage bytes of a P2PKH or P2SH `PlatformAddress` (1-byte variant tag + 20-byte hash): what
/// the fixed-size `send_to_address_on_creation_failure_bytes` parameter of
/// [`platform_wallet_manager_shielded_identity_create_from_pool`] reads, as it takes no length.
const FIXED_PLATFORM_ADDRESS_LEN: usize = 21;

/// Parse an optional platform address supplied as raw `PlatformAddress`
/// storage bytes: the type byte and the hash, as `PlatformAddress::to_bytes()`
/// writes them, 21 bytes for a P2PKH or P2SH address and 33 for a P2PQKH or
/// P2PQSH one (the encoding `PlatformAddressWasm` and the Swift wrapper
/// expose). Shared by the `surplus_output` and
/// `send_to_address_on_creation_failure` params; `field_name` names the
/// parameter in any error message.
///
/// `ptr == null` (or `len == 0`) means "no address" → `Ok(None)`.
/// A non-null pointer is read for `len` bytes and decoded with
/// `PlatformAddress::from_bytes_exact`, so bytes past the address are refused
/// rather than dropped; a malformed address is surfaced as an
/// `Err(PlatformWalletFFIResult)` so the caller fails fast rather than
/// building a transition the wallet would reject. Whether the address may be
/// credited is decided later by the wallet and the protocol.
///
/// # Safety
/// When `ptr` is non-null it must point to at least `len` readable
/// bytes for the duration of this call.
unsafe fn parse_optional_platform_address(
    ptr: *const u8,
    len: usize,
    field_name: &str,
) -> Result<Option<PlatformAddress>, PlatformWalletFFIResult> {
    if ptr.is_null() || len == 0 {
        return Ok(None);
    }
    match decode_platform_address_destination(ptr, len) {
        Ok(addr) => Ok(Some(addr)),
        Err(e) => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("{field_name}: {e}"),
        )),
    }
}

/// Decode a REQUIRED `PlatformAddress` from storage bytes at `ptr` for `len` bytes (see
/// [`parse_optional_platform_address`]). A null pointer, a zero length or a malformed address is a
/// hard error. `field_name` names the parameter in errors.
///
/// # Safety
/// `ptr` must be null or point to at least `len` readable bytes for the duration of the call.
unsafe fn parse_required_platform_address(
    ptr: *const u8,
    len: usize,
    field_name: &str,
) -> Result<PlatformAddress, PlatformWalletFFIResult> {
    match parse_optional_platform_address(ptr, len, field_name)? {
        Some(addr) => Ok(addr),
        None => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("{field_name} is required (PlatformAddress storage bytes)"),
        )),
    }
}

/// Build the Halo 2 proving key if it hasn't been built yet, and
/// return once it is built, so the first shielded send doesn't pay
/// the ~30 s build cost. A call made while another one builds the key
/// waits for that build; later calls return at once.
///
/// Blocks the calling thread for the whole build: call it from a
/// background thread, never from the UI thread. The build itself runs
/// on a runtime thread, with the stack it needs.
///
/// Independent of any manager — the cache is a process-global
/// `OnceLock`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_warm_up_prover() {
    if CachedOrchardProver::new().is_ready() {
        return;
    }
    if !run_blocking_to_end(|| CachedOrchardProver::new().warm_up()) {
        tracing::error!("building the shielded proving key panicked");
    }
}

/// Whether the Halo 2 proving key has already been built.
///
/// Useful as a UI indicator ("preparing prover…") before the
/// first shielded send. `false` doesn't mean shielded sends will
/// fail — it just means the next one will pay the ~30s build
/// cost up front.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_prover_is_ready() -> bool {
    CachedOrchardProver::new().is_ready()
}

/// Map a fee `kind` byte to its consensus fee formula, or `None` for an
/// unknown kind. All formulas share the `(num_actions, version) →
/// credits` shape, so the selection is version-independent and testable
/// against any explicit [`PlatformVersion`].
#[allow(clippy::type_complexity)]
fn shielded_fee_formula(
    kind: u8,
) -> Option<
    fn(usize, &dpp::version::PlatformVersion) -> Result<dpp::fee::Credits, PlatformWalletError>,
> {
    match kind {
        0 => Some(|n, pv| ShieldedFeeKind::Base.estimate(n, pv)),
        1 => Some(|n, pv| ShieldedFeeKind::Unshield.estimate(n, pv)),
        2 => Some(|n, pv| ShieldedFeeKind::Withdrawal.estimate(n, pv)),
        3 => Some(estimate_shield_from_identity_fee),
        4 => Some(|n, pv| ShieldedFeeKind::IdentityTopUp.estimate(n, pv)),
        5 => Some(|n, pv| ShieldedFeeKind::TokenPurchase.estimate(n, pv)),
        _ => None,
    }
}

/// Estimate a shielded fee in credits from the action count. For pool spends
/// with archive pricing, this reserves the largest encoded public fields.
/// The wallet prices the actual fields when selecting notes.
///
/// `kind` selects the transition's fee formula:
/// - `0` → ShieldedTransfer / Shield (`compute_minimum_shielded_fee` — the
///   base flat fee; Shield's structure check reserves the same base via
///   `compute_minimum_shielded_fee(2)`),
/// - `1` → Unshield (`compute_shielded_unshield_fee` — base + the flat
///   `AddBalanceToAddress` output-write cost),
/// - `2` → ShieldedWithdrawal (`compute_shielded_withdrawal_fee` — base +
///   the flat Core withdrawal-document cost and, from protocol version 16,
///   the charge for the quorum's threshold signature),
/// - `3` → ShieldFromIdentity (`compute_shielded_identity_balance_write_fee`:
///   the conservative complete-fee floor, compute + note and nullifier write
///   allowance + identity write allowance, that consensus requires the
///   identity to hold on top of the amount; the exact fee is metered at
///   execution),
/// - `4` → IdentityTopUpFromShieldedPool (`compute_shielded_identity_top_up_fee`:
///   base + the flat identity-balance write cost, carved from the value balance),
/// - `5` → TokenPurchaseFromShieldedPool (`compute_token_purchase_from_pool_fee`:
///   the fee paid on top of the price, for the token bundle's two actions and
///   `num_actions` actions in the credit pool fee bundle).
///
/// `num_actions` is the Orchard action count of the bundle the host will
/// build (a single-note spend with change is 2 actions). The manager's
/// network-tracked platform version selects the schedule. If the public
/// fields need fewer bytes, the actual fee can be lower.
///
/// No network round-trip and no wallet resolution — just the handle →
/// version lookup and a pure computation. The version is the one the SDK
/// builds at, its effective version: the network's once a proved answer has
/// shown it, which `platform_wallet_manager_configure_shielded` asks for in
/// the background. Before that, or while no node can be reached, it is the
/// version the SDK starts from, whose fee can be lower; a pinned SDK keeps its
/// pin. The fee is the network's when the SDK's verified protocol version is
/// known and equals its effective one. Writes the fee to `out_fee` and
/// returns `ok()`. An unknown `kind` returns `ErrorInvalidParameter` (and
/// is checked before the handle, so it fails the same way regardless of
/// handle validity); an unknown `handle` returns `ErrorInvalidHandle`; a
/// fee-formula overflow returns `ErrorArithmeticOverflow`. An excessive
/// action count returns `ErrorShieldedSpendTooManyNotes`.
///
/// # Safety
/// `out_fee` must point to 8 writable bytes (a `u64`).
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_estimate_fee(
    handle: Handle,
    kind: u8,
    num_actions: usize,
    out_fee: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_fee);

    let Some(formula) = shielded_fee_formula(kind) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("unknown shielded fee kind {kind} (expected 0/1/2/3/4/5)"),
        );
    };
    let Some(platform_version) =
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.sdk().version())
    else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    match formula(num_actions, platform_version) {
        Ok(credits) => {
            *out_fee = credits;
            PlatformWalletFFIResult::ok()
        }
        Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Overflow(
            message,
        )))) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorArithmeticOverflow,
            message,
        ),
        Err(e) => map_spend_result(Err(e), "shielded fee estimation"),
    }
}

/// Map a spend `kind` byte, numbered as [`shielded_fee_formula`] numbers the
/// spends' fee kinds, to the spend it plans; `None` for any other byte.
/// `core_fee_per_byte` is the Core fee rate of a withdrawal and read for it only.
fn shielded_spend_kind(kind: u8, core_fee_per_byte: u32) -> Option<ShieldedSpendKind> {
    match kind {
        0 => Some(ShieldedSpendKind::Transfer),
        1 => Some(ShieldedSpendKind::Unshield),
        2 => Some(ShieldedSpendKind::Withdrawal { core_fee_per_byte }),
        4 => Some(ShieldedSpendKind::IdentityTopUp),
        _ => None,
    }
}

impl TryFrom<&ShieldedSpendPlan> for ShieldedSpendPlanFFI {
    type Error = PlatformWalletFFIResult;

    /// Refuses a selection the layout cannot hold: the nullifiers are never shortened.
    fn try_from(plan: &ShieldedSpendPlan) -> Result<Self, Self::Error> {
        let mut nullifiers = [[0; 32]; SHIELDED_SPEND_PLAN_MAX_NOTES];
        nullifiers
            .get_mut(..plan.note_count())
            .ok_or_else(|| {
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    format!(
                        "shielded spend plan selects {} notes, more than the {} it can carry",
                        plan.note_count(),
                        SHIELDED_SPEND_PLAN_MAX_NOTES
                    ),
                )
            })?
            .copy_from_slice(&plan.nullifiers);
        Ok(Self {
            kind: match plan.kind {
                ShieldedSpendKind::Transfer => 0,
                ShieldedSpendKind::Unshield => 1,
                ShieldedSpendKind::Withdrawal { .. } => 2,
                ShieldedSpendKind::IdentityTopUp => 4,
            },
            core_fee_per_byte: match plan.kind {
                ShieldedSpendKind::Withdrawal { core_fee_per_byte } => core_fee_per_byte,
                ShieldedSpendKind::Transfer
                | ShieldedSpendKind::Unshield
                | ShieldedSpendKind::IdentityTopUp => 0,
            },
            amount: plan.amount,
            recipient_amount: plan.recipient_amount,
            fee: plan.fee,
            total_input: plan.total_input,
            total_debited: plan.total_debited(),
            // A spend's notes are bounded far below u32::MAX by the transition's action cap.
            note_count: u32::try_from(plan.note_count()).unwrap_or(u32::MAX),
            digest: plan.digest,
            nullifiers,
        })
    }
}

/// Read a 32-byte plan digest.
///
/// # Safety
/// `digest` must point to 32 readable bytes.
pub(crate) unsafe fn read_plan_digest(digest: *const u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    std::ptr::copy_nonoverlapping(digest, out.as_mut_ptr(), 32);
    out
}

/// Plan a shielded spend from `account`'s notes before it is confirmed: the
/// notes the spend would select now and their exact fee, which grows with the
/// number of notes. Nothing is reserved or broadcast.
///
/// `kind` numbers the spend as `platform_wallet_shielded_estimate_fee` does:
/// `0` transfer, `1` unshield, `2` withdrawal, `4` identity top-up (`3`, the
/// shield from an identity, spends no notes). With `sweep_all`, the spend
/// sends the most the largest notes can send after their fee, and `amount` must
/// be `0`; otherwise it sends `amount` credits and the fee comes on top. A
/// sweep takes the notes largest first, at most as many as one transition
/// spends, and a note joins only when it adds more than the fee it costs, so a
/// note worth less than that stays unspent; a withdrawal sweep is also capped
/// at the maximum withdrawal.
/// `core_fee_per_byte` is the Core fee rate of a withdrawal (kind `2`) and is
/// ignored for the other kinds. A withdrawal's `amount` is the reserve for
/// Core, which the spend checks with the fee. The plan's `recipient_amount` is
/// a quote at the plan's protocol version of what reaches the Core address:
/// the reserve truncated to whole duffs at versions 12 and 13, minus the Core
/// fee as well from 14; a withdrawal still queued when a later version pools
/// it is paid at that version. The amount must lie within the protocol bounds for that rate (a
/// withdrawal sweep is capped at the maximum), else
/// `ErrorShieldedWithdrawalAmountOutOfRange`; a rate the protocol refuses (zero,
/// not a Fibonacci number, or above the cap from protocol 14) returns
/// `ErrorWalletOperation`. Run the withdraw export with the same
/// rate: another rate refuses with `ErrorShieldedPlanChanged`.
///
/// A destination-free withdrawal assumes P2PKH. Use
/// [`platform_wallet_manager_shielded_plan_withdrawal`] to confirm a P2SH withdrawal.
///
/// Writes the plan to `out_plan`. Run it with the spend's `_with_plan` export
/// and the plan's `digest`, which refuses with `ErrorShieldedPlanChanged`
/// when the notes moved since or the spend is priced at another protocol
/// version. An unknown `kind`, or a sweep with an amount,
/// returns `ErrorInvalidParameter`; notes that cannot pay the amount and its
/// fee, or a zero amount, return `ErrorWalletOperation`, and an amount only
/// more notes than one transition spends would cover returns
/// `ErrorShieldedSpendTooManyNotes`, as the spends do. A network running a
/// protocol version this SDK has no tables for returns
/// `ErrorNetworkProtocolVersionUnsupported`, as the spends do. A panic inside returns
/// `ErrorWalletOperation`: planning reserves and sends nothing.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `out_plan` must point to a writable `ShieldedSpendPlanFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_plan_spend(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    kind: u8,
    amount: u64,
    sweep_all: bool,
    core_fee_per_byte: u32,
    out_plan: *mut ShieldedSpendPlanFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_plan);
    // Zero the out-param before any other check so a reused struct never
    // keeps a stale digest or fee after an error, a null input included.
    *out_plan = ShieldedSpendPlanFFI::default();
    check_ptr!(wallet_id_bytes);

    let Some(kind) = shielded_spend_kind(kind, core_fee_per_byte) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("unknown shielded spend kind {kind} (expected 0/1/2/4)"),
        );
    };
    plan_spend_inner(
        handle,
        wallet_id_bytes,
        account,
        kind,
        amount,
        sweep_all,
        None,
        out_plan,
    )
}

/// Plan a withdrawal with the exact Core script used by
/// [`platform_wallet_manager_shielded_withdraw_with_plan`]. A sweep takes amount zero.
/// Writes no allocation, reserves no notes and needs no signer.
///
/// # Safety
/// The wallet ID points to 32 readable bytes, the address to a NUL-terminated
/// UTF-8 string, and `out_plan` to a writable `ShieldedSpendPlanFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_plan_withdrawal(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    sweep_all: bool,
    core_fee_per_byte: u32,
    out_plan: *mut ShieldedSpendPlanFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_plan);
    *out_plan = ShieldedSpendPlanFFI::default();
    check_ptr!(wallet_id_bytes);
    check_ptr!(to_core_address_cstr);
    let address = match CStr::from_ptr(to_core_address_cstr).to_str() {
        Ok(address) => address.to_owned(),
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                format!("to_core_address is not valid UTF-8: {e}"),
            )
        }
    };
    plan_spend_inner(
        handle,
        wallet_id_bytes,
        account,
        ShieldedSpendKind::Withdrawal { core_fee_per_byte },
        amount,
        sweep_all,
        Some(address),
        out_plan,
    )
}

/// Both planners check the wallet ID and reset the result before calling this helper.
#[allow(clippy::too_many_arguments)]
unsafe fn plan_spend_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    kind: ShieldedSpendKind,
    amount: u64,
    sweep_all: bool,
    address: Option<String>,
    out_plan: *mut ShieldedSpendPlanFFI,
) -> PlatformWalletFFIResult {
    let amount = match (sweep_all, amount) {
        (false, amount) => ShieldedSpendAmount::Exact(amount),
        (true, 0) => ShieldedSpendAmount::Sweep,
        (true, _) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "a sweep_all plan takes amount 0",
            );
        }
    };
    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

    catch_plan_panic("shielded spend plan", || {
        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(p) => p,
            Err(result) => return result,
        };
        let result = block_on_worker(async move {
            match (kind, address) {
                (ShieldedSpendKind::Withdrawal { core_fee_per_byte }, Some(address)) => {
                    wallet
                        .shielded_plan_withdrawal(
                            &coordinator,
                            account,
                            &address,
                            amount,
                            core_fee_per_byte,
                        )
                        .await
                }
                _ => {
                    wallet
                        .shielded_plan_spend(&coordinator, account, kind, amount)
                        .await
                }
            }
        });
        match result {
            Ok(plan) => match ShieldedSpendPlanFFI::try_from(&plan) {
                Ok(ffi) => {
                    *out_plan = ffi;
                    PlatformWalletFFIResult::ok()
                }
                Err(refusal) => refusal,
            },
            Err(e) => map_spend_result(Err(e), "shielded spend plan"),
        }
    })
}

/// Encode an optional host-supplied memo string into the on-chain
/// 36-byte `DashMemo` layout via [`ShieldedMemo`].
///
/// Rules (the encoding decision lives here on the Rust side, not in
/// the Swift caller):
/// - `None` or an empty string → `ShieldedMemo::Empty` → all-zero
///   36 bytes (identical to today's hardcoded `[0u8; 36]`).
/// - Otherwise a UTF-8 text memo whose byte length must be ≤
///   [`MEMO_PAYLOAD_SIZE`]; over-length is rejected with
///   `ErrorInvalidParameter`.
///
/// Factored out as a pure function so the text→bytes rules are unit
/// testable without a live wallet handle.
pub(crate) fn encode_memo_text(
    memo_text: Option<&str>,
) -> Result<[u8; 36], PlatformWalletFFIResult> {
    match memo_text {
        None | Some("") => Ok(ShieldedMemo::Empty.to_bytes()),
        Some(text) => ShieldedMemo::text(text)
            .map(|memo| memo.to_bytes())
            .map_err(|e| {
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    e.to_string(),
                )
            }),
    }
}

/// Send a shielded → shielded transfer.
///
/// Spends notes from `wallet_id`'s shielded balance and creates a
/// new note for `recipient_raw_43`. `amount` is in credits
/// (1 DASH = 1e11 credits). Errors if the wallet has no bound
/// shielded sub-wallet, no spendable notes, or insufficient
/// shielded balance to cover `amount + estimated_fee`.
///
/// `mnemonic_resolver_handle` supplies the Orchard spend authority:
/// the resolver fires exactly once, the seed is derived in a
/// `Zeroizing` buffer, the account's `SpendAuthorizingKey` is
/// re-derived for this call only, and everything is dropped before
/// this function returns. No spend key is resident between spends
/// (mirror of the transparent `MnemonicResolverCoreSigner` flow).
///
/// `memo_text` is an optional NUL-terminated UTF-8 string attached
/// to the recipient's note. `null` or an empty string means no memo
/// (the all-zero 36-byte memo). A non-empty memo's UTF-8 byte length
/// must be ≤ 32; longer memos are rejected with
/// `ErrorInvalidParameter`. The 36-byte `DashMemo` encoding is done
/// on the Rust side.
///
/// Refused with `ErrorShieldedTransferUnresolved` (133), before the resolver
/// is asked and with nothing sent, while an earlier shielded transfer from
/// this wallet is not settled, whoever this one pays. The wallet holds itself:
/// `platform_wallet_manager_shielded_transfer_hold` lists what holds it, and a
/// host keeps no record of its own.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and outlive this call; the
///   caller retains ownership.
/// - `recipient_raw_43` must point to 43 readable bytes (the
///   recipient's raw Orchard payment address — same shape
///   `platform_wallet_manager_shielded_default_address` returns).
/// - `memo_text`, when non-null, must be a valid NUL-terminated UTF-8
///   C string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_transfer(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_TRANSFER_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_transfer_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                recipient_raw_43,
                amount,
                memo_text,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_transfer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_transfer_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_TRANSFER_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_transfer_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                recipient_raw_43,
                amount,
                memo_text,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_transfer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_transfer_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_transfer_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        recipient_raw_43,
        amount,
        memo_text,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_transfer`] against a plan from
/// [`platform_wallet_manager_shielded_plan_spend`]: when the wallet's notes no
/// longer select the plan `expected_plan_digest` names, the transfer is
/// refused with `ErrorShieldedPlanChanged` before anything is reserved,
/// built or broadcast.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_transfer`], and
/// `expected_plan_digest` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_transfer_with_plan(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    expected_plan_digest: *const u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_TRANSFER_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_transfer_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                recipient_raw_43,
                amount,
                memo_text,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_transfer_with_plan`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_transfer_with_plan_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    expected_plan_digest: *const u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_TRANSFER_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_transfer_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                recipient_raw_43,
                amount,
                memo_text,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_transfer_with_plan`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_transfer_with_plan_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    expected_plan_digest: *const u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(expected_plan_digest);
    let expected_plan = read_plan_digest(expected_plan_digest);
    shielded_transfer_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        recipient_raw_43,
        amount,
        memo_text,
        Some(expected_plan),
        evidence,
    )
}

/// Body of the transfer exports; `expected_plan` is the plan digest, if any.
///
/// # Safety
/// Identical contract to [`platform_wallet_manager_shielded_transfer`].
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_transfer_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    expected_plan: Option<[u8; 32]>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(recipient_raw_43);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let mut recipient = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient.as_mut_ptr(), 43);

    // Decode the optional memo string before resolving the wallet so a
    // malformed memo fails fast without touching wallet state.
    let memo_str = if memo_text.is_null() {
        None
    } else {
        match CStr::from_ptr(memo_text).to_str() {
            Ok(s) => Some(s),
            Err(e) => {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                    format!("memo_text is not valid UTF-8: {e}"),
                );
            }
        }
    };
    let memo = match encode_memo_text(memo_str) {
        Ok(m) => m,
        Err(result) => return result,
    };

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    // A wallet held by an earlier shielded transfer is refused before the
    // resolver is asked, which may prompt the user for the phrase. The
    // transfer itself is admitted, or refused, again when it is sent.
    {
        let (wallet, coordinator) = (Arc::clone(&wallet), Arc::clone(&coordinator));
        let held =
            block_on_worker(
                async move { wallet.ensure_shielded_transfer_not_held(&coordinator).await },
            );
        if let Err(PlatformWalletError::ShieldedTransferUnresolved) = held {
            return map_spend_result(
                Err(PlatformWalletError::ShieldedTransferUnresolved),
                SHIELDED_TRANSFER_OPERATION,
            );
        }
    }

    // Resolve the spend authority per-operation: mnemonic → seed in
    // `Zeroizing` buffers, scrubbed when the worker task drops them.
    let seed = match crate::identity_keys_from_mnemonic::resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id,
    ) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    // Run the proof on a worker thread (8 MB stack). Halo 2 circuit
    // synthesis recurses past the ~512 KB iOS dispatch-thread stack
    // and crashes with EXC_BAD_ACCESS at the first
    // `synthesize(... measure(pass))` call when polled on the
    // calling thread.
    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let r = wallet
            .shielded_transfer_to_with_plan(
                &coordinator,
                seed.as_ref(),
                account,
                &recipient,
                amount,
                memo,
                &prover,
                expected_plan.as_ref(),
            )
            .await;
        poke_sync_on_unconfirmed(&r, handle);
        r
    });
    kept_spend_result(evidence, result, SHIELDED_TRANSFER_OPERATION)
}

/// Unshield to a Platform address. V0 signs `amount` plus the quoted fee.
/// A fee change while queued changes the recipient credit because the
/// execution block's fee is deducted from that signed total.
///
/// `to_platform_addr_cstr` is the recipient as a NUL-terminated
/// UTF-8 bech32m string (e.g. `"dash1..."` on mainnet,
/// `"tdash1..."` on testnet). The Rust side parses it via
/// `PlatformAddress::from_bech32m_string` so hosts don't have to
/// hand-roll the bincode storage variant tag (`0x00`/`0x01`),
/// which differs from the bech32m payload's type byte
/// (`0xb0`/`0x80`).
///
/// `mnemonic_resolver_handle` supplies the per-operation Orchard
/// spend authority (see `platform_wallet_manager_shielded_transfer`).
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and outlive this call; the
///   caller retains ownership.
/// - `to_platform_addr_cstr` must be a valid NUL-terminated UTF-8
///   C string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_unshield(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_UNSHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_unshield_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_platform_addr_cstr,
                amount,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_unshield`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_unshield_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_UNSHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_unshield_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_platform_addr_cstr,
                amount,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_unshield`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn shielded_unshield_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_unshield_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        to_platform_addr_cstr,
        amount,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_unshield`] against a plan, refused as
/// [`platform_wallet_manager_shielded_transfer_with_plan`] is when it moved.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_unshield`], and
/// `expected_plan_digest` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_unshield_with_plan(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    expected_plan_digest: *const u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_UNSHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_unshield_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_platform_addr_cstr,
                amount,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_unshield_with_plan`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_unshield_with_plan_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    expected_plan_digest: *const u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_UNSHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_unshield_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_platform_addr_cstr,
                amount,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_unshield_with_plan`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_unshield_with_plan_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    expected_plan_digest: *const u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(expected_plan_digest);
    let expected_plan = read_plan_digest(expected_plan_digest);
    shielded_unshield_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        to_platform_addr_cstr,
        amount,
        Some(expected_plan),
        evidence,
    )
}

/// Body of the unshield exports; `expected_plan` is the plan digest, if any.
///
/// # Safety
/// Identical contract to [`platform_wallet_manager_shielded_unshield`].
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_unshield_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_platform_addr_cstr: *const c_char,
    amount: u64,
    expected_plan: Option<[u8; 32]>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(to_platform_addr_cstr);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let to_addr_str = match CStr::from_ptr(to_platform_addr_cstr).to_str() {
        Ok(s) => s.to_string(),
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                format!("to_platform_addr is not valid UTF-8: {e}"),
            );
        }
    };

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    let seed = match crate::identity_keys_from_mnemonic::resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id,
    ) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let r = wallet
            .shielded_unshield_to_with_plan(
                &coordinator,
                seed.as_ref(),
                account,
                &to_addr_str,
                amount,
                &prover,
                expected_plan.as_ref(),
            )
            .await;
        poke_sync_on_unconfirmed(&r, handle);
        r
    });
    kept_spend_result(evidence, result, SHIELDED_UNSHIELD_OPERATION)
}

/// Withdraw: spend shielded notes and send `amount` credits to a
/// Core L1 address. `to_core_address_cstr` is the address as a
/// Base58Check NUL-terminated UTF-8 string (e.g.
/// `"yL...."` on testnet); the Rust side parses it and verifies
/// the network matches the wallet's. `core_fee_per_byte` is the
/// L1 fee rate in duffs/byte: a non-zero Fibonacci number, usually
/// `platform_wallet_default_withdrawal_core_fee_per_byte()`.
///
/// `mnemonic_resolver_handle` supplies the per-operation Orchard
/// spend authority (see `platform_wallet_manager_shielded_transfer`).
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and outlive this call; the
///   caller retains ownership.
/// - `to_core_address_cstr` must be a valid NUL-terminated UTF-8
///   C string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_withdraw(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_WITHDRAW_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_withdraw_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_core_address_cstr,
                amount,
                core_fee_per_byte,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_withdraw`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_withdraw_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_WITHDRAW_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_withdraw_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_core_address_cstr,
                amount,
                core_fee_per_byte,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_withdraw`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_withdraw_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_withdraw_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        to_core_address_cstr,
        amount,
        core_fee_per_byte,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_withdraw`] against a plan, refused as
/// [`platform_wallet_manager_shielded_transfer_with_plan`] is when it moved.
/// `core_fee_per_byte` must be the plan's `core_fee_per_byte`: another rate
/// refuses with `ErrorShieldedPlanChanged`.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_withdraw`], and
/// `expected_plan_digest` must point to 32 readable bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_withdraw_with_plan(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    expected_plan_digest: *const u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_WITHDRAW_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_withdraw_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_core_address_cstr,
                amount,
                core_fee_per_byte,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_withdraw_with_plan`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_withdraw_with_plan_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    expected_plan_digest: *const u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELDED_WITHDRAW_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_withdraw_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                to_core_address_cstr,
                amount,
                core_fee_per_byte,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_withdraw_with_plan`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_withdraw_with_plan_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    expected_plan_digest: *const u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(expected_plan_digest);
    let expected_plan = read_plan_digest(expected_plan_digest);
    shielded_withdraw_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        to_core_address_cstr,
        amount,
        core_fee_per_byte,
        Some(expected_plan),
        evidence,
    )
}

/// Body of the withdraw exports; `expected_plan` is the plan digest, if any.
///
/// # Safety
/// Identical contract to [`platform_wallet_manager_shielded_withdraw`].
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_withdraw_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    to_core_address_cstr: *const c_char,
    amount: u64,
    core_fee_per_byte: u32,
    expected_plan: Option<[u8; 32]>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(to_core_address_cstr);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let to_core = match CStr::from_ptr(to_core_address_cstr).to_str() {
        Ok(s) => s.to_string(),
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                format!("to_core_address is not valid UTF-8: {e}"),
            );
        }
    };

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    let seed = match crate::identity_keys_from_mnemonic::resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id,
    ) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let r = wallet
            .shielded_withdraw_to_with_plan(
                &coordinator,
                seed.as_ref(),
                account,
                &to_core,
                amount,
                core_fee_per_byte,
                &prover,
                expected_plan.as_ref(),
            )
            .await;
        poke_sync_on_unconfirmed(&r, handle);
        r
    });
    kept_spend_result(evidence, result, SHIELDED_WITHDRAW_OPERATION)
}

/// On the AMBIGUOUS outcome (broadcast accepted, result unconfirmed),
/// kick an immediate forced shielded sync so the first re-drive check —
/// nullifier re-check, then re-broadcast of the persisted transition —
/// happens now instead of at the next background tick.
///
/// Routed through the manager's [`ShieldedSyncManager::sync_now`] so the
/// pass respects the same `is_syncing` CAS + `quiescing` drain barrier as
/// the periodic loop and the host's Sync Now button — a raw
/// `coordinator.sync(...)` here would race both. `force = true` bypasses
/// only the caught-up cooldown, never the serialization gate. If a pass
/// is already in flight the poke no-ops (empty summary) and the next
/// tick's pass picks the redrive up — that pass's pre-scan snapshot may
/// predate this arm, which is fine.
///
/// Fire-and-forget: the spend's own result is already decided and the
/// sync pass owns resolution from here (`redrive_pending_spends` + the
/// prune backstop); the pass outcome is logged, not surfaced.
///
/// [`ShieldedSyncManager::sync_now`]: platform_wallet::manager::shielded_sync::ShieldedSyncManager::sync_now
pub(crate) fn poke_sync_on_unconfirmed<T>(result: &Result<T, PlatformWalletError>, handle: Handle) {
    let ambiguous = matches!(
        result,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            | Err(PlatformWalletError::ShieldedBroadcastUnconfirmed { .. })
    );
    if !ambiguous {
        return;
    }
    let Some(sync_manager) =
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.shielded_sync_arc())
    else {
        return;
    };
    runtime().spawn(async move {
        let summary = sync_manager.sync_now(true).await;
        if summary.sync_unix_seconds == 0 {
            tracing::debug!(
                "post-unconfirmed shielded sync poke skipped (a pass was already in flight                  or shielded is unconfigured); the next pass owns the re-drive"
            );
        } else {
            tracing::debug!(
                wallets = summary.wallet_results.len(),
                "post-unconfirmed shielded sync pass completed"
            );
        }
    });
}

/// Map a shielded operation outcome (shield / unshield / transfer /
/// withdraw) to a typed FFI result, mirroring the identity-create sibling's
/// code split so hosts can tell "definitively failed" from
/// "may have executed, do NOT retry".
///
/// Every failure carries its error's own payment-delivery class, so the
/// arms that fold an error into a shared code (`ErrorWalletOperation`) keep
/// whether it may have left the wallet. It carries its error's consensus
/// refusal too, so a host can show why Platform refused a payment that still
/// reads as possibly sent.
pub(crate) fn map_spend_result(
    result: Result<(), PlatformWalletError>,
    operation: &str,
) -> PlatformWalletFFIResult {
    let Err(error) = result else {
        return PlatformWalletFFIResult::ok();
    };
    let class = payment_class(&error);
    let refusal = error.consensus_error().cloned();
    let mapped = spend_result_code(Err(error), class.0, operation).with_payment_class(class);
    match refusal {
        Some(refusal) => mapped.with_consensus_error(&refusal),
        None => mapped,
    }
}

/// The code and message [`map_spend_result`] reports for `result`. The source
/// of a payment-class wrapper picks the code and the detail; `delivery`, the
/// class the result carries, picks the outcome wording.
fn spend_result_code(
    result: Result<(), PlatformWalletError>,
    delivery: PaymentDelivery,
    operation: &str,
) -> PlatformWalletFFIResult {
    match result {
        Ok(()) => PlatformWalletFFIResult::ok(),
        // A refusal the wallet proved came before the dispatch, or one that
        // followed it, keeps its source's code, as through the blanket
        // conversion; its class (`NotSent`, or `MaybeSent` and the held lock)
        // is the wrapper's, stamped by `map_spend_result`.
        Err(PlatformWalletError::RefusedBeforeDispatch { source })
        | Err(PlatformWalletError::PaymentAlreadyDispatched { source, .. }) => {
            spend_result_code(Err(*source), delivery, operation)
        }
        // Outcome not known: a dispatch may have reached a node and the
        // execution result couldn't be confirmed, so the host must NOT
        // re-submit. For the spend-based operations the notes stay reserved
        // wallet-side, with the recovery record saved before the broadcast;
        // a shield of public credits is a pending operation of the wallet. A
        // sync can confirm a transition that landed, never rule it out by its
        // absence; the typed Display already carries the operation name and
        // guidance.
        // A broadcast that may have been delivered reads the same: it may
        // still execute, so its notes and recovery record stay, and a host
        // must not pay again.
        Err(e @ PlatformWalletError::ShieldedSpendUnconfirmed { .. })
        | Err(e @ PlatformWalletError::ShieldedBroadcastMaybeDelivered(_)) => {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                e.to_string(),
            )
        }
        // An earlier identity debit is unresolved; this request was never
        // built or broadcast. Preserve that distinction from an unconfirmed
        // submission so hosts can wait for the original payment's sync.
        Err(e @ PlatformWalletError::ShieldedIdentityDebitPending { .. })
        // A shield from an identity is a pending operation. An earlier one that
        // is not resolved, or that this request found executed or closed with no
        // outcome, and a store that cannot record the new one: nothing was
        // signed or sent, with the codes every pending operation reports.
        | Err(e @ PlatformWalletError::PendingOperationInProgress { .. })
        | Err(e @ PlatformWalletError::EarlierOperationExecuted { .. })
        | Err(e @ PlatformWalletError::EarlierOperationUnattributed { .. })
        | Err(e @ PlatformWalletError::PendingOperationStore(..))
        // An identity shield whose proved balance cannot cover the amount and
        // fee: refused before anything was armed or broadcast, code 39 with the
        // figures in the stable JSON detail.
        | Err(e @ PlatformWalletError::InsufficientIdentityCredits { .. })
        // No balance for the identity on Platform yet (right after
        // registration): refused before anything was armed, code 58, retry.
        | Err(e @ PlatformWalletError::IdentityBalanceUnavailable(..))
        | Err(e @ PlatformWalletError::ShieldedRecoveryCorrupted { .. })
        | Err(e @ PlatformWalletError::ShieldedRecoveryKeysRequired { .. }) => e.into(),
        // A private contact request in flight, or paid and not yet read back
        // from the store: nothing new was paid, and a later private sync
        // settles it, so it keeps its own pending code; unrestored private
        // payments keep theirs, and so does a persister that cannot keep a
        // private payment's recovery marker. A wallet removed before the
        // payment started keeps the lifecycle refusal code (`NotFound`) every
        // other export gives it. A protocol-version refusal from the store
        // read before any payment keeps the blanket conversion's split: a
        // lasting refusal is `ErrorProtocolVersionNotActive`, a transient one
        // the catch-all.
        // So does a public request to the pair whose outcome is unconfirmed,
        // which holds the private send and accepts as it holds a public one.
        // So does a private store read that did not finish before deciding
        // (nothing reserved or sent), and a pair whose requests came or went
        // privately, which the in-kind accept can raise.
        Err(e @ PlatformWalletError::PrivateContactRequestPending(..))
        | Err(e @ PlatformWalletError::PublicContactRequestUnconfirmed(..))
        // A public request the send found delivered: recorded, and nothing
        // signed or paid, with its own code so a host can say the pair is
        // linked on chain already.
        | Err(e @ PlatformWalletError::PublicContactRequestAlreadyDelivered(..))
        | Err(e @ PlatformWalletError::PrivateContactStoreNotRead(..))
        | Err(e @ PlatformWalletError::PrivateContactRequestNeedsPrivateReply(..))
        | Err(e @ PlatformWalletError::PrivateContactPaymentsNotRestored)
        | Err(e @ PlatformWalletError::PrivateContactRecoveryUnsupported)
        | Err(e @ PlatformWalletError::WalletRemovedBeforeSend(..))
        // A private contact request whose document type the network's
        // DashPay closes to new entries: refused before anything was
        // signed, sealed or paid, with the code a public request gets.
        | Err(e @ PlatformWalletError::DocumentTypeClosedToNewDocuments { .. })
        // A shielded tip refused before anything was selected, built or
        // sent, while another tip is being sent or an earlier payment to the
        // recipient may still execute: its own code, never the unconfirmed
        // one.
        | Err(e @ PlatformWalletError::ShieldedTipPending)
        // A shielded transfer, or a shield to the recipient of one, refused
        // before anything was selected, built or sent while an earlier
        // shielded transfer of the wallet is not settled: its own code, never
        // the unconfirmed one, which is what the earlier transfer returned.
        | Err(e @ PlatformWalletError::ShieldedTransferUnresolved)
        | Err(e @ PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { .. })) => {
            e.into()
        }
        // A key exchange, or a contact request through one, the wallet refused
        // before anything was paid or sent
        // (`platform_wallet_manager_send_key_exchange`): it keeps the code the
        // blanket conversion gives it, with its own class, rather than the
        // generic `ErrorWalletOperation` below.
        Err(e @ PlatformWalletError::ContactCodeRecipientMismatch { .. })
        | Err(e @ PlatformWalletError::KeyExchangeNoShieldedFunds { .. })
        | Err(e @ PlatformWalletError::IdentityLookupFailed { .. })
        | Err(e @ PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSigningKeyMissing { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSigningKeyNotHeld { .. })
        | Err(e @ PlatformWalletError::KeyExchangeRecipientKeyMissing { .. })
        | Err(e @ PlatformWalletError::KeyExchangeRecipientNotFound { .. })
        | Err(e @ PlatformWalletError::KeyExchangeRecipientKeysUnsettled { .. })
        | Err(e @ PlatformWalletError::KeyExchangeProofStale { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSameIdentity)
        | Err(e @ PlatformWalletError::KeyExchangePending { .. })
        | Err(e @ PlatformWalletError::KeyExchangeAlreadyEstablished { .. })
        | Err(e @ PlatformWalletError::KeyExchangeScanBehind { .. })
        | Err(e @ PlatformWalletError::KeyExchangeNotSealed(..))
        | Err(e @ PlatformWalletError::KeyExchangeKeyNoLongerInForce { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSigningTurnedOff { .. })
        | Err(e @ PlatformWalletError::KeyExchangeRequestsUsedUp { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed { .. })
        | Err(e @ PlatformWalletError::KeyExchangeSigningCutOffStale { .. }) => e.into(),
        // The notes moved since the spend was planned: nothing was reserved
        // or built; the host plans again and confirms the new fee.
        Err(e @ PlatformWalletError::ShieldedPlanChanged { .. }) => e.into(),
        // A shield from Platform addresses would keep more for its fee than
        // the limit it was given: nothing was signed, proved or sent; the
        // host shows the fee in the JSON detail and shields again with it.
        Err(e @ PlatformWalletError::AddressFeeAboveLimit { .. }) => e.into(),
        // Notes of the account are held by a payment that is not settled yet:
        // nothing was reserved or built; a shielded sync settles that payment.
        Err(e @ PlatformWalletError::ShieldedBalanceHeld { .. }) => e.into(),
        // More notes than one transition spends: nothing was reserved or
        // built; a smaller amount fits.
        Err(e @ PlatformWalletError::ShieldedSpendTooManyNotes { .. }) => e.into(),
        // A withdrawal amount outside the protocol bounds for its Core fee
        // rate: nothing was reserved or built; another amount fits.
        Err(e @ PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { .. }) => e.into(),
        // The network runs a protocol version this SDK cannot price at:
        // nothing was reserved or built; only an app update lifts it.
        Err(e @ PlatformWalletError::NetworkProtocolVersionUnsupported { .. }) => e.into(),
        // Retryable: the wallet couldn't build the spend against any
        // Platform-recorded anchor yet (its commitment tree is mid-block after
        // an index-chunk sync). Nothing was broadcast and the notes were
        // released, so the host may retry after the next shielded sync.
        Err(e @ PlatformWalletError::ShieldedNoRecordedAnchor(_)) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorShieldedNoRecordedAnchor,
            retry_after_sync_message(&e),
        ),
        // Retryable: no checkpoint of the local commitment tree covers a
        // selected note yet, or a token pool note is past the leaves its scan
        // kept. Refused while the spend was assembled, before the proof and
        // the broadcast, with the notes released. For a credit pool note the
        // next shielded sync checkpoints the tree; a token pool gap before the
        // scan's resume point needs a scan that starts at or before it (see
        // `ErrorShieldedMerkleWitnessUnavailable`). The message is the wallet's
        // diagnostic, which says which of those applies, without code 19's
        // "try again shortly". A store that cannot produce the path is
        // `ShieldedStoreError` and keeps the generic code below.
        Err(e @ PlatformWalletError::ShieldedMerkleWitnessUnavailable(_)) => {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable,
                e.to_string(),
            )
        }
        // Definitive failure: the transition never left the wallet (refused
        // before anything was sent); a spend's notes were released and the
        // host may retry.
        Err(e @ PlatformWalletError::ShieldedBroadcastFailed(_)) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed,
            outcome_message_of(delivery, operation, &e),
        ),
        // An address-nonce mismatch keeps its own code. It proves nothing about
        // an earlier dispatch, and a fresh nonce could sign a second payment:
        // the host reconciles the original operation first.
        // No operation mapped here reports it today: a shield from Platform
        // addresses reads an endpoint's nonce verdict on a dispatched shield
        // as unconfirmed, above. The arm keeps the code from regressing to the
        // generic `ErrorWalletOperation` below if one does.
        Err(e @ PlatformWalletError::AddressNonceMismatch { .. }) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorAddressNonceMismatch,
            outcome_message_of(delivery, operation, &e),
        ),
        // The cached Platform Payment-account set no longer covers the
        // requested claim plus input-0's fee reserve. Keep this distinct from
        // generic wallet-operation failures so hosts can refresh preflight and
        // re-confirm a smaller amount instead of retrying unchanged.
        Err(e @ PlatformWalletError::PlatformShieldCapacityExceeded { .. }) => {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorShieldedInsufficientBalance,
                outcome_message_of(delivery, operation, &e),
            )
        }
        // A structured key-unavailable signer completion that the wallet layer
        // preserved verbatim under `Sdk` (`preserve_signer_key_unavailable_or`,
        // reached by the identity-signed shield from identity). Restore code 31
        // here as the blanket `From` conversion does, so hosts route to key
        // repair instead of reading a generic wallet failure. Structural
        // position-0 check only, never a substring sniff of the rendering.
        // The SDK's unconfirmed outcome (`StateTransitionResultUnconfirmed`)
        // that reached here unclassified: the transition may have executed,
        // so it keeps the blanket conversion's unconfirmed code rather than
        // reading as a failure a host may retry.
        Err(e)
            if matches!(
                &e,
                PlatformWalletError::Sdk(source) if source.is_state_transition_result_unconfirmed()
            ) =>
        {
            e.into()
        }
        Err(e) if is_preserved_signer_key_unavailable(&e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable,
            outcome_message_of(delivery, operation, &e),
        ),
        Err(e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            outcome_message_of(delivery, operation, &e),
        ),
    }
}

/// True when `error` is a key-unavailable signer completion the wallet layer
/// preserved under `Sdk`: the reserved marker at position 0 of a
/// `ProtocolError::Generic` payload (never a substring of the rendering).
fn is_preserved_signer_key_unavailable(error: &PlatformWalletError) -> bool {
    matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(s)))
            if s.starts_with(DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX)
    )
}

/// Post-panic guidance for the note-spending exports. Paired with
/// `ErrorShieldedSpendUnconfirmed` in [`catch_spend_panic`].
const SPEND_PANIC_GUIDANCE: &str = "The spend may or may not have been broadcast — do NOT \
     retry until the original operation is reconciled: a shielded sync can confirm it, but \
     not seeing it yet does not prove it failed.";

/// What each of these exports is called in a refusal and in the report of a panic. An export
/// gives its name to `guarded_write`, which catches a panic from its body, and the body gives
/// the same name to its own refusals.
pub(crate) const SHIELDED_TRANSFER_OPERATION: &str = "shielded transfer";
pub(crate) const SHIELDED_UNSHIELD_OPERATION: &str = "shielded unshield";
pub(crate) const SHIELDED_WITHDRAW_OPERATION: &str = "shielded withdraw";
pub(crate) const SHIELD_OPERATION: &str = "shielded shield";
pub(crate) const SHIELD_TO_RECIPIENT_OPERATION: &str = "shielded shield to recipient";
pub(crate) const SHIELD_FROM_IDENTITY_OPERATION: &str = "shielded deposit from identity";
pub(crate) const SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION: &str =
    "shielded deposit from identity to recipient";
pub(crate) const IDENTITY_TOP_UP_FROM_POOL_OPERATION: &str = "shielded identity top up from pool";

/// The result of a shielded write whose value the host is not handed, for both of its exported
/// forms: on success the evidence of its wait is kept before success is reported
/// ([`keep`]), and a failure is mapped as [`map_spend_result`] maps it, with no evidence.
pub(crate) fn kept_spend_result<T>(
    evidence: &mut WaitEvidence,
    result: Result<Written<T>, PlatformWalletError>,
    operation: &str,
) -> PlatformWalletFFIResult {
    map_spend_result(
        result.map(|written| {
            keep(evidence, written);
        }),
        operation,
    )
}

/// The result of a shield from an identity, for both of its exported forms: on success the
/// evidence of its wait is kept, then the identity's proved balance is written to
/// `out_new_balance` when that is not null. A failure is mapped as [`map_spend_result`] maps
/// it, with no evidence and `out_new_balance` untouched.
///
/// # Safety
/// `out_new_balance` is null or points to a writable `u64`.
pub(crate) unsafe fn kept_shield_from_identity_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<Credits>, PlatformWalletError>,
    out_new_balance: *mut u64,
    operation: &str,
) -> PlatformWalletFFIResult {
    match result {
        Ok(shielded) => {
            let new_balance = keep(evidence, shielded);
            if !out_new_balance.is_null() {
                *out_new_balance = new_balance;
            }
            PlatformWalletFFIResult::ok()
        }
        Err(e) => map_spend_result(Err(e), operation),
    }
}

/// The result of a shielded identity create, for both of its exported forms: on success the
/// evidence of the create is kept, and the identity id is written to `out_identity_id` when
/// there is one to write ([`map_identity_create_result`]: on success, and on the unconfirmed
/// outcome, which hands out no evidence).
///
/// # Safety
/// `out_identity_id` points to 32 writable bytes.
pub(crate) unsafe fn kept_identity_create_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<Identifier>, PlatformWalletError>,
    out_identity_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    let (mapped, identity_id) =
        map_identity_create_result(result.map(|created| keep(evidence, created)));
    // The caller's buffer may be uninitialized, so it is only ever written through the raw
    // pointer, never borrowed as `&mut [u8; 32]`, and only when there is an id to write.
    if let Some(identity_id) = identity_id {
        out_identity_id.write(identity_id);
    }
    mapped
}

/// The result of a token purchase paid from the credit pool, for both of its exported forms:
/// the evidence of an accepted purchase is kept, then the result is mapped
/// ([`map_token_purchase_result`]).
pub(crate) fn kept_token_purchase_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<ShieldedTokenPurchaseOutcome>, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    map_token_purchase_result(result.map(|purchased| keep(evidence, purchased)))
}

/// The result of a spend of a token pool's notes, reported as `operation`, for both of its
/// exported forms: the evidence of an accepted spend is kept, then the result is mapped
/// ([`map_token_spend_result`]).
pub(crate) fn kept_token_spend_result(
    evidence: &mut WaitEvidence,
    operation: &str,
    result: Result<Written<ShieldedTokenSpendOutcome>, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    map_token_spend_result(operation, result.map(|spent| keep(evidence, spent)))
}

/// The result of a shield from an asset lock, reported as `operation`, for both of its
/// exported forms: the evidence of the funding is kept, then the result is mapped
/// ([`map_asset_lock_funding_result`]).
pub(crate) fn kept_asset_lock_funding_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<()>, PlatformWalletError>,
    operation: &str,
) -> PlatformWalletFFIResult {
    map_asset_lock_funding_result(result.map(|funded| keep(evidence, funded)), operation)
}

/// The result of a shielded write whose failure crosses by the wallet error's own typed
/// conversion (the drains), for both of its exported forms: the evidence of a success is kept
/// before success is reported.
pub(crate) fn kept_typed_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<()>, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    match result {
        Ok(written) => {
            keep(evidence, written);
            PlatformWalletFFIResult::ok()
        }
        Err(e) => e.into(),
    }
}

/// The result of a seed pool run, for both of its exported forms: the evidence of its
/// batches is kept before success is reported. A run has one step per batch, all of them named
/// `shield_from_asset_lock`, in the order they were sent.
pub(crate) fn kept_seed_pool_result(
    evidence: &mut WaitEvidence,
    result: Result<Written<SeedPoolOutcome>, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    match result {
        Ok(seeded) => {
            keep(evidence, seeded);
            PlatformWalletFFIResult::ok()
        }
        Err(e) => PlatformWalletFFIResult::err_from_wallet_error(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            outcome_message("shielded seed-pool-notes", &e),
            &e,
        ),
    }
}

/// What each shield from an asset lock is called in the report of a panic. An export gives
/// its name to `guarded_write`, which catches a panic from its body.
pub(crate) const FUND_FROM_ASSET_LOCK_OPERATION: &str = "shielded fund-from-asset-lock";
pub(crate) const COINJOIN_DRAIN_OPERATION: &str = "shielded CoinJoin-drain fund-from-asset-lock";
pub(crate) const RESUME_FUND_FROM_ASSET_LOCK_OPERATION: &str =
    "shielded resume fund-from-asset-lock";
pub(crate) const SEED_POOL_OPERATION: &str = "shielded seed pool";

/// How a panic in a note-spending or shielding export is reported, through `guarded_write`
/// and through [`catch_spend_panic`], which takes its report from here: the code of a spend
/// whose outcome is not known, the wallet's class for a call that panicked, and the guidance.
pub(crate) fn spend_panic() -> WritePanic {
    WritePanic {
        code: PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
        payment: panicked_payment_class(),
        guidance: SPEND_PANIC_GUIDANCE,
    }
}

/// [`catch_panic_to_code`] specialized for the note-spending exports.
///
/// The panic is mapped to [`PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed`], NOT to
/// a definitive failure code: a panic can strike after the notes were reserved and even after the
/// transition was broadcast, so the outcome is genuinely ambiguous. That code's contract is
/// exactly the conservative one this needs — the host must not auto-retry, a reservation
/// already taken stays in place. A sync can confirm an operation that landed, but one that does not
/// see it proves nothing. The result's payment class is the wallet's [`panicked_payment_class`];
/// this guard only marshals it.
///
/// No export calls it any more: every note-spending export, and every DashPay write paid from
/// the shielded pool, runs through `guarded_write` with [`spend_panic`], which this takes its
/// report from. It is kept for the tests that hold that report to what this guard gave.
#[cfg(test)]
pub(crate) fn catch_spend_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    let WritePanic {
        code,
        payment,
        guidance,
    } = spend_panic();
    catch_panic_to_code(operation, code, Some(payment), guidance, body)
}

/// [`catch_panic_to_code`] for planning a shielded spend, which only reads the store: a panic
/// there is a failed read ([`PlatformWalletFFIResultCode::ErrorWalletOperation`]), with nothing
/// reserved or sent. A plan is not a payment, so the result carries no payment class.
fn catch_plan_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Planning only reads the notes: nothing was reserved or sent; plan again.",
        body,
    )
}

/// Preserve the typed funding reports that hosts branch on across the FFI
/// boundary while keeping every other funding failure on the existing generic
/// error path.
///
/// Both preserved variants reach their dedicated code through the blanket
/// `From<PlatformWalletError> for PlatformWalletFFIResult` impl in
/// [`crate::error`], so `e.into()` also carries each typed `Display`
/// rendering verbatim — the structured figures ride the message string or
/// not at all (`PlatformWalletFFIResult` has no per-error value fields).
///
/// - `AssetLockAlreadyConsumed` -> `ErrorAssetLockAlreadyConsumed` (24). The
///   wallet retains nonterminal consumption-unknown state; the host must not
///   interpret this code as authenticated completion.
/// - `AssetLockTooManyInputs` -> `ErrorAssetLockTooManyInputs` (60), for
///   the fresh build and for the resume of a tracked lock over the input
///   cap, as `asset_lock_manager_resume` reports it.
/// - `AssetLockInsufficientFunds` -> `ErrorAssetLockInsufficientFunds` (29).
///   Coin selection came up short over the permitted funding set, so nothing
///   was built or broadcast and no funding output was consumed; the host may
///   re-run preflight and retry. Recovery depends on which funding form
///   raised it, and BOTH reach this one code: an exact-amount build
///   (`AssetLockFunding::FromWalletBalance`) can be re-confirmed at a smaller
///   amount, but the whole-account CoinJoin *drain* takes no amount argument
///   at all — there is nothing to lower. A drain shortfall means the account's
///   drainable balance sits under the required minimum lock floor, so the
///   host's only remedies are to add funds to that account or lower the
///   floor. Do not surface "try a smaller amount" for the drain form.
///   `AssetLockFundsAwaitingFinality` shares code 29, as it does on the
///   non-shielded entry points.
/// - `AssetLockFeeAboveCeiling` -> `ErrorAssetLockFeeAboveCeiling` (94). The
///   build would pay more than the approved fee and was abandoned before it
///   was tracked or broadcast; the message carries the fee as JSON.
///
///   Without this arm the shortfall flattened into the generic
///   `ErrorWalletOperation` (6) catch-all below, hiding a typed error behind
///   the code every unclassified failure already uses and forcing hosts back
///   to substring-matching the Display text.
/// - The double-spend verdicts ride the same typed conversion (both the
///   fresh-build and resume entry points funnel through here, and the resume
///   is where the double-spend screen actually fires). What the
///   screen emits is always `ErrorAssetLockInputContested` (48), the
///   provisional keep-and-retry verdict; the terminal
///   `ErrorAssetLockInputConflict` (47) — the code that would authorise a
///   host to discard a tracked lock — is reserved and currently has no
///   emitter, but is matched here so it stays typed if a future
///   finalized-ancestry proof starts raising it. Flattening either to
///   `ErrorWalletOperation` would strand the user on a lock the host cannot
///   classify.
/// - `AssetLockNotTracked` -> `ErrorAssetLockNotTracked` (23) and
///   `AssetLockFundingMismatch` -> `ErrorAssetLockFundingMismatch` (25),
///   matching what the non-shielded `asset_lock_manager_resume` surfaces for
///   the same two lookup failures. A host must classify "this outpoint is not
///   tracked" / "this lock belongs to a different funding slot" the same way
///   whichever entry point it came in through — both are caller-state errors
///   that no retry fixes, unlike the timeout and proof-wait failures below
///   that keep the contextual `ErrorWalletOperation`.
/// - `TransactionBroadcast` and `TransactionSuperseded` ->
///   `ErrorTransactionBroadcastRejected` (26) and
///   `TransactionBroadcastUnconfirmed` -> `ErrorTransactionBroadcastUnconfirmed`
///   (20), as the CoinJoin-drain sibling reports them, for both the fresh
///   build and the resume entry point. A host that was handed the lock's
///   outpoint by `on_asset_lock_built` tells from these whether the lock is
///   gone (definite rejection) or kept and resumable.
/// - `PendingOperationInProgress` -> `ErrorPendingOperationInProgress` (101):
///   a shield this lock paid for was sent and its outcome is not known yet.
///   `EarlierOperationUnattributed` -> 99, once, when that one is closed with
///   nothing to show whether it executed; `EarlierOperationExecuted` -> 102
///   and `PendingOperationStore` -> 103, as the other recorded calls report
///   them.
///
/// Each arm reads the error's
/// [`dispatched_source`](PlatformWalletError::dispatched_source): a typed
/// refusal the wallet wrapped as `PaymentAlreadyDispatched` (one that followed
/// the lock's broadcast, now `LockHeld` or `MaybeSent`) keeps its typed code
/// here as it does through the blanket conversion, and every arm keeps the
/// wrapper's payment class.
pub(crate) fn map_asset_lock_funding_result(
    result: Result<(), PlatformWalletError>,
    operation: &str,
) -> PlatformWalletFFIResult {
    let e = match result {
        Ok(()) => return PlatformWalletFFIResult::ok(),
        Err(e) => e,
    };
    match e.dispatched_source() {
        // A caller argument refused below the boundary (an amount below the
        // pool-fee floor) crosses as the boundary's own invalid-parameter code.
        PlatformWalletError::InvalidParameter(_)
        | PlatformWalletError::NetworkProtocolVersionUnsupported { .. }
        | PlatformWalletError::AssetLockAlreadyConsumed(_) => e.into(),
        PlatformWalletError::AssetLockNotTracked(_)
        | PlatformWalletError::AssetLockFundingMismatch { .. }
        | PlatformWalletError::AssetLockRecipientMismatch { .. } => e.into(),
        PlatformWalletError::AssetLockInputConflict { .. }
        | PlatformWalletError::AssetLockInputContested { .. } => e.into(),
        PlatformWalletError::AssetLockInsufficientFunds { .. }
        | PlatformWalletError::AssetLockTooManyInputs { .. }
        | PlatformWalletError::AssetLockFundsAwaitingFinality { .. }
        | PlatformWalletError::AssetLockFeeAboveCeiling { .. } => e.into(),
        PlatformWalletError::TransactionBroadcast(_)
        | PlatformWalletError::TransactionSuperseded { .. }
        | PlatformWalletError::TransactionBroadcastUnconfirmed(_) => e.into(),
        // A lock whose recipient row could not be made durable was removed
        // before anything was sent: code 93, as the CoinJoin drain reports.
        PlatformWalletError::AssetLockAbandonedBeforeSend { .. } => e.into(),
        // Refused while a shielded transfer of unknown outcome pays the same
        // recipient: code 133, as the transfer calls report it.
        PlatformWalletError::ShieldedTransferUnresolved => e.into(),
        // The shield is a pending operation: codes 101, 102, 103 and 99, as
        // every other call that records one reports them.
        PlatformWalletError::PendingOperationInProgress { .. }
        | PlatformWalletError::EarlierOperationExecuted { .. }
        | PlatformWalletError::PendingOperationStore(_)
        | PlatformWalletError::EarlierOperationUnattributed { .. } => e.into(),
        // The fold keeps the error's own payment-delivery class: a
        // `FinalityTimeout` here holds its asset lock (`LockHeld`), a
        // pre-dispatch failure never sent anything (`NotSent`).
        _ => PlatformWalletFFIResult::err_from_wallet_error(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            outcome_message(operation, &e),
            &e,
        ),
    }
}

/// IdentityCreateFromShieldedPool (Type 20): spend `account`'s shielded notes to fund a brand-new
/// Platform identity.
///
/// The host supplies the new identity's public keys (`identity_pubkeys` rows, same
/// [`IdentityPubkeyFFI`] shape as address-funded registration) and a chosen `denomination` (a
/// member of the versioned exit-denomination set, in credits). The whole denomination leaves the
/// pool and the metered fee is taken from it, so the new identity is created holding
/// `denomination - total_fee`; any spent value above the denomination re-enters the pool as a
/// change note to `account`'s default Orchard address.
///
/// Authorization is 100% the Orchard proof + per-action spend-auth signatures (from the bound
/// wallet's own `SpendAuthorizingKey`) + the binding signature (which commits the derived id +
/// denomination + full key set) + a per-key proof-of-possession produced via
/// `signer_identity_handle`. There is NO platform identity signature.
///
/// `identity_index` is the DIP-9 identity-registration slot the new identity occupies. On a
/// successful broadcast the wallet registers the proof-verified identity at this slot in its local
/// `IdentityManager` (mirroring address-funded registration), which drives the host persister's
/// identity-row emit. It carries no decision here — it is marshalled straight through to the wallet.
///
/// On success the 32-byte new identity id (`double_sha256(sorted nullifiers)`) is written to
/// `out_identity_id`. The id is deterministic in the spent notes, so the host can also predict it
/// independently if needed.
///
/// `out_identity_id` is ALSO written on the [`ErrorShieldedBroadcastUnconfirmed`] result code: the
/// broadcast was accepted but its execution result couldn't be confirmed, so the derived id is
/// handed back (the identity may already exist on chain) and the host must hold the slot rather than
/// treat the registration as failed. On every other error code `out_identity_id` is left untouched.
///
/// [`ErrorShieldedBroadcastUnconfirmed`]: crate::error::PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed
///
/// `send_to_address_on_creation_failure_bytes` is the REQUIRED fallback platform address, supplied
/// as raw `PlatformAddress` storage bytes (21 bytes: 1-byte variant tag + 20-byte hash — the
/// encoding `PlatformAddress::to_bytes()` produces and `PlatformAddressWasm`/the Swift wrapper
/// expose). If identity creation fails a stateful check (a public-key hash already registered to
/// another identity) the spend is still finalized and the value is credited to this address minus a
/// penalty, exactly like the asset-lock / address-funded identity-create penalties. It is bound into
/// the transition sighash, so it cannot be redirected after signing. A create whose every published
/// nullifier (a padding action's included) proven reads show spent by a height, and whose identity
/// they show absent at that height or later, returns
/// [`ErrorShieldedIdentityCreateInputsConsumed`]: that path is one possible cause and, for a create
/// of two or more notes, the same notes spent by another transition is another; the result does not
/// say which. A single-note create also carries a padding nullifier no other transition spends.
///
/// [`ErrorShieldedIdentityCreateInputsConsumed`]: crate::error::PlatformWalletFFIResultCode::ErrorShieldedIdentityCreateInputsConsumed
///
/// `mnemonic_resolver_handle` supplies the per-operation Orchard spend authority (see
/// `platform_wallet_manager_shielded_transfer`).
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and outlive
///   this call; the caller retains ownership.
/// - `identity_pubkeys` must point to `identity_pubkeys_count` contiguous [`IdentityPubkeyFFI`]
///   rows that outlive this call (each row's pointers per the [`IdentityPubkeyFFI`] contract).
/// - `send_to_address_on_creation_failure_bytes` must point to exactly 21 readable bytes for the
///   duration of this call.
/// - `signer_identity_handle` must be a valid, non-destroyed `*mut SignerHandle` (a
///   `VTableSigner` with the callback variant) that outlives this call; the caller retains
///   ownership.
/// - `out_identity_id` must point to 32 writable bytes. It is written on `Success` AND on the
///   `ErrorShieldedBroadcastUnconfirmed` result code (and only those); on all other codes it is
///   left untouched, so it need not be initialized.
///
/// ## Protocol version 16
///
/// The fixed 21 bytes name a P2PKH or P2SH address only, and from protocol version 16 neither may
/// be credited, so a create through this entry point is then refused. Use
/// [`platform_wallet_manager_shielded_identity_create_from_pool_typed`], which takes the fallback
/// address with its length and so an address of any type.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_create_from_pool(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure_bytes: *const u8,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_identity_create_from_pool_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                denomination,
                send_to_address_on_creation_failure_bytes,
                signer_identity_handle,
                out_identity_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_identity_create_from_pool`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The create's one step carries `effect_proved_by_later_read` and no wait when its wait
/// returned no result and proved reads then found an identity at the id the create derives,
/// holding every submitted key. Those reads show that such an identity exists, not which
/// transition created it.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_create_from_pool_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure_bytes: *const u8,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_identity_create_from_pool_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                denomination,
                send_to_address_on_creation_failure_bytes,
                signer_identity_handle,
                out_identity_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_identity_create_from_pool`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_identity_create_from_pool_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure_bytes: *const u8,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    identity_create_from_pool(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        denomination,
        send_to_address_on_creation_failure_bytes,
        None,
        signer_identity_handle,
        out_identity_id,
        evidence,
    )
}

/// IdentityCreateFromShieldedPool (Type 20) with a fallback address of any type.
///
/// Identical to [`platform_wallet_manager_shielded_identity_create_from_pool`] except for the
/// fallback address, which comes with its length: `send_to_address_on_creation_failure` points to
/// `send_to_address_on_creation_failure_len` storage bytes of a `PlatformAddress` (the type byte and
/// the hash, as `PlatformAddress::to_bytes()` writes them: 21 bytes for a P2PKH or P2SH address, 33
/// for a P2PQKH or P2PQSH one). Rust decodes them with `PlatformAddress::from_bytes_exact` and
/// refuses a null pointer, a zero length or a malformed address with `ErrorInvalidParameter` before
/// anything is spent. Whether an address of the decoded type may be credited is the wallet's and the
/// protocol's decision: from protocol version 16 a P2PKH or P2SH fallback is refused with consensus
/// error 10830.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_identity_create_from_pool`], except that
/// `send_to_address_on_creation_failure` must point to `send_to_address_on_creation_failure_len`
/// readable bytes for the duration of this call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_create_from_pool_typed(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure: *const u8,
    send_to_address_on_creation_failure_len: usize,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_identity_create_from_pool_typed_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                denomination,
                send_to_address_on_creation_failure,
                send_to_address_on_creation_failure_len,
                signer_identity_handle,
                out_identity_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_identity_create_from_pool_typed`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The create's one step carries `effect_proved_by_later_read` and no wait when its wait
/// returned no result and proved reads then found an identity at the id the create derives,
/// holding every submitted key. Those reads show that such an identity exists, not which
/// transition created it.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure: *const u8,
    send_to_address_on_creation_failure_len: usize,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_identity_create_from_pool_typed_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                denomination,
                send_to_address_on_creation_failure,
                send_to_address_on_creation_failure_len,
                signer_identity_handle,
                out_identity_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_identity_create_from_pool_typed`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_identity_create_from_pool_typed_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure: *const u8,
    send_to_address_on_creation_failure_len: usize,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    identity_create_from_pool(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        denomination,
        send_to_address_on_creation_failure,
        Some(send_to_address_on_creation_failure_len),
        signer_identity_handle,
        out_identity_id,
        evidence,
    )
}

/// Body of the identity-create-from-pool exports. `fallback_len` is the length of the fallback
/// address's storage bytes, or `None` for the fixed-size export, which reads
/// [`FIXED_PLATFORM_ADDRESS_LEN`] bytes.
///
/// # Safety
/// As the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn identity_create_from_pool(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    denomination: u64,
    send_to_address_on_creation_failure_bytes: *const u8,
    fallback_len: Option<usize>,
    signer_identity_handle: *mut SignerHandle,
    out_identity_id: *mut [u8; 32],
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // A panic here unwinds into the `guarded_write` of the export that called.
    unsafe {
        check_ptr!(wallet_id_bytes);
        check_ptr!(mnemonic_resolver_handle);
        check_ptr!(identity_pubkeys);
        check_ptr!(send_to_address_on_creation_failure_bytes);
        check_ptr!(signer_identity_handle);
        check_ptr!(out_identity_id);

        // Blocking on the runtime may panic inside a Tokio context:
        // refused before anything is built.
        if let Err(result) = ensure_not_on_runtime(IDENTITY_CREATE_FROM_POOL_OPERATION) {
            return result;
        }
        if identity_pubkeys_count == 0 {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "`identity_pubkeys_count` must be >= 1",
            );
        }

        // Decode the REQUIRED fallback failure address (raw `PlatformAddress` storage bytes). The
        // fallback is mandatory for Type 20, so a null / malformed address is a hard error. The
        // fixed-size export passes no length, so its caller's contract is exactly 21 readable bytes.
        let (fallback_len, fallback_name) = match fallback_len {
            Some(len) => (len, "send_to_address_on_creation_failure"),
            None => (
                FIXED_PLATFORM_ADDRESS_LEN,
                "send_to_address_on_creation_failure_bytes",
            ),
        };
        let send_to_address_on_creation_failure = match parse_required_platform_address(
            send_to_address_on_creation_failure_bytes,
            fallback_len,
            fallback_name,
        ) {
            Ok(addr) => addr,
            Err(result) => return result,
        };

        let mut wallet_id = [0u8; 32];
        std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

        // Decode the host-supplied identity keys into the
        // `Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>` shape the wallet builder consumes.
        // Reuses the shared registration decoder (key_type / purpose / security_level / contract-bounds
        // validation) so this path can't drift from the address-funded registration path.
        let keys_map = match decode_identity_pubkeys(identity_pubkeys, identity_pubkeys_count) {
            Ok(m) => m,
            Err(result) => return result,
        };
        let public_keys: Vec<(
            dpp::identity::IdentityPublicKey,
            IdentityPublicKeyInCreation,
        )> = keys_map
            .into_values()
            .map(|k| {
                let in_creation: IdentityPublicKeyInCreation = (&k).into();
                (k, in_creation)
            })
            .collect();

        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(p) => p,
            Err(result) => return result,
        };

        // Resolve the per-operation Orchard spend authority before entering the worker; the seed
        // rides into the task in its `Zeroizing` buffer and is scrubbed when the task drops it.
        let seed = match crate::identity_keys_from_mnemonic::resolve_seed_from_resolver(
            mnemonic_resolver_handle,
            &wallet_id,
        ) {
            Ok(seed) => seed,
            Err(result) => return result,
        };

        // Round-trip the signer pointer through `usize` so the worker future captures only plain
        // `Send + 'static` data and re-materializes the borrow INSIDE the task — never a fabricated
        // `&'static` borrow of a host-owned vtable across the FFI boundary. The caller's contract is
        // that the handle outlives this call, and `block_on_worker` blocks the calling frame until the
        // task completes, so the borrow is valid for the task's whole lifetime.
        let signer_identity_addr = signer_identity_handle as usize;

        // Run the proof on a worker thread (8 MB stack). Halo 2 circuit synthesis recurses past the
        // ~512 KB iOS dispatch-thread stack and crashes with EXC_BAD_ACCESS when polled on the calling
        // thread.
        let result = block_on_worker(async move {
            // SAFETY: re-materialize the borrow under the caller's documented lifetime contract; valid
            // for the duration of this synchronously-awaited task. `VTableSigner` impls
            // `Signer<IdentityPublicKey>`.
            let identity_signer: &VTableSigner = &*(signer_identity_addr as *const VTableSigner);
            let prover = CachedOrchardProver::new();
            let r = wallet
                .shielded_identity_create_from_pool(
                    &coordinator,
                    seed.as_ref(),
                    account,
                    identity_index,
                    public_keys,
                    denomination,
                    send_to_address_on_creation_failure,
                    identity_signer,
                    &prover,
                )
                .await;
            poke_sync_on_unconfirmed(&r, handle);
            r
        });

        kept_identity_create_result(evidence, result, out_identity_id)
    }
}

/// Operation name the identity-create-from-pool export reports in the
/// messages `map_spend_result` builds.
pub(crate) const IDENTITY_CREATE_FROM_POOL_OPERATION: &str = "shielded identity-create-from-pool";

/// The FFI result of a shielded identity create from the pool, plus the
/// identity id the export writes to `out_identity_id`: present on success and
/// on the unconfirmed outcome, absent on every other failure. Every failure
/// carries its wallet error's own payment-delivery class, whichever code the
/// arm below reports it under.
fn map_identity_create_result(
    result: Result<Identifier, PlatformWalletError>,
) -> (PlatformWalletFFIResult, Option<[u8; 32]>) {
    let class = result.as_ref().err().map(payment_class);
    let mut out_identity_id = None;
    let mapped = match result {
        Ok(identity_id) => {
            out_identity_id = Some(identity_id.to_buffer());
            PlatformWalletFFIResult::ok()
        }
        // Broadcast accepted but its execution result couldn't be confirmed and a direct fetch came
        // back empty. The identity MAY exist on chain, so, unlike every other error arm, the derived
        // id is still returned for `out_identity_id` (see the `# Safety` note) so the caller can hold
        // the slot against re-submission and surface the pending identity. The notes' reservations
        // were intentionally NOT released wallet-side.
        Err(PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id,
            ref reason,
            ref refusal,
        }) => {
            out_identity_id = Some(identity_id.to_buffer());
            let unconfirmed = PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed,
                format!(
                    "shielded identity-create-from-pool broadcast unconfirmed (identity {identity_id} may exist on chain): {reason}"
                ),
            );
            match refusal {
                Some(refusal) => unconfirmed.with_consensus_error(refusal),
                None => unconfirmed,
            }
        }
        // Proven unable to execute: every nullifier it publishes is spent and its identity is absent.
        // No id is returned, as the identity does not exist.
        Err(e @ PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }) => e.into(),
        // The wallet refused the new identity's keys before building anything: the classical
        // DashPay pair on a network with key exchanges. It keeps its own code (105) and its
        // key ids and protocol version, as on every other identity create.
        Err(e @ PlatformWalletError::NewIdentityClassicalDashPayKeys { .. }) => e.into(),
        // Keys Platform's own rules refuse at the network's version keep their code (117)
        // too, as on every other identity create.
        Err(e @ PlatformWalletError::NewIdentityKeysRefused(_)) => e.into(),
        // Everything else is a note spend's outcome like any other, so it
        // takes the spend contract's codes and messages.
        Err(e) => map_spend_result(Err(e), IDENTITY_CREATE_FROM_POOL_OPERATION),
    };
    let mapped = match class {
        Some(class) => mapped.with_payment_class(class),
        None => mapped,
    };
    (mapped, out_identity_id)
}

/// Preflight the maximum credits the cached state can shield from one Platform
/// Payment account.
///
/// Uses the exact same Rust planner as
/// [`platform_wallet_manager_shielded_shield`]: candidates are ordered by
/// lexicographic `PlatformAddress`, the leading prefix before the first address
/// whose balance is strictly greater than the shared fee reserve is excluded,
/// later addresses below the protocol version's minimum input amount are
/// omitted, and the lexicographically earliest usable set is truncated to the
/// versioned maximum address-input count. The reserve is retained only on input
/// 0. Capacity is therefore executable under the wallet's deterministic policy,
/// not globally optimized over later balances. No balance request, signing, proof
/// construction, or broadcast is performed; one proved read learns the network's
/// protocol version first when no answer has shown it yet.
///
/// That is the plan while no archive fee is charged. From protocol version 16
/// the transition's bytes are paid for, so the plan is the one
/// [`platform_wallet_manager_shielded_shield_preflight_with_p2pqkh`] describes,
/// over the P2PKH addresses alone, and `fee_reserve_credits` includes the
/// archive fee.
///
/// A normal no-capacity result writes all numeric fields (including the total
/// account balance and zero usable/max capacity), returns `Success`, and carries
/// an advisory reason in the result message. Bad handles, missing wallets or
/// accounts, and arithmetic overflow remain FFI errors with `out` untouched,
/// and so does a call from a thread of the wallet's runtime (a sync or
/// persistence callback), refused with `ErrorWalletOperation`: call it after
/// the callback has returned.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `out` must point to a writable `ShieldedShieldPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_preflight(
    handle: Handle,
    wallet_id_bytes: *const u8,
    payment_account: u32,
    out: *mut ShieldedShieldPreflightFFI,
) -> PlatformWalletFFIResult {
    shield_preflight(handle, wallet_id_bytes, payment_account, false, out)
}

/// Preflight the shield
/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`] and
/// [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`]
/// make: [`platform_wallet_manager_shielded_shield_preflight`] with the
/// account's P2PQKH addresses counted as well as its P2PKH ones.
///
/// A P2PQKH address counts with the balance Platform last proved for it; one
/// the wallet holds no proven balance for counts for nothing, so read the
/// balances first (`platform_address_wallet_refresh_p2pqkh_addresses`). While
/// the network is below protocol version 16, which has no P2PQKH addresses,
/// the result is the one
/// [`platform_wallet_manager_shielded_shield_preflight`] gives.
///
/// The wallet chooses the inputs as
/// [`platform_wallet_manager_shielded_shield_preflight`] does, over both kinds
/// of address: in address order, in which P2PKH addresses sort before P2PQKH
/// ones, each while it pays for its own bytes, the fee payer (input 0) keeps
/// the reserve, and the shield stays within the inputs and the bytes one
/// transition takes. `fee_reserve_credits` is what that set leaves on input
/// 0: the shared fee reserve and, from protocol version 16, the archive fee
/// of the whole transition, budgeted with the largest post-quantum witness
/// (about 8 kB) for every P2PQKH input.
/// No seed is read, nothing is signed and no DAPI request for balances is
/// made; the network's protocol version, and whether it has the address type,
/// may be asked once.
///
/// The outcomes, and what is written to `out`, are as on
/// [`platform_wallet_manager_shielded_shield_preflight`].
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `out` must point to a writable `ShieldedShieldPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_preflight_with_p2pqkh(
    handle: Handle,
    wallet_id_bytes: *const u8,
    payment_account: u32,
    out: *mut ShieldedShieldPreflightFFI,
) -> PlatformWalletFFIResult {
    shield_preflight(handle, wallet_id_bytes, payment_account, true, out)
}

/// Body of both shield preflights; `with_held_p2pqkh` says whether the
/// account's P2PQKH addresses count.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_shield_preflight`].
unsafe fn shield_preflight(
    handle: Handle,
    wallet_id_bytes: *const u8,
    payment_account: u32,
    with_held_p2pqkh: bool,
    out: *mut ShieldedShieldPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(out);

    // Blocking on the runtime panics inside a Tokio context, which a host's
    // sync-completed callback runs in: refused there, with `out` untouched.
    if let Err(result) = ensure_not_on_runtime("shielded shield preflight") {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let wallet = match resolve_wallet(handle, &wallet_id) {
        Ok(wallet) => wallet,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        if with_held_p2pqkh {
            wallet
                .shielded_shield_preflight_with_held_p2pqkh(payment_account)
                .await
        } else {
            wallet.shielded_shield_preflight(payment_account).await
        }
    });
    match result {
        Ok(preflight) => {
            *out = ShieldedShieldPreflightFFI {
                can_shield: preflight.can_shield,
                account_balance_credits: preflight.account_balance_credits,
                usable_balance_credits: preflight.usable_balance_credits,
                fee_reserve_credits: preflight.fee_reserve_credits,
                max_shieldable_credits: preflight.max_shieldable_credits,
            };
            match preflight.reason {
                Some(reason) => PlatformWalletFFIResult::success_with_message(reason),
                None => PlatformWalletFFIResult::ok(),
            }
        }
        Err(error) => error.into(),
    }
}

/// Shield: spend credits from a Platform Payment account into
/// the bound shielded sub-wallet's pool.
///
/// `shielded_account` selects which ZIP-32 Orchard account on
/// the bound shielded sub-wallet receives the new note.
/// `payment_account` selects which Platform Payment account on
/// the transparent side funds the shield (auto-selects input
/// addresses in lexicographic Platform-address order, as the plan
/// [`platform_wallet_manager_shielded_shield_preflight`] describes, until
/// the cumulative balance covers `amount` and the fee reserve that plan
/// reports).
///
/// The shield is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are kept
/// before they are first sent, the same bytes are sent again after a restart,
/// and the host hears through `on_pending_operation_resolved_fn` when its
/// outcome is proved. A restart forgets it when the manager was created with
/// no store for its pending operations
/// (`platform_wallet_manager_pending_operation_store_status` tells). So
/// besides its own errors it answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier shield from this
///   payment account, whoever it paid, or another operation that holds one of
///   its addresses, was sent and its outcome is not known yet. Nothing was
///   signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier shield from this
///   payment account turns out to have executed. Nothing was signed; calling
///   again shields again.
/// - `ErrorPendingOperationStore` (103): the operation could not be recorded,
///   so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier shield from this
///   payment account was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   shields.
/// - `ErrorShieldedSpendUnconfirmed` (18): the shield was sent, or may have
///   been, and its outcome is not known. It is recorded and settles by itself:
///   the host must not shield again on its own, and a second call is refused
///   with 101 until then. A node's refusal reads the same, with the reason in
///   `consensus_code`.
/// - `ErrorShieldedBroadcastFailed` (16): nothing was shielded. Classed as not
///   sent, it never left the wallet or can no longer execute; classed as maybe
///   sent, a block holds it with an error and its fee was paid.
///
/// The wallet writes the balances of the addresses spent from once the
/// outcome is proved. For a shield proved not to have executed it writes
/// nothing: another transition used its nonces, and the next Platform address
/// sync corrects the balances. The activity row stays pending until the
/// shielded scan observes the note on-chain.
///
/// `signer_address_handle` is a `*mut SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` (typically Swift's
/// `KeychainSigner.handle`). The caller retains ownership; this
/// function does not destroy the handle.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*const SignerHandle` that outlives this call and points at a
///   `VTableSigner` with the callback variant (the native variant
///   doesn't satisfy `Signer<PlatformAddress>`).
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn shielded_shield_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_shield_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        amount,
        None,
        signer_address_handle,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_shield`], refused when it would keep
/// more for its fee than `max_fee_credits`: the highest `fee_reserve_credits`
/// the shield may have, the figure
/// [`platform_wallet_manager_shielded_shield_preflight`] showed.
///
/// The wallet plans the inputs again from the balances it holds when the
/// shield runs, and checks the limit before anything is fetched, signed,
/// proved or sent. A plan that changed since the fee was shown (credits
/// arrived on another address, the network began charging the archive fee)
/// is refused with `ErrorAddressFeeAboveLimit` (116), whose message is
/// `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`, and `payment_delivery`
/// `NotSent`. The host shows the fee and shields again with it as the limit
/// once the user accepts it.
///
/// Everything else is as on [`platform_wallet_manager_shielded_shield`].
///
/// # Safety
/// As [`platform_wallet_manager_shielded_shield`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_within_fee_limit(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_within_fee_limit_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                max_fee_credits,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_within_fee_limit`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_within_fee_limit_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_within_fee_limit_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                max_fee_credits,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_within_fee_limit`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_within_fee_limit_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_shield_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        amount,
        Some(max_fee_credits),
        signer_address_handle,
        None,
        evidence,
    )
}

/// Shield into the wallet's own pool, spending from the account's P2PQKH
/// addresses as well as its P2PKH ones.
///
/// [`platform_wallet_manager_shielded_shield`], signing for both kinds:
/// `signer_address_handle` signs for P2PKH addresses as there, and the P2PQKH
/// addresses the wallet holds are signed for in Rust, with keys derived from
/// the wallet's seed, which is read through `mnemonic_resolver_handle` for
/// this call and wiped after it.
///
/// The wallet chooses the inputs, as
/// [`platform_wallet_manager_shielded_shield_preflight_with_p2pqkh`] describes
/// and reports: every amount up to its `max_shieldable_credits` is one this
/// call can make from the same cached balances.
///
/// The mnemonic is read only when the shield may spend from a P2PQKH address:
/// the account has one with a proven balance above zero and the network has
/// the address type. Otherwise, and while the network is below protocol
/// version 16, this is [`platform_wallet_manager_shielded_shield`] and the
/// resolver is not asked.
///
/// The codes are those of [`platform_wallet_manager_shielded_shield`], and
/// with nothing sent also: what the resolver reports (no mnemonic stored, the
/// keychain refusing), and a seed that is not this wallet's. The wallet notes
/// the shield before the mnemonic is read, so one that another shield of the
/// account overtakes meanwhile is refused with 102 and pays nothing.
///
/// Both handles stay the caller's: this function destroys neither.
///
/// # Safety
/// - `wallet_id_bytes` and `signer_address_handle` follow
///   [`platform_wallet_manager_shielded_shield`].
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the duration of
///   the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_with_mnemonic_resolver_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(mnemonic_resolver_handle);
    shielded_shield_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        amount,
        None,
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`], refused
/// when it would keep more for its fee than `max_fee_credits`: the highest
/// `fee_reserve_credits` the shield may have, the figure
/// [`platform_wallet_manager_shielded_shield_preflight_with_p2pqkh`] showed.
/// Refused as on [`platform_wallet_manager_shielded_shield_within_fee_limit`];
/// a P2PQKH address that received credits since the fee was shown raises the
/// reserve by the archive fee of its witness.
///
/// The mnemonic is read as on
/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`], before
/// the wallet plans the shield, so a shield refused for its fee may have read
/// it.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_within_fee_limit_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_within_fee_limit_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                amount,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_within_fee_limit_with_mnemonic_resolver_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(mnemonic_resolver_handle);
    shielded_shield_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        amount,
        Some(max_fee_credits),
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        evidence,
    )
}

/// What a host asks a shield from Platform addresses for, besides whose funds it takes.
struct AddressShieldRequest {
    shielded_account: u32,
    payment_account: u32,
    /// The third party the note is for: with none, the wallet's own account.
    recipient: Option<[u8; 43]>,
    amount: Credits,
    memo: [u8; 36],
    max_fee_credits: Option<Credits>,
}

/// Send the shield from Platform addresses that every `platform_wallet_manager_shielded_shield*`
/// export asks for. With a `mnemonic_resolver_handle` it also spends from the P2PQKH addresses
/// the wallet holds. `operation` is what an error calls it.
///
/// # Safety
/// `signer_address_handle` and `mnemonic_resolver_handle` follow the contract of the exports,
/// and are not null.
unsafe fn shield_from_addresses(
    handle: Handle,
    wallet_id: &[u8; 32],
    request: AddressShieldRequest,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: Option<*mut MnemonicResolverHandle>,
    operation: &'static str,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    let wallet = match resolve_wallet(handle, wallet_id) {
        Ok(wallet) => wallet,
        Err(result) => return result,
    };
    // The first step on the wallet, before the coordinator, the seed question and the host's
    // keychain are waited for: another shield that is sent and settled meanwhile counts as an
    // earlier one.
    let begun = match wallet.begin_shield_from_account(
        request.shielded_account,
        request.payment_account,
        request.recipient.as_ref(),
        request.amount,
        request.memo,
        request.max_fee_credits,
    ) {
        Ok(begun) => begun,
        Err(error) => return map_spend_result(Err(error), operation),
    };
    let coordinator = match resolve_shielded_coordinator(handle) {
        Ok(coordinator) => coordinator,
        Err(result) => return result,
    };
    let (begun, seed) = match mnemonic_resolver_handle {
        None => (begun, None),
        Some(resolver) => {
            // The keychain is read only when the wallet holds credits the seed signs for.
            let (needed, begun) =
                block_on_worker(async move { (begun.needs_p2pqkh_seed().await, begun) });
            let seed = match needed {
                Ok(true) => match resolve_seed_from_resolver(resolver, wallet_id) {
                    Ok(seed) => Some(seed),
                    Err(result) => return result,
                },
                Ok(false) => None,
                Err(error) => return map_spend_result(Err(error), operation),
            };
            (begun, seed)
        }
    };

    // Round-trip the signer pointer through `usize` so the worker future captures only plain
    // `Send + 'static` data and re-materializes the borrow INSIDE the task, never a fabricated
    // `&'static` borrow of a host-owned vtable across the FFI boundary. The caller's documented
    // contract is that the handle outlives this call, and `block_on_worker` blocks the calling
    // frame until the task completes, so the borrow is valid for the task's whole lifetime.
    let signer_addr = signer_address_handle as usize;
    // Run the proof on a worker thread (8 MB stack). Halo 2 circuit synthesis recurses past the
    // ~512 KB iOS dispatch-thread stack and crashes with EXC_BAD_ACCESS at the first
    // `synthesize(... measure(pass))` call when polled on the calling thread.
    let result = block_on_worker(async move {
        // SAFETY: re-materialize the borrow under the caller's documented lifetime contract;
        // valid for the duration of this synchronously-awaited task.
        let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        begun
            .send_with_p2pqkh_seed(&coordinator, seed, address_signer, &prover)
            .await
    });
    kept_spend_result(evidence, result, operation)
}

/// Body of [`platform_wallet_manager_shielded_shield`] and of
/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`], which
/// passes its `mnemonic_resolver_handle`, and of their `..._within_fee_limit`
/// forms, which pass `max_fee_credits`.
///
/// # Safety
/// Identical contract to the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    amount: u64,
    max_fee_credits: Option<Credits>,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: Option<*mut MnemonicResolverHandle>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(signer_address_handle);

    // Blocking on the runtime may panic inside a Tokio context: refused before anything is built.
    if let Err(result) = ensure_not_on_runtime(SHIELD_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    shield_from_addresses(
        handle,
        &wallet_id,
        AddressShieldRequest {
            shielded_account,
            payment_account,
            recipient: None,
            amount,
            memo: [0; 36], // empty memo
            max_fee_credits,
        },
        signer_address_handle,
        mnemonic_resolver_handle,
        SHIELD_OPERATION,
        evidence,
    )
}

/// Shield credits from one of the wallet's Platform identities straight into
/// the wallet's shielded pool: the Type 21 `ShieldFromIdentity` transition.
/// The note lands on `shielded_account`'s default Orchard address; the identity
/// is debited `amount` plus the metered fee plus the shielded compute fee.
///
/// `identity_id` is the 32-byte identity id; the identity must be managed by
/// this wallet. `signer_identity_handle` is a `*const SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` that can sign with the identity's TRANSFER
/// key (the same handle credit transfers use). The caller retains ownership.
///
/// The shield is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are kept
/// before they are first sent, the same bytes are sent again after a restart,
/// and the host hears through `on_pending_operation_resolved_fn` when its
/// outcome is proved. So besides its own errors it answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier shield from this
///   identity, whoever it paid, was sent and its outcome is not known yet.
///   Nothing was signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier shield from this
///   identity turns out to have executed. Nothing was signed; calling again
///   shields again.
/// - `ErrorPendingOperationStore` (103): the operation could not be recorded,
///   so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier shield from this
///   identity was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   shields.
/// - `ErrorShieldedIdentityDebitPending` (55): a shield from this identity that
///   an older build sent is not settled
///   (`platform_wallet_manager_shielded_identity_debit_recovery_records`).
///   Nothing was signed.
/// - `ErrorShieldedSpendUnconfirmed` (18): the shield was sent, or may have
///   been, and its outcome is not known. It is recorded and settles by itself:
///   the host must not shield again on its own, and a second call is refused
///   with 101 until then. A node's refusal reads the same, with the reason in
///   `consensus_code`.
/// - `ErrorShieldedBroadcastFailed` (16): nothing was shielded. Classed as not
///   sent, it never left the wallet or can no longer execute; classed as maybe
///   sent, a block holds it with an error and its fee was paid.
///
/// `out_new_balance`, when non-null, receives the identity's proven balance
/// after the debit, written only on success. It can still be the one from
/// before the debit when the shield is proved to have executed and its balance
/// could not be read or stored yet; the wallet stores it later. The activity
/// row stays pending until the shielded scan observes the note on-chain.
///
/// A signer that reports the TRANSFER key unavailable surfaces as code 31
/// (`ErrorSigningKeyUnavailable`), the same key-repair signal the other
/// identity-signed operations use.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `identity_id` must point to 32 readable bytes.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call and points at a `VTableSigner` with the callback
///   variant.
/// - `out_new_balance` must be null or point to writable `u64` storage.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_FROM_IDENTITY_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                amount,
                signer_identity_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_from_identity`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the write's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read (the nonce it signed is used and the pool records the nullifiers
/// of its bundle as spent),
/// which does not tell this call's transition from another that leaves the same state.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_FROM_IDENTITY_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                amount,
                signer_identity_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id);
    check_ptr!(signer_identity_handle);

    // Blocking on the runtime may panic inside a Tokio context:
    // refused before anything is built.
    if let Err(result) = ensure_not_on_runtime(SHIELD_FROM_IDENTITY_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    // Same pointer round-trip as `platform_wallet_manager_shielded_shield`: the
    // borrow is re-materialized inside the synchronously-awaited worker task.
    let signer_addr = signer_identity_handle as usize;

    let result = block_on_worker(async move {
        // SAFETY: valid for the duration of this synchronously-awaited task per
        // the caller's documented lifetime contract.
        let identity_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        wallet
            .shielded_shield_from_identity(
                &coordinator,
                shielded_account,
                &identity_id,
                amount,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_shield_from_identity_result(
        evidence,
        result,
        out_new_balance,
        SHIELD_FROM_IDENTITY_OPERATION,
    )
}

/// Shield credits from one of the wallet's Platform identities to an arbitrary
/// external Orchard recipient: the Type 21 `ShieldFromIdentity` transition with
/// the note addressed to `recipient_raw_43` instead of the wallet's own
/// shielded account. The identity is debited `amount` plus the metered fee plus
/// the shielded compute fee.
///
/// `memo_text` is an optional NUL-terminated UTF-8 string attached to the recipient's note, with
/// the same rules as `platform_wallet_manager_shielded_shield_to_recipient`: `null` or empty means
/// no memo; a non-empty memo's UTF-8 byte length must be <= 32.
///
/// A shielded sub-wallet must still be bound at `shielded_account`: its outgoing
/// viewing key enables outgoing-note recovery, and the activity is recorded
/// under that account. A recipient recognized by the account's incoming viewing
/// key is rejected with `ErrorWalletOperation` (code 6); self-shields use
/// [`platform_wallet_manager_shielded_shield_from_identity`].
///
/// `identity_id` is the 32-byte identity id; the identity must be managed by
/// this wallet. `recipient_raw_43` is the recipient's raw 43-byte Orchard
/// address. `signer_identity_handle` is a `*const SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` that can sign with the identity's TRANSFER
/// key (the same handle credit transfers use). The caller retains ownership.
///
/// The shield is a pending operation of the wallet, and answers, besides its own
/// errors, those of [`platform_wallet_manager_shielded_shield_from_identity`]
/// (101, 102, 103, 99, 55, 18 and 16) with the same meaning. One shield from an
/// identity is in flight at a time, whoever it pays. `out_new_balance` is
/// written as there.
///
/// An identity whose proved balance is below `amount` plus the shielded
/// identity-debit fee floor (`platform_wallet_shielded_estimate_fee` kind 3, two
/// actions) is refused before anything is recorded or broadcast, as
/// `ErrorInsufficientIdentityCredits` (39, JSON detail with `required` and `available`).
///
/// A signer that reports the TRANSFER key unavailable surfaces as code 31
/// (`ErrorSigningKeyUnavailable`), the same key-repair signal the other
/// identity-signed operations use.
///
/// Refused with `ErrorShieldedTransferUnresolved` (133), with nothing sent,
/// while a shielded transfer of unknown outcome from this wallet pays
/// `recipient_raw_43` (`platform_wallet_manager_shielded_transfer_hold`): it
/// could be the same payment made twice. A recipient that is an address of
/// the wallet itself is never refused.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `identity_id` must point to 32 readable bytes.
/// - `recipient_raw_43` must point to 43 readable bytes.
/// - `memo_text`, when non-null, must be a valid NUL-terminated UTF-8 C string for the duration
///   of the call.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call and points at a `VTableSigner` with the callback
///   variant.
/// - `out_new_balance` must be null or point to writable `u64` storage.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_from_identity_to_recipient(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_from_identity_to_recipient_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                recipient_raw_43,
                amount,
                memo_text,
                signer_identity_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_from_identity_to_recipient`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the write's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read (the nonce it signed is used and the pool records the nullifiers
/// of its bundle as spent),
/// which does not tell this call's transition from another that leaves the same state.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_from_identity_to_recipient_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_from_identity_to_recipient_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                recipient_raw_43,
                amount,
                memo_text,
                signer_identity_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_from_identity_to_recipient`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_from_identity_to_recipient_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_shield_from_identity_to_recipient_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        identity_id,
        recipient_raw_43,
        amount,
        memo_text,
        signer_identity_handle,
        out_new_balance,
        evidence,
    )
}

/// Body of [`platform_wallet_manager_shielded_shield_from_identity_to_recipient`], as an
/// ordinary Rust function so a panic unwinds into the export's `guarded_write`.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_from_identity_to_recipient_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_identity_handle: *const SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id);
    check_ptr!(recipient_raw_43);
    check_ptr!(signer_identity_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let mut recipient = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient.as_mut_ptr(), 43);

    // Decode the optional memo string before resolving the wallet so a
    // malformed memo fails fast without touching wallet state.
    let memo_str = if memo_text.is_null() {
        None
    } else {
        match CStr::from_ptr(memo_text).to_str() {
            Ok(s) => Some(s),
            Err(e) => {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                    format!("memo_text is not valid UTF-8: {e}"),
                );
            }
        }
    };
    let memo = match encode_memo_text(memo_str) {
        Ok(m) => m,
        Err(result) => return result,
    };

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    // Same pointer round-trip as `platform_wallet_manager_shielded_shield_from_identity`.
    let signer_addr = signer_identity_handle as usize;

    let result = block_on_worker(async move {
        // SAFETY: valid for the duration of this synchronously-awaited task per
        // the caller's documented lifetime contract.
        let identity_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        wallet
            .shielded_shield_from_identity_to_recipient(
                &coordinator,
                shielded_account,
                &identity_id,
                &recipient,
                amount,
                memo,
                identity_signer,
                &prover,
            )
            .await
    });
    poke_sync_on_unconfirmed(&result, handle);
    kept_shield_from_identity_result(
        evidence,
        result,
        out_new_balance,
        SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION,
    )
}

/// Top up an existing Platform identity's balance from the wallet's shielded
/// notes. V0 signs `amount` plus the quoted fee (kind 4). The identity receives
/// that total less the execution block's fee, which can change while queued.
/// The identity only has to exist on Platform and may belong to another wallet.
///
/// `identity_id` is the 32-byte identity id. `mnemonic_resolver_handle`
/// supplies the transient spend authority exactly as for
/// `platform_wallet_manager_shielded_unshield`.
///
/// # Safety
/// - `wallet_id_bytes` and `identity_id` must each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_top_up_from_pool(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_identity_top_up_from_pool_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                amount,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_identity_top_up_from_pool`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_identity_top_up_from_pool_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                amount,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_identity_top_up_from_pool`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn shielded_identity_top_up_from_pool_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    shielded_identity_top_up_from_pool_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        identity_id,
        amount,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_identity_top_up_from_pool`] against a
/// plan, refused as [`platform_wallet_manager_shielded_transfer_with_plan`]
/// is when it moved.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_identity_top_up_from_pool`], and
/// `expected_plan_digest` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    expected_plan_digest: *const u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_identity_top_up_from_pool_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                amount,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    expected_plan_digest: *const u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_identity_top_up_from_pool_with_plan_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                amount,
                expected_plan_digest,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_identity_top_up_from_pool_with_plan_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    expected_plan_digest: *const u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(expected_plan_digest);
    let expected_plan = read_plan_digest(expected_plan_digest);
    shielded_identity_top_up_from_pool_inner(
        handle,
        wallet_id_bytes,
        mnemonic_resolver_handle,
        account,
        identity_id,
        amount,
        Some(expected_plan),
        evidence,
    )
}

/// Body of [`platform_wallet_manager_shielded_identity_top_up_from_pool`], as an ordinary
/// Rust function so a panic unwinds into the export's `guarded_write` instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_identity_top_up_from_pool_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    amount: u64,
    expected_plan: Option<[u8; 32]>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(identity_id);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };

    let seed = match crate::identity_keys_from_mnemonic::resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id,
    ) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let r = wallet
            .shielded_identity_top_up_from_pool_with_plan(
                &coordinator,
                seed.as_ref(),
                account,
                &identity_id,
                amount,
                &prover,
                expected_plan.as_ref(),
            )
            .await;
        poke_sync_on_unconfirmed(&r, handle);
        // The proof-attested balance is applied to a managed identity inside the
        // wallet; this export reports only the outcome.
        r
    });
    kept_spend_result(evidence, result, IDENTITY_TOP_UP_FROM_POOL_OPERATION)
}

/// Buy tokens at their direct purchase price from the wallet's shielded
/// notes: the Type 28 `TokenPurchaseFromShieldedPool` transition. The notes of
/// `account` pay `total_agreed_price` plus the pool-paid fee
/// (`platform_wallet_shielded_estimate_fee` kind 5), and `token_count` tokens
/// of the token at `token_contract_position` of `data_contract_id` are minted
/// as a note to the account's own address in the token's shielded pool. The
/// manager checks, selects, builds, broadcasts, records the activity and
/// requests a shielded sync to look for it
/// (`PlatformWalletManager::shielded_token_purchase_from_pool`); this export
/// only marshals the arguments and the result.
///
/// Success means submitted, not confirmed: Platform accepted the purchase, but
/// its result proof does not show that it executed, so it stays pending (its
/// notes reserved) until a shielded sync confirms it. Do not retry it.
/// `total_agreed_price` is the price the buyer agreed to; Drive refuses the
/// purchase unless it covers the token's configured price for `token_count`.
/// `mnemonic_resolver_handle` supplies the transient spend authority exactly
/// as for `platform_wallet_manager_shielded_unshield`. Errors follow the other
/// note-spending exports (`ErrorShieldedSpendUnconfirmed` once the spend may
/// have reached a node: do not retry).
///
/// # Safety
/// - `wallet_id_bytes` and `data_contract_id` must each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_purchase_from_pool(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_PURCHASE_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_purchase_from_pool_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_purchase_from_pool`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_purchase_from_pool_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_PURCHASE_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_purchase_from_pool_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                evidence,
            )
        },
    )
}

/// The operation name the token purchase export reports.
pub(crate) const TOKEN_PURCHASE_OPERATION: &str = "shielded token purchase from pool";

/// Body of [`platform_wallet_manager_shielded_token_purchase_from_pool`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`: an ordinary
/// Rust function, so a panic unwinds into the export's `guarded_write` instead of across the
/// C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_purchase_from_pool_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(data_contract_id);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_token_purchase_result(Err(e)),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        purchaser
            .purchase(
                seed.as_ref(),
                account,
                &data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                &prover,
            )
            .await
    });
    kept_token_purchase_result(evidence, result)
}

/// Map a shielded token purchase's result: submitted is success (a shielded
/// sync confirms it once it lands), every error as the other note-spending
/// exports map it ([`map_spend_result`]).
fn map_token_purchase_result(
    result: Result<ShieldedTokenPurchaseOutcome, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    map_spend_result(
        result.map(|outcome| match outcome {
            ShieldedTokenPurchaseOutcome::Submitted => (),
        }),
        TOKEN_PURCHASE_OPERATION,
    )
}

/// Send tokens from the wallet's notes in a token's shielded pool to an
/// Orchard address in that pool: the Type 26
/// `TokenShieldedTransferWithShieldedFee` transition. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) leaves `account`'s notes in the token's shielded pool for
/// `recipient_raw_43`, the change goes back to the account, and the fee is
/// paid from the account's notes in the credit pool. The manager's
/// `ShieldedTokenPurchaser::transfer` checks, selects both note sets, builds,
/// broadcasts, records the activity (kind tag 11) and requests a shielded sync
/// when the transfer may be on the network; this export only marshals the
/// arguments and the result.
///
/// Success means submitted, not confirmed: Platform accepted the transfer, but
/// its result proof does not show that it executed, so it stays pending (its
/// notes in both pools reserved) until a shielded sync confirms it. Do not
/// retry it. `mnemonic_resolver_handle` supplies the transient spend authority
/// exactly as for `platform_wallet_manager_shielded_transfer`, and
/// `recipient_raw_43` has the same shape that export takes. Errors follow the
/// other note-spending exports (`ErrorShieldedSpendUnconfirmed` once the spend
/// may have reached a node: do not retry); a malformed recipient is
/// `ErrorInvalidParameter`.
///
/// # Safety
/// - `wallet_id_bytes` and `data_contract_id` must each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle.
/// - `recipient_raw_43` must point to 43 readable bytes (a raw Orchard payment
///   address).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_transfer(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_TRANSFER_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_transfer_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                recipient_raw_43,
                amount,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_transfer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_transfer_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_TRANSFER_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_transfer_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                recipient_raw_43,
                amount,
                evidence,
            )
        },
    )
}

/// The operation name the token shielded transfer export reports.
pub(crate) const TOKEN_TRANSFER_OPERATION: &str = "shielded token transfer";

/// Body of [`platform_wallet_manager_shielded_token_transfer`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`: an ordinary
/// Rust function, so a panic unwinds into the export's `guarded_write` instead of across the
/// C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_transfer_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(data_contract_id);
    check_ptr!(recipient_raw_43);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    let mut recipient_bytes = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient_bytes.as_mut_ptr(), 43);
    let recipient = match OrchardAddress::from_raw_bytes(&recipient_bytes) {
        Ok(recipient) => recipient,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid Orchard recipient address: {e}"),
            );
        }
    };

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_token_spend_result(TOKEN_TRANSFER_OPERATION, Err(e)),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        purchaser
            .transfer(
                seed.as_ref(),
                account,
                &data_contract_id,
                token_contract_position,
                &recipient,
                amount,
                &prover,
            )
            .await
    });
    kept_token_spend_result(evidence, TOKEN_TRANSFER_OPERATION, result)
}

/// Map a token pool spend's result (a shielded token transfer or unshield,
/// reported as `operation`): submitted is success (a shielded sync confirms it
/// once it lands), every error as the other note-spending exports map it
/// ([`map_spend_result`]).
pub(crate) fn map_token_spend_result(
    operation: &str,
    result: Result<ShieldedTokenSpendOutcome, PlatformWalletError>,
) -> PlatformWalletFFIResult {
    map_spend_result(
        result.map(|outcome| match outcome {
            ShieldedTokenSpendOutcome::Submitted => (),
        }),
        operation,
    )
}

/// Move tokens from the wallet's notes in a token's shielded pool into an
/// existing identity's token balance: the Type 27
/// `TokenUnshieldWithShieldedFee` transition. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) leaves `account`'s notes in the token's shielded pool for the token
/// balance of `recipient_identity_id`, the change goes back to the account,
/// and the fee is paid from the account's notes in the credit pool. The
/// manager's `ShieldedTokenPurchaser::unshield` checks, selects both note
/// sets, builds, broadcasts, records the activity (kind tag 12) and requests a
/// shielded sync when the unshield may be on the network; this export only
/// marshals the arguments and the result.
///
/// Success means submitted, not confirmed, exactly as for
/// [`platform_wallet_manager_shielded_token_transfer`]: the unshield stays
/// pending (its notes in both pools reserved) until a shielded sync confirms
/// it. Do not retry it. `mnemonic_resolver_handle` supplies the transient
/// spend authority. Errors follow the other note-spending exports
/// (`ErrorShieldedSpendUnconfirmed` once the spend may have reached a node:
/// do not retry).
///
/// # Safety
/// - `wallet_id_bytes`, `data_contract_id` and `recipient_identity_id` must
///   each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_unshield(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_UNSHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_unshield_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                recipient_identity_id,
                amount,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_unshield`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_unshield_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_UNSHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_unshield_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                data_contract_id,
                token_contract_position,
                recipient_identity_id,
                amount,
                evidence,
            )
        },
    )
}

/// The operation name the token unshield export reports.
pub(crate) const TOKEN_UNSHIELD_OPERATION: &str = "shielded token unshield";

/// Body of [`platform_wallet_manager_shielded_token_unshield`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`: an ordinary
/// Rust function, so a panic unwinds into the export's `guarded_write` instead of across the
/// C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_unshield_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(data_contract_id);
    check_ptr!(recipient_identity_id);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    let recipient_id = unwrap_result_or_return!(read_identifier(recipient_identity_id));

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_token_spend_result(TOKEN_UNSHIELD_OPERATION, Err(e)),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
    };

    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        purchaser
            .unshield(
                seed.as_ref(),
                account,
                &data_contract_id,
                token_contract_position,
                &recipient_id,
                amount,
                &prover,
            )
            .await
    });
    kept_token_spend_result(evidence, TOKEN_UNSHIELD_OPERATION, result)
}

/// The operation name the token pool spend preview export reports.
const TOKEN_SPEND_PREVIEW_OPERATION: &str = "shielded token spend preview";

/// The token pool spend a `kind` byte names: `0` a shielded transfer (type
/// 26), `1` an unshield to an identity (type 27); `None` for any other byte.
fn token_pool_spend_kind(kind: u8) -> Option<TokenPoolSpendKind> {
    match kind {
        0 => Some(TokenPoolSpendKind::ShieldedTransfer),
        1 => Some(TokenPoolSpendKind::Unshield),
        _ => None,
    }
}

/// What a token pool spend of `kind` (`0` shielded transfer, type 26; `1`
/// unshield to an identity, type 27) moving `amount` of the token at
/// `token_contract_position` of `data_contract_id` would take from
/// `account`'s notes, chosen as the spend chooses them
/// (`ShieldedTokenPurchaser::preview_spend`): the fee in credits, paid from
/// the credit pool, to `out_fee`, and the token and credit pool note counts
/// to `out_token_notes` / `out_fee_notes`. Local notes, priced at the
/// network's protocol version, which one proved read learns first when no
/// answer has shown it yet (at most about five seconds). Nothing reserved, no seed. Refuses as the spend would on these notes (a
/// zero amount, too few tokens, too few credits for the fee, too many notes)
/// with `ErrorWalletOperation` and Rust's reason, classed `NotSent`, writing
/// nothing. An unknown
/// `kind` is `ErrorInvalidParameter`, checked before the handle.
///
/// # Safety
/// - `wallet_id_bytes` and `data_contract_id` must each point to 32 readable
///   bytes.
/// - `out_fee` must point to a writable `u64`; `out_token_notes` and
///   `out_fee_notes` to a writable `u32` each.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_spend_preview(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    kind: u8,
    amount: u64,
    out_fee: *mut u64,
    out_token_notes: *mut u32,
    out_fee_notes: *mut u32,
) -> PlatformWalletFFIResult {
    // A panic in the store read must not unwind across this `extern "C"`
    // frame. Nothing is reserved or sent, so the host may ask again.
    catch_panic_to_code(
        "platform_wallet_manager_shielded_token_spend_preview",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was reserved or sent; ask again.",
        || unsafe {
            shielded_token_spend_preview_inner(
                handle,
                wallet_id_bytes,
                account,
                data_contract_id,
                token_contract_position,
                kind,
                amount,
                out_fee,
                out_token_notes,
                out_fee_notes,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_token_spend_preview`], as an
/// ordinary Rust function so a panic unwinds into [`catch_panic_to_code`]
/// instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_spend_preview_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    data_contract_id: *const u8,
    token_contract_position: u16,
    kind: u8,
    amount: u64,
    out_fee: *mut u64,
    out_token_notes: *mut u32,
    out_fee_notes: *mut u32,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(data_contract_id);
    check_ptr!(out_fee);
    check_ptr!(out_token_notes);
    check_ptr!(out_fee_notes);
    let Some(kind) = token_pool_spend_kind(kind) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("unknown token pool spend kind {kind} (expected 0 or 1)"),
        );
    };

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_shielded_error(e, TOKEN_SPEND_PREVIEW_OPERATION),
    };

    let result = block_on_worker(async move {
        purchaser
            .preview_spend(
                account,
                &data_contract_id,
                token_contract_position,
                kind,
                amount,
            )
            .await
    });
    match result {
        Ok(preview) => {
            // A count past u32 is refused rather than written as a sentinel: on
            // success every out value is the preview's, on refusal none is set.
            let (Ok(token_notes), Ok(fee_notes)) = (
                u32::try_from(preview.token_notes),
                u32::try_from(preview.fee_notes),
            ) else {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    format!(
                        "{TOKEN_SPEND_PREVIEW_OPERATION}: a note count past u32 ({} token, {} fee)",
                        preview.token_notes, preview.fee_notes
                    ),
                );
            };
            *out_fee = preview.fee;
            *out_token_notes = token_notes;
            *out_fee_notes = fee_notes;
            PlatformWalletFFIResult::ok()
        }
        Err(e) => map_shielded_error(e, TOKEN_SPEND_PREVIEW_OPERATION),
    }
}

/// Whether the token at `token_contract_position` of `data_contract_id` can be
/// bought from the shielded pool, from a verified read of its configuration
/// (`token_shielded_purchase_availability`), written to `out_availability`:
/// `0` available, `1` the token has no shielded pool, `2` its configuration
/// could not be read (a later call may succeed). A purchase form offers the
/// shielded payment on `0` only. This export only marshals.
///
/// # Safety
/// - `data_contract_id` must point to 32 readable bytes.
/// - `out_availability` must point to one writable byte.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_purchase_availability(
    handle: Handle,
    data_contract_id: *const u8,
    token_contract_position: u16,
    out_availability: *mut u8,
) -> PlatformWalletFFIResult {
    // A panic in the read, including the worker join, must not unwind across
    // this `extern "C"` frame. Nothing is reserved or sent, so it is a plain
    // failure the host may ask again after.
    catch_panic_to_code(
        "platform_wallet_manager_shielded_token_purchase_availability",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was reserved or sent; ask again.",
        || unsafe {
            shielded_token_purchase_availability_inner(
                handle,
                data_contract_id,
                token_contract_position,
                out_availability,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_token_purchase_availability`],
/// as an ordinary Rust function so a panic unwinds into
/// [`catch_panic_to_code`] instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn shielded_token_purchase_availability_inner(
    handle: Handle,
    data_contract_id: *const u8,
    token_contract_position: u16,
    out_availability: *mut u8,
) -> PlatformWalletFFIResult {
    check_ptr!(data_contract_id);
    check_ptr!(out_availability);
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    let Some(sdk) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.sdk_arc())
    else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let availability = block_on_worker(async move {
        token_shielded_purchase_availability(&sdk, data_contract_id, token_contract_position).await
    });
    *out_availability = token_purchase_availability_code(availability);
    PlatformWalletFFIResult::ok()
}

/// The byte [`platform_wallet_manager_shielded_token_purchase_availability`]
/// writes for `availability`.
fn token_purchase_availability_code(availability: ShieldedTokenPurchaseAvailability) -> u8 {
    match availability {
        ShieldedTokenPurchaseAvailability::Available => 0,
        ShieldedTokenPurchaseAvailability::NoShieldedPool => 1,
        ShieldedTokenPurchaseAvailability::ConfigurationUnreadable => 2,
    }
}

/// Shield: spend credits from a Platform Payment account into a
/// THIRD-PARTY shielded pool — the Type 15 shield with the note
/// assigned to `recipient_raw_43` (the recipient's raw 43-byte
/// Orchard payment address, same shape
/// `platform_wallet_manager_shielded_transfer` takes) instead of the
/// wallet's own default address.
///
/// Input selection, fees, and error shapes are identical to
/// [`platform_wallet_manager_shielded_shield`]; the wallet still needs
/// a bound shielded sub-wallet at `shielded_account` because the send
/// is OVK-encrypted to (and its activity recorded under) that account.
///
/// The recipient must actually be a third party: an address the
/// account's own IVK recognizes (default or any diversified index) is
/// rejected with a wallet-operation error — self-shields go through
/// [`platform_wallet_manager_shielded_shield`].
///
/// `memo_text` is an optional NUL-terminated UTF-8 string attached to
/// the recipient's note — same rules as
/// `platform_wallet_manager_shielded_transfer`: `null` or empty means
/// no memo; a non-empty memo's UTF-8 byte length must be ≤ 32.
///
/// `signer_address_handle` is a `*mut SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` (typically Swift's
/// `KeychainSigner.handle`). The caller retains ownership; this
/// function does not destroy the handle.
///
/// Refused with `ErrorShieldedTransferUnresolved` (133), with nothing sent,
/// while a shielded transfer of unknown outcome from this wallet pays
/// `recipient_raw_43` (`platform_wallet_manager_shielded_transfer_hold`): it
/// could be the same payment made twice. A recipient that is an address of
/// the wallet itself is never refused.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `recipient_raw_43` must point to 43 readable bytes.
/// - `memo_text`, when non-null, must be a valid NUL-terminated UTF-8
///   C string for the duration of the call.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*const SignerHandle` that outlives this call and points at a
///   `VTableSigner` with the callback variant (the native variant
///   doesn't satisfy `Signer<PlatformAddress>`).
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_to_recipient_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_to_recipient_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_to_recipient`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_to_recipient_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // Blocking on the runtime may panic inside a Tokio context:
    // refused before anything is built.
    if let Err(result) = ensure_not_on_runtime(SHIELD_TO_RECIPIENT_OPERATION) {
        return result;
    }
    shielded_shield_to_recipient_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        recipient_raw_43,
        amount,
        memo_text,
        None,
        signer_address_handle,
        None,
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient`], held to
/// `max_fee_credits` as
/// [`platform_wallet_manager_shielded_shield_within_fee_limit`] holds a shield
/// to it, with the same refusal.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_shield_to_recipient`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_to_recipient_within_fee_limit_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                max_fee_credits,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_to_recipient_within_fee_limit_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                max_fee_credits,
                signer_address_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_to_recipient_within_fee_limit_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    if let Err(result) = ensure_not_on_runtime(SHIELD_TO_RECIPIENT_OPERATION) {
        return result;
    }
    shielded_shield_to_recipient_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        recipient_raw_43,
        amount,
        memo_text,
        Some(max_fee_credits),
        signer_address_handle,
        None,
        evidence,
    )
}

/// Shield to a third party's pool address, spending from the account's
/// P2PQKH addresses as well as its P2PKH ones.
///
/// [`platform_wallet_manager_shielded_shield_to_recipient`] with the inputs,
/// the signing, the reading of the mnemonic and the codes of
/// [`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`].
///
/// # Safety
/// - `wallet_id_bytes`, `recipient_raw_43`, `memo_text` and
///   `signer_address_handle` follow
///   [`platform_wallet_manager_shielded_shield_to_recipient`].
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the duration of
///   the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_to_recipient_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_to_recipient_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_to_recipient_with_mnemonic_resolver_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(mnemonic_resolver_handle);
    if let Err(result) = ensure_not_on_runtime(SHIELD_TO_RECIPIENT_OPERATION) {
        return result;
    }
    shielded_shield_to_recipient_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        recipient_raw_43,
        amount,
        memo_text,
        None,
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        evidence,
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`],
/// held to `max_fee_credits` as
/// [`platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver`]
/// holds a shield to it, with the same refusal.
///
/// # Safety
/// As [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the shield's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the shield's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read: the nonces it
/// signed are used and the pool records the nullifiers of its bundle as spent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SHIELD_TO_RECIPIENT_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                payment_account,
                recipient_raw_43,
                amount,
                memo_text,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: u64,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(mnemonic_resolver_handle);
    if let Err(result) = ensure_not_on_runtime(SHIELD_TO_RECIPIENT_OPERATION) {
        return result;
    }
    shielded_shield_to_recipient_inner(
        handle,
        wallet_id_bytes,
        shielded_account,
        payment_account,
        recipient_raw_43,
        amount,
        memo_text,
        Some(max_fee_credits),
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        evidence,
    )
}

/// Body of [`platform_wallet_manager_shielded_shield_to_recipient`] and of
/// [`platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver`], which
/// passes its `mnemonic_resolver_handle`, and of their `..._within_fee_limit` forms, which pass
/// `max_fee_credits`, as an ordinary Rust function so a panic unwinds into
/// the export's `guarded_write` instead of across the C ABI.
///
/// # Safety
/// Identical contract to the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_shield_to_recipient_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    payment_account: u32,
    recipient_raw_43: *const u8,
    amount: u64,
    memo_text: *const c_char,
    max_fee_credits: Option<Credits>,
    signer_address_handle: *const SignerHandle,
    mnemonic_resolver_handle: Option<*mut MnemonicResolverHandle>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(recipient_raw_43);
    check_ptr!(signer_address_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let mut recipient = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient.as_mut_ptr(), 43);

    // Decode the optional memo string before resolving the wallet so a
    // malformed memo fails fast without touching wallet state.
    let memo_str = if memo_text.is_null() {
        None
    } else {
        match CStr::from_ptr(memo_text).to_str() {
            Ok(s) => Some(s),
            Err(e) => {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                    format!("memo_text is not valid UTF-8: {e}"),
                );
            }
        }
    };
    let memo = match encode_memo_text(memo_str) {
        Ok(m) => m,
        Err(result) => return result,
    };

    shield_from_addresses(
        handle,
        &wallet_id,
        AddressShieldRequest {
            shielded_account,
            payment_account,
            recipient: Some(recipient),
            amount,
            memo,
            max_fee_credits,
        },
        signer_address_handle,
        mnemonic_resolver_handle,
        SHIELD_TO_RECIPIENT_OPERATION,
        evidence,
    )
}

/// Fund the shielded pool from a Core L1 asset lock, orchestrated
/// through the wallet's `AssetLockManager` (build → IS-or-CL →
/// submit → consume). The asset-lock-proof signature is produced
/// by a `MnemonicResolverHandle` — the raw key never crosses the
/// FFI boundary.
///
/// `account_index` addresses the standard Core families: the asset
/// lock POOLS the BIP44 and BIP32 accounts at that index together
/// with every DashPay receiving account (change returns to BIP44);
/// the index does not restrict which DashPay receiving accounts
/// contribute. `amount_duffs` is the L1 amount to lock.
/// The wallet derives the shielded credit amount internally
/// (`lock_value − pool_fee`, where `pool_fee = shielded fee +
/// asset_lock_base_cost`) — callers don't need to know about
/// Type 18's Halo 2 fee math.
///
/// `recipient_raw_43` is the single Orchard recipient (same shape
/// `platform_wallet_manager_shielded_default_address` returns); it
/// receives the largest shield amount the lock can fund after fees.
///
/// `surplus_output_ptr` / `surplus_output_len` optionally supply a
/// platform address (raw `PlatformAddress` storage bytes: the variant tag
/// and the hash, 21 bytes for a P2PKH or P2SH address and 33 for a P2PQKH
/// or P2PQSH one). Pass `null` / `0` for none. The wallet checks supplied
/// addresses before funding. With archive pricing the single recipient
/// receives the maximum shieldable amount and any encoding residual joins
/// the fee within the implicit fee cap. There is no separate output.
///
/// Multi-recipient with explicit per-recipient amounts is reserved
/// for a future DPP-side Orchard multi-output bundle change; today
/// the orchestration rejects anything but a single recipient.
///
/// `max_fee_duffs` is the highest Core miner fee the asset lock may pay: the
/// fee the user approved. `u64::MAX` sets no ceiling. A selection that would pay more
/// is refused before anything is tracked or broadcast, with
/// `ErrorAssetLockFeeAboveCeiling` carrying the fee it would pay.
///
/// Refused with `ErrorShieldedTransferUnresolved` (133), before any Core
/// lock is built and with nothing sent, while a shielded transfer of unknown
/// outcome from this wallet pays `recipient_raw_43`
/// (`platform_wallet_manager_shielded_transfer_hold`): it could be the same
/// payment made twice. A recipient that is an address of the wallet itself is
/// never refused, and neither is the resume of a lock whose own record names
/// this recipient: it finishes a payment that was started before.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `recipient_raw_43` must point to 43 readable bytes (raw
///   Orchard payment address: 11-byte diversifier + 32-byte pk_d).
/// - `surplus_output_ptr`, when non-null, must point to
///   `surplus_output_len` readable bytes for the duration of the call.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   `dash_sdk_mnemonic_resolver_create`. The caller retains
///   ownership.
/// - `on_asset_lock_built`, when non-null, must be a valid C function
///   pointer for the duration of the call; `on_asset_lock_built_context`
///   is passed to it opaquely and must remain valid for the duration of the
///   call (or be null). See [`AssetLockBuiltFn`] for its contract.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_fund_from_asset_lock(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    amount_duffs: u64,
    max_fee_duffs: u64,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    guarded_write(
        FUND_FROM_ASSET_LOCK_OPERATION,
        WritePanic::funding(),
        ptr::null_mut(),
        |evidence| unsafe {
            platform_wallet_manager_shielded_fund_from_asset_lock_inner(
                handle,
                wallet_id_bytes,
                account_index,
                amount_duffs,
                max_fee_duffs,
                recipient_raw_43,
                surplus_output_ptr,
                surplus_output_len,
                core_signer_handle,
                on_asset_lock_built,
                on_asset_lock_built_context,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_fund_from_asset_lock`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition (`shield_from_asset_lock`), and its step carries what its
/// wait established: the state the transition affects (the lock, consumed).
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    amount_duffs: u64,
    max_fee_duffs: u64,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        FUND_FROM_ASSET_LOCK_OPERATION,
        WritePanic::funding(),
        wait_result_json_out,
        |evidence| unsafe {
            platform_wallet_manager_shielded_fund_from_asset_lock_inner(
                handle,
                wallet_id_bytes,
                account_index,
                amount_duffs,
                max_fee_duffs,
                recipient_raw_43,
                surplus_output_ptr,
                surplus_output_len,
                core_signer_handle,
                on_asset_lock_built,
                on_asset_lock_built_context,
                evidence,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_fund_from_asset_lock`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// An ordinary Rust function, so a panic unwinds into the export's `guarded_write` instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_manager_shielded_fund_from_asset_lock_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    amount_duffs: u64,
    max_fee_duffs: u64,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(recipient_raw_43);
    check_ptr!(core_signer_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

    let mut recipient_bytes = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient_bytes.as_mut_ptr(), 43);
    let recipient = match OrchardAddress::from_raw_bytes(&recipient_bytes) {
        Ok(a) => a,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid Orchard recipient address: {e}"),
            );
        }
    };

    let surplus_output = match parse_optional_platform_address(
        surplus_output_ptr,
        surplus_output_len,
        "surplus_output",
    ) {
        Ok(s) => s,
        Err(result) => return result,
    };

    // The Type 18 live activity recorder writes to the coordinator's
    // shared in-memory store, so resolve the coordinator alongside the
    // wallet.
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };
    let network = wallet.network();

    // Round-trip the resolver handle through `usize` so the worker
    // future's capture is `Send + 'static`.
    let core_signer_addr = core_signer_handle as usize;
    let built_callback =
        AssetLockBuiltCallback::new(on_asset_lock_built, on_asset_lock_built_context);

    // Run the proof on a worker thread (8 MB stack). Halo 2 circuit
    // synthesis recurses past the ~512 KB iOS dispatch-thread stack
    // and crashes with EXC_BAD_ACCESS at the first
    // `synthesize(... measure(pass))` call when polled on the
    // calling thread.
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the resolver handle
        // is pinned alive for the duration of this FFI call.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let prover: &'static CachedOrchardProver = &CachedOrchardProver;
        let on_built = built_callback.map(AssetLockBuiltCallback::into_observer);
        wallet
            .shielded_fund_from_asset_lock(
                &coordinator,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs,
                    account_index,
                    max_fee_duffs: fee_ceiling(max_fee_duffs),
                },
                vec![(recipient, None)],
                &asset_lock_signer,
                prover,
                surplus_output,
                // Single real note, no anonymity-set fillers (the multi-note
                // pool-seeding path uses its own dedicated FFI entry point).
                0,
                None,
                // User-facing funding: wait for the ChainLock indefinitely —
                // a broadcast asset lock is pending finality, never failed.
                None,
                observer_ref(&on_built),
            )
            .await
    });
    kept_asset_lock_funding_result(evidence, result, FUND_FROM_ASSET_LOCK_OPERATION)
}

/// Fund the shielded pool by DRAINING the wallet's CoinJoin account
/// (`m/9'/coinType'/4'/account_index'`) into a single asset lock.
///
/// Sister to [`platform_wallet_manager_shielded_fund_from_asset_lock`],
/// with two differences:
///
/// 1. **Funding**: instead of coin-selecting an exact amount from a BIP44
///    account, every final CoinJoin UTXO is consumed and the lock value is
///    `Σ inputs − L1 fee`, computed by the builder. There is no amount
///    parameter, and the mixed coins never hop through a transparent BIP44
///    address — this is the CoinJoin → Shielded migration path.
/// 2. **No surplus output**. Any residual at an amount encoding boundary
///    joins the fee within the implicit fee cap.
///
/// The recipient receives the lock value less the total fee. A stuck lock is
/// resumable via
/// [`platform_wallet_manager_shielded_resume_fund_from_asset_lock`] exactly
/// like a BIP44-funded one. The preflight rejects a drain whose balance
/// could not clear the Type 18 pool fee, so an unrecoverable dust lock is
/// never broadcast.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `recipient_raw_43` must point to 43 readable bytes (raw Orchard
///   payment address: 11-byte diversifier + 32-byte pk_d).
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   `dash_sdk_mnemonic_resolver_create`. The caller retains ownership.
/// - `on_asset_lock_built`, when non-null, must be a valid C function
///   pointer for the duration of the call; `on_asset_lock_built_context`
///   is passed to it opaquely and must remain valid for the duration of the
///   call (or be null). See [`AssetLockBuiltFn`] for its contract.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    recipient_raw_43: *const u8,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    guarded_write(
        COINJOIN_DRAIN_OPERATION,
        WritePanic::funding(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_fund_from_asset_lock_coinjoin_drain_inner(
                handle,
                wallet_id_bytes,
                account_index,
                recipient_raw_43,
                core_signer_handle,
                on_asset_lock_built,
                on_asset_lock_built_context,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition (`shield_from_asset_lock`), and its step carries what its
/// wait established: the state the transition affects (the lock, consumed).
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    recipient_raw_43: *const u8,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        COINJOIN_DRAIN_OPERATION,
        WritePanic::funding(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_fund_from_asset_lock_coinjoin_drain_inner(
                handle,
                wallet_id_bytes,
                account_index,
                recipient_raw_43,
                core_signer_handle,
                on_asset_lock_built,
                on_asset_lock_built_context,
                evidence,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`, as an ordinary
/// Rust function so a panic unwinds into the export's `guarded_write` instead of across the
/// C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_fund_from_asset_lock_coinjoin_drain_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    recipient_raw_43: *const u8,
    core_signer_handle: *mut MnemonicResolverHandle,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(recipient_raw_43);
    check_ptr!(core_signer_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

    let mut recipient_bytes = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient_bytes.as_mut_ptr(), 43);
    let recipient = match OrchardAddress::from_raw_bytes(&recipient_bytes) {
        Ok(a) => a,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid Orchard recipient address: {e}"),
            );
        }
    };
    let account_index = match ChildIndex::new(account_index) {
        Ok(index) => index,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid CoinJoin account index {account_index}: {e}"),
            );
        }
    };

    // The Type 18 live activity recorder writes to the coordinator's
    // shared in-memory store, so resolve the coordinator alongside the
    // wallet (same as the BIP44-funded sibling).
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };
    let network = wallet.network();

    // Round-trip the resolver handle through `usize` so the worker
    // future's capture is `Send + 'static`.
    let core_signer_addr = core_signer_handle as usize;
    let built_callback =
        AssetLockBuiltCallback::new(on_asset_lock_built, on_asset_lock_built_context);

    // Run the proof on a worker thread (8 MB stack) — see the sibling for
    // why the Halo 2 synthesis cannot run on the calling thread.
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the resolver handle
        // is pinned alive for the duration of this FFI call.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let prover: &'static CachedOrchardProver = &CachedOrchardProver;
        let on_built = built_callback.map(AssetLockBuiltCallback::into_observer);
        wallet
            .shielded_fund_from_asset_lock(
                &coordinator,
                AssetLockFunding::DrainAccountBalance {
                    account:
                        key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount::CoinJoin {
                            account_index,
                        },
                    // The shielded fund flow stamps the authoritative
                    // pool-fee floor before resolving the funding.
                    minimum_lock_duffs: None,
                },
                vec![(recipient, None)],
                &asset_lock_signer,
                prover,
                // Fold any encoding residual into the fee.
                None,
                // Single real note, no anonymity-set fillers.
                0,
                None,
                // User-facing funding: wait for the ChainLock indefinitely —
                // a broadcast asset lock is pending finality, never failed.
                None,
                observer_ref(&on_built),
            )
            .await
    });
    // Typed conversion: preserves the broadcast-outcome distinction
    // (ErrorTransactionBroadcastUnconfirmed vs ...Rejected) so the host
    // can choose resume/do-not-redrain for a possibly-broadcast
    // whole-account lock vs safely retrying a rejected build.
    kept_typed_result(evidence, result)
}

/// Resume a shielded fund-from-asset-lock by outpoint.
///
/// Sister to [`platform_wallet_manager_shielded_fund_from_asset_lock`]:
/// instead of building a fresh asset-lock transaction, pick up an
/// existing tracked lock at `out_point` and drive whatever stages
/// remain (broadcast, IS/CL wait, Platform submit, consume). Use
/// case mirrors the platform-address resume path — a prior attempt
/// left the lock in storage at `Broadcast` / `InstantSendLocked` /
/// `ChainLocked` but the shield ST never completed.
///
/// ## Surplus on resume
///
/// No surplus destination needs to be reconstructed. With archive pricing,
/// supplying or omitting it cannot change the shield amount or redirect
/// residual credits. The wallet still checks a supplied address.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `out_point` must be a valid, non-null pointer to an
///   `OutPointFFI` for the duration of the call.
/// - `surplus_output_ptr`, when non-null, must point to
///   `surplus_output_len` readable bytes for the duration of the call.
/// - `recipient_raw_43` / `core_signer_handle` — see
///   [`platform_wallet_manager_shielded_fund_from_asset_lock`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_resume_fund_from_asset_lock(
    handle: Handle,
    wallet_id_bytes: *const u8,
    out_point: *const OutPointFFI,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        RESUME_FUND_FROM_ASSET_LOCK_OPERATION,
        WritePanic::funding(),
        ptr::null_mut(),
        |evidence| unsafe {
            platform_wallet_manager_shielded_resume_fund_from_asset_lock_inner(
                handle,
                wallet_id_bytes,
                out_point,
                recipient_raw_43,
                surplus_output_ptr,
                surplus_output_len,
                core_signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_resume_fund_from_asset_lock`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition (`shield_from_asset_lock`), and its step carries what its
/// wait established. A wallet drain can complete with no wait of this call, and the step then
/// carries the reason and no wait:
///
/// - `earlier_result_adopted`: before anything was priced, proved or sent, Platform proved the
///   drain's lock consumed by an earlier attempt. This call sent nothing.
/// - `effect_proved_by_later_read`: this call submitted the transition, a node refused it as
///   spending a lock that is already consumed, and a proved read made afterwards showed the
///   lock consumed. That read proves the effect, the lock consumed. It does not say which
///   submission consumed it, this call's or an earlier attempt's.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    out_point: *const OutPointFFI,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        RESUME_FUND_FROM_ASSET_LOCK_OPERATION,
        WritePanic::funding(),
        wait_result_json_out,
        |evidence| unsafe {
            platform_wallet_manager_shielded_resume_fund_from_asset_lock_inner(
                handle,
                wallet_id_bytes,
                out_point,
                recipient_raw_43,
                surplus_output_ptr,
                surplus_output_len,
                core_signer_handle,
                evidence,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_resume_fund_from_asset_lock`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// An ordinary Rust function, so a panic unwinds into the export's `guarded_write` instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_manager_shielded_resume_fund_from_asset_lock_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    out_point: *const OutPointFFI,
    recipient_raw_43: *const u8,
    surplus_output_ptr: *const u8,
    surplus_output_len: usize,
    core_signer_handle: *mut MnemonicResolverHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(out_point);
    check_ptr!(recipient_raw_43);
    check_ptr!(core_signer_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

    let mut recipient_bytes = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient_bytes.as_mut_ptr(), 43);
    let recipient = match OrchardAddress::from_raw_bytes(&recipient_bytes) {
        Ok(a) => a,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid Orchard recipient address: {e}"),
            );
        }
    };

    let surplus_output = match parse_optional_platform_address(
        surplus_output_ptr,
        surplus_output_len,
        "surplus_output",
    ) {
        Ok(s) => s,
        Err(result) => return result,
    };

    let out_point_ffi = *out_point;
    let resume_outpoint = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
        vout: out_point_ffi.vout,
    };

    // The Type 18 live activity recorder writes to the coordinator's
    // shared in-memory store, so resolve the coordinator alongside the
    // wallet.
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };
    let network = wallet.network();

    let core_signer_addr = core_signer_handle as usize;

    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the resolver handle
        // is pinned alive for the duration of this FFI call.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let prover: &'static CachedOrchardProver = &CachedOrchardProver;
        wallet
            .shielded_fund_from_asset_lock(
                &coordinator,
                AssetLockFunding::FromExistingAssetLock {
                    out_point: resume_outpoint,
                    consume_invitation_voucher: false,
                },
                vec![(recipient, None)],
                &asset_lock_signer,
                prover,
                surplus_output,
                // Resuming a single-note fund (not a seeding batch).
                0,
                None,
                // User-facing funding: wait for the ChainLock indefinitely —
                // a broadcast asset lock is pending finality, never failed.
                None,
                // A resume builds no new lock.
                None,
            )
            .await
    });
    kept_asset_lock_funding_result(evidence, result, RESUME_FUND_FROM_ASSET_LOCK_OPERATION)
}

/// Seed the shielded pool's anonymity set up to `target_total_notes` by
/// submitting a series of `ShieldFromAssetLock` (Type 18) batches, each
/// adding as many notes as one shielded transition carries at the
/// network's protocol version (1 real note to the wallet's own default
/// shielded address, the others zero-value anonymity-set fillers): 16,
/// the consensus action cap, from protocol version 16, and before it the
/// 6 that fit the 20 KiB `max_state_transition_size`. The bound is
/// `max_actions_per_batch` in rs-platform-wallet's `seed_pool.rs`.
///
/// Devnet/testnet ONLY — the Rust side hard-errors on `Network::Mainnet`
/// (the mainnet pool is seeded at genesis via `DRIVE_SHIELDED_SNAPSHOT`).
/// This exists so a freshly-reset devnet can satisfy the 250-note
/// outgoing-transition minimum from the example app in one action.
///
/// The asset-lock-proof signature for each batch is produced by a
/// `MnemonicResolverHandle` — the raw key never crosses the FFI boundary.
///
/// Batches run serially; each waits for proven execution before the next
/// starts (so a 250-note seed from an empty pool is 16 batches from
/// protocol version 16, about 42 before it, and can take a long time).
/// `progress_fn`, when non-null, is invoked before and after each batch
/// with the live counters so the host can render a progress UI. It is
/// called from a background worker thread — the host trampoline is
/// responsible for hopping to its own UI executor.
///
/// `account` is the shielded BIP44 account whose default address receives
/// each real note (must be bound via `bind_shielded`). `funding_account_index`
/// is the standard-family source index each per-batch asset lock funds from —
/// it POOLS the BIP44 and BIP32 accounts at that index with every DashPay
/// receiving account (change returns to BIP44) and does not restrict which
/// DashPay receiving accounts contribute.
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   `dash_sdk_mnemonic_resolver_create`. The caller retains ownership and
///   must keep it alive for the duration of this (blocking) call.
/// - `progress_fn`, when non-null, must be a valid C function pointer for
///   the duration of the call; `progress_ctx` is passed to it opaquely and
///   must remain valid for the duration of the call (or be null).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_seed_pool_notes(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    target_total_notes: u64,
    funding_account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    progress_fn: Option<
        unsafe extern "C" fn(
            context: *mut std::os::raw::c_void,
            batch_index: u64,
            batches_total_estimate: u64,
            pool_notes_now: u64,
            target: u64,
        ),
    >,
    progress_ctx: *mut std::os::raw::c_void,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEED_POOL_OPERATION,
        WritePanic::funding(),
        ptr::null_mut(),
        |evidence| unsafe {
            platform_wallet_manager_shielded_seed_pool_notes_inner(
                handle,
                wallet_id_bytes,
                account,
                target_total_notes,
                funding_account_index,
                core_signer_handle,
                progress_fn,
                progress_ctx,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_seed_pool_notes`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// A run sends one transition per batch, so its evidence has one step per batch, in the order
/// the batches were sent, and every one of them is named `shield_from_asset_lock`. A host
/// reads the whole list: a lookup of the step by its name finds the first batch only. A run
/// that found the pool at its target sends nothing and its evidence is `{"steps": []}`. A run
/// that fails hands out no evidence, also when earlier batches succeeded.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_seed_pool_notes_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    target_total_notes: u64,
    funding_account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    progress_fn: Option<
        unsafe extern "C" fn(
            context: *mut std::os::raw::c_void,
            batch_index: u64,
            batches_total_estimate: u64,
            pool_notes_now: u64,
            target: u64,
        ),
    >,
    progress_ctx: *mut std::os::raw::c_void,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEED_POOL_OPERATION,
        WritePanic::funding(),
        wait_result_json_out,
        |evidence| unsafe {
            platform_wallet_manager_shielded_seed_pool_notes_inner(
                handle,
                wallet_id_bytes,
                account,
                target_total_notes,
                funding_account_index,
                core_signer_handle,
                progress_fn,
                progress_ctx,
                evidence,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_shielded_seed_pool_notes`] and of its
/// `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// An ordinary Rust function, so a panic unwinds into the export's `guarded_write` instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_manager_shielded_seed_pool_notes_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account: u32,
    target_total_notes: u64,
    funding_account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    progress_fn: Option<
        unsafe extern "C" fn(
            context: *mut std::os::raw::c_void,
            batch_index: u64,
            batches_total_estimate: u64,
            pool_notes_now: u64,
            target: u64,
        ),
    >,
    progress_ctx: *mut std::os::raw::c_void,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(core_signer_handle);

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);

    // Each seeding batch's Type 18 live activity recorder writes to the
    // coordinator's shared in-memory store, so resolve the coordinator
    // alongside the wallet.
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(p) => p,
        Err(result) => return result,
    };
    let network = wallet.network();

    // Round-trip the resolver handle and the progress context through
    // `usize` so the worker future's capture is `Send + 'static`. The
    // caller's documented contract pins both alive for the (blocking)
    // duration of this call, and `block_on_worker` blocks the calling
    // frame until the task completes.
    let core_signer_addr = core_signer_handle as usize;
    let progress_ctx_addr = progress_ctx as usize;

    // Run the proof + broadcast loop on a worker thread (8 MB stack):
    // Halo 2 circuit synthesis recurses past the ~512 KB iOS dispatch
    // thread stack.
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the resolver handle is
        // pinned alive for the duration of this synchronously-awaited task.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };

        // Bridge the C progress callback into the Rust `Fn(SeedPoolProgress)`.
        // The fn pointer is `Send` and the context is moved as a `usize`;
        // both are re-materialized inside this task. A null `progress_fn`
        // makes the closure a no-op.
        let progress = move |p: platform_wallet::wallet::shielded::SeedPoolProgress| {
            if let Some(cb) = progress_fn {
                // SAFETY: `progress_ctx` (re-materialized from `progress_ctx_addr`)
                // and `cb` are valid for the duration of this call per the
                // fn-level contract.
                unsafe {
                    cb(
                        progress_ctx_addr as *mut std::os::raw::c_void,
                        p.batch_index,
                        p.batches_total_estimate,
                        p.pool_notes_now,
                        p.target,
                    );
                }
            }
        };

        wallet
            .shielded_seed_pool_notes(
                &coordinator,
                &wallet_id,
                account,
                target_total_notes,
                funding_account_index,
                &asset_lock_signer,
                progress,
                None,
            )
            .await
    });

    kept_seed_pool_result(evidence, result)
}

/// [`catch_panic_to_code`] for the hold of a shielded transfer and its release, which send
/// nothing: a panic there is a failed wallet operation with no payment class.
fn catch_hold_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was sent. Read the hold again before doing anything else.",
        body,
    )
}

/// What holds the shielded transfers of a wallet: every shielded transfer from
/// it whose outcome is not known (it is being sent, or it may have been sent
/// and no proof of its outcome has arrived), read from the records the wallet
/// saved before sending them. A host shows this and keeps no record of its
/// own.
///
/// While the list is not empty, or `out_unreadable` is true, the wallet
/// refuses another shielded transfer, whoever it pays, with
/// `ErrorShieldedTransferUnresolved` (133). It refuses a shield to a recipient
/// or a fund-from-asset-lock with the same code only when it pays the
/// `recipient` of a listed transfer, or when a listed transfer has no
/// recipient, or when `out_unreadable` is true. Such a payment into the pool
/// is never refused when it pays an address of the wallet itself; a shielded
/// transfer to one is.
///
/// `out_unreadable` is true when a saved shielded spend of the wallet does not
/// read back, so what it pays is not known.
///
/// An entry leaves the list when a shielded sync sees its transfer executed or
/// proves that it can never execute. Its row in the shielded history, under
/// the same `activity_id`, then says which. It also leaves when the user
/// releases it (`platform_wallet_manager_release_shielded_transfer_hold`), and
/// `out_unreadable` turns false when the user releases that
/// (`platform_wallet_manager_release_unreadable_shielded_transfer_hold`). Read
/// the list again after a shielded sync and after every send.
///
/// Removing the wallet does not end the hold: the transfer's record stays, and
/// a wallet added again under the same id is held by it. Read this before a
/// wallet is deleted, to tell the user. After such a removal the host's
/// history row is gone, so an entry's fee is absent, and its recipient and
/// amount are absent until the paying account is bound again.
///
/// On success the caller owns `out_transfers` and must free it exactly once
/// with `platform_wallet_shielded_transfer_hold_free`, passing the returned
/// count. An empty list is null and zero, and says nothing of
/// `out_unreadable`, which can be true beside it: read both. Every error sets
/// the outputs to null, zero and false. No keys or signed transaction bytes
/// cross this boundary.
///
/// # Safety
/// `wallet_id_bytes` must address 32 readable bytes. The three output pointers
/// must be writable and must not alias any input or each other.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_transfer_hold(
    handle: Handle,
    wallet_id_bytes: *const u8,
    out_transfers: *mut *mut ShieldedUnresolvedTransferFFI,
    out_count: *mut usize,
    out_unreadable: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_transfers);
    check_ptr!(out_count);
    check_ptr!(out_unreadable);
    *out_transfers = std::ptr::null_mut();
    *out_count = 0;
    *out_unreadable = false;
    check_ptr!(wallet_id_bytes);
    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    catch_hold_panic("shielded transfer hold", || {
        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(value) => value,
            Err(error) => return error,
        };
        let result =
            block_on_worker(async move { wallet.shielded_transfer_hold(&coordinator).await });
        match result {
            Ok(hold) => {
                *out_unreadable = hold.unreadable;
                let transfers: Box<[ShieldedUnresolvedTransferFFI]> =
                    hold.transfers.into_iter().map(Into::into).collect();
                if !transfers.is_empty() {
                    *out_count = transfers.len();
                    *out_transfers = Box::into_raw(transfers).cast();
                }
                PlatformWalletFFIResult::ok()
            }
            Err(error) => error.into(),
        }
    })
}

/// Free a list returned by `platform_wallet_manager_shielded_transfer_hold`.
/// Null is a no-op.
///
/// # Safety
/// `transfers` and `count` must be the original returned pointer and count,
/// not freed before. No borrowed entry may be used after this call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_transfer_hold_free(
    transfers: *mut ShieldedUnresolvedTransferFFI,
    count: usize,
) {
    if !transfers.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            transfers, count,
        )));
    }
}

/// Release the hold of one shielded transfer, selected by
/// `(wallet_id_bytes, account_index, activity_id_bytes)` from
/// `platform_wallet_manager_shielded_transfer_hold`, on the user's word. The
/// wallet's own proof ends the hold by itself; this is for the user who
/// checked and does not wait for it.
///
/// This DOES NOT cancel the transfer. It may have executed, or may still, so a
/// payment made after the release can pay a second time.
/// `acknowledge_possible_execution` is mandatory and must be true; false is an
/// invalid parameter. The caller obtains the user's informed acknowledgement
/// first, after a shielded sync: a sync may settle the transfer and end the
/// hold with no risk.
///
/// After a release the transfer's record and the reservations of its notes
/// stay until a proof settles it, no sync starts sending it again once this has
/// returned, and its row in the shielded history reads unknown until then. Refused
/// as an invalid parameter while a shielded transfer or a tip from this wallet is
/// being sent. A transfer that is settled already is no error.
///
/// # Safety
/// Both id pointers must address 32 readable bytes for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_release_shielded_transfer_hold(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    activity_id_bytes: *const u8,
    acknowledge_possible_execution: bool,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(activity_id_bytes);
    let mut wallet_id = [0u8; 32];
    let mut activity_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    std::ptr::copy_nonoverlapping(activity_id_bytes, activity_id.as_mut_ptr(), 32);
    catch_hold_panic("release shielded transfer hold", || {
        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(value) => value,
            Err(error) => return error,
        };
        match block_on_worker(async move {
            wallet
                .release_shielded_transfer_hold(
                    &coordinator,
                    account_index,
                    activity_id,
                    acknowledge_possible_execution,
                )
                .await
        }) {
            Ok(()) => PlatformWalletFFIResult::ok(),
            Err(error) => error.into(),
        }
    })
}

/// Release the hold that the wallet's saved shielded spends that do not read
/// back put on it (`out_unreadable` of
/// `platform_wallet_manager_shielded_transfer_hold`), on the user's word. No
/// sync can settle a record it cannot read, so this is the one way out of
/// that hold.
///
/// What such a record pays is not known: it may be a payment that executed, or
/// one that still may, so a payment made after the release can pay a second
/// time. `acknowledge_possible_execution` is mandatory and must be true; false
/// is an invalid parameter. It releases the records that hold the wallet now: one
/// that stops reading back later holds it again. Refused as an invalid parameter
/// while a shielded transfer or a tip from this wallet is being sent.
///
/// # Safety
/// `wallet_id_bytes` must address 32 readable bytes for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_release_unreadable_shielded_transfer_hold(
    handle: Handle,
    wallet_id_bytes: *const u8,
    acknowledge_possible_execution: bool,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    catch_hold_panic("release unreadable shielded transfer hold", || {
        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(value) => value,
            Err(error) => return error,
        };
        match block_on_worker(async move {
            wallet
                .release_unreadable_shielded_transfer_hold(
                    &coordinator,
                    acknowledge_possible_execution,
                )
                .await
        }) {
            Ok(()) => PlatformWalletFFIResult::ok(),
            Err(error) => error.into(),
        }
    })
}

/// List active and archived durable identity-funded shield recovery records.
/// The manager must own `wallet_id_bytes`. Unreadable records still expose their
/// account/activity scope, with absent identity, nonce and amount fields.
///
/// On success the caller owns `out_records` and must free it exactly once with
/// `platform_wallet_shielded_identity_debit_recovery_records_free`, passing the
/// returned count. Empty results and all errors initialize the outputs to
/// null/zero. No keys or signed transaction bytes cross this boundary.
///
/// # Safety
/// `wallet_id_bytes` must address 32 readable bytes. Both output pointers must
/// be writable and must not alias any input or each other.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_shielded_identity_debit_recovery_records(
    handle: Handle,
    wallet_id_bytes: *const u8,
    out_records: *mut *mut ShieldedIdentityDebitRecoveryRecordFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_records);
    check_ptr!(out_count);
    *out_records = std::ptr::null_mut();
    *out_count = 0;
    check_ptr!(wallet_id_bytes);
    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let (_wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let result =
        block_on_worker(
            async move { coordinator.identity_debit_recovery_records(wallet_id).await },
        );
    match result {
        Ok(records) => {
            let records: Box<[ShieldedIdentityDebitRecoveryRecordFFI]> =
                records.into_iter().map(Into::into).collect();
            if !records.is_empty() {
                *out_count = records.len();
                *out_records = Box::into_raw(records).cast();
            }
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// Free a recovery-record list returned by its list function. Null is a no-op.
///
/// # Safety
/// `records` and `count` must be the original returned pointer/count pair,
/// not previously freed. No borrowed row pointer may be used after this call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_identity_debit_recovery_records_free(
    records: *mut ShieldedIdentityDebitRecoveryRecordFFI,
    count: usize,
) {
    if !records.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            records, count,
        )));
    }
}

/// Explicitly abandon automatic retry of the exact identity debit selected by
/// `(wallet_id_bytes, account_index, activity_id_bytes)`. Durably archives its
/// complete signed recovery record for later scan confirmation and audit, and
/// leaves its activity outcome Unknown, never Failed. Releases the guard against
/// a new identity debit only after durable archival succeeds.
///
/// This DOES NOT cancel any already relayed or in-flight payment. A new payment
/// may cause an additional debit even when the old nonce is still usable.
/// `acknowledge_possible_execution` is mandatory and must be true; false is an
/// invalid parameter. The caller must obtain the user's informed acknowledgement.
///
/// # Safety
/// Both id pointers must address 32 readable bytes for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_abandon_shielded_identity_debit(
    handle: Handle,
    wallet_id_bytes: *const u8,
    account_index: u32,
    activity_id_bytes: *const u8,
    acknowledge_possible_execution: bool,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(activity_id_bytes);
    let mut wallet_id = [0u8; 32];
    let mut activity_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    std::ptr::copy_nonoverlapping(activity_id_bytes, activity_id.as_mut_ptr(), 32);
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(value) => value,
        Err(error) => return error,
    };
    match block_on_worker(async move {
        wallet
            .abandon_shielded_identity_debit(
                &coordinator,
                account_index,
                activity_id,
                acknowledge_possible_execution,
            )
            .await
    }) {
        Ok(()) => PlatformWalletFFIResult::ok(),
        Err(error) => error.into(),
    }
}

/// Resolve a wallet without requiring shielded coordinator configuration.
///
/// Cached capacity preflight needs only the wallet's Platform Payment account;
/// requiring a bound/configured shielded coordinator here would turn an
/// otherwise valid balance query into a structural setup error.
fn resolve_wallet(
    handle: Handle,
    wallet_id: &[u8; 32],
) -> Result<std::sync::Arc<platform_wallet::PlatformWallet>, PlatformWalletFFIResult> {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.get_wallet(wallet_id))
    });
    match option {
        Some(Some(wallet)) => Ok(wallet),
        Some(None) => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("wallet not found: {}", hex::encode(wallet_id)),
        )),
        None => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        )),
    }
}

/// Resolve both the wallet `Arc` and the network-scoped shielded
/// coordinator `Arc` for the given manager handle. Shielded
/// spend operations need the coordinator's shared store, so this
/// is the right resolver for transfer/unshield/withdraw FFIs.
pub(crate) fn resolve_wallet_and_coordinator(
    handle: Handle,
    wallet_id: &[u8; 32],
) -> Result<
    (
        std::sync::Arc<platform_wallet::PlatformWallet>,
        std::sync::Arc<platform_wallet::wallet::shielded::NetworkShieldedCoordinator>,
    ),
    PlatformWalletFFIResult,
> {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(async {
            let wallet = manager.get_wallet(wallet_id).await;
            let coordinator = manager.shielded_coordinator().await;
            (wallet, coordinator)
        })
    });
    let (wallet_opt, coord_opt) = match option {
        Some(v) => v,
        None => {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                format!("invalid manager handle: {handle}"),
            ));
        }
    };
    let wallet = wallet_opt.ok_or_else(|| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("wallet not found: {}", hex::encode(wallet_id)),
        )
    })?;
    let coordinator = coord_opt.ok_or_else(|| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "shielded support not configured — call platform_wallet_manager_configure_shielded first",
        )
    })?;
    Ok((wallet, coordinator))
}

/// The coordinator half of [`resolve_wallet_and_coordinator`], with the same
/// errors. It blocks on the runtime, so it must not run on one of its async
/// workers: call it from the export's thread or from `spawn_blocking`.
pub(crate) fn resolve_shielded_coordinator(
    handle: Handle,
) -> Result<
    std::sync::Arc<platform_wallet::wallet::shielded::NetworkShieldedCoordinator>,
    PlatformWalletFFIResult,
> {
    match PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_coordinator())
    }) {
        None => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        )),
        Some(None) => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "shielded support not configured: call platform_wallet_manager_configure_shielded first",
        )),
        Some(Some(coordinator)) => Ok(coordinator),
    }
}

#[cfg(test)]
mod shield_p2pqkh_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{PlatformWalletFFIConsensusErrorKind, PlatformWalletFFIPaymentDelivery};
    use dpp::consensus::{state::token::TokenDirectPurchaseUserPriceTooLow, ConsensusError};
    use dpp::version::PlatformVersion;
    use platform_wallet::wallet::shielded::ShieldedNote;
    use std::ptr::{null, null_mut};

    /// The surplus and fallback parameters take an address of any type in
    /// its storage form with its length: 21 bytes for P2PKH and P2SH, 33 for
    /// P2PQKH and P2PQSH. Bytes past the address, a short form, or an
    /// unknown type byte are refused; no bytes is "no address" for the
    /// optional parameter and an error for the required one.
    #[test]
    fn should_parse_a_shielded_address_parameter_of_any_type_exactly() {
        for address in [
            PlatformAddress::P2pkh([0x11; 20]),
            PlatformAddress::P2sh([0x22; 20]),
            PlatformAddress::P2pqkh([0x33; 32]),
            PlatformAddress::P2pqsh([0x44; 32]),
        ] {
            let bytes = address.to_bytes();
            let parsed = unsafe {
                parse_optional_platform_address(bytes.as_ptr(), bytes.len(), "surplus_output")
            }
            .expect("the storage form parses");
            assert_eq!(parsed, Some(address));
            let parsed =
                unsafe { parse_required_platform_address(bytes.as_ptr(), bytes.len(), "fallback") }
                    .expect("the storage form parses");
            assert_eq!(parsed, address);
        }

        let mut padded = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        padded.push(0);
        let unknown = [0x04u8; 33];
        for bytes in [&padded[..], &padded[..32], &unknown[..]] {
            let error = unsafe {
                parse_optional_platform_address(bytes.as_ptr(), bytes.len(), "surplus_output")
            }
            .expect_err("a malformed address is refused");
            assert_eq!(
                error.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            assert!(
                message_of(&error).starts_with("surplus_output: invalid platform address"),
                "{}",
                message_of(&error)
            );
        }

        assert_eq!(
            unsafe { parse_optional_platform_address(std::ptr::null(), 33, "surplus_output") }
                .expect("null is no address"),
            None
        );
        let error = unsafe { parse_required_platform_address(padded.as_ptr(), 0, "fallback") }
            .expect_err("the fallback is required");
        assert_eq!(
            error.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }
    use crate::event_handler::EventHandlerCallbacks;
    use crate::manager::{platform_wallet_manager_create, platform_wallet_manager_destroy};
    use crate::persistence::PersistenceCallbacks;
    use crate::shielded_sync::platform_wallet_manager_configure_shielded;
    use dpp::shielded::MEMO_PAYLOAD_SIZE;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use platform_wallet::wallet::shielded::store::PendingRedrive;
    use platform_wallet::wallet::shielded::{FileBackedShieldedStore, ShieldedStore, SubwalletId};
    use std::ffi::CString;

    #[test]
    fn encode_memo_text_none_is_empty() {
        let bytes = encode_memo_text(None).expect("None must encode");
        assert_eq!(bytes, [0u8; 36], "None must produce the all-zero memo");
        assert_eq!(ShieldedMemo::from_bytes(&bytes), ShieldedMemo::Empty);
    }

    #[test]
    fn encode_memo_text_empty_string_is_empty() {
        let bytes = encode_memo_text(Some("")).expect("empty string must encode");
        assert_eq!(
            bytes, [0u8; 36],
            "an empty string must produce the all-zero memo, not a kind-1 text memo"
        );
        assert_eq!(ShieldedMemo::from_bytes(&bytes), ShieldedMemo::Empty);
    }

    #[test]
    fn encode_memo_text_roundtrips_text() {
        let bytes = encode_memo_text(Some("thanks for lunch")).expect("text must encode");
        assert_eq!(
            ShieldedMemo::from_bytes(&bytes),
            ShieldedMemo::Text("thanks for lunch".to_string())
        );
    }

    fn recovery_test_manager() -> Handle {
        unsafe extern "C" fn begin(_: *mut std::ffi::c_void, _: *const u8) -> i32 {
            0
        }
        unsafe extern "C" fn end(_: *mut std::ffi::c_void, _: *const u8, _: bool) -> i32 {
            0
        }
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let persistence = PersistenceCallbacks {
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            ..Default::default()
        };
        let events = EventHandlerCallbacks {
            context: std::ptr::null_mut(),
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        };
        let mut handle = NULL_HANDLE;
        let created = unsafe {
            platform_wallet_manager_create(
                &sdk as *const dash_sdk::Sdk as *const std::ffi::c_void,
                &persistence,
                &events,
                &mut handle,
            )
        };
        assert_eq!(created.code, PlatformWalletFFIResultCode::Success);
        handle
    }

    #[test]
    fn should_preserve_corrupt_durable_recovery_error_through_exported_configure() {
        let handle = recovery_test_manager();
        let path = std::env::temp_dir().join(format!(
            "shielded-ffi-corrupt-recovery-{}-{handle}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temporary store directory");
        let db_path = path.join("tree.sqlite");
        let mut store = FileBackedShieldedStore::open_path(&db_path, 100).expect("create store");
        // Persist contradictory metadata through the store's public write API:
        // an identity-abandonment flag cannot describe a note-spend reservation.
        // Reopening must reject this row rather than discard its recovery guard.
        store
            .arm_redrive(
                SubwalletId::new([7; 32], 9),
                PendingRedrive {
                    activity_id: [8; 32],
                    anchor: [9; 32],
                    nullifiers: vec![[10; 32]],
                    st_bytes: vec![11; 32],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: true,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .expect("seed malformed durable metadata");
        drop(store);
        let db_path_c = std::ffi::CString::new(db_path.to_str().expect("temporary path UTF-8"))
            .expect("temporary path without NUL");
        let result =
            unsafe { platform_wallet_manager_configure_shielded(handle, db_path_c.as_ptr()) };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedRecoveryCorrupted
        );
        let message = unsafe { CStr::from_ptr(result.message) }.to_str().unwrap();
        assert!(
            message.contains("identity recovery flags on a note-spend record"),
            "{message}"
        );
        assert_eq!(
            unsafe { platform_wallet_manager_destroy(handle) }.code,
            PlatformWalletFFIResultCode::Success
        );
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn should_scope_recovery_calls_to_manager_wallet_and_require_acknowledgement() {
        let handle = recovery_test_manager();
        let path = std::env::temp_dir().join(format!(
            "shielded-ffi-recovery-{}-{handle}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temporary store directory");
        let wallet_id = PLATFORM_WALLET_MANAGER_STORAGE
            .with_item(handle, |manager| {
                runtime().block_on(async {
                    manager
                        .configure_shielded(path.join("tree.sqlite"))
                        .await
                        .expect("configure shielded store");
                    manager
                        .create_wallet_from_seed_bytes(
                            key_wallet::Network::Testnet,
                            &[7; 64],
                            WalletAccountCreationOptions::Default,
                            Some(0),
                        )
                        .await
                        .expect("register wallet")
                        .wallet_id()
                })
            })
            .expect("live manager");
        let mut rows = std::ptr::null_mut();
        let mut count = 0;
        let listed = unsafe {
            platform_wallet_manager_shielded_identity_debit_recovery_records(
                handle,
                wallet_id.as_ptr(),
                &mut rows,
                &mut count,
            )
        };
        assert_eq!(listed.code, PlatformWalletFFIResultCode::Success);
        assert!(rows.is_null());
        assert_eq!(count, 0);
        let activity_id = [9; 32];
        let unacknowledged = unsafe {
            platform_wallet_manager_abandon_shielded_identity_debit(
                handle,
                wallet_id.as_ptr(),
                0,
                activity_id.as_ptr(),
                false,
            )
        };
        assert_eq!(
            unacknowledged.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        let other_wallet_id = [8; 32];
        let wrong_wallet = unsafe {
            platform_wallet_manager_abandon_shielded_identity_debit(
                handle,
                other_wallet_id.as_ptr(),
                0,
                activity_id.as_ptr(),
                true,
            )
        };
        assert_eq!(
            wrong_wallet.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let wrong_wallet_list = unsafe {
            platform_wallet_manager_shielded_identity_debit_recovery_records(
                handle,
                other_wallet_id.as_ptr(),
                &mut rows,
                &mut count,
            )
        };
        assert_eq!(
            wrong_wallet_list.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(rows.is_null());
        assert_eq!(count, 0);
        assert_eq!(
            unsafe { platform_wallet_manager_destroy(handle) }.code,
            PlatformWalletFFIResultCode::Success
        );
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn should_preserve_recovery_errors_through_spend_mapper() {
        for (error, code) in [
            (
                PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: Some(9),
                    reason: "invalid durable record".into(),
                },
                PlatformWalletFFIResultCode::ErrorShieldedRecoveryCorrupted,
            ),
            (
                PlatformWalletError::ShieldedRecoveryKeysRequired {
                    account_index: 9,
                    reason: "cannot decrypt with bound keys".into(),
                },
                PlatformWalletFFIResultCode::ErrorShieldedRecoveryKeysRequired,
            ),
        ] {
            let message = error.to_string();
            let result = map_spend_result(Err(error), "shield from identity");
            assert_eq!(result.code, code);
            assert_eq!(
                unsafe { CStr::from_ptr(result.message) }.to_str().unwrap(),
                message
            );
        }
    }

    #[test]
    fn should_clear_recovery_list_outputs_on_invalid_handle() {
        let wallet_id = [7; 32];
        let mut records = std::ptr::dangling_mut();
        let mut count = usize::MAX;
        let result = unsafe {
            platform_wallet_manager_shielded_identity_debit_recovery_records(
                NULL_HANDLE,
                wallet_id.as_ptr(),
                &mut records,
                &mut count,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert!(records.is_null());
        assert_eq!(count, 0);
        unsafe {
            platform_wallet_shielded_identity_debit_recovery_records_free(records, count);
        }
    }

    #[test]
    fn should_reject_abandonment_without_a_valid_manager() {
        let wallet_id = [7; 32];
        let activity_id = [8; 32];
        let result = unsafe {
            platform_wallet_manager_abandon_shielded_identity_debit(
                NULL_HANDLE,
                wallet_id.as_ptr(),
                9,
                activity_id.as_ptr(),
                true,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    #[test]
    fn encode_memo_text_max_length_multibyte_is_accepted() {
        // 8 × 🍕 = 32 bytes, exactly the payload limit.
        let s = "🍕".repeat(8);
        assert_eq!(s.len(), MEMO_PAYLOAD_SIZE);
        let bytes = encode_memo_text(Some(&s)).expect("a 32-byte memo must be accepted");
        assert_eq!(ShieldedMemo::from_bytes(&bytes), ShieldedMemo::Text(s));
    }

    #[test]
    fn encode_memo_text_over_limit_is_rejected() {
        let s = "a".repeat(MEMO_PAYLOAD_SIZE + 1);
        let err = encode_memo_text(Some(&s)).expect_err("a 33-byte memo must be rejected");
        assert_eq!(
            err.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "over-length memo must surface as an invalid-parameter error"
        );
    }

    /// Resolve the 2-action fee for `kind` at an explicit protocol version
    /// through the same formula table the FFI dispatches on.
    fn estimate_at(kind: u8, protocol_version: u32) -> u64 {
        let version = dpp::version::PlatformVersion::get(protocol_version)
            .expect("protocol version must exist");
        shielded_fee_formula(kind).expect("known kind")(2, version)
            .expect("fee formula must not overflow at 2 actions")
    }

    /// Pin the fee estimator to the on-chain ground-truth values observed at protocol 13 (the
    /// released fee constants) with 2 actions (single-note spend + change). The estimator resolves
    /// the version from the manager's network-tracked `sdk.version()`, so on a protocol-13 network
    /// these are the exact credits the builder carves and the consensus gate validates.
    #[test]
    fn estimate_fee_matches_observed_onchain_values_at_protocol_13() {
        // kind 0 — ShieldedTransfer / Shield base.
        assert_eq!(
            estimate_at(0, 13),
            162_851_200,
            "shielded transfer fee (2 actions, protocol 13)"
        );
        // kind 1 — Unshield.
        assert_eq!(
            estimate_at(1, 13),
            168_934_000,
            "unshield fee (2 actions, protocol 13)"
        );
        // kind 2 — ShieldedWithdrawal.
        assert_eq!(
            estimate_at(2, 13),
            275_191_200,
            "shielded withdrawal fee (2 actions, protocol 13)"
        );
    }

    /// The protocol-14 side of the boundary: the rebalanced constants
    /// (40M proof verification + 550 storage bytes/action). A network that
    /// has activated protocol 14 must quote these, and a network still on
    /// protocol 13 must NOT — the pre-fix estimator pinned
    /// `PlatformVersion::latest()` and silently under-quoted protocol-13
    /// networks by ~30%.
    #[test]
    fn estimate_fee_matches_rebalanced_values_at_protocol_14() {
        assert_eq!(
            estimate_at(0, 14),
            114_140_000,
            "shielded transfer fee (2 actions, protocol 14)"
        );
        assert_eq!(
            estimate_at(1, 14),
            120_222_800,
            "unshield fee (2 actions, protocol 14)"
        );
        assert_eq!(
            estimate_at(2, 14),
            226_480_000,
            "shielded withdrawal fee (2 actions, protocol 14)"
        );
    }

    /// From protocol version 16 a shielded withdrawal also pays for the quorum's threshold
    /// signature on its asset unlock transaction, the charge an identity withdrawal pays. The
    /// estimate must hold it, or a wallet shows a lower fee than the withdrawal pays.
    #[test]
    fn estimate_fee_holds_the_threshold_signing_charge_of_a_withdrawal_at_protocol_16() {
        let version = dpp::version::PlatformVersion::get(16).expect("protocol version 16");
        let signing = version
            .fee_version
            .processing
            .perform_network_threshold_signing;
        let flat = dpp::shielded::compute_shielded_withdrawal_fee(2, version)
            .expect("flat withdrawal fee at protocol 16");
        assert_eq!(
            flat,
            226_480_000 + signing,
            "flat shielded withdrawal fee (2 actions, protocol 16)"
        );
        // The estimate adds the archive fee of the largest public fields: 8,225 bytes at
        // 6,750 credits a byte in the legacy form.
        assert_eq!(
            estimate_at(2, 16),
            flat + 55_518_750,
            "shielded withdrawal fee estimate (2 actions, protocol 16)"
        );
        assert_eq!(estimate_at(2, 16), 381_998_750);
    }

    /// A submitted token purchase is a success (a shielded sync confirms it once
    /// it lands), and one that may have reached a node keeps the do-not-retry
    /// code.
    #[test]
    fn should_map_a_submitted_token_purchase_to_success_and_unconfirmed_apart() {
        assert_eq!(
            map_token_purchase_result(Ok(ShieldedTokenPurchaseOutcome::Submitted)).code,
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            map_token_purchase_result(Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "token purchase from shielded pool",
                reason: "the result wait timed out".to_string(),
                refusal: None,
            }))
            .code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
    }

    /// A submitted token transfer is a success (a shielded sync confirms it
    /// once it lands), one that may have reached a node keeps the do-not-retry
    /// code, a transfer the token notes cannot cover reaches the host with
    /// Rust's figures, and a missing recorded anchor keeps its retry code.
    #[test]
    fn should_map_a_submitted_token_transfer_to_success_and_its_refusals_apart() {
        assert_eq!(
            map_token_spend_result(
                TOKEN_TRANSFER_OPERATION,
                Ok(ShieldedTokenSpendOutcome::Submitted)
            )
            .code,
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            map_token_spend_result(
                TOKEN_TRANSFER_OPERATION,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "token shielded transfer",
                    reason: "the result wait timed out".to_string(),
                    refusal: None,
                })
            )
            .code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        assert_eq!(
            map_token_spend_result(
                TOKEN_TRANSFER_OPERATION,
                Err(PlatformWalletError::ShieldedNoRecordedAnchor(
                    "the token pool records no anchor for the kept leaves".to_string(),
                ))
            )
            .code,
            PlatformWalletFFIResultCode::ErrorShieldedNoRecordedAnchor
        );

        let insufficient = map_token_spend_result(
            TOKEN_TRANSFER_OPERATION,
            Err(PlatformWalletError::TokenShieldedInsufficientBalance {
                token_id: dpp::prelude::Identifier::from([3; 32]),
                available: 40,
                required: 75,
            }),
        );
        assert_eq!(
            insufficient.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = unsafe { CStr::from_ptr(insufficient.message) }
            .to_str()
            .expect("UTF-8");
        assert!(message.contains(TOKEN_TRANSFER_OPERATION), "{message}");
        assert!(
            message.contains("available 40") && message.contains("required 75"),
            "{message}"
        );
    }

    /// A raw 43-byte Orchard address that decodes.
    fn valid_orchard_recipient() -> [u8; 43] {
        platform_wallet::wallet::shielded::OrchardKeySet::from_seed(
            &[9; 64],
            dashcore::Network::Testnet,
            0,
        )
        .expect("keys")
        .default_address
        .to_raw_address_bytes()
    }

    /// Every required pointer of the token transfer export is checked before
    /// anything else.
    #[test]
    fn should_refuse_null_pointers_in_the_token_transfer() {
        let id = [1u8; 32];
        let recipient = valid_orchard_recipient();
        // Never dereferenced: every call fails before the resolver is used.
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();

        for (wallet, resolver, contract, recipient) in [
            (std::ptr::null(), resolver, id.as_ptr(), recipient.as_ptr()),
            (
                id.as_ptr(),
                std::ptr::null_mut(),
                id.as_ptr(),
                recipient.as_ptr(),
            ),
            (id.as_ptr(), resolver, std::ptr::null(), recipient.as_ptr()),
            (id.as_ptr(), resolver, id.as_ptr(), std::ptr::null()),
        ] {
            let result = unsafe {
                platform_wallet_manager_shielded_token_transfer(
                    Handle::MAX,
                    wallet,
                    resolver,
                    0,
                    contract,
                    0,
                    recipient,
                    10,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    /// A recipient that is not an Orchard address is refused as a parameter
    /// error before the manager is looked up.
    #[test]
    fn should_refuse_a_malformed_token_transfer_recipient_before_the_manager() {
        let id = [1u8; 32];
        // A non-zero diversifier with an all-zero pk_d, which is not a valid
        // Pallas point.
        let mut recipient = [0u8; 43];
        recipient[0] = 0x01;
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();

        let result = unsafe {
            platform_wallet_manager_shielded_token_transfer(
                Handle::MAX,
                id.as_ptr(),
                resolver,
                0,
                id.as_ptr(),
                0,
                recipient.as_ptr(),
                10,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    /// A handle that names no manager has its own code, through the panic
    /// guard, before the resolver is asked for the mnemonic.
    #[test]
    fn should_answer_an_unknown_manager_in_the_token_transfer() {
        let id = [1u8; 32];
        let recipient = valid_orchard_recipient();
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();

        let result = unsafe {
            platform_wallet_manager_shielded_token_transfer(
                Handle::MAX,
                id.as_ptr(),
                resolver,
                0,
                id.as_ptr(),
                0,
                recipient.as_ptr(),
                10,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    /// A submitted unshield is a success, one that may have reached a node
    /// keeps the do-not-retry code, and a refusal names the unshield.
    #[test]
    fn should_map_a_submitted_token_unshield_to_success_and_its_refusals_apart() {
        assert_eq!(
            map_token_spend_result(
                TOKEN_UNSHIELD_OPERATION,
                Ok(ShieldedTokenSpendOutcome::Submitted)
            )
            .code,
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            map_token_spend_result(
                TOKEN_UNSHIELD_OPERATION,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "token unshield",
                    reason: "the result wait timed out".to_string(),
                    refusal: None,
                })
            )
            .code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        let refused = map_token_spend_result(
            TOKEN_UNSHIELD_OPERATION,
            Err(PlatformWalletError::TokenShieldedInsufficientBalance {
                token_id: dpp::prelude::Identifier::from([3; 32]),
                available: 1,
                required: 2,
            }),
        );
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = unsafe { CStr::from_ptr(refused.message) }
            .to_str()
            .expect("UTF-8");
        assert!(message.contains(TOKEN_UNSHIELD_OPERATION), "{message}");
    }

    /// Every required pointer of the unshield export is checked before
    /// anything else.
    #[test]
    fn should_refuse_null_pointers_in_the_token_unshield() {
        let id = [1u8; 32];
        // Never dereferenced: every call fails before the resolver is used.
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();

        for (wallet, resolver, contract, recipient) in [
            (std::ptr::null(), resolver, id.as_ptr(), id.as_ptr()),
            (id.as_ptr(), std::ptr::null_mut(), id.as_ptr(), id.as_ptr()),
            (id.as_ptr(), resolver, std::ptr::null(), id.as_ptr()),
            (id.as_ptr(), resolver, id.as_ptr(), std::ptr::null()),
        ] {
            let result = unsafe {
                platform_wallet_manager_shielded_token_unshield(
                    Handle::MAX,
                    wallet,
                    resolver,
                    0,
                    contract,
                    0,
                    recipient,
                    10,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    /// A handle that names no manager has its own code, through the panic
    /// guard, before the resolver is asked for the mnemonic.
    #[test]
    fn should_answer_an_unknown_manager_in_the_token_unshield() {
        let id = [1u8; 32];
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();

        let result = unsafe {
            platform_wallet_manager_shielded_token_unshield(
                Handle::MAX,
                id.as_ptr(),
                resolver,
                0,
                id.as_ptr(),
                0,
                id.as_ptr(),
                10,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    /// Calls the preview export with `Handle::MAX` and the given pointers,
    /// returning the result and the three out values (pre-set to sentinels).
    unsafe fn preview_at(
        wallet: *const u8,
        contract: *const u8,
        kind: u8,
        null_out: Option<usize>,
    ) -> (PlatformWalletFFIResultCode, u64, u32, u32) {
        let mut fee = u64::MAX;
        let mut token_notes = u32::MAX;
        let mut fee_notes = u32::MAX;
        let fee_ptr: *mut u64 = if null_out == Some(0) {
            std::ptr::null_mut()
        } else {
            &mut fee
        };
        let token_ptr: *mut u32 = if null_out == Some(1) {
            std::ptr::null_mut()
        } else {
            &mut token_notes
        };
        let fee_notes_ptr: *mut u32 = if null_out == Some(2) {
            std::ptr::null_mut()
        } else {
            &mut fee_notes
        };
        let result = platform_wallet_manager_shielded_token_spend_preview(
            Handle::MAX,
            wallet,
            0,
            contract,
            0,
            kind,
            10,
            fee_ptr,
            token_ptr,
            fee_notes_ptr,
        );
        (result.code, fee, token_notes, fee_notes)
    }

    /// Every pointer of the preview export is checked first, and nothing is
    /// written on a refusal.
    #[test]
    fn should_refuse_null_pointers_in_the_token_spend_preview() {
        let id = [1u8; 32];
        let cases = [
            (std::ptr::null(), id.as_ptr(), None),
            (id.as_ptr(), std::ptr::null(), None),
            (id.as_ptr(), id.as_ptr(), Some(0)),
            (id.as_ptr(), id.as_ptr(), Some(1)),
            (id.as_ptr(), id.as_ptr(), Some(2)),
        ];
        for (wallet, contract, null_out) in cases {
            let (code, fee, token_notes, fee_notes) =
                unsafe { preview_at(wallet, contract, 0, null_out) };
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
            assert_eq!(
                (fee, token_notes, fee_notes),
                (u64::MAX, u32::MAX, u32::MAX)
            );
        }
    }

    /// A kind byte other than 0 (transfer) or 1 (unshield) is a parameter
    /// error, checked before the handle; the two known kinds reach the handle
    /// lookup.
    #[test]
    fn should_refuse_an_unknown_kind_and_an_unknown_manager_in_the_token_spend_preview() {
        let id = [1u8; 32];
        let (code, fee, _, _) = unsafe { preview_at(id.as_ptr(), id.as_ptr(), 2, None) };
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert_eq!(fee, u64::MAX, "nothing is written");

        for kind in [0, 1] {
            let (code, fee, token_notes, fee_notes) =
                unsafe { preview_at(id.as_ptr(), id.as_ptr(), kind, None) };
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
            assert_eq!(
                (fee, token_notes, fee_notes),
                (u64::MAX, u32::MAX, u32::MAX)
            );
        }
    }

    /// Each kind byte names its spend.
    #[test]
    fn should_name_a_token_pool_spend_for_each_known_kind_byte() {
        assert_eq!(
            token_pool_spend_kind(0),
            Some(TokenPoolSpendKind::ShieldedTransfer)
        );
        assert_eq!(token_pool_spend_kind(1), Some(TokenPoolSpendKind::Unshield));
        assert_eq!(token_pool_spend_kind(2), None);
        assert_eq!(token_pool_spend_kind(u8::MAX), None);
    }

    /// The availability export answers a handle that names no manager with
    /// its own code, through the panic guard, and writes nothing.
    #[test]
    fn should_refuse_a_token_purchase_availability_for_an_unknown_manager() {
        let contract_id = [0x44u8; 32];
        let mut out = 0xFFu8;
        let result = unsafe {
            platform_wallet_manager_shielded_token_purchase_availability(
                Handle::MAX,
                contract_id.as_ptr(),
                0,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(out, 0xFF, "nothing is written");
    }

    /// Each availability the wallet reports has its own byte.
    #[test]
    fn should_write_a_distinct_byte_for_each_token_purchase_availability() {
        assert_eq!(
            [
                ShieldedTokenPurchaseAvailability::Available,
                ShieldedTokenPurchaseAvailability::NoShieldedPool,
                ShieldedTokenPurchaseAvailability::ConfigurationUnreadable,
            ]
            .map(token_purchase_availability_code),
            [0, 1, 2]
        );
    }

    /// Kind 5 quotes the fee a token purchase from the pool pays on top of the
    /// price: the consensus formula over the token bundle's two actions and the
    /// fee bundle's, the same the wallet reserves and the builder charges.
    #[test]
    fn should_estimate_a_token_purchase_fee_with_the_consensus_formula() {
        let version = dpp::version::PlatformVersion::get(14).expect("protocol version 14");
        assert_eq!(
            estimate_at(5, 14),
            dpp::shielded::compute_token_purchase_from_shielded_pool_fee(2, 2, version)
                .expect("the consensus fee")
        );
        assert!(
            estimate_at(5, 14) > estimate_at(0, 14),
            "two bundles cost more than one"
        );
    }

    /// The heart of the fix, exercised end-to-end through the exported
    /// estimator: the version is resolved from the manager handle's
    /// network-tracked `sdk.version()`, so managers pinned to protocol 13
    /// and protocol 14 quote different fees through the SAME entry point.
    /// Reverting the lookup to `PlatformVersion::latest()` fails the
    /// protocol-13 half of this test.
    #[test]
    fn estimate_fee_resolves_version_through_manager_handle() {
        unsafe extern "C" fn begin_changeset(
            _context: *mut std::os::raw::c_void,
            _wallet_id: *const u8,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn end_changeset(
            _context: *mut std::os::raw::c_void,
            _wallet_id: *const u8,
            _success: bool,
        ) -> i32 {
            0
        }

        for (protocol_version, expected_transfer_fee) in [
            (13u32, 162_851_200u64),
            (14, 114_140_000),
            (15, 114_140_000),
            (
                PlatformVersion::latest().protocol_version,
                ShieldedFeeKind::Base
                    .estimate(2, PlatformVersion::latest())
                    .unwrap(),
            ),
        ] {
            let version = dpp::version::PlatformVersion::get(protocol_version)
                .expect("protocol version must exist");
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_version(version)
                .build()
                .expect("mock sdk");

            let persistence = crate::persistence::PersistenceCallbacks {
                on_changeset_begin_fn: Some(begin_changeset),
                on_changeset_end_fn: Some(end_changeset),
                ..Default::default()
            };
            let events = crate::event_handler::EventHandlerCallbacks {
                context: std::ptr::null_mut(),
                on_wallet_event_fn: None,
                on_error_fn: None,
                on_platform_address_sync_completed_fn: None,
                on_shielded_sync_completed_fn: None,
                on_shielded_sync_progress_fn: None,
                on_shielded_tree_progress_fn: None,
                release_fn: None,
            };
            let mut handle: Handle = 0;
            let create = unsafe {
                crate::manager::platform_wallet_manager_create(
                    &sdk as *const dash_sdk::Sdk as *const std::os::raw::c_void,
                    &persistence,
                    &events,
                    &mut handle,
                )
            };
            assert_eq!(
                create.code,
                PlatformWalletFFIResultCode::Success,
                "manager create must succeed at protocol {protocol_version}"
            );

            let mut fee: u64 = 0;
            let result = unsafe { platform_wallet_shielded_estimate_fee(handle, 0, 2, &mut fee) };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::Success,
                "estimate must succeed at protocol {protocol_version}"
            );
            assert_eq!(
                fee, expected_transfer_fee,
                "2-action transfer fee quoted through a protocol-{protocol_version} manager"
            );

            for (kind, actions) in [(0, 17), (1, 17), (2, 17), (3, 17), (4, 17), (5, 17), (5, 4)] {
                if actions == 4 && protocol_version != 15 {
                    continue;
                }
                let result = unsafe {
                    platform_wallet_shielded_estimate_fee(handle, kind, actions, &mut fee)
                };
                assert_eq!(
                    result.code,
                    PlatformWalletFFIResultCode::ErrorShieldedSpendTooManyNotes
                );
            }
            let destroy = unsafe { crate::manager::platform_wallet_manager_destroy(handle) };
            assert_eq!(destroy.code, PlatformWalletFFIResultCode::Success);
        }
    }

    #[test]
    fn estimate_fee_rejects_unknown_kind() {
        unsafe {
            let mut fee: u64 = 0;
            // The kind check runs before handle resolution, so a bogus kind
            // fails identically with or without a live manager handle.
            let result = platform_wallet_shielded_estimate_fee(0, 7, 2, &mut fee);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
        }
    }

    #[test]
    fn estimate_fee_rejects_unknown_manager_handle() {
        unsafe {
            let mut fee: u64 = 0;
            let result = platform_wallet_shielded_estimate_fee(0, 0, 2, &mut fee);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                "a versionless fallback here would silently mis-quote — an \
                 unknown handle must be a hard error"
            );
        }
    }

    #[test]
    fn should_limit_the_token_fee_bundle_to_the_wire_size() {
        let estimate = shielded_fee_formula(5).unwrap();
        let pv = dpp::version::PlatformVersion::get(15).unwrap();
        assert!(estimate(3, pv).is_ok());
        let error = estimate(4, pv).unwrap_err();
        assert_eq!(map_spend_result(Err(error), "estimate").code as i32, 78);
        assert!(estimate(4, PlatformVersion::latest()).is_ok());
    }

    #[test]
    fn should_report_a_note_limit_before_dispatch_for_estimates_and_spends() {
        for kind in 0..=5 {
            let error =
                shielded_fee_formula(kind).unwrap()(17, PlatformVersion::latest()).unwrap_err();
            let result = map_spend_result(Err(error), "estimate");
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorShieldedSpendTooManyNotes
            );
        }
    }

    #[test]
    fn should_reject_a_spend_plan_with_null_pointers_or_an_unknown_kind() {
        unsafe {
            let wallet_id = [0u8; 32];
            let mut out = ShieldedSpendPlanFFI::default();
            let plan = |wallet_id: *const u8, kind: u8, amount: u64, sweep: bool, out| {
                platform_wallet_manager_shielded_plan_spend(
                    0, wallet_id, 0, kind, amount, sweep, 1, out,
                )
                .code
            };
            assert_eq!(
                plan(std::ptr::null(), 0, 1, false, &mut out),
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(
                plan(wallet_id.as_ptr(), 0, 1, false, std::ptr::null_mut()),
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            // Kind 3 is the shield from an identity, which spends no notes.
            for kind in [3, 5, 255] {
                assert_eq!(
                    plan(wallet_id.as_ptr(), kind, 1, false, &mut out),
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    "kind {kind}"
                );
            }
            assert_eq!(
                plan(wallet_id.as_ptr(), 0, 1, true, &mut out),
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "a sweep names no amount"
            );
            assert_eq!(
                plan(wallet_id.as_ptr(), 0, 1, false, &mut out),
                PlatformWalletFFIResultCode::ErrorInvalidHandle
            );
            assert_eq!(out, ShieldedSpendPlanFFI::default(), "nothing written");
        }
    }

    #[test]
    fn should_check_withdrawal_plan_inputs_and_clear_stale_results() {
        let wallet = [1; 32];
        let id = wallet.as_ptr();
        let addr = c"destination".as_ptr();
        let call = |id, address, amount, sweep, out| unsafe {
            platform_wallet_manager_shielded_plan_withdrawal(
                0, id, 3, address, amount, sweep, 1, out,
            )
            .code
        };
        assert_eq!(
            call(id, addr, 1, false, null_mut()),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        for (wallet, address, amount, sweep, code) in [
            (
                null(),
                addr,
                1,
                false,
                PlatformWalletFFIResultCode::ErrorNullPointer,
            ),
            (
                id,
                null(),
                1,
                false,
                PlatformWalletFFIResultCode::ErrorNullPointer,
            ),
            (
                id,
                c"\xff".as_ptr(),
                1,
                false,
                PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            ),
            (
                id,
                addr,
                1,
                true,
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
            ),
            (
                id,
                addr,
                0,
                true,
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
            ),
            (
                id,
                addr,
                1,
                false,
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
            ),
        ] {
            let mut out = ShieldedSpendPlanFFI {
                digest: [7; 32],
                fee: 10,
                ..Default::default()
            };
            assert_eq!(call(wallet, address, amount, sweep, &mut out), code);
            assert_eq!(out, ShieldedSpendPlanFFI::default());
        }
    }

    #[test]
    fn should_plan_exact_and_sweep_withdrawals_to_a_core_script_address() {
        let fixture = IdentityShieldFixture::new(0);
        let (wallet, coordinator) =
            resolve_wallet_and_coordinator(fixture.handle, &fixture.wallet_id)
                .unwrap_or_else(|_| panic!("bound wallet"));
        let address = dashcore::Address::p2sh(
            &dashcore::ScriptBuf::from(vec![0x51]),
            dashcore::Network::Testnet,
        )
        .unwrap();
        let address = address.to_string();
        let destination = CString::new(address.as_str()).unwrap();
        let id = SubwalletId::new(fixture.wallet_id, 0);
        let note = ShieldedNote {
            position: 0,
            cmx: [1; 32],
            nullifier: [2; 32],
            block_height: 1,
            is_spent: false,
            value: 1_000_000_000_000,
            note_data: vec![],
        };
        runtime().block_on(async {
            coordinator
                .store()
                .write()
                .await
                .save_note(id, &note)
                .unwrap()
        });
        for (amount, sweep, requested) in [
            (
                100_000_000_000,
                false,
                ShieldedSpendAmount::Exact(100_000_000_000),
            ),
            (0, true, ShieldedSpendAmount::Sweep),
        ] {
            let mut out = ShieldedSpendPlanFFI::default();
            let result = unsafe {
                platform_wallet_manager_shielded_plan_withdrawal(
                    fixture.handle,
                    fixture.wallet_id.as_ptr(),
                    0,
                    destination.as_ptr(),
                    amount,
                    sweep,
                    1,
                    &mut out,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            let planned = runtime()
                .block_on(wallet.shielded_plan_withdrawal(&coordinator, 0, &address, requested, 1))
                .unwrap();
            assert_eq!(out, ShieldedSpendPlanFFI::try_from(&planned).expect("fits"));
            assert_eq!(
                out.amount,
                if sweep { note.value - out.fee } else { amount }
            );
        }
    }

    #[test]
    fn should_zero_a_reused_spend_plan_when_planning_fails() {
        unsafe {
            let wallet_id = [0u8; 32];
            let stale = ShieldedSpendPlanFFI {
                fee: 5,
                note_count: 2,
                digest: [7u8; 32],
                ..Default::default()
            };
            // An unknown kind, then an unknown handle.
            for kind in [5, 0] {
                let mut out = stale;
                let result = platform_wallet_manager_shielded_plan_spend(
                    0,
                    wallet_id.as_ptr(),
                    0,
                    kind,
                    1,
                    false,
                    1,
                    &mut out,
                );
                assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
                assert_eq!(out, ShieldedSpendPlanFFI::default(), "kind {kind}");
            }
            // A null wallet ID.
            let mut out = stale;
            let result = platform_wallet_manager_shielded_plan_spend(
                0,
                std::ptr::null(),
                0,
                0,
                1,
                false,
                1,
                &mut out,
            );
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            assert_eq!(out, ShieldedSpendPlanFFI::default(), "null wallet ID");
        }
    }

    #[test]
    fn should_marshal_a_spend_plan_with_the_fee_kind_numbering_and_its_core_fee_rate() {
        for (kind, byte, rate) in [
            (ShieldedSpendKind::Transfer, 0, 0),
            (ShieldedSpendKind::Unshield, 1, 0),
            (
                ShieldedSpendKind::Withdrawal {
                    core_fee_per_byte: 5,
                },
                2,
                5,
            ),
            (ShieldedSpendKind::IdentityTopUp, 4, 0),
        ] {
            assert_eq!(shielded_spend_kind(byte, 5), Some(kind));
            let plan = ShieldedSpendPlan {
                kind,
                amount: 10,
                recipient_amount: 7,
                fee: 3,
                total_input: 20,
                nullifiers: vec![[1; 32], [2; 32]],
                digest: [9; 32],
            };
            assert_eq!(
                ShieldedSpendPlanFFI::try_from(&plan).expect("fits"),
                ShieldedSpendPlanFFI {
                    kind: byte,
                    core_fee_per_byte: rate,
                    amount: 10,
                    recipient_amount: 7,
                    fee: 3,
                    total_input: 20,
                    total_debited: 13,
                    note_count: 2,
                    digest: [9; 32],
                    nullifiers: {
                        let mut nullifiers = [[0; 32]; SHIELDED_SPEND_PLAN_MAX_NOTES];
                        nullifiers[0] = [1; 32];
                        nullifiers[1] = [2; 32];
                        nullifiers
                    },
                }
            );
        }
    }

    #[test]
    fn should_marshal_every_note_of_a_full_plan() {
        let nullifiers: Vec<[u8; 32]> = (1..=SHIELDED_SPEND_PLAN_MAX_NOTES as u8)
            .map(|byte| [byte; 32])
            .collect();
        let plan = ShieldedSpendPlan {
            kind: ShieldedSpendKind::Transfer,
            amount: 10,
            recipient_amount: 10,
            fee: 3,
            total_input: 20,
            nullifiers: nullifiers.clone(),
            digest: [9; 32],
        };
        let ffi = ShieldedSpendPlanFFI::try_from(&plan).expect("fits");
        assert_eq!(ffi.note_count as usize, SHIELDED_SPEND_PLAN_MAX_NOTES);
        assert_eq!(ffi.nullifiers.to_vec(), nullifiers);
    }

    #[test]
    fn should_refuse_a_plan_with_more_notes_than_the_layout_holds() {
        let plan = ShieldedSpendPlan {
            kind: ShieldedSpendKind::Transfer,
            amount: 10,
            recipient_amount: 10,
            fee: 3,
            total_input: 20,
            nullifiers: vec![[1; 32]; SHIELDED_SPEND_PLAN_MAX_NOTES + 1],
            digest: [9; 32],
        };
        assert_eq!(
            ShieldedSpendPlanFFI::try_from(&plan)
                .expect_err("never shortened")
                .code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }

    /// The layout holds every selection a transition can carry, in every protocol version.
    #[test]
    fn should_hold_the_action_cap_of_every_protocol_version() {
        for version in dpp::version::PLATFORM_VERSIONS {
            assert!(
                usize::from(version.system_limits.max_shielded_transition_actions)
                    <= SHIELDED_SPEND_PLAN_MAX_NOTES,
                "protocol version {}",
                version.protocol_version
            );
        }
    }

    #[test]
    fn should_reject_a_plan_spend_without_its_digest() {
        unsafe {
            let wallet_id = [0u8; 32];
            let bytes = [0u8; 43];
            let text = c"x";
            let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
            let codes = [
                platform_wallet_manager_shielded_transfer_with_plan(
                    0,
                    wallet_id.as_ptr(),
                    resolver,
                    0,
                    bytes.as_ptr(),
                    1,
                    std::ptr::null(),
                    std::ptr::null(),
                )
                .code,
                platform_wallet_manager_shielded_unshield_with_plan(
                    0,
                    wallet_id.as_ptr(),
                    resolver,
                    0,
                    text.as_ptr(),
                    1,
                    std::ptr::null(),
                )
                .code,
                platform_wallet_manager_shielded_withdraw_with_plan(
                    0,
                    wallet_id.as_ptr(),
                    resolver,
                    0,
                    text.as_ptr(),
                    1,
                    1,
                    std::ptr::null(),
                )
                .code,
                platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan(
                    0,
                    wallet_id.as_ptr(),
                    resolver,
                    0,
                    bytes.as_ptr(),
                    1,
                    std::ptr::null(),
                )
                .code,
            ];
            assert_eq!(codes, [PlatformWalletFFIResultCode::ErrorNullPointer; 4]);
        }
    }

    #[test]
    fn should_keep_a_changed_plan_at_its_own_code() {
        use platform_wallet::ShieldedFreshSelection;
        let changed = || PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: Some(ShieldedFreshSelection {
                fee: 225_000_000,
                note_count: 5,
            }),
        };
        let result = map_spend_result(Err(changed()), "shielded transfer");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedPlanChanged
        );
        assert_eq!(result.code as i32, 77);
        assert!(message_of(&result).contains("plan the spend again"));
        assert_eq!(
            PlatformWalletFFIResult::from(changed()).code,
            PlatformWalletFFIResultCode::ErrorShieldedPlanChanged
        );
    }

    /// A spend that needs more notes than one transition spends keeps its own code through
    /// the spend contract, the planning export and the blanket conversion alike.
    #[test]
    fn should_keep_a_spend_of_too_many_notes_at_its_own_code() {
        let too_many = || PlatformWalletError::ShieldedSpendTooManyNotes {
            needed: 17,
            max: 16,
        };
        let result = map_spend_result(Err(too_many()), "shielded spend plan");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendTooManyNotes
        );
        assert_eq!(result.code as i32, 78);
        assert!(message_of(&result).contains("needs 17 notes"));
        assert_eq!(PlatformWalletFFIResult::from(too_many()).code as i32, 78);
    }

    /// A withdrawal amount outside the protocol bounds keeps its own code through the spend
    /// contract, the planning export and the blanket conversion alike.
    #[test]
    fn should_keep_a_withdrawal_amount_out_of_range_at_its_own_code() {
        let out_of_range = || PlatformWalletError::ShieldedWithdrawalAmountOutOfRange {
            amount: 1,
            min: 1_000_000,
            max: 50_000_000_000_000,
        };
        let result = map_spend_result(Err(out_of_range()), "shielded spend plan");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedWithdrawalAmountOutOfRange
        );
        assert_eq!(result.code as i32, 79);
        assert!(message_of(&result).contains("outside the allowed range"));
        assert_eq!(
            PlatformWalletFFIResult::from(out_of_range()).code as i32,
            79
        );
    }

    /// A network on a protocol version this SDK has no tables for keeps its own code through
    /// the spend contract, the planning export and the blanket conversion alike, so a host can
    /// ask for an app update instead of showing a build failure.
    #[test]
    fn should_keep_an_unsupported_network_protocol_version_at_its_own_code() {
        let unsupported = || PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: 99,
            latest_supported: 15,
        };
        for operation in ["shielded spend plan", "shielded unshield"] {
            let result = map_spend_result(Err(unsupported()), operation);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorNetworkProtocolVersionUnsupported
            );
            assert_eq!(result.code as i32, 81);
            assert!(message_of(&result).contains("protocol version 99"));
        }
        assert_eq!(PlatformWalletFFIResult::from(unsupported()).code as i32, 81);
        for (error, delivery) in [
            (unsupported(), PlatformWalletFFIPaymentDelivery::NotSent),
            (
                PlatformWalletError::PaymentAlreadyDispatched {
                    held_lock: None,
                    source: Box::new(unsupported()),
                },
                PlatformWalletFFIPaymentDelivery::MaybeSent,
            ),
        ] {
            let result = map_asset_lock_funding_result(Err(error), "shielded fund-from-asset-lock");
            assert_eq!(result.code as i32, 81);
            assert_eq!(result.payment_delivery, delivery);
        }
    }

    /// A panic while planning is caught and reported as a failed read: planning reserves and
    /// sends nothing, so it is not the spend's do-not-retry contract.
    #[test]
    fn should_report_a_panic_while_planning_as_a_failed_read() {
        let result = catch_plan_panic("shielded spend plan", || {
            panic!("tokio worker panicked");
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = message_of(&result);
        assert!(
            message.contains("shielded spend plan panicked")
                && message.contains("nothing was reserved or sent"),
            "{message}"
        );
        assert_eq!(
            catch_plan_panic("test", PlatformWalletFFIResult::ok).code,
            PlatformWalletFFIResultCode::Success
        );
    }

    #[test]
    fn shield_preflight_rejects_null_abi_pointers() {
        unsafe {
            let mut out = ShieldedShieldPreflightFFI::default();
            let missing_wallet_id =
                platform_wallet_manager_shielded_shield_preflight(0, std::ptr::null(), 0, &mut out);
            assert_eq!(
                missing_wallet_id.code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );

            let wallet_id = [0u8; 32];
            let missing_out = platform_wallet_manager_shielded_shield_preflight(
                0,
                wallet_id.as_ptr(),
                0,
                std::ptr::null_mut(),
            );
            assert_eq!(
                missing_out.code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
        }
    }

    /// Read the Rust-owned message out of an FFI result for assertions.
    fn message_of(result: &PlatformWalletFFIResult) -> String {
        assert!(
            !result.message.is_null(),
            "error result must carry a message"
        );
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }

    /// A non-panicking body passes its result straight through — the guard must be invisible on
    /// the happy path.
    #[test]
    fn catch_spend_panic_passes_results_through() {
        let ok = catch_spend_panic("test", PlatformWalletFFIResult::ok);
        assert_eq!(ok.code, PlatformWalletFFIResultCode::Success);

        let err = catch_spend_panic("test", || {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "bad input",
            )
        });
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert_eq!(message_of(&err), "bad input");
    }

    /// A panic inside a shielded-spend export must NOT unwind into the `extern "C"` frame (that
    /// aborts the process). It becomes `ErrorShieldedSpendUnconfirmed` — the conservative
    /// "may have been broadcast, do NOT retry" contract, because a panic can strike after the
    /// transition is submitted.
    ///
    /// The panic hook is deliberately left alone: it is process-global, `cargo test` runs tests
    /// concurrently, and `take_hook` + restore from two tests can interleave so that one restores
    /// the other's temporary hook last — suppressing panic diagnostics for the rest of the
    /// process, including unrelated concurrent panics. The libtest harness already captures this
    /// test's output, so the deliberate panic's backtrace does not reach the console anyway.
    #[test]
    fn catch_spend_panic_maps_a_panic_to_the_unconfirmed_contract() {
        let result = catch_spend_panic("shielded shield to recipient", || {
            panic!("tokio worker panicked");
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
            "a panic must map to the ambiguous, do-not-retry code"
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent,
            "a panic may come after the payment left, so it must not read as unclassified"
        );
        assert!(!result.retryable, "a panic must not invite a retry");
        assert_eq!(result.held_asset_lock.vout, 0);
        assert_eq!(result.held_asset_lock.txid, [0; 32]);
        let message = message_of(&result);
        assert!(
            message.contains("shielded shield to recipient panicked")
                && message.contains("tokio worker panicked"),
            "the panic payload must survive into the FFI message: {message}"
        );
        assert!(
            message.contains("do NOT retry"),
            "the message must carry the do-not-retry guidance: {message}"
        );
        assert!(
            !message.contains("next") && message.contains("does not prove it failed"),
            "the message must not promise that one sync settles the outcome: {message}"
        );
    }

    /// Neither unconfirmed shielded error promises that one sync settles it.
    #[test]
    fn unconfirmed_shielded_errors_promise_no_sync_verdict() {
        let unconfirmed = [
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "shield",
                reason: "timeout".to_string(),
                refusal: None,
            },
            PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id: Identifier::from([1; 32]),
                reason: "timeout".to_string(),
                refusal: None,
            },
        ];
        for error in unconfirmed {
            let message = error.to_string();
            assert!(message.contains("do not re-submit"), "{message}");
            assert!(!message.contains("next sync"), "{message}");
        }
    }

    /// A panic inside the CoinJoin-drain funding export must NOT unwind into the `extern "C"`
    /// frame (that aborts the Android process before the JNI layer's own guard can translate it
    /// into a Java exception). It becomes `ErrorTransactionBroadcastUnconfirmed` — the
    /// conservative "may already be on the wire, do NOT retry" contract — because a panic can
    /// strike after the whole-account lock was broadcast. Same panic-hook note as the spend
    /// sibling above.
    #[test]
    fn catch_funding_panic_maps_a_panic_to_the_broadcast_unconfirmed_contract() {
        let result = catch_funding_panic("shielded CoinJoin-drain fund-from-asset-lock", || {
            panic!("tokio worker panicked");
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            "a funding panic must map to the ambiguous, do-not-retry code"
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent,
            "a panic may come after the payment left, so it must not read as unclassified"
        );
        assert!(!result.retryable, "a panic must not invite a retry");
        assert_eq!(result.held_asset_lock.vout, 0);
        assert_eq!(result.held_asset_lock.txid, [0; 32]);
        let message = message_of(&result);
        assert!(
            message.contains("shielded CoinJoin-drain fund-from-asset-lock panicked")
                && message.contains("tokio worker panicked"),
            "the panic payload must survive into the FFI message: {message}"
        );
        assert!(
            message.contains("do NOT retry"),
            "the message must carry the do-not-retry guidance: {message}"
        );
    }

    /// An identity shield the wallet refuses on the identity's proved balance
    /// keeps its typed code and figures across the boundary.
    #[test]
    fn shield_from_identity_insufficient_balance_maps_to_code_39() {
        let identity_id = dpp::prelude::Identifier::from([7; 32]);
        let result = map_spend_result(
            Err(PlatformWalletError::InsufficientIdentityCredits {
                identity_id,
                required: 200,
                available: 100,
            }),
            "shielded deposit from identity",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits
        );
        assert_eq!(result.code as i32, 39);
        let detail: serde_json::Value = serde_json::from_str(&message_of(&result)).unwrap();
        assert_eq!(detail["required"], 200);
        assert_eq!(detail["available"], 100);
    }

    #[test]
    fn shield_from_identity_balance_unavailable_maps_to_code_58() {
        let result = map_spend_result(
            Err(PlatformWalletError::IdentityBalanceUnavailable(
                [7; 32].into(),
            )),
            "shielded deposit from identity",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityBalanceUnavailable
        );
    }

    /// A payment the only node it was sent to refused stays unconfirmed, and its result carries
    /// the refusal's consensus code for the host to show, marked as Platform's refusal.
    #[test]
    fn should_carry_a_node_s_refusal_beside_the_unconfirmed_code() {
        let refusal = || {
            ConsensusError::from(TokenDirectPurchaseUserPriceTooLow::new(
                Identifier::from([3; 32]),
                5_000_000,
                10_000_000,
            ))
        };
        let spend = map_spend_result(
            Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "token purchase to pool from identity",
                reason: "the node refused it".to_string(),
                refusal: Some(Box::new(refusal())),
            }),
            "shielded token purchase",
        );
        assert_eq!(
            spend.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        let (create, identity_id) =
            map_identity_create_result(Err(PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id: Identifier::from([4; 32]),
                reason: "the node refused it".to_string(),
                refusal: Some(Box::new(refusal())),
            }));
        assert_eq!(
            create.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed
        );
        assert_eq!(identity_id, Some([4; 32]));
        for result in [spend, create] {
            assert_eq!(result.consensus_code, 40719);
            assert_eq!(
                result.consensus_kind,
                PlatformWalletFFIConsensusErrorKind::State
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(!result.retryable);
            // The class is stamped before the refusal here; the marker still follows the
            // verdict.
            assert!(result.platform_refusal);
        }
    }

    /// `map_spend_result` pins the retry-relevant code split the three spend
    /// entry points depend on:
    /// - `ShieldedSpendUnconfirmed` → `ErrorShieldedSpendUnconfirmed` (host
    ///   must NOT retry — the notes stay reserved; a retry could select other
    ///   unreserved notes and double-send),
    /// - `ShieldedBroadcastFailed` → `ErrorShieldedBroadcastFailed`
    ///   (definitive failure; reservations released; safe to retry),
    /// - any other variant → the generic `ErrorWalletOperation`.
    ///
    /// The typed `Display` rendering must survive into the result message in
    /// every error arm so callers keep diagnostics across the boundary.
    #[test]
    fn map_spend_result_pins_retry_relevant_codes() {
        let unconfirmed: Result<(), PlatformWalletError> =
            Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "unshield",
                reason: "transient proof fetch failed".to_string(),
                refusal: None,
            });
        let result = map_spend_result(unconfirmed, "shielded unshield");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        assert!(
            message_of(&result).contains("transient proof fetch failed"),
            "unconfirmed message must carry the wallet Display payload"
        );

        let failed: Result<(), PlatformWalletError> = Err(
            PlatformWalletError::ShieldedBroadcastFailed("relay rejected".to_string()),
        );
        let result = map_spend_result(failed, "shielded transfer");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed
        );
        assert!(
            message_of(&result).contains("relay rejected"),
            "broadcast-failed message must carry the wallet Display payload"
        );

        // No Platform-recorded anchor yet → its own retryable code, distinct
        // from the "was broadcast, do NOT retry" unconfirmed code above.
        let no_anchor: Result<(), PlatformWalletError> = Err(
            PlatformWalletError::ShieldedNoRecordedAnchor("mid-block".to_string()),
        );
        let result = map_spend_result(no_anchor, "shielded withdraw");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedNoRecordedAnchor
        );
        assert!(
            message_of(&result).contains("try again shortly"),
            "no-recorded-anchor message must be the retryable guidance"
        );

        // No identity balance on Platform yet (the identity shield's
        // precheck): its own retryable code, not the generic failure.
        let no_balance: Result<(), PlatformWalletError> = Err(
            PlatformWalletError::IdentityBalanceUnavailable([7; 32].into()),
        );
        assert_eq!(
            map_spend_result(no_balance, "shielded deposit from identity").code,
            PlatformWalletFFIResultCode::ErrorIdentityBalanceUnavailable
        );

        let other: Result<(), PlatformWalletError> =
            Err(PlatformWalletError::ShieldedNoUnspentNotes);
        let result = map_spend_result(other, "shielded withdraw");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );

        assert_eq!(
            map_spend_result(Ok(()), "shielded transfer").code,
            PlatformWalletFFIResultCode::Success
        );
    }

    /// A note no checkpoint covers yet is refused before the proof and the
    /// broadcast, so every note spend reports it by its own retryable code
    /// (88) with the wallet's own diagnostic and no code 19 prefix, never as
    /// the generic failure (6) a host
    /// must read as possibly sent: every operation the spend contract maps,
    /// the identity create from the pool included (it delegates here). A
    /// store that cannot produce the path keeps the generic code.
    #[test]
    fn should_report_an_unavailable_merkle_witness_as_code_88_on_every_spend() {
        for operation in [
            "shielded transfer",
            "shielded unshield",
            "shielded withdraw",
            "shielded identity top up from pool",
            "shielded identity-create-from-pool",
            "private contact request",
            "private contact request accept",
            "contact request accept",
        ] {
            let result = map_spend_result(
                Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(
                    "no checkpoint covers the note at position 7395 yet".to_string(),
                )),
                operation,
            );
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable,
                "{operation}"
            );
            assert_eq!(result.code as u32, 88);
            let message = message_of(&result);
            assert!(!message.contains("try again shortly"), "{message}");
            assert!(message.contains("position 7395"), "{message}");

            let store_failure = map_spend_result(
                Err(PlatformWalletError::ShieldedStoreError(
                    "witness for the note at position 7395: sqlite error".to_string(),
                )),
                operation,
            );
            assert_eq!(
                store_failure.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                "{operation}"
            );
        }
    }

    /// The identity create from the pool, through the result handling its
    /// export uses: a witness refusal returns 88 and hands back no id to
    /// write, so the host's buffer stays as the host set it, while an
    /// unconfirmed broadcast (17) still hands back the derived id, which Swift
    /// and JNI read to hold the slot.
    #[test]
    fn should_keep_the_id_buffer_on_a_witness_refusal_and_write_it_on_code_17() {
        let (refused, written) =
            map_identity_create_result(Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(
                "no checkpoint covers the note at position 7395 yet".to_string(),
            )));
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable
        );
        let message = message_of(&refused);
        assert!(!message.contains("try again shortly"), "{message}");
        assert!(message.contains("position 7395"), "{message}");
        assert_eq!(written, None, "a refusal must not write the id");

        let derived = dpp::prelude::Identifier::from([0x17; 32]);
        let (unconfirmed, written) =
            map_identity_create_result(Err(PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id: derived,
                reason: "no execution result".to_string(),
                refusal: None,
            }));
        assert_eq!(
            unconfirmed.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed
        );
        assert_eq!(
            written,
            Some(derived.to_buffer()),
            "code 17 must write the derived id"
        );
    }

    /// Arguments for `platform_wallet_manager_shielded_shield_from_identity_to_recipient` that
    /// are valid except for the one a test nulls out. The signer is a dangling, never-read pointer:
    /// every path under test returns before it is dereferenced.
    struct ToRecipientArgs {
        wallet_id: [u8; 32],
        identity_id: [u8; 32],
        recipient: [u8; 43],
        signer: *const SignerHandle,
    }

    impl ToRecipientArgs {
        fn new() -> Self {
            Self {
                wallet_id: [1; 32],
                identity_id: [2; 32],
                recipient: [3; 43],
                signer: std::ptr::NonNull::<SignerHandle>::dangling().as_ptr(),
            }
        }

        /// Call the export with `NULL_HANDLE`, nulling the pointer argument named by `null`.
        fn call(&self, null: &str, out: *mut u64) -> PlatformWalletFFIResult {
            self.call_with_memo(null, std::ptr::null(), out)
        }

        /// As [`Self::call`], with an explicit `memo_text`.
        fn call_with_memo(
            &self,
            null: &str,
            memo_text: *const c_char,
            out: *mut u64,
        ) -> PlatformWalletFFIResult {
            let pick = |name: &str, p: *const u8| {
                if null == name {
                    std::ptr::null()
                } else {
                    p
                }
            };
            unsafe {
                platform_wallet_manager_shielded_shield_from_identity_to_recipient(
                    NULL_HANDLE,
                    pick("wallet_id", self.wallet_id.as_ptr()),
                    0,
                    pick("identity_id", self.identity_id.as_ptr()),
                    pick("recipient", self.recipient.as_ptr()),
                    1,
                    memo_text,
                    if null == "signer" {
                        std::ptr::null()
                    } else {
                        self.signer
                    },
                    out,
                )
            }
        }
    }

    #[test]
    fn shield_from_identity_to_recipient_rejects_each_null_pointer() {
        let args = ToRecipientArgs::new();
        for name in ["wallet_id", "identity_id", "recipient", "signer"] {
            let result = args.call(name, std::ptr::null_mut());
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "a null {name} pointer must be rejected before the handle is resolved"
            );
        }
    }

    /// The memo is decoded before the handle is resolved: with an unknown handle, a memo over 32
    /// UTF-8 bytes is refused with the siblings' `ErrorInvalidParameter`.
    #[test]
    fn shield_from_identity_to_recipient_refuses_a_memo_over_32_bytes() {
        let args = ToRecipientArgs::new();
        let memo = CString::new("a".repeat(MEMO_PAYLOAD_SIZE + 1)).unwrap();
        let mut out: u64 = 0xDEAD_BEEF;
        let result = args.call_with_memo("", memo.as_ptr(), &mut out);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(
            out, 0xDEAD_BEEF,
            "out_new_balance must not be written on error"
        );
    }

    /// A NULL, empty or valid (including exactly 32 bytes) memo passes the decode and reaches the
    /// handle lookup, which is where an unknown handle is reported.
    #[test]
    fn shield_from_identity_to_recipient_accepts_no_memo_empty_and_valid_memos() {
        let args = ToRecipientArgs::new();
        let empty = CString::new("").unwrap();
        let hi = CString::new("hi").unwrap();
        let max = CString::new("a".repeat(MEMO_PAYLOAD_SIZE)).unwrap();
        for memo in [std::ptr::null(), empty.as_ptr(), hi.as_ptr(), max.as_ptr()] {
            let result = args.call_with_memo("", memo, std::ptr::null_mut());
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        }
    }

    /// A memo that is not UTF-8 is `ErrorUtf8Conversion`, as in the siblings.
    #[test]
    fn shield_from_identity_to_recipient_refuses_a_memo_that_is_not_utf8() {
        let args = ToRecipientArgs::new();
        let memo = CString::new(vec![0xFF, 0xFE]).unwrap();
        let result = args.call_with_memo("", memo.as_ptr(), std::ptr::null_mut());
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorUtf8Conversion
        );
    }

    /// The pointer checks keep their place ahead of the memo decode.
    #[test]
    fn shield_from_identity_to_recipient_checks_pointers_before_the_memo() {
        let args = ToRecipientArgs::new();
        let memo = CString::new("a".repeat(MEMO_PAYLOAD_SIZE + 1)).unwrap();
        let result = args.call_with_memo("signer", memo.as_ptr(), std::ptr::null_mut());
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// With every pointer valid and an unknown handle the export reports `ErrorInvalidHandle`
    /// (a code that means nothing was broadcast), and `out_new_balance` is left untouched.
    #[test]
    fn shield_from_identity_to_recipient_leaves_out_balance_untouched_on_error() {
        let args = ToRecipientArgs::new();
        let mut out: u64 = 0xDEAD_BEEF;
        let result = args.call("", &mut out);
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(
            out, 0xDEAD_BEEF,
            "out_new_balance must not be written on error"
        );

        let mut out: u64 = 0xDEAD_BEEF;
        let result = args.call("recipient", &mut out);
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(
            out, 0xDEAD_BEEF,
            "out_new_balance must not be written on error"
        );

        // A null out_new_balance is allowed: it is not a null-pointer error.
        let result = args.call("", std::ptr::null_mut());
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    /// The contract's error map for this export: 18 unconfirmed, 55 earlier debit pending, 31
    /// signing key unavailable, 6 build failed before broadcast (own or invalid recipient).
    #[test]
    fn shield_from_identity_to_recipient_error_map_pins_18_31_55_6() {
        let op = "shielded deposit from identity to recipient";
        let cases: [(PlatformWalletError, PlatformWalletFFIResultCode, i32); 4] = [
            (
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "deposit from identity",
                    reason: "balance proof not confirmed".to_string(),
                    refusal: None,
                },
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                18,
            ),
            (
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(
                    format!("{DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX}transfer key missing"),
                ))),
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable,
                31,
            ),
            (
                PlatformWalletError::ShieldedIdentityDebitPending {
                    identity_id: [7; 32],
                },
                PlatformWalletFFIResultCode::ErrorShieldedIdentityDebitPending,
                55,
            ),
            (
                PlatformWalletError::ShieldedBuildError(
                    "recipient belongs to this shielded account".to_string(),
                ),
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                6,
            ),
        ];
        for (error, code, number) in cases {
            let result = map_spend_result(Err(error), op);
            assert_eq!(result.code, code);
            assert_eq!(result.code as i32, number);
        }
    }

    /// A balance that cannot cover the amount and fee is refused before anything is armed or
    /// broadcast; the host reads it as 39 with the figures in the stable JSON detail, not as 6.
    #[test]
    fn shield_from_identity_to_recipient_insufficient_balance_maps_to_code_39() {
        let identity_id = dpp::prelude::Identifier::from([7; 32]);
        let result = map_spend_result(
            Err(PlatformWalletError::InsufficientIdentityCredits {
                identity_id,
                required: 200,
                available: 100,
            }),
            "shielded deposit from identity to recipient",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits
        );
        assert_eq!(result.code as i32, 39);
        let detail: serde_json::Value = serde_json::from_str(&message_of(&result)).unwrap();
        assert_eq!(detail["required"], 200);
        assert_eq!(detail["available"], 100);
    }

    /// The recipient and signer are real; the wallet, its bound shielded account and the managed
    /// identity are real too. Only the network is a mock: its answer for the identity's proved
    /// balance is `proved_balance`, and it has no answer for anything else (the nonce fetch that
    /// follows a passed balance check, so a call that reaches it stops there).
    struct IdentityShieldFixture {
        handle: Handle,
        wallet_id: [u8; 32],
        identity_id: [u8; 32],
        store_path: std::path::PathBuf,
        signer: *mut SignerHandle,
    }

    impl IdentityShieldFixture {
        const SEED: [u8; 64] = [42; 64];

        fn new(proved_balance: u64) -> Self {
            use dash_sdk::query_types::IdentityBalance;
            use dpp::identity::v0::IdentityV0;
            use dpp::prelude::Identifier;

            unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
                0
            }
            unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
                0
            }
            unsafe extern "C" fn sign(
                _: *const c_void,
                _: *const u8,
                _: usize,
                _: u8,
                _: *const u8,
                _: usize,
                _: *mut c_void,
                _: rs_sdk_ffi::SignCompletionCallback,
            ) {
                unreachable!("a refused identity shield signs nothing")
            }
            unsafe extern "C" fn can_sign(_: *const c_void, _: *const u8, _: usize, _: u8) -> bool {
                false
            }

            let identity_id = Identifier::from([0x71; 32]);
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(dashcore::Network::Testnet)
                .build()
                .expect("mock sdk");
            runtime().block_on(async {
                sdk.mock()
                    .expect_fetch::<IdentityBalance, Identifier>(identity_id, Some(proved_balance))
                    .await
                    .expect("balance expectation");
            });
            let manager = crate::test_fixtures::mock_manager_over(
                sdk,
                crate::persistence::FFIPersister::new_with_persistence_capabilities(
                    PersistenceCallbacks {
                        on_changeset_begin_fn: Some(begin),
                        on_changeset_end_fn: Some(end),
                        on_persist_shielded_viewing_keys_fn: Some(
                            crate::test_fixtures::noop_persist_viewing_keys,
                        ),
                        on_load_shielded_viewing_keys_fn: Some(
                            crate::test_fixtures::noop_load_viewing_keys,
                        ),
                        on_load_shielded_viewing_keys_free_fn: Some(
                            crate::test_fixtures::noop_free_viewing_keys,
                        ),
                        ..Default::default()
                    },
                    platform_wallet::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS.union(
                        platform_wallet::changeset::PersistenceCapabilities::SHIELDED_VIEWING_KEYS,
                    ),
                ),
            );
            let store_path = std::env::temp_dir().join(format!(
                "ffi-identity-shield-{}-{}.sqlite",
                std::process::id(),
                next_handle()
            ));
            let wallet_id = runtime().block_on(async {
                let wallet = manager
                    .create_wallet_from_seed_bytes(
                        dashcore::Network::Testnet,
                        &Self::SEED,
                        WalletAccountCreationOptions::Default,
                        Some(0),
                    )
                    .await
                    .expect("create wallet");
                manager
                    .configure_shielded(&store_path)
                    .await
                    .expect("configure shielded");
                let coordinator = manager.shielded_coordinator().await.expect("coordinator");
                wallet
                    .bind_shielded(&Self::SEED, &[0], &coordinator)
                    .await
                    .expect("bind shielded");
                wallet
                    .wallet_manager()
                    .write()
                    .await
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("wallet info")
                    .identity_manager
                    .add_identity(
                        dpp::identity::Identity::V0(IdentityV0 {
                            id: identity_id,
                            public_keys: Default::default(),
                            balance: u64::MAX / 2,
                            revision: 0,
                        }),
                        0,
                        wallet.wallet_id(),
                        wallet.persister(),
                    )
                    .expect("manage the identity");
                wallet.wallet_id()
            });
            let signer = unsafe {
                rs_sdk_ffi::dash_sdk_signer_create_with_ctx(
                    std::ptr::null_mut(),
                    sign,
                    can_sign,
                    None,
                )
            };
            Self {
                handle: PLATFORM_WALLET_MANAGER_STORAGE.insert(manager),
                wallet_id,
                identity_id: identity_id.to_buffer(),
                store_path,
                signer,
            }
        }

        fn own_address(&self) -> [u8; 43] {
            let mut out = [0u8; 43];
            let mut present = false;
            let result = unsafe {
                crate::platform_wallet_manager_shielded_default_address(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    out.as_mut_ptr(),
                    &mut present,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(present);
            out
        }

        fn third_party_address() -> [u8; 43] {
            platform_wallet::wallet::shielded::OrchardKeySet::from_seed(
                &[0x24; 32],
                dashcore::Network::Testnet,
                0,
            )
            .expect("keys")
            .default_address
            .to_raw_address_bytes()
        }

        fn shield(
            &self,
            recipient: &[u8; 43],
            memo: *const c_char,
            out: *mut u64,
        ) -> PlatformWalletFFIResult {
            unsafe {
                platform_wallet_manager_shielded_shield_from_identity_to_recipient(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    self.identity_id.as_ptr(),
                    recipient.as_ptr(),
                    1_000_000,
                    memo,
                    self.signer,
                    out,
                )
            }
        }

        /// Nothing was armed and no activity row was recorded for the account.
        fn assert_nothing_armed_or_recorded(&self) {
            let id = SubwalletId::new(self.wallet_id, 0);
            let (redrives, activity) = PLATFORM_WALLET_MANAGER_STORAGE
                .with_item(self.handle, |manager| {
                    runtime().block_on(async {
                        let coordinator =
                            manager.shielded_coordinator().await.expect("coordinator");
                        let store = coordinator.store().read().await;
                        (
                            store.pending_redrives(id).expect("redrives"),
                            store.get_activity_ids(id).expect("activity"),
                        )
                    })
                })
                .expect("live manager");
            assert!(redrives.is_empty(), "no redrive guard");
            assert!(activity.is_empty(), "no activity row");
        }
    }

    impl Drop for IdentityShieldFixture {
        fn drop(&mut self) {
            unsafe {
                rs_sdk_ffi::dash_sdk_signer_destroy(self.signer);
                let _ = platform_wallet_manager_destroy(self.handle);
            }
            let _ = std::fs::remove_file(&self.store_path);
        }
    }

    const UNTOUCHED: u64 = 0xDEAD_BEEF;

    /// The account's own address is not a third-party recipient: build failure before broadcast,
    /// code 6, nothing armed or recorded, `out_new_balance` untouched.
    #[test]
    fn identity_recipient_shield_export_refuses_the_accounts_own_address_with_6() {
        let fixture = IdentityShieldFixture::new(u64::MAX / 2);
        let mut out = UNTOUCHED;
        let result = fixture.shield(&fixture.own_address(), std::ptr::null(), &mut out);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(result.code as i32, 6);
        assert!(message_of(&result).contains("belongs to this shielded account"));
        assert_eq!(out, UNTOUCHED);
        fixture.assert_nothing_armed_or_recorded();
    }

    /// A proved balance below the amount plus the fee floor is refused as code 39 with the
    /// figures in the JSON detail; nothing is armed or recorded and `out_new_balance` is
    /// untouched. The mock has no nonce answer, so the refusal is the balance check's.
    #[test]
    fn identity_recipient_shield_export_refuses_an_unfunded_identity_with_39() {
        let fixture = IdentityShieldFixture::new(999_999);
        let mut out = UNTOUCHED;
        let result = fixture.shield(
            &IdentityShieldFixture::third_party_address(),
            std::ptr::null(),
            &mut out,
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits
        );
        assert_eq!(result.code as i32, 39);
        let detail: serde_json::Value = serde_json::from_str(&message_of(&result)).unwrap();
        assert_eq!(detail["available"], 999_999);
        assert!(detail["required"].as_u64().unwrap() > 1_000_000, "{detail}");
        assert_eq!(out, UNTOUCHED);
        fixture.assert_nothing_armed_or_recorded();
    }

    /// A balance that covers the amount and fee passes the check and reaches the identity nonce
    /// fetch, where the mock (no network) stops the call. This is where the export path stops
    /// without a network mock for the nonce, proof and broadcast.
    #[test]
    fn identity_recipient_shield_export_passes_the_balance_check_and_stops_at_the_nonce_fetch() {
        let fixture = IdentityShieldFixture::new(u64::MAX / 2);
        let mut out = UNTOUCHED;
        let result = fixture.shield(
            &IdentityShieldFixture::third_party_address(),
            std::ptr::null(),
            &mut out,
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(message_of(&result).contains("fetch identity nonce"));
        assert_eq!(out, UNTOUCHED);
        fixture.assert_nothing_armed_or_recorded();
    }

    /// A memo over 32 bytes is `ErrorInvalidParameter` and invalid UTF-8 is
    /// `ErrorUtf8Conversion`, both before the wallet is touched, with a real wallet behind the
    /// handle: nothing armed or recorded, `out_new_balance` untouched.
    #[test]
    fn identity_recipient_shield_export_refuses_a_bad_memo_with_a_real_wallet() {
        let fixture = IdentityShieldFixture::new(u64::MAX / 2);
        let recipient = IdentityShieldFixture::third_party_address();

        let too_long = CString::new("a".repeat(MEMO_PAYLOAD_SIZE + 1)).unwrap();
        let mut out = UNTOUCHED;
        let result = fixture.shield(&recipient, too_long.as_ptr(), &mut out);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(out, UNTOUCHED);

        let not_utf8 = CString::new(vec![0xFF, 0xFE]).unwrap();
        let mut out = UNTOUCHED;
        let result = fixture.shield(&recipient, not_utf8.as_ptr(), &mut out);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorUtf8Conversion
        );
        assert_eq!(out, UNTOUCHED);
        fixture.assert_nothing_armed_or_recorded();
    }

    /// A panic inside each of these exports comes back as code 18, `MaybeSent`
    /// and not retryable, instead of crossing the C ABI. A call from a runtime
    /// thread, which would panic, is refused first and unclassified. Neither
    /// writes an output.
    #[test]
    fn should_catch_a_panic_and_refuse_a_runtime_thread_in_every_shield_and_identity_create_export()
    {
        use crate::runtime::PANIC_ON_NEXT_USE;

        let fixture = IdentityShieldFixture::new(u64::MAX / 2);
        let pubkey = [0x11u8; 20];
        let key = IdentityPubkeyFFI {
            key_id: 0,
            key_type: 2,
            purpose: 0,
            security_level: 0,
            pubkey_bytes: pubkey.as_ptr(),
            pubkey_len: pubkey.len(),
            read_only: false,
            contract_bounds_kind: 0,
            contract_bounds_id: std::ptr::null(),
            contract_bounds_document_type: std::ptr::null(),
            has_total_budget: false,
            total_budget: 0,
            has_expires_at: false,
            expires_at: 0,
        };
        let fallback = [0u8; 21];
        let typed_fallback = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut balance = 7u64;
        let mut identity_id = [9u8; 32];
        let mut call = |export: usize| unsafe {
            match export {
                0 => platform_wallet_manager_shielded_shield(
                    fixture.handle,
                    fixture.wallet_id.as_ptr(),
                    0,
                    0,
                    1,
                    fixture.signer,
                ),
                1 => platform_wallet_manager_shielded_shield_from_identity(
                    fixture.handle,
                    fixture.wallet_id.as_ptr(),
                    0,
                    fixture.identity_id.as_ptr(),
                    1,
                    fixture.signer,
                    &mut balance,
                ),
                2 => platform_wallet_manager_shielded_identity_create_from_pool(
                    fixture.handle,
                    fixture.wallet_id.as_ptr(),
                    resolver,
                    0,
                    0,
                    &key,
                    1,
                    1,
                    fallback.as_ptr(),
                    fixture.signer,
                    &mut identity_id,
                ),
                _ => platform_wallet_manager_shielded_identity_create_from_pool_typed(
                    fixture.handle,
                    fixture.wallet_id.as_ptr(),
                    resolver,
                    0,
                    0,
                    &key,
                    1,
                    1,
                    typed_fallback.as_ptr(),
                    typed_fallback.len(),
                    fixture.signer,
                    &mut identity_id,
                ),
            }
        };
        let results = [0, 1, 2, 3].map(|export| {
            PANIC_ON_NEXT_USE.with(|panic| panic.set(true));
            call(export)
        });
        let refused = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async { [0, 1, 2, 3].map(&mut call) });
        for result in &refused {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::Unknown
            );
            assert!(message_of(result).contains("outside any Tokio runtime"));
        }
        for (result, operation) in results.iter().zip([
            "shielded shield",
            "shielded deposit from identity",
            IDENTITY_CREATE_FROM_POOL_OPERATION,
            IDENTITY_CREATE_FROM_POOL_OPERATION,
        ]) {
            let message = message_of(result);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                "{message}"
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(!result.retryable);
            assert!(
                message.starts_with(&format!("{operation} panicked")),
                "{message}"
            );
        }
        assert_eq!(balance, 7);
        assert_eq!(identity_id, [9; 32]);
    }

    /// A panic in the new export's body must become code 18 (never abort the host), under the
    /// export's own operation label.
    #[test]
    fn shield_from_identity_to_recipient_panic_maps_to_code_18() {
        let result = catch_spend_panic("shielded deposit from identity to recipient", || {
            panic!("proving worker panicked");
        });
        assert_eq!(result.code as i32, 18);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        assert!(message_of(&result).contains("do NOT retry"));
    }

    /// A shield from an identity is a pending operation: what an earlier one, or the store of
    /// their records, refuses it with keeps the code every pending operation has, as not sent.
    #[test]
    fn should_keep_the_codes_of_a_pending_operation_for_a_shield_from_an_identity() {
        let operation = "00112233".to_string();
        let cases = [
            (
                PlatformWalletError::PendingOperationInProgress {
                    operation: operation.clone(),
                },
                101,
            ),
            (
                PlatformWalletError::EarlierOperationExecuted {
                    operation: operation.clone(),
                },
                102,
            ),
            (
                PlatformWalletError::PendingOperationStore("the store is closed".to_string()),
                103,
            ),
            (
                PlatformWalletError::EarlierOperationUnattributed { operation },
                99,
            ),
        ];
        for (error, code) in cases {
            let rendered = error.to_string();

            let result = map_spend_result(Err(error), "shielded deposit from identity");

            assert_eq!(result.code as i32, code, "{rendered}");
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{rendered}"
            );
        }
    }

    /// A shield a block holds with an error says that nothing was shielded and, by its class,
    /// that it was sent: its fee was paid.
    #[test]
    fn should_not_class_a_shield_that_paid_its_fee_as_not_sent() {
        let failed = PlatformWalletError::ShieldedBroadcastFailed("its fee was paid".to_string());

        let result = map_spend_result(
            Err(PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(failed),
            }),
            "shielded deposit from identity",
        );

        assert_eq!(result.code as i32, 16);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
    }

    #[test]
    fn should_map_shielded_identity_debit_pending_without_claiming_submission() {
        let error = PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: [7; 32],
        };
        let rendered = error.to_string();
        let result = map_spend_result(Err(error), "shielded deposit from identity");

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedIdentityDebitPending
        );
        assert_eq!(message_of(&result), rendered);
        assert!(message_of(&result).contains("this request was not started"));
    }

    /// A protocol-version refusal from the store read a private send or
    /// accept makes before paying keeps the blanket conversion's split: a
    /// lasting refusal is code 70, a transient one the catch-all.
    #[test]
    fn map_spend_result_keeps_a_protocol_version_refusal_typed() {
        let refused = |cause: Option<Box<dash_sdk::Error>>| {
            map_spend_result(
                Err(PlatformWalletError::Sdk(
                    dash_sdk::Error::ProtocolVersionNotActive {
                        method: "get_private_document_entries",
                        required: 15,
                        feature: None,
                        network: 14,
                        pinned: false,
                        cause,
                    },
                )),
                "private contact request",
            )
        };
        let lasting = refused(None);
        assert_eq!(
            lasting.code,
            PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive
        );
        assert_eq!(lasting.code as i32, 70);
        let transient = refused(Some(Box::new(dash_sdk::Error::Generic(
            "no node answered".to_string(),
        ))));
        assert_eq!(transient.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert_eq!(
            map_spend_result(
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored),
                "private contact request",
            )
            .code,
            PlatformWalletFFIResultCode::ErrorPrivateContactPaymentsNotRestored
        );
    }

    /// A persister that cannot keep a private payment's recovery state is
    /// refused by the explicit private send and accept before anything is
    /// sealed or paid; the refusal keeps its own code (73) through the spend
    /// mapper they use, as the in-kind accept's blanket conversion does.
    #[test]
    fn map_spend_result_keeps_the_storage_configuration_refusal_at_73() {
        let result = map_spend_result(
            Err(PlatformWalletError::PrivateContactRecoveryUnsupported),
            "private contact request",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRecoveryUnsupported
        );
        assert_eq!(result.code as i32, 73);
        assert_eq!(
            result.code,
            PlatformWalletFFIResult::from(PlatformWalletError::PrivateContactRecoveryUnsupported)
                .code
        );
    }

    /// A private payment refused because its wallet was removed first keeps
    /// the lifecycle refusal code, not the generic operation failure.
    #[test]
    fn map_spend_result_keeps_a_wallet_removed_before_send_at_not_found() {
        let removed: Result<(), PlatformWalletError> = Err(
            PlatformWalletError::WalletRemovedBeforeSend("wallet removed".to_string()),
        );
        let result = map_spend_result(removed, "private contact request");
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(result.code as i32, 98);
        assert!(message_of(&result).contains("wallet removed"));
    }

    /// A private contact request paid but not yet read back
    /// (`PrivateContactRequestPending` after the payment, wrapped as
    /// `PaymentAlreadyDispatched`) keeps its pending code 71 and the
    /// wrapper's `MaybeSent`, and is not retryable.
    #[test]
    fn map_spend_result_keeps_a_paid_pending_contact_request_at_71() {
        let paid_pending: Result<(), PlatformWalletError> =
            Err(PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(PlatformWalletError::PrivateContactRequestPending(
                    dpp::prelude::Identifier::from([9; 32]),
                )),
            });
        let result = map_spend_result(paid_pending, "private contact request");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRequestPending
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
    }

    /// The spend admission's two refusals leave identity create from the pool
    /// with the codes every other credit-pool spend gives them (a removed
    /// wallet is `NotFound`, not the generic operation failure), and write no
    /// identity id.
    #[test]
    fn should_map_spend_admission_refusals_in_identity_create_as_other_spends() {
        let refusals: [(fn() -> PlatformWalletError, PlatformWalletFFIResultCode); 2] = [
            (
                || PlatformWalletError::WalletRemovedBeforeSend("wallet removed".to_string()),
                PlatformWalletFFIResultCode::NotFound,
            ),
            (
                || PlatformWalletError::ShieldedNotBound,
                PlatformWalletFFIResultCode::ErrorWalletOperation,
            ),
        ];
        for (make, code) in refusals {
            let rendered = make().to_string();
            let spend = map_spend_result(Err(make()), "shielded transfer");
            assert_eq!(spend.code, code, "{rendered}: other spends");

            let (create, identity_id) = map_identity_create_result(Err(make()));
            assert_eq!(create.code, code, "{rendered}: identity create");
            assert_eq!(identity_id, None, "{rendered}: no identity id to write");
            assert!(message_of(&create).contains(&rendered));
        }
    }

    /// Identity create from the pool hands back an id to write only on success
    /// and on an unconfirmed broadcast, the two codes that promise one.
    #[test]
    fn should_return_an_identity_id_only_on_success_and_unconfirmed_create() {
        let identity_id = dpp::prelude::Identifier::from([7; 32]);

        let (created, written) = map_identity_create_result(Ok(identity_id));
        assert_eq!(created.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(written, Some([7; 32]));

        let (unconfirmed, written) =
            map_identity_create_result(Err(PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id,
                reason: "no proof".to_string(),
                refusal: None,
            }));
        assert_eq!(
            unconfirmed.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed
        );
        assert_eq!(written, Some([7; 32]));
        assert!(message_of(&unconfirmed).contains("no proof"));

        let (failed, written) = map_identity_create_result(Err(
            PlatformWalletError::ShieldedBroadcastFailed("refused".to_string()),
        ));
        assert_eq!(
            failed.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed
        );
        assert_eq!(written, None);
    }

    /// The wallet's refusal of the classical DashPay pair keeps its own code and detail on an
    /// identity create from the pool, as on the other creates, and says nothing was sent.
    #[test]
    fn should_keep_the_classical_dashpay_pair_refusal_on_an_identity_create_from_the_pool() {
        let (refused, written) =
            map_identity_create_result(Err(PlatformWalletError::NewIdentityClassicalDashPayKeys {
                key_ids: vec![4, 5],
                network_version: 16,
            }));
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorNewIdentityClassicalDashPayKeys
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(written, None);
        assert_eq!(
            message_of(&refused),
            r#"{"keyIds":[4,5],"networkVersion":16}"#
        );
    }

    /// A private contact request to a document type its contract closes keeps its own code on
    /// the spend path, as a public one does, and says nothing was sent.
    #[test]
    fn should_keep_the_closed_document_type_result_on_a_private_contact_request() {
        let refused = map_spend_result(
            Err(PlatformWalletError::DocumentTypeClosedToNewDocuments {
                contract_id: Identifier::from([7; 32]),
                document_type_name: "privateContactRequest".to_string(),
            }),
            "private contact request",
        );
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorDocumentTypeClosedToNewDocuments
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!refused.retryable);
    }

    /// A set of keys the network would refuse keeps its own code and message on an identity
    /// create from the pool, as on the other creates, and says nothing was sent.
    #[test]
    fn should_keep_the_refused_keys_result_on_an_identity_create_from_the_pool() {
        let (refused, written) = map_identity_create_result(Err(
            PlatformWalletError::NewIdentityKeysRefused("key 3 is refused".to_string()),
        ));
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorNewIdentityKeysRefused
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(written, None);
        assert_eq!(message_of(&refused), "key 3 is refused");
    }

    /// A key-unavailable signer completion preserved under `Sdk` by the wallet
    /// layer must keep code 31 through `map_spend_result` (the shield from
    /// identity path) instead of flattening to `ErrorWalletOperation`; a
    /// generic protocol error that only mentions the marker mid-string must
    /// NOT be promoted.
    #[test]
    fn map_spend_result_preserves_signing_key_unavailable_code() {
        let unavailable: Result<(), PlatformWalletError> = Err(PlatformWalletError::Sdk(
            dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
                "{DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX}transfer key missing"
            ))),
        ));
        let result = map_spend_result(unavailable, "shielded deposit from identity");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
        assert!(
            message_of(&result).contains("transfer key missing"),
            "the signer's rendering must survive into the message"
        );

        let foreign: Result<(), PlatformWalletError> = Err(PlatformWalletError::Sdk(
            dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
                "signer said: {DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX}mid-string"
            ))),
        ));
        assert_eq!(
            map_spend_result(foreign, "shielded deposit from identity").code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }

    /// A shield (Type 15) answered with an address-nonce mismatch must
    /// map to the dedicated `ErrorAddressNonceMismatch` — NOT regress to the
    /// generic `ErrorWalletOperation` — so hosts keep its dedicated code.
    /// The submitted/expected nonce values must survive in the message.
    #[test]
    fn map_spend_result_maps_address_nonce_mismatch_to_dedicated_code() {
        let mismatch: Result<(), PlatformWalletError> =
            Err(PlatformWalletError::AddressNonceMismatch {
                address: PlatformAddress::P2pkh([7u8; 20]),
                provided_nonce: 1,
                expected_nonce: 2,
            });
        let result = map_spend_result(mismatch, "shielded shield");
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAddressNonceMismatch,
            "shield nonce rejection must not regress to ErrorWalletOperation"
        );
        let msg = message_of(&result);
        // Pin the EXACT rendered substrings, not bare digits, so a
        // provided/expected transposition would fail the test.
        assert!(
            msg.contains("submitted nonce 1"),
            "submitted (provided) nonce must render exactly: {msg}"
        );
        assert!(
            msg.contains("Platform expected 2"),
            "expected nonce must render exactly: {msg}"
        );
    }

    #[test]
    fn map_spend_result_maps_shield_capacity_race_to_dedicated_code() {
        let shield_result = map_spend_result(
            Err(PlatformWalletError::PlatformShieldCapacityExceeded {
                available: 3_623_849_220,
                required: 3_623_849_221,
            }),
            "shielded shield",
        );

        assert_eq!(
            shield_result.code,
            PlatformWalletFFIResultCode::ErrorShieldedInsufficientBalance
        );
        let message = message_of(&shield_result);
        assert!(message.contains("available 3623849220"));
        assert!(message.contains("required 3623849221"));

        let transfer_result = map_spend_result(
            Err(PlatformWalletError::ShieldedInsufficientBalance {
                available: 3_623_849_220,
                required: 3_623_849_221,
            }),
            "shielded transfer",
        );

        assert_eq!(
            transfer_result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "the dedicated code is a Platform-to-shielded contract only"
        );
    }

    /// The typed asset-lock outcomes keep their own codes through this
    /// wrapper — both funding entry points (fresh build and resume) flatten
    /// everything else to `ErrorWalletOperation`, and a host that saw the
    /// flattened code could neither hold the consumption-unknown state, nor
    /// tell a stale/foreign outpoint from a network failure, nor act on a
    /// lock that cannot confirm while its sibling stands.
    #[test]
    fn map_asset_lock_funding_result_preserves_typed_funding_codes() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let out_point = dashcore::OutPoint {
            txid: dashcore::Txid::all_zeros(),
            vout: 7,
        };
        let result = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point)),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed
        );
        assert!(message_of(&result).contains("Platform completion is unconfirmed"));

        // The two lookup failures `asset_lock_manager_resume` reports
        // typed must not arrive flattened just because the caller came in
        // through the shielded entry point.
        let not_tracked = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockNotTracked(out_point)),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            not_tracked.code,
            PlatformWalletFFIResultCode::ErrorAssetLockNotTracked
        );
        assert!(message_of(&not_tracked).contains("is not tracked by this wallet"));

        // A resume naming another recipient than the row recorded is the one
        // refusal a host must render as "wrong destination", never as a
        // generic operation failure.
        let recipient_mismatch = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockRecipientMismatch {
                out_point,
                recorded: [1; 43],
                requested: [2; 43],
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            recipient_mismatch.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch
        );
        assert!(message_of(&recipient_mismatch).contains("cannot be resumed to"));

        let mismatch = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockFundingMismatch {
                out_point,
                expected_funding_type: AssetLockFundingType::IdentityRegistration,
                expected_identity_index: 0,
                actual_funding_type: AssetLockFundingType::IdentityTopUp,
                actual_identity_index: 3,
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            mismatch.code,
            PlatformWalletFFIResultCode::ErrorAssetLockFundingMismatch
        );
        assert!(message_of(&mismatch).contains("is ineligible for"));

        // The input-cap refusal of a resumed lock: the host offers coin
        // consolidation on this code and nothing else.
        let too_many_inputs = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockTooManyInputs {
                count: 101,
                max: 100,
                resumed: true,
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            too_many_inputs.code,
            PlatformWalletFFIResultCode::ErrorAssetLockTooManyInputs
        );

        // The fee refusal of a lock built under a ceiling crosses with its own
        // code, the fee and the ceiling as JSON, and as not sent, so the host
        // can show the fee and fund again with it.
        let fee_above_ceiling = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockFeeAboveCeiling {
                fee_duffs: 37_400,
                max_fee_duffs: 22_600,
            }),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            fee_above_ceiling.code,
            PlatformWalletFFIResultCode::ErrorAssetLockFeeAboveCeiling
        );
        assert_eq!(
            fee_above_ceiling.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        let detail: serde_json::Value =
            serde_json::from_str(&message_of(&fee_above_ceiling)).expect("JSON detail");
        assert_eq!(
            detail,
            serde_json::json!({"feeDuffs": 37_400, "maxFeeDuffs": 22_600})
        );

        // A shield is a pending operation. While the one the lock paid for may
        // still execute, the host keeps the lock and waits; the other answers of
        // a recorded operation keep their codes as well.
        let operation = || "0123".to_string();
        for (source, code) in [
            (
                PlatformWalletError::PendingOperationInProgress {
                    operation: operation(),
                },
                PlatformWalletFFIResultCode::ErrorPendingOperationInProgress,
            ),
            (
                PlatformWalletError::EarlierOperationExecuted {
                    operation: operation(),
                },
                PlatformWalletFFIResultCode::ErrorEarlierOperationExecuted,
            ),
            (
                PlatformWalletError::PendingOperationStore("disk full".to_string()),
                PlatformWalletFFIResultCode::ErrorPendingOperationStore,
            ),
            (
                PlatformWalletError::EarlierOperationUnattributed {
                    operation: operation(),
                },
                PlatformWalletFFIResultCode::ErrorUnknown,
            ),
        ] {
            let held = map_asset_lock_funding_result(
                Err(PlatformWalletError::PaymentAlreadyDispatched {
                    held_lock: Some(out_point),
                    source: Box::new(source),
                }),
                "shielded resume fund-from-asset-lock",
            );
            assert_eq!(held.code, code, "{}", message_of(&held));
            assert_eq!(
                held.payment_delivery,
                PlatformWalletFFIPaymentDelivery::LockHeld
            );
        }

        // A lock removed before send keeps its own code, not the generic
        // wallet-operation fold, as the CoinJoin drain export reports it.
        let abandoned = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockAbandonedBeforeSend {
                out_point,
                reason: "recipient row not durable".to_string(),
                retryable: false,
            }),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            abandoned.code,
            PlatformWalletFFIResultCode::ErrorAssetLockAbandonedBeforeSend
        );
        assert_eq!(
            abandoned.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );

        // The resume endpoint is where the double-spend screen fires, and
        // it funnels through this same wrapper. The screen
        // itself only ever raises the contested verdict below; the
        // terminal one is reserved, so it is constructed directly here to
        // pin that the reserved code would still cross typed.
        let conflict = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockInputConflict {
                out_point,
                input: dashcore::OutPoint {
                    txid: dashcore::Txid::all_zeros(),
                    vout: 3,
                },
                spent_by: dashcore::Txid::all_zeros(),
                height: Some(1_234),
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            conflict.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInputConflict
        );
        let conflict_message = message_of(&conflict);
        assert!(
            conflict_message.contains("can never confirm"),
            "the typed Display must survive the wrapper: {conflict_message}"
        );
        assert!(
            conflict_message.contains("chainlocked: true"),
            "the spender's finality must reach the host: {conflict_message}"
        );

        // The verdict the screen actually emits rides the same wrapper
        // under its own code: it bounds the wait but must not surface as
        // the terminal, discard-licensing 47.
        let contested = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockInputContested {
                out_point,
                input: dashcore::OutPoint {
                    txid: dashcore::Txid::all_zeros(),
                    vout: 3,
                },
                spent_by: dashcore::Txid::all_zeros(),
                height: Some(1_234),
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            contested.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInputContested
        );
        assert!(
            message_of(&contested).contains("provisional"),
            "the contested Display must say the verdict is provisional"
        );

        let rejected = map_asset_lock_funding_result(
            Err(PlatformWalletError::TransactionBroadcast(
                "bad-txns".to_owned(),
            )),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            rejected.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected
        );
        let superseded = map_asset_lock_funding_result(
            Err(PlatformWalletError::TransactionSuperseded {
                txid: dashcore::Txid::all_zeros(),
                by: dashcore::Txid::all_zeros(),
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            superseded.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected
        );
        let unconfirmed = map_asset_lock_funding_result(
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                "timeout".to_owned(),
            )),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            unconfirmed.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        let resume_unconfirmed = map_asset_lock_funding_result(
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                "timeout".to_owned(),
            )),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            resume_unconfirmed.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );

        let below_floor = map_asset_lock_funding_result(
            Err(PlatformWalletError::RefusedBeforeDispatch {
                source: Box::new(PlatformWalletError::InvalidParameter(
                    "below the pool fee".to_owned(),
                )),
            }),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            below_floor.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(
            below_floor.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );

        let unrelated = map_asset_lock_funding_result(
            Err(PlatformWalletError::ShieldedNoUnspentNotes),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            unrelated.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );

        assert_eq!(
            map_asset_lock_funding_result(Ok(()), "shielded fund-from-asset-lock").code,
            PlatformWalletFFIResultCode::Success
        );
    }

    /// A typed refusal the wallet classed as following the lock's broadcast
    /// (`PaymentAlreadyDispatched`) keeps its typed code, as through the
    /// blanket conversion, and carries the wrapper's class: the held lock, or
    /// `MaybeSent`.
    #[test]
    fn map_asset_lock_funding_result_keeps_typed_codes_under_a_dispatched_class() {
        let out_point = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([5; 32]),
            vout: 2,
        };
        type Source = fn(dashcore::OutPoint) -> PlatformWalletError;
        let cases: [(Source, PlatformWalletFFIResultCode); 3] = [
            (
                |_| PlatformWalletError::TransactionBroadcastUnconfirmed("ambiguous".into()),
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            ),
            (
                PlatformWalletError::AssetLockNotTracked,
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            ),
            (
                |_| PlatformWalletError::AssetLockInsufficientFunds {
                    available: 1,
                    required: 2,
                },
                PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds,
            ),
        ];
        for (source, code) in cases {
            for held_lock in [Some(out_point), None] {
                let rendered = source(out_point).to_string();
                let result = map_asset_lock_funding_result(
                    Err(PlatformWalletError::PaymentAlreadyDispatched {
                        held_lock,
                        source: Box::new(source(out_point)),
                    }),
                    "shielded fund-from-asset-lock",
                );
                assert_eq!(result.code, code, "{rendered}");
                assert_eq!(message_of(&result), rendered);
                assert!(!result.retryable, "{rendered}");
                match held_lock {
                    Some(out_point) => {
                        assert_eq!(
                            result.payment_delivery,
                            PlatformWalletFFIPaymentDelivery::LockHeld
                        );
                        assert_eq!(result.held_asset_lock.txid, [5; 32]);
                        assert_eq!(result.held_asset_lock.vout, out_point.vout);
                    }
                    None => assert_eq!(
                        result.payment_delivery,
                        PlatformWalletFFIPaymentDelivery::MaybeSent
                    ),
                }
            }
        }
    }

    /// Every arm of the identity-create mapping carries the wallet error's own
    /// class, not one guessed from its code: the unconfirmed broadcast and a
    /// broadcast that may have been delivered (the spend contract's 18) may
    /// have left the wallet, the refusals before any dispatch never did.
    #[test]
    fn should_keep_the_delivery_class_through_the_identity_create_mapping() {
        let cases = [
            (
                PlatformWalletError::ShieldedBroadcastUnconfirmed {
                    identity_id: dpp::prelude::Identifier::from([5; 32]),
                    reason: "timeout".into(),
                    refusal: None,
                },
                PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed,
                PlatformWalletFFIPaymentDelivery::MaybeSent,
            ),
            (
                PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                    identity_id: dpp::prelude::Identifier::from([5; 32]),
                    consumed_by_height: 12,
                    reason: "timeout".into(),
                },
                PlatformWalletFFIResultCode::ErrorShieldedIdentityCreateInputsConsumed,
                PlatformWalletFFIPaymentDelivery::MaybeSent,
            ),
            (
                PlatformWalletError::ShieldedNoRecordedAnchor("mid-block".into()),
                PlatformWalletFFIResultCode::ErrorShieldedNoRecordedAnchor,
                PlatformWalletFFIPaymentDelivery::NotSent,
            ),
            (
                PlatformWalletError::ShieldedBroadcastFailed("refused".into()),
                PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed,
                PlatformWalletFFIPaymentDelivery::NotSent,
            ),
            (
                PlatformWalletError::ShieldedBroadcastMaybeDelivered("transport".into()),
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
                PlatformWalletFFIPaymentDelivery::MaybeSent,
            ),
            (
                PlatformWalletError::ShieldedNoUnspentNotes,
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                PlatformWalletFFIPaymentDelivery::NotSent,
            ),
        ];
        for (error, code, delivery) in cases {
            let rendered = format!("{error:?}");
            let retryable = error.is_retryable();
            let (result, _) = map_identity_create_result(Err(error));
            assert_eq!(result.code, code, "{rendered}");
            assert_eq!(result.payment_delivery, delivery, "{rendered}");
            assert_eq!(result.retryable, retryable, "{rendered}");
        }
        let (ok, _) = map_identity_create_result(Ok(dpp::prelude::Identifier::from([6; 32])));
        assert_eq!(ok.payment_delivery, PlatformWalletFFIPaymentDelivery::None);
    }

    /// The outcome wording follows the class the result carries, not the
    /// wrapped source's own: "failed" only for `NotSent`.
    #[test]
    fn should_word_a_spend_outcome_by_the_class_the_result_carries() {
        // A source that alone may have been sent, proved refused before it.
        let maybe = || PlatformWalletError::ShieldedBuildError("after".into());
        assert_eq!(maybe().payment_delivery(), PaymentDelivery::MaybeSent);
        // A source that alone was never sent, after a dispatch.
        let not_sent = || PlatformWalletError::ShieldedNoUnspentNotes;
        assert_eq!(not_sent().payment_delivery(), PaymentDelivery::NotSent);
        for (error, delivery, wording) in [
            (
                PlatformWalletError::RefusedBeforeDispatch {
                    source: Box::new(maybe()),
                },
                PlatformWalletFFIPaymentDelivery::NotSent,
                " failed: ",
            ),
            (
                PlatformWalletError::PaymentAlreadyDispatched {
                    source: Box::new(not_sent()),
                    held_lock: None,
                },
                PlatformWalletFFIPaymentDelivery::MaybeSent,
                " did not complete: ",
            ),
            (
                maybe(),
                PlatformWalletFFIPaymentDelivery::MaybeSent,
                " did not complete: ",
            ),
            (
                not_sent(),
                PlatformWalletFFIPaymentDelivery::NotSent,
                " failed: ",
            ),
        ] {
            let result = map_spend_result(Err(error), "shielded transfer");
            let message = message_of(&result);
            assert_eq!(result.payment_delivery, delivery, "{message}");
            assert!(message.contains(wording), "{message}");
        }
    }

    /// The identity id goes to the caller's buffer only on success and on the
    /// unconfirmed outcome; every other failure leaves the buffer (which may
    /// be uninitialized) untouched, so the export never writes or borrows it.
    #[test]
    fn should_hand_out_the_identity_id_only_on_success_or_unconfirmed() {
        let (_, id) = map_identity_create_result(Ok(dpp::prelude::Identifier::from([6; 32])));
        assert_eq!(id, Some([6; 32]));
        let (_, id) =
            map_identity_create_result(Err(PlatformWalletError::ShieldedBroadcastUnconfirmed {
                identity_id: dpp::prelude::Identifier::from([5; 32]),
                reason: "timeout".into(),
                refusal: None,
            }));
        assert_eq!(id, Some([5; 32]));
        for error in [
            PlatformWalletError::ShieldedNoUnspentNotes,
            PlatformWalletError::ShieldedNoRecordedAnchor("mid-block".into()),
            PlatformWalletError::ShieldedBroadcastFailed("refused".into()),
            PlatformWalletError::ShieldedBroadcastMaybeDelivered("transport".into()),
            PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
                identity_id: dpp::prelude::Identifier::from([5; 32]),
                consumed_by_height: 12,
                reason: "timeout".into(),
            },
        ] {
            let rendered = format!("{error:?}");
            let (_, id) = map_identity_create_result(Err(error));
            assert_eq!(id, None, "{rendered}");
        }
    }

    /// The catch-all fold of the asset-lock funding mapping keeps the wallet
    /// error's payment-delivery class: a failure that never sent anything
    /// stays `NotSent` under `ErrorWalletOperation` (whose own class is
    /// `MaybeSent`), and a timed-out proof wait names the lock it holds.
    #[test]
    fn should_keep_the_delivery_class_through_the_asset_lock_funding_fallback() {
        let not_sent = map_asset_lock_funding_result(
            Err(PlatformWalletError::ShieldedNoUnspentNotes),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            not_sent.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(
            not_sent.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(message_of(&not_sent).starts_with("shielded fund-from-asset-lock failed: "));

        let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([9; 32]), 2);
        let held = map_asset_lock_funding_result(
            Err(PlatformWalletError::FinalityTimeout(out_point)),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(held.code, PlatformWalletFFIResultCode::ErrorWalletOperation);
        assert_eq!(
            held.payment_delivery,
            PlatformWalletFFIPaymentDelivery::LockHeld
        );
        assert_eq!(held.held_asset_lock.txid, [9; 32]);
        assert_eq!(held.held_asset_lock.vout, 2);
        // A held lock or a payment that may have gone out did not "fail":
        // the host shows this text.
        assert!(
            message_of(&held)
                .starts_with("shielded resume fund-from-asset-lock did not complete: "),
            "{}",
            message_of(&held)
        );

        let maybe_sent = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockProofWait("lost".into())),
            "shielded fund-from-asset-lock",
        );
        assert_eq!(
            maybe_sent.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(
            message_of(&maybe_sent).starts_with("shielded fund-from-asset-lock did not complete: ")
        );

        // The spend mapper's shared-code arms word their text the same way.
        let spend_held = map_spend_result(
            Err(PlatformWalletError::FinalityTimeout(out_point)),
            "shield",
        );
        assert!(message_of(&spend_held).starts_with("shield did not complete: "));
        let spend_not_sent =
            map_spend_result(Err(PlatformWalletError::ShieldedNoUnspentNotes), "shield");
        assert!(message_of(&spend_not_sent).starts_with("shield failed: "));
    }

    /// The asset-lock coin-selection shortfall must reach hosts as the
    /// dedicated `ErrorAssetLockInsufficientFunds` (29) through THIS entry
    /// point — `platform_wallet_manager_shielded_fund_from_asset_lock`, the
    /// exact-amount funding form, whose whole result path is this helper.
    /// The blanket `From` impl has always produced 29
    /// (`error::tests::asset_lock_insufficient_funds_maps_to_dedicated_code`),
    /// but the helper's catch-all used to flatten the variant to
    /// `ErrorWalletOperation` (6) before it ever got there, so the typed code
    /// never actually crossed the boundary on this call. Kotlin already
    /// mirrors 29 as
    /// `DashSdkError.PlatformWallet.AssetLockInsufficientFunds`
    /// (`DashSdkError.kt`) — this pins the Rust side that feeds it.
    #[test]
    fn map_asset_lock_funding_result_preserves_shortfall_code_29() {
        let err = PlatformWalletError::AssetLockInsufficientFunds {
            available: 18_000_000,
            required: 100_000_000,
        };
        let rendered = err.to_string();
        let result = map_asset_lock_funding_result(Err(err), "shielded fund-from-asset-lock");

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds,
            "must not flatten into the generic ErrorWalletOperation catch-all \
             (rendered: {rendered})"
        );
        assert_ne!(
            result.code as i32,
            PlatformWalletFFIResultCode::ErrorWalletOperation as i32
        );
        // The number, not the name, is what Swift/Kotlin mirror by hand.
        assert_eq!(result.code as i32, 29);

        // The structured available/required duffs have no out-params, so they
        // only survive if the arm hands the typed error to the blanket impl
        // verbatim instead of re-wrapping it behind an operation prefix.
        assert_eq!(
            message_of(&result),
            rendered,
            "structured available/required duffs must cross the boundary verbatim"
        );
        assert!(message_of(&result).contains("asset lock coin selection is short"));
    }

    /// The resume sibling shares the helper, so the shortfall stays typed on
    /// `platform_wallet_manager_shielded_resume_fund_from_asset_lock` too — a
    /// host must not have to classify the same failure two different ways
    /// depending on which funding entry point it came in through.
    #[test]
    fn map_asset_lock_funding_result_shortfall_is_typed_on_resume_too() {
        let result = map_asset_lock_funding_result(
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available: 0,
                required: 100_000_000,
            }),
            "shielded resume fund-from-asset-lock",
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds
        );

        let awaiting = PlatformWalletError::AssetLockFundsAwaitingFinality { waiting: 600 };
        let rendered = awaiting.to_string();
        let result = map_asset_lock_funding_result(Err(awaiting), "shielded fund-from-asset-lock");
        assert_eq!(result.code as i32, 29);
        assert_eq!(message_of(&result), rendered);
    }
}
