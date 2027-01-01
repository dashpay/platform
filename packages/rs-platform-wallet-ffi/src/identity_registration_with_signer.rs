//! Address-funded identity registration driven by external `SignerHandle`s.
//!
//! The single entry point in this module — `platform_wallet_register_identity_with_signer`
//! — replaces the legacy mnemonic-driven FFI. Instead of taking a
//! BIP-39 mnemonic across the FFI, the caller supplies:
//!
//! - the wallet handle (used for network lookup, Platform-address
//!   state, and the SDK call — *not* for identity-key derivation),
//! - the already-derived identity authentication public keys
//!   ([`IdentityPubkeyFFI`] rows). Earlier revisions derived these
//!   on the Rust side via the wallet handle, but that path fails on
//!   watch-only wallets restored from Swift-side persisted state
//!   (the seed lives in iOS Keychain, not in the in-process
//!   `WalletManager`). Swift now derives the pubkeys via
//!   [`crate::dash_sdk_derive_identity_keys_from_mnemonic`] and
//!   threads them through this FFI, which works for every wallet
//!   shape regardless of how it was loaded into the process.
//! - **two** [`SignerHandle`]s (typically two views of the same
//!   Swift-side `KeychainSigner`):
//!     - `signer_identity_handle` — used as `Signer<IdentityPublicKey>`
//!       for the new identity's state-transition signatures.
//!     - `signer_address_handle` — used as `Signer<PlatformAddress>`
//!       for each input platform address's funding-contribution
//!       signature.
//!
//! The two-signer split is what unlocks **watch-only** wallets — the
//! wallet's own seed never needs to participate in signing on this
//! path. For wallets where the same backing store fulfils both roles
//! (the common iOS case) the caller passes the same
//! `KeychainSigner.handle` for both arguments and the trampoline
//! dispatches by `key_type` (KeyType discriminant 0–4 → identity-key
//! lookup; `0xFF` → platform-address-hash lookup).
//!
//! The Swift caller is responsible for:
//! 1. Calling [`crate::platform_wallet_preview_identity_registration_keys`]
//!    (or deriving via the existing `key_wallet_*` FFI) to obtain the
//!    `(pubkey, derivation_path)` pairs for the new identity's keys, AND
//! 2. Persisting those pairs to SwiftData / Keychain so the
//!    identity `KeychainSigner` can later look up the matching private
//!    keys.
//!
//! Platform-address private keys are NOT pre-persisted. The address
//! signer trampoline derives them on demand per signing call from
//! `(mnemonic-in-Keychain, derivation-path-in-SwiftData)` via
//! `dash_sdk_sign_with_mnemonic_and_path` and zeroes the buffer
//! immediately. See `KeychainSigner.swift`.
//!
//! After this call completes, every state-transition signature
//! (identity AND platform-address) crosses the FFI boundary via the
//! supplied `SignerHandle`s rather than via a Rust-derived seed.
//!
//! See `swift-sdk/CLAUDE.md` for the architectural reasoning behind
//! pushing the seed off the FFI boundary.

use dashcore::PrivateKey as DashPrivateKey;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use platform_wallet::{derive_identity_auth_keypair, IdentityFundingInputs};
use rs_sdk_ffi::{SignerHandle, VTableSigner};
use std::collections::BTreeMap;
use std::convert::TryFrom;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_key_preview::IdentityKeyPreviewFFI;
use crate::identity_keys_from_mnemonic::zeroize_and_free_row;
use crate::identity_registration::{IdentityFundingInputFFI, IdentityFundingOutputFFI};
use crate::platform_address_types::PlatformAddressDestinationCreditFFI;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// One identity authentication public key the caller has already
/// derived (via [`crate::dash_sdk_derive_identity_keys_from_mnemonic`]
/// or equivalent) and now wants the placeholder identity to be built
/// from. Mirrored on the Swift side as `IdentityPubkeyFFI`.
///
/// Field discriminants match the DPP enum repr(u8) layout exactly:
/// - `key_type`: [`KeyType`] discriminant (0 = ECDSA_SECP256K1, etc.).
/// - `purpose`: [`Purpose`] discriminant (0 = AUTHENTICATION, etc.).
/// - `security_level`: [`SecurityLevel`] discriminant (0 = MASTER,
///   1 = CRITICAL, 2 = HIGH, 3 = MEDIUM).
///
/// `pubkey_bytes` is borrowed by the FFI for the duration of the call;
/// the caller retains ownership. Compressed secp256k1 pubkeys are
/// always 33 bytes (`pubkey_len == 33`); BLS would be 48; etc.
///
/// **Contract bounds** — keys may optionally carry a reference to
/// the contract (and optionally a document type) they're allowed to
/// operate within. Consensus accepts unbounded keys for every
/// purpose, including Encryption / Decryption; bounds only become
/// meaningful when the target contract or document type explicitly
/// requires a bounded key. Encoded inline as:
///   - `contract_bounds_kind == 0` → no bounds.
///   - `contract_bounds_kind == 1` → `SingleContract`. The first
///     32 bytes at `contract_bounds_id` are the contract id; the
///     `contract_bounds_document_type` pointer is ignored.
///   - `contract_bounds_kind == 2` → `SingleContractDocumentType`.
///     `contract_bounds_id` is the 32-byte contract id;
///     `contract_bounds_document_type` is a NUL-terminated UTF-8
///     document type name. Both must be non-null.
///   - `contract_bounds_kind == 3` → `ContractGroup` (authentication
///     keys only). `contract_bounds_id` is the 32-byte contract group
///     id; the `contract_bounds_document_type` pointer is ignored.
///
/// A key may carry usage limits (protocol version 14): `total_budget`,
/// the credits its transitions may take from the identity over its
/// lifetime, when `has_total_budget`; `expires_at`, the block time in
/// milliseconds from which it can no longer sign, when
/// `has_expires_at`. A row with either flag set is registered as an
/// `IdentityPublicKeyInCreation::V1` (the limits are part of the
/// signable bytes, so the identity signs what it grants); a row with
/// neither flag registers a version 0 key, the same bytes as ever. The
/// `0` values behind an unset flag are ignored, so a caller that
/// encodes "no limit" as `0` must leave the flag false: a budget of
/// literally zero is refused by consensus
/// (`InvalidIdentityPublicKeyBudgetError`, 10537).
///
/// Consensus rules the FFI deliberately does not duplicate (see
/// `docs/protocol/authentication-key-limits.md`): limits are allowed
/// only on AUTHENTICATION keys with a security level below MASTER
/// (`IdentityPublicKeyLimitsNotAllowedError`, 10536), a budget must be
/// non-zero (10537), and an expiry must lie after the registering
/// block's time (`IdentityPublicKeyAlreadyExpiredError`, 40219, a paid
/// failure; seconds instead of milliseconds is the usual way there).
/// Platform enforces all three at validation; the FFI passes the row
/// through so the error the caller sees is the chain's own.
///
/// All pointers are borrowed for the call duration only — the
/// FFI does not retain or free them.
#[repr(C)]
pub struct IdentityPubkeyFFI {
    pub key_id: u32,
    pub key_type: u8,
    pub purpose: u8,
    pub security_level: u8,
    pub pubkey_bytes: *const u8,
    pub pubkey_len: usize,
    pub read_only: bool,
    /// Discriminant for the contract-bounds union. See struct doc.
    pub contract_bounds_kind: u8,
    /// 32-byte contract id when `contract_bounds_kind != 0`.
    pub contract_bounds_id: *const u8,
    /// NUL-terminated UTF-8 document type name when
    /// `contract_bounds_kind == 2`. Null otherwise.
    pub contract_bounds_document_type: *const std::os::raw::c_char,
    /// Whether `total_budget` is set.
    pub has_total_budget: bool,
    /// The key's total budget in credits when `has_total_budget`.
    pub total_budget: u64,
    /// Whether `expires_at` is set.
    pub has_expires_at: bool,
    /// The key's expiry in block time milliseconds when `has_expires_at`.
    pub expires_at: u64,
}

/// Attach the usage limits of `row` to `key`. A row with neither limit
/// leaves the key a version 0 key; either limit makes it a version 1 key.
pub(crate) fn key_with_row_limits(
    key: IdentityPublicKey,
    row: &IdentityPubkeyFFI,
) -> IdentityPublicKey {
    match (
        row.has_total_budget.then_some(row.total_budget),
        row.has_expires_at.then_some(row.expires_at),
    ) {
        (None, None) => key,
        (total_budget, expires_at) => key.with_limits(total_budget, expires_at),
    }
}

/// Decode the optional `contract_bounds_*` payload off an
/// [`IdentityPubkeyFFI`] row.
///
/// Shared by the registration and update FFI paths so optional
/// key bounds can flow through either entry point. `kind == 0` is
/// "no bounds"; `1` is
/// `SingleContract { id }`; `2` is
/// `SingleContractDocumentType { id, document_type_name }`.
///
/// Consensus does not require bounds for Encryption / Decryption
/// purposes: an unbounded key is valid, and bounds are only checked
/// when the caller actually supplies them. In that bounded case,
/// consensus then constrains which purposes may carry bounds and
/// whether the referenced contract or document type opted in.
///
/// `purpose` is the parsed `Purpose` discriminant for the row. It is
/// not needed for `kind == 0`, but remains part of the shared helper
/// signature so callers can keep their error-message context stable if
/// future validation needs it. `row_index` and `field_label` only
/// flavour error messages (different callers want different prefixes —
/// `add_public_keys[i]` for update,
/// `identity_pubkeys[i]` for registration).
///
/// Returns `Err(PlatformWalletFFIResult)` carrying the FFI error the
/// caller should bubble up (the result already holds the message);
/// caller does `unwrap_result_or_return!(decode_contract_bounds(...))`.
pub(crate) unsafe fn decode_contract_bounds(
    row: &IdentityPubkeyFFI,
    _purpose: Purpose,
    row_index: usize,
    field_label: &str,
) -> Result<Option<ContractBounds>, PlatformWalletFFIResult> {
    match row.contract_bounds_kind {
        0 => Ok(None),
        1 => {
            if row.contract_bounds_id.is_null() {
                return Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorNullPointer,
                    format!(
                        "{field_label}[{row_index}].contract_bounds_id is null but kind == 1 \
                         (SingleContract)"
                    ),
                ));
            }
            let id_bytes: [u8; 32] =
                match <[u8; 32]>::try_from(slice::from_raw_parts(row.contract_bounds_id, 32)) {
                    Ok(b) => b,
                    Err(_) => unreachable!("from_raw_parts(_, 32) always yields exactly 32 bytes"),
                };
            Ok(Some(ContractBounds::SingleContract {
                id: Identifier::from(id_bytes),
            }))
        }
        2 => {
            if row.contract_bounds_id.is_null() || row.contract_bounds_document_type.is_null() {
                return Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorNullPointer,
                    format!(
                        "{field_label}[{row_index}].contract_bounds_id or \
                         .contract_bounds_document_type is null but kind == 2 \
                         (SingleContractDocumentType)"
                    ),
                ));
            }
            let id_bytes: [u8; 32] =
                match <[u8; 32]>::try_from(slice::from_raw_parts(row.contract_bounds_id, 32)) {
                    Ok(b) => b,
                    Err(_) => unreachable!("from_raw_parts(_, 32) always yields exactly 32 bytes"),
                };
            let doc_type = match CStr::from_ptr(row.contract_bounds_document_type).to_str() {
                Ok(s) => s.to_string(),
                Err(e) => {
                    return Err(PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                        format!(
                            "{field_label}[{row_index}].contract_bounds_document_type is not \
                             valid UTF-8: {e}"
                        ),
                    ));
                }
            };
            Ok(Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from(id_bytes),
                document_type_name: doc_type,
            }))
        }
        3 => {
            if row.contract_bounds_id.is_null() {
                return Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorNullPointer,
                    format!(
                        "{field_label}[{row_index}].contract_bounds_id is null but kind == 3 \
                         (ContractGroup)"
                    ),
                ));
            }
            let id_bytes: [u8; 32] =
                match <[u8; 32]>::try_from(slice::from_raw_parts(row.contract_bounds_id, 32)) {
                    Ok(b) => b,
                    Err(_) => unreachable!("from_raw_parts(_, 32) always yields exactly 32 bytes"),
                };
            Ok(Some(ContractBounds::ContractGroup {
                id: Identifier::from(id_bytes),
            }))
        }
        other => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!(
                "{field_label}[{row_index}].contract_bounds_kind = {other} is not a valid \
                 discriminant (0=none, 1=SingleContract, 2=SingleContractDocumentType, \
                 3=ContractGroup)"
            ),
        )),
    }
}

/// Decode a C-side slice of [`IdentityPubkeyFFI`] rows into the
/// `BTreeMap<u32, IdentityPublicKey>` shape every identity-creation
/// path consumes.
///
/// Shared between the address-funded registration entry point
/// ([`platform_wallet_register_identity_from_addresses_signer`] in
/// this file) and the asset-lock-funded entry points
/// ([`platform_wallet_register_identity_with_funding_signer`] /
/// [`platform_wallet_resume_identity_with_existing_asset_lock_signer`]
/// in `identity_registration_funded_with_signer.rs`). The two paths
/// previously each owned their own decoder; one diverged in March
/// 2026 by dropping `contract_bounds` from Swift pubkey rows
/// (silently registering keys with the wrong semantics, see PR
/// review thread `r3247674469`). Centralising the decoder closes
/// that drift surface — a future field on `IdentityPubkeyFFI`
/// can't land in only one path.
///
/// Per-row validation:
/// - `key_type` / `purpose` / `security_level` round-trip through
///   `TryFrom` so an out-of-range byte from Swift surfaces as
///   `ErrorInvalidParameter` instead of silently coercing.
/// - `pubkey_bytes` must be non-null and non-empty.
/// - `contract_bounds` decoded via [`decode_contract_bounds`], which
///   mirrors consensus: unbounded keys are accepted, while supplied
///   bounds still have to decode cleanly here and satisfy chain rules
///   later.
///
/// Returns `Err(PlatformWalletFFIResult)` carrying the FFI error the
/// caller should bubble up directly via
/// [`crate::unwrap_result_or_return`].
///
/// # Safety
/// - `identity_pubkeys` must point to `identity_pubkeys_count`
///   contiguous `IdentityPubkeyFFI` rows that outlive this call.
/// - Each row's `pubkey_bytes` / `contract_bounds_id` /
///   `contract_bounds_document_type` pointer must satisfy the
///   contract documented on [`IdentityPubkeyFFI`].
pub(crate) unsafe fn decode_identity_pubkeys(
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
) -> Result<BTreeMap<u32, IdentityPublicKey>, PlatformWalletFFIResult> {
    let pubkey_rows: &[IdentityPubkeyFFI] =
        slice::from_raw_parts(identity_pubkeys, identity_pubkeys_count);
    let mut keys_map: BTreeMap<u32, IdentityPublicKey> = BTreeMap::new();
    for (i, row) in pubkey_rows.iter().enumerate() {
        let key_type = KeyType::try_from(row.key_type).map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("identity_pubkeys[{i}].key_type invalid: {e}"),
            )
        })?;
        let purpose = Purpose::try_from(row.purpose).map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("identity_pubkeys[{i}].purpose invalid: {e}"),
            )
        })?;
        let security_level = SecurityLevel::try_from(row.security_level).map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("identity_pubkeys[{i}].security_level invalid: {e}"),
            )
        })?;
        if row.pubkey_bytes.is_null() || row.pubkey_len == 0 {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorNullPointer,
                format!("identity_pubkeys[{i}].pubkey_bytes is null or empty"),
            ));
        }
        let pubkey_bytes: Vec<u8> =
            slice::from_raw_parts(row.pubkey_bytes, row.pubkey_len).to_vec();
        let contract_bounds = decode_contract_bounds(row, purpose, i, "identity_pubkeys")?;
        // Reject duplicate key IDs explicitly. A plain `insert` into the
        // `BTreeMap` would silently last-wins, dropping the earlier row — the
        // surviving key is still structurally validated, but the caller asked
        // to register two keys and only got one, which is a caller bug worth
        // surfacing rather than hiding. All callers (the four Android
        // registration paths and the invitation-claim path) build a distinct
        // key set, so a collision is always a mistake.
        if keys_map.contains_key(&row.key_id) {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!(
                    "identity_pubkeys[{i}] has a duplicate key id {}",
                    row.key_id
                ),
            ));
        }
        keys_map.insert(
            row.key_id,
            key_with_row_limits(
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: row.key_id,
                    purpose,
                    security_level,
                    contract_bounds,
                    key_type,
                    read_only: row.read_only,
                    data: BinaryData::new(pubkey_bytes),
                    disabled_at: None,
                }),
                row,
            ),
        );
    }
    Ok(keys_map)
}

/// What a host should know after a registration funded from Platform addresses panicked: the
/// panic can come after the broadcast, and a second registration would spend the addresses
/// again.
pub(crate) const REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE: &str = "The registration may have \
     been signed and broadcast and may still execute: do NOT submit it again before the \
     identity's and the addresses' state on Platform is known.";

/// Register a new identity funded by Platform-address balances, using
/// **two** external [`SignerHandle`]s — one for the new identity's
/// state-transition keys, one for the input platform addresses.
///
/// Replaces the deleted mnemonic-driven `platform_wallet_register_identity_from_addresses`:
/// - No mnemonic / passphrase parameters.
/// - The new identity's authentication pubkeys are now passed in by
///   the caller as a [`IdentityPubkeyFFI`] array (previously this
///   function derived them via the wallet handle, which fails for
///   watch-only wallets where the seed lives in iOS Keychain rather
///   than the in-process `WalletManager`). Swift derives them via
///   [`crate::dash_sdk_derive_identity_keys_from_mnemonic`] and
///   threads them through here.
/// - Every state-transition signature crosses the FFI through one of
///   the supplied signer handles.
/// - `signer_identity_handle` and `signer_address_handle` are
///   `*mut SignerHandle`s produced by `dash_sdk_signer_create_with_ctx`
///   (typically two views of the same Swift `KeychainSigner`). The
///   caller retains ownership of both; this function does NOT
///   destroy them.
///
/// The two-signer split keeps the FFI explicit about both signing
/// roles even when most callers pass the same handle twice — it
/// unblocks watch-only wallets (where the identity signer is a
/// hardware HSM and the address signer reaches into the Keychain)
/// and Keychain-backed platform-address keys without another ABI
/// change later. Passing the same pointer for both is supported and
/// expected — the underlying `VTableSigner` impls
/// `Signer<IdentityPublicKey>` AND `Signer<PlatformAddress>` and
/// dispatches by `key_type` byte.
///
/// On success both `out_identity_id` (32 bytes) and
/// `out_identity_handle` are populated. The returned handle points at
/// a freshly-inserted `ManagedIdentity` in `MANAGED_IDENTITY_STORAGE`
/// wrapping the new identity together with `identity_index`.
///
/// ## Protocol version 16
///
/// The change `output` names a P2PKH or P2SH address only (a 20-byte
/// hash), and from protocol version 16 neither may be credited, so a
/// registration with a change output then fails. Pass a change output
/// through [`platform_wallet_register_identity_with_signer_typed`], which
/// takes an address of any type; a registration without one works on both
/// entry points.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const IdentityFundingOutputFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            register_identity_with_listed_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                inputs,
                inputs_count,
                output,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_register_identity_with_signer`]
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
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const IdentityFundingOutputFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            register_identity_with_listed_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                inputs,
                inputs_count,
                output,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_register_identity_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn register_identity_with_listed_funding(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const IdentityFundingOutputFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(inputs);
    check_ptr!(identity_pubkeys);
    check_ptr!(signer_identity_handle);
    check_ptr!(signer_address_handle);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    if inputs_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`inputs_count` is zero",
        );
    }
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`identity_pubkeys_count` must be >= 1",
        );
    }

    let input_map = unwrap_result_or_return!(decode_funding_inputs(inputs, inputs_count));

    let output_map = if output.is_null() {
        None
    } else {
        let output_ref = &*output;
        if output_ref.has_output {
            let address = match output_ref.address_type {
                0 => PlatformAddress::P2pkh(output_ref.hash),
                1 => PlatformAddress::P2sh(output_ref.hash),
                _ => {
                    return PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorInvalidParameter,
                        "invalid output address_type (expected 0 or 1)",
                    );
                }
            };
            Some((address, output_ref.credits))
        } else {
            None
        }
    };

    register_from_addresses(
        wallet_handle,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        signer_identity_handle,
        signer_address_handle,
        IdentityFundingInputs::Explicit(input_map),
        output_map,
        out_identity_id,
        out_identity_handle,
        evidence,
    )
}

/// Register a new identity funded by Platform-address balances, with a
/// change output of any address type.
///
/// Identical to [`platform_wallet_register_identity_with_signer`] except
/// for `output`: a null pointer means no change output, and otherwise the
/// output names its address as a
/// [`PlatformAddressDestinationFFI`](crate::platform_address_types::PlatformAddressDestinationFFI)
/// (the address's storage bytes, 21 or 33 bytes), so a P2PQKH or P2PQSH address
/// can receive the change. Rust decodes it and refuses a malformed one
/// with `ErrorInvalidParameter` before anything is signed. Whether an
/// address of the decoded type may be credited is the protocol's decision:
/// from protocol version 16 a P2PKH or P2SH change output is refused with
/// consensus error 10830.
///
/// The `inputs` are spent as on
/// [`platform_wallet_register_identity_with_signer`]: P2PKH addresses
/// signed through `signer_address_handle`.
///
/// # Safety
/// As [`platform_wallet_register_identity_with_signer`], and `output`, when
/// non-null, must point to one valid [`PlatformAddressDestinationCreditFFI`]
/// whose destination bytes are readable for their length for the duration
/// of the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer_typed(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const PlatformAddressDestinationCreditFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer_typed",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            register_identity_with_typed_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                inputs,
                inputs_count,
                output,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_register_identity_with_signer_typed`]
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
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer_typed_with_wait_result(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const PlatformAddressDestinationCreditFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer_typed",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            register_identity_with_typed_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                inputs,
                inputs_count,
                output,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_register_identity_with_signer_typed`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn register_identity_with_typed_funding(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    output: *const PlatformAddressDestinationCreditFFI,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(inputs);
    check_ptr!(identity_pubkeys);
    check_ptr!(signer_identity_handle);
    check_ptr!(signer_address_handle);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    if inputs_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`inputs_count` is zero",
        );
    }
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`identity_pubkeys_count` must be >= 1",
        );
    }

    let input_map = unwrap_result_or_return!(decode_funding_inputs(inputs, inputs_count));

    let output_map = if output.is_null() {
        None
    } else {
        let output_ref = &*output;
        let address = unwrap_result_or_return!(output_ref
            .destination
            .to_platform_address()
            .map_err(|e| format!("output: {e}")));
        Some((address, output_ref.credits))
    };

    register_from_addresses(
        wallet_handle,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        signer_identity_handle,
        signer_address_handle,
        IdentityFundingInputs::Explicit(input_map),
        output_map,
        out_identity_id,
        out_identity_handle,
        evidence,
    )
}

/// Register a new identity funded by Platform-address balances the wallet
/// picks: the inputs are chosen among the platform addresses of
/// `account_index` so that the new identity is created holding
/// `amount_credits`, and the first input (the lowest address, which pays the
/// fee under the `[DeductFromInput(0)]` strategy the registration uses) keeps
/// at least the fee the wallet estimates for the identity's keys at the
/// network's protocol version. The balances are read from Platform. No change
/// output.
///
/// As [`platform_wallet_register_identity_with_signer`] in every other way:
/// the keys, both signers, the outputs and the errors. Before anything is
/// signed, a selection that cannot be made is refused, marked as not sent:
/// `ErrorNoSelectableInputs` when no address of the account can be an input,
/// and the wallet's other selection errors (no covering selection whose first
/// input keeps the fee, more inputs than a transition takes) with their codes.
///
/// # Safety
/// As [`platform_wallet_register_identity_with_signer`], without `inputs`
/// and `output`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer_auto(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer_auto",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            register_identity_with_selected_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                account_index,
                amount_credits,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_register_identity_with_signer_auto`]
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
pub unsafe extern "C" fn platform_wallet_register_identity_with_signer_auto_with_wait_result(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_register_identity_with_signer_auto",
        WritePanic::maybe_sent(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            register_identity_with_selected_funding(
                wallet_handle,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_identity_handle,
                signer_address_handle,
                account_index,
                amount_credits,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_register_identity_with_signer_auto`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn register_identity_with_selected_funding(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(identity_pubkeys);
    check_ptr!(signer_identity_handle);
    check_ptr!(signer_address_handle);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`identity_pubkeys_count` must be >= 1",
        );
    }
    register_from_addresses(
        wallet_handle,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        signer_identity_handle,
        signer_address_handle,
        IdentityFundingInputs::Auto {
            account_index,
            amount: amount_credits,
        },
        None,
        out_identity_id,
        out_identity_handle,
        evidence,
    )
}

/// Marshal the funding inputs of an address-funded registration; rows
/// naming the same address are summed.
///
/// # Safety
/// `inputs` must point to `inputs_count` valid [`IdentityFundingInputFFI`]
/// values.
unsafe fn decode_funding_inputs(
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletFFIResult> {
    let entries = slice::from_raw_parts(inputs, inputs_count);
    let mut input_map: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    for entry in entries {
        let address = match entry.address_type {
            0 => PlatformAddress::P2pkh(entry.hash),
            1 => PlatformAddress::P2sh(entry.hash),
            _ => {
                return Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    "invalid address_type (expected 0 or 1)",
                ));
            }
        };
        input_map
            .entry(address)
            .and_modify(|existing| *existing = existing.saturating_add(entry.credits))
            .or_insert(entry.credits);
    }
    Ok(input_map)
}

/// Body of the registration exports, from the decoded inputs and output
/// on.
///
/// # Safety
/// As [`platform_wallet_register_identity_with_signer`].
#[allow(clippy::too_many_arguments)]
unsafe fn register_from_addresses(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    inputs: IdentityFundingInputs,
    output_map: Option<(PlatformAddress, Credits)>,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // Blocking on the runtime panics inside a Tokio context (a wallet
    // callback runs on it), and the panic cannot unwind through `extern "C"`:
    // refused before anything is signed, the outputs left unwritten.
    if let Err(result) = ensure_not_on_runtime("address-funded identity registration") {
        return result;
    }

    let signer_identity_addr = signer_identity_handle as usize;
    let signer_address_addr = signer_address_handle as usize;

    let keys_map = unwrap_result_or_return!(decode_identity_pubkeys(
        identity_pubkeys,
        identity_pubkeys_count,
    ));

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet = wallet.clone();

        let placeholder = Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: keys_map,
            balance: 0,
            revision: 0,
        });

        block_on_worker(async move {
            let identity_signer: &VTableSigner =
                unsafe { &*(signer_identity_addr as *const VTableSigner) };
            let address_signer: &VTableSigner =
                unsafe { &*(signer_address_addr as *const VTableSigner) };

            // The composite registers the identity AND reconciles the
            // spent funding addresses' platform-address balances from
            // the proof.
            wallet
                .register_from_addresses(
                    &placeholder,
                    inputs,
                    output_map,
                    identity_index,
                    identity_signer,
                    address_signer,
                    None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let identity = keep(evidence, unwrap_result_or_return!(result));
    let id_bytes: [u8; 32] = identity.id().to_buffer();
    *out_identity_id = id_bytes;
    let managed = platform_wallet::ManagedIdentity::new(identity, identity_index);
    let handle = MANAGED_IDENTITY_STORAGE.insert(managed);
    *out_identity_handle = handle;
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Pre-registration key derivation
// ---------------------------------------------------------------------------

/// Heap-allocated array of [`IdentityKeyPreviewFFI`] rows handed back
/// by [`platform_wallet_derive_identity_keys_for_index`]. Same memory
/// layout (and same free function) as
/// [`crate::identity_key_preview::IdentityKeyPreviewsFFI`] so the
/// existing release machinery can reclaim it.
///
/// We deliberately re-use `IdentityKeyPreviewFFI` rather than
/// inventing a new row type so the Swift side can drop the result
/// through the existing `previewIdentityRegistrationKeys`-style
/// marshalling code (just iterated over a different
/// `(identity_index, key_index)` set).
#[repr(C)]
pub struct IdentityRegistrationKeyDerivationsFFI {
    pub items: *mut IdentityKeyPreviewFFI,
    pub count: usize,
}

impl IdentityRegistrationKeyDerivationsFFI {
    fn empty() -> Self {
        Self {
            items: ptr::null_mut(),
            count: 0,
        }
    }
}

/// Derive every authentication-key pair the upcoming
/// [`platform_wallet_register_identity_with_signer`] call will need
/// for `identity_index`, returning one row per key id in `0..key_count`.
///
/// Sister function to
/// [`crate::platform_wallet_preview_identity_registration_keys`]: the
/// preview only walks the MASTER slot at key_id 0 across many
/// `identity_index` values; this function fixes the `identity_index`
/// and walks `key_count` consecutive `key_id`s. Used at registration
/// time so the Swift `KeychainSigner` can pre-stash every key the
/// signing pass will ask for.
///
/// On success the array is owned by Rust and must be released via
/// [`platform_wallet_derive_identity_keys_for_index_free`]. On error
/// the struct is left at its zero state.
///
/// # Superseded — prefer [`crate::dash_sdk_derive_identity_keys_from_mnemonic`]
///
/// This entry point fails with `"Cannot derive private keys from
/// watch-only wallet"` for wallets restored from Swift-side persisted
/// state (where the seed lives in iOS Keychain rather than in the
/// in-process `WalletManager`). Most call sites should prefer
/// [`crate::dash_sdk_derive_identity_keys_from_mnemonic`], which
/// takes the mnemonic directly and works on every wallet shape
/// regardless of how it was loaded into the process. Kept around for
/// any out-of-tree consumer that still binds to the old symbol; new
/// code should not call it.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_derive_identity_keys_for_index(
    wallet_handle: Handle,
    identity_index: u32,
    key_count: u32,
    out_rows: *mut IdentityRegistrationKeyDerivationsFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_rows);
    *out_rows = IdentityRegistrationKeyDerivationsFFI::empty();
    if key_count == 0 {
        return PlatformWalletFFIResult::ok();
    }

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wm = wallet.wallet_manager().blocking_read();
        let wallet_id = wallet.wallet_id();
        let key_wallet = match wm.get_wallet(&wallet_id) {
            Some(w) => w,
            None => {
                return Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidHandle,
                    "Wallet not found in wallet manager",
                ));
            }
        };
        let network = key_wallet.network;

        let mut rows: Vec<IdentityKeyPreviewFFI> = Vec::with_capacity(key_count as usize);

        let cleanup = |mut rows: Vec<IdentityKeyPreviewFFI>| {
            for row in &mut rows {
                // Route through the shared helper so this error-path
                // cleanup scrubs the WIF backing bytes + raw scalar
                // exactly like the public
                // `platform_wallet_derive_identity_keys_for_index_free`
                // entry point does — keys for rows 0..N already built
                // when a later derivation fails must not be left in
                // freed heap. See the public `_free` below.
                unsafe { zeroize_and_free_row(row) };
            }
        };

        for key_id in 0..key_count {
            let (path, ext_priv, public_key) =
                match derive_identity_auth_keypair(key_wallet, network, identity_index, key_id) {
                    Ok(t) => t,
                    Err(e) => {
                        cleanup(rows);
                        return Err(PlatformWalletFFIResult::err(
                            PlatformWalletFFIResultCode::ErrorWalletOperation,
                            format!(
                                "derive_identity_keys_for_index: derivation failed at \
                                 (identity={identity_index}, key={key_id}): {e}"
                            ),
                        ));
                    }
                };

            let path_cstring = match CString::new(path.to_string()) {
                Ok(s) => s,
                Err(e) => {
                    cleanup(rows);
                    return Err(PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                        format!("derivation path contained NUL byte: {e}"),
                    ));
                }
            };

            let pub_bytes: [u8; 33] = public_key.to_compressed();
            let mut pub_box: Box<[u8]> = pub_bytes.to_vec().into_boxed_slice();
            let pub_ptr = pub_box.as_mut_ptr();
            let pub_len = pub_box.len();
            std::mem::forget(pub_box);

            let dash_private = DashPrivateKey {
                compressed: true,
                network,
                inner: ext_priv.private_key.clone(),
            };
            let wif_cstring = match CString::new(dash_private.to_wif()) {
                Ok(s) => s,
                Err(e) => {
                    unsafe {
                        drop(Vec::from_raw_parts(pub_ptr, pub_len, pub_len));
                    }
                    drop(path_cstring);
                    cleanup(rows);
                    return Err(PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                        format!("WIF string contained NUL byte: {e}"),
                    ));
                }
            };

            rows.push(IdentityKeyPreviewFFI {
                identity_index,
                derivation_path: path_cstring.into_raw(),
                public_key: pub_ptr,
                public_key_len: pub_len,
                private_key_wif: wif_cstring.into_raw(),
                private_key_bytes: *ext_priv.private_key.to_bytes(),
            });
        }
        Ok(rows)
    });
    let inner = unwrap_option_or_return!(option);
    let rows = unwrap_result_or_return!(inner);

    let mut boxed = rows.into_boxed_slice();
    let items_ptr = boxed.as_mut_ptr();
    let items_count = boxed.len();
    std::mem::forget(boxed);

    *out_rows = IdentityRegistrationKeyDerivationsFFI {
        items: items_ptr,
        count: items_count,
    };
    PlatformWalletFFIResult::ok()
}

/// Release a [`IdentityRegistrationKeyDerivationsFFI`] previously
/// populated by [`platform_wallet_derive_identity_keys_for_index`].
///
/// Safe to call on a zero / null struct or null outer pointer (no-op).
/// Each row's owned strings (`derivation_path`, `private_key_wif`)
/// and pubkey buffer are reclaimed. `rows.items` must have been
/// handed out by [`platform_wallet_derive_identity_keys_for_index`]
/// and must not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_derive_identity_keys_for_index_free(
    rows: *mut IdentityRegistrationKeyDerivationsFFI,
) {
    if rows.is_null() {
        return;
    }
    let owned = std::mem::replace(&mut *rows, IdentityRegistrationKeyDerivationsFFI::empty());
    if owned.items.is_null() || owned.count == 0 {
        return;
    }
    let slice = std::slice::from_raw_parts_mut(owned.items, owned.count);
    for row in slice.iter_mut() {
        // Same shared helper the mid-loop cleanup closure uses, so the
        // success-path release and the error-path release can't drift.
        zeroize_and_free_row(row);
    }
    let _ = Box::from_raw(slice as *mut [IdentityKeyPreviewFFI]);
}

// ---------------------------------------------------------------------------
// Pre-registration platform-address private-key derivation — DELETED
// ---------------------------------------------------------------------------
//
// The previous design pre-derived platform-address private keys in Rust,
// shipped them across the FFI as 32-byte scalars, and had Swift persist
// them in the Keychain keyed by 20-byte address hash. That violated the
// "platform-address private keys are NEVER persisted" rule: those keys
// are pure derivation outputs of `(mnemonic, path)` and exist only for
// the duration of one signing call.
//
// The replacement path lives in `rs-sdk-ffi` as
// `dash_sdk_sign_with_mnemonic_and_path`: the Swift `KeychainSigner`
// trampoline pulls the mnemonic from Keychain on the 0xFF branch,
// looks up the derivation path on the matching `PersistentPlatformAddress`
// SwiftData row, and calls that one-shot FFI to produce a signature.
// The derived key never leaves Rust, never crosses the FFI as bytes,
// and never lands in the Keychain.

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a heap-detached `IdentityKeyPreviewFFI` exactly the way
    /// the `platform_wallet_derive_identity_keys_for_index` build loop
    /// does (CString::into_raw for path + WIF, a leaked
    /// `Box<[u8]>` pubkey, a real secret scalar inline) so the
    /// cleanup / free paths are exercised on genuinely-owned
    /// allocations rather than borrowed stack data.
    fn make_owned_row(secret: [u8; 32]) -> IdentityKeyPreviewFFI {
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wif = CString::new("cQ_fake_wif_for_test_only_not_a_real_key").unwrap();
        let mut pub_box: Box<[u8]> = vec![0x02u8; 33].into_boxed_slice();
        let pub_ptr = pub_box.as_mut_ptr();
        let pub_len = pub_box.len();
        std::mem::forget(pub_box);

        IdentityKeyPreviewFFI {
            identity_index: 3,
            derivation_path: path.into_raw(),
            public_key: pub_ptr,
            public_key_len: pub_len,
            private_key_wif: wif.into_raw(),
            private_key_bytes: secret,
        }
    }

    /// The mid-loop error-path `cleanup` closure now routes every
    /// partially-built row through `zeroize_and_free_row`. This
    /// asserts that path scrubs the inline 32-byte scalar in place and
    /// nulls every owned pointer, leaving each row safe to release a
    /// second time (double-free idempotency) — the regression the
    /// adversarial review caught (rows 0..N's WIF + scalar were
    /// previously freed without scrubbing when a later derivation
    /// failed).
    #[test]
    fn cleanup_path_zeroizes_secret_and_is_idempotent() {
        let secret = [0xABu8; 32];
        // Two rows, mirroring `key_count > 1` where a later index
        // fails after earlier rows were already built and pushed.
        let mut rows = vec![make_owned_row(secret), make_owned_row(secret)];

        for row in &rows {
            assert_eq!(row.private_key_bytes, secret);
            assert!(!row.derivation_path.is_null());
            assert!(!row.private_key_wif.is_null());
            assert!(!row.public_key.is_null());
        }

        // Exactly what the `cleanup` closure body does.
        for row in &mut rows {
            // SAFETY: rows own freshly-detached allocations and have
            // not crossed the FFI boundary, so this is the sole
            // release.
            unsafe { zeroize_and_free_row(row) };
        }

        for row in &rows {
            assert_eq!(
                row.private_key_bytes, [0u8; 32],
                "private_key_bytes must be zeroized by the cleanup path"
            );
            assert!(row.derivation_path.is_null());
            assert!(row.private_key_wif.is_null());
            assert!(row.public_key.is_null());
            assert_eq!(row.public_key_len, 0);
        }

        // Second release must not double-free or panic.
        for row in &mut rows {
            unsafe { zeroize_and_free_row(row) };
            assert_eq!(row.private_key_bytes, [0u8; 32]);
        }
    }

    /// The public `platform_wallet_derive_identity_keys_for_index_free`
    /// round-trip wipes secrets and resets the outer struct so a
    /// second free is a no-op. We build the rows directly (the public
    /// derive path needs a live wallet handle) and drive them through
    /// the real `_free` entry point — the same helper the cleanup
    /// path uses, so success-path and error-path releases can't drift.
    #[test]
    fn derive_keys_for_index_free_zeroizes_and_resets() {
        let secret = [0x5Au8; 32];
        let rows = vec![make_owned_row(secret), make_owned_row(secret)];
        let mut boxed = rows.into_boxed_slice();
        let items_ptr = boxed.as_mut_ptr();
        let items_count = boxed.len();
        std::mem::forget(boxed);

        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: items_ptr,
            count: items_count,
        };

        // SAFETY: `out.items` was detached above exactly as the
        // production derive path does; this is the sole free.
        unsafe { platform_wallet_derive_identity_keys_for_index_free(&mut out) };

        assert!(out.items.is_null());
        assert_eq!(out.count, 0);

        // Idempotent: a second free on the reset struct no-ops.
        unsafe { platform_wallet_derive_identity_keys_for_index_free(&mut out) };
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);
    }

    /// Build an `IdentityPubkeyFFI` borrowing `pubkey` for the caller's
    /// lifetime. AUTHENTICATION / MASTER (discriminants 0/0/0) so no contract
    /// bounds are required — the raw byte values match the DPP `Purpose` /
    /// `SecurityLevel` reprs.
    fn ffi_row(key_id: u32, pubkey: &[u8]) -> IdentityPubkeyFFI {
        IdentityPubkeyFFI {
            key_id,
            key_type: 0,       // KeyType::ECDSA_SECP256K1
            purpose: 0,        // Purpose::AUTHENTICATION
            security_level: 0, // SecurityLevel::MASTER
            pubkey_bytes: pubkey.as_ptr(),
            pubkey_len: pubkey.len(),
            read_only: false,
            contract_bounds_kind: 0,
            contract_bounds_id: ptr::null(),
            contract_bounds_document_type: ptr::null(),
            has_total_budget: false,
            total_budget: 0,
            has_expires_at: false,
            expires_at: 0,
        }
    }

    /// Two rows sharing a key id must be rejected, not silently collapsed to
    /// last-wins in the `BTreeMap`. This is the exact decoder the invitation-
    /// claim path (`platform_wallet_claim_invitation`) runs, so the guard
    /// covers that fifth caller too — not only the four Android registration
    /// paths.
    #[test]
    fn decode_identity_pubkeys_rejects_duplicate_key_ids() {
        let pk_a = [0x02u8; 33];
        let pk_b = [0x03u8; 33];
        let rows = [ffi_row(0, &pk_a), ffi_row(0, &pk_b)];
        // SAFETY: `rows` (and the pubkey arrays it borrows) outlive the call.
        let mut err = unsafe { decode_identity_pubkeys(rows.as_ptr(), rows.len()) }
            .expect_err("duplicate key id must be rejected");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        unsafe { platform_wallet_ffi_result_free(&mut err) };
    }

    /// A distinct key set still decodes cleanly after the duplicate guard —
    /// proves the refactor didn't regress the common path.
    #[test]
    fn decode_identity_pubkeys_accepts_distinct_key_ids() {
        let pk_a = [0x02u8; 33];
        let pk_b = [0x03u8; 33];
        let rows = [ffi_row(0, &pk_a), ffi_row(1, &pk_b)];
        // SAFETY: `rows` (and the pubkey arrays it borrows) outlive the call.
        let map = unsafe { decode_identity_pubkeys(rows.as_ptr(), rows.len()) }
            .expect("distinct key ids must decode");
        assert_eq!(map.len(), 2);
    }

    /// Consensus accepts an unbounded ENCRYPTION key, so the shared FFI decoder
    /// must do the same instead of being stricter than the chain.
    #[test]
    fn decode_identity_pubkeys_accepts_unbounded_encryption_key() {
        let pk = [0x02u8; 33];
        let mut enc = ffi_row(4, &pk);
        enc.purpose = 1; // Purpose::ENCRYPTION
        enc.security_level = 3; // SecurityLevel::MEDIUM
                                // contract_bounds_kind stays 0 → unbounded → accepted.
        let rows = [ffi_row(0, &pk), enc];
        // SAFETY: `rows` (and the pubkey array it borrows) outlive the call.
        let map = unsafe { decode_identity_pubkeys(rows.as_ptr(), rows.len()) }
            .expect("unbounded encryption key must decode");
        assert_eq!(map.len(), 2);
    }

    /// A row with a budget, an expiry, or both decodes to a version 1 key
    /// carrying exactly those limits; a row with neither flag stays version
    /// 0 so identities that do not use limits keep their historical bytes.
    /// The `0` behind an unset flag is not read.
    #[test]
    fn key_with_row_limits_builds_v1_only_when_a_limit_is_set() {
        use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;

        let pk = [0x02u8; 33];
        let base = || {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: 7,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(pk.to_vec()),
                disabled_at: None,
            })
        };

        let mut unlimited = ffi_row(7, &pk);
        unlimited.total_budget = 5; // ignored: has_total_budget is false
        unlimited.expires_at = 5; // ignored: has_expires_at is false
        let key = key_with_row_limits(base(), &unlimited);
        assert!(matches!(key, IdentityPublicKey::V0(_)));
        assert_eq!(key.total_budget(), None);
        assert_eq!(key.expires_at(), None);

        let mut budget_only = ffi_row(7, &pk);
        budget_only.has_total_budget = true;
        budget_only.total_budget = 10_000_000_000;
        let key = key_with_row_limits(base(), &budget_only);
        assert!(matches!(key, IdentityPublicKey::V1(_)));
        assert_eq!(key.total_budget(), Some(10_000_000_000));
        assert_eq!(key.expires_at(), None);

        let mut expiry_only = ffi_row(7, &pk);
        expiry_only.has_expires_at = true;
        expiry_only.expires_at = 1_800_000_000_000;
        let key = key_with_row_limits(base(), &expiry_only);
        assert!(matches!(key, IdentityPublicKey::V1(_)));
        assert_eq!(key.total_budget(), None);
        assert_eq!(key.expires_at(), Some(1_800_000_000_000));

        let mut both = ffi_row(7, &pk);
        both.has_total_budget = true;
        both.total_budget = 10_000_000_000;
        both.has_expires_at = true;
        both.expires_at = 1_800_000_000_000;
        let key = key_with_row_limits(base(), &both);
        assert!(matches!(key, IdentityPublicKey::V1(_)));
        assert_eq!(key.total_budget(), Some(10_000_000_000));
        assert_eq!(key.expires_at(), Some(1_800_000_000_000));
    }

    #[test]
    fn decode_contract_bounds_accepts_none_for_authentication_encryption_and_decryption() {
        let pk = [0x02u8; 33];

        for purpose in [
            Purpose::AUTHENTICATION,
            Purpose::ENCRYPTION,
            Purpose::DECRYPTION,
        ] {
            let row = ffi_row(0, &pk);
            let bounds = unsafe { decode_contract_bounds(&row, purpose, 0, "identity_pubkeys") }
                .expect("kind == 0 must decode to no bounds for every supported purpose");
            assert_eq!(bounds, None);
        }
    }

    #[test]
    fn should_decode_kind_3_as_a_contract_group_and_reject_a_null_id() {
        let pk = [0x02u8; 33];
        let contract_group_id = [0x47u8; 32];
        let mut row = ffi_row(0, &pk);
        row.contract_bounds_kind = 3;
        row.contract_bounds_id = contract_group_id.as_ptr();

        let bounds =
            unsafe { decode_contract_bounds(&row, Purpose::AUTHENTICATION, 0, "identity_pubkeys") }
                .expect("kind == 3 must decode");
        assert_eq!(
            bounds,
            Some(ContractBounds::ContractGroup {
                id: Identifier::from(contract_group_id),
            })
        );

        row.contract_bounds_id = ptr::null();
        let mut err =
            unsafe { decode_contract_bounds(&row, Purpose::AUTHENTICATION, 0, "identity_pubkeys") }
                .expect_err("kind == 3 must reject a null contract group id");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { platform_wallet_ffi_result_free(&mut err) };

        row.contract_bounds_kind = 4;
        row.contract_bounds_id = contract_group_id.as_ptr();
        let mut err =
            unsafe { decode_contract_bounds(&row, Purpose::AUTHENTICATION, 0, "identity_pubkeys") }
                .expect_err("kind == 4 names nothing");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        unsafe { platform_wallet_ffi_result_free(&mut err) };
    }

    #[test]
    fn decode_contract_bounds_kind_1_still_decodes_and_rejects_null_id() {
        let pk = [0x02u8; 33];
        let contract_id = [0x11u8; 32];
        let mut row = ffi_row(0, &pk);
        row.contract_bounds_kind = 1;
        row.contract_bounds_id = contract_id.as_ptr();

        let bounds =
            unsafe { decode_contract_bounds(&row, Purpose::ENCRYPTION, 0, "identity_pubkeys") }
                .expect("kind == 1 must still decode");
        assert_eq!(
            bounds,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(contract_id),
            })
        );

        row.contract_bounds_id = ptr::null();
        let mut err =
            unsafe { decode_contract_bounds(&row, Purpose::ENCRYPTION, 0, "identity_pubkeys") }
                .expect_err("kind == 1 must still reject a null contract id");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { platform_wallet_ffi_result_free(&mut err) };
    }

    #[test]
    fn decode_contract_bounds_kind_2_still_decodes_and_rejects_null_payloads() {
        let pk = [0x02u8; 33];
        let contract_id = [0x22u8; 32];
        let doc_type = CString::new("profile").expect("static string is valid CString");
        let mut row = ffi_row(0, &pk);
        row.contract_bounds_kind = 2;
        row.contract_bounds_id = contract_id.as_ptr();
        row.contract_bounds_document_type = doc_type.as_ptr();

        let bounds =
            unsafe { decode_contract_bounds(&row, Purpose::DECRYPTION, 0, "identity_pubkeys") }
                .expect("kind == 2 must still decode");
        assert_eq!(
            bounds,
            Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from(contract_id),
                document_type_name: "profile".to_string(),
            })
        );

        row.contract_bounds_id = ptr::null();
        let mut err =
            unsafe { decode_contract_bounds(&row, Purpose::DECRYPTION, 0, "identity_pubkeys") }
                .expect_err("kind == 2 must still reject a null contract id");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { platform_wallet_ffi_result_free(&mut err) };

        row.contract_bounds_id = contract_id.as_ptr();
        row.contract_bounds_document_type = ptr::null();
        let mut err =
            unsafe { decode_contract_bounds(&row, Purpose::DECRYPTION, 0, "identity_pubkeys") }
                .expect_err("kind == 2 must still reject a null document type");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { platform_wallet_ffi_result_free(&mut err) };
    }

    #[test]
    fn decode_identity_pubkeys_rejects_invalid_role_discriminants() {
        let pk = [0x02u8; 33];

        for (field, row) in [
            ("key_type", {
                let mut row = ffi_row(0, &pk);
                row.key_type = u8::MAX;
                row
            }),
            ("purpose", {
                let mut row = ffi_row(0, &pk);
                row.purpose = u8::MAX;
                row
            }),
            ("security_level", {
                let mut row = ffi_row(0, &pk);
                row.security_level = u8::MAX;
                row
            }),
        ] {
            let mut err = unsafe { decode_identity_pubkeys(&row, 1) }
                .expect_err("invalid role byte must be rejected");
            assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
            let message = unsafe { CStr::from_ptr(err.message) }
                .to_str()
                .expect("error message is UTF-8");
            assert!(message.contains(field), "{message}");
            unsafe { platform_wallet_ffi_result_free(&mut err) };
        }
    }

    /// The typed registration decodes its change output from storage bytes:
    /// a P2PQKH output passes the marshalling and the call goes on to the
    /// wallet lookup (here an unknown handle, so `NotFound`), while a
    /// malformed one is refused at the boundary with `ErrorInvalidParameter`.
    #[test]
    fn should_decode_a_typed_change_output_and_refuse_a_malformed_one() {
        // The secp256k1 generator, a valid compressed public key.
        let pubkey: [u8; 33] = [
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ];
        let rows = [ffi_row(0, &pubkey)];
        let inputs = [IdentityFundingInputFFI {
            address_type: 0,
            hash: [0x11; 20],
            credits: 1_000_000,
        }];
        let signer = crate::test_fixtures::refusing_signer();
        let register = |output: &[u8]| {
            let output = PlatformAddressDestinationCreditFFI {
                destination: crate::platform_address_types::PlatformAddressDestinationFFI {
                    bytes: output.as_ptr(),
                    len: output.len(),
                },
                credits: 5_000,
            };
            let mut out_id = [0u8; 32];
            let mut out_handle: Handle = 0;
            unsafe {
                platform_wallet_register_identity_with_signer_typed(
                    // No wallet is registered under this handle.
                    Handle::MAX,
                    0,
                    rows.as_ptr(),
                    rows.len(),
                    signer,
                    signer,
                    inputs.as_ptr(),
                    inputs.len(),
                    &output,
                    &mut out_id,
                    &mut out_handle,
                )
            }
        };

        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        let result = register(&p2pqkh);
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);

        let result = register(&p2pqkh[..21]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        let message = unsafe { CStr::from_ptr(result.message) }.to_string_lossy();
        assert!(
            message.starts_with("output: invalid platform address"),
            "{message}"
        );

        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    }

    /// Called from inside the runtime the registration blocks on, both
    /// registration exports refuse with `ErrorWalletOperation` instead of
    /// panicking there, and leave the identity outputs unwritten.
    #[test]
    fn should_refuse_a_registration_called_from_inside_the_runtime() {
        // The secp256k1 generator, a valid compressed public key.
        let pubkey: [u8; 33] = [
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ];
        let rows = [ffi_row(0, &pubkey)];
        let inputs = [IdentityFundingInputFFI {
            address_type: 0,
            hash: [0x11; 20],
            credits: 1_000_000,
        }];
        let fixed_output = IdentityFundingOutputFFI {
            has_output: false,
            address_type: 0,
            hash: [0; 20],
            credits: 0,
        };
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let results = crate::runtime::runtime().block_on(async {
            let mut typed_id = [0xEEu8; 32];
            let mut typed_handle: Handle = 77;
            let typed = unsafe {
                platform_wallet_register_identity_with_signer_typed(
                    Handle::MAX,
                    0,
                    rows.as_ptr(),
                    rows.len(),
                    signer,
                    signer,
                    inputs.as_ptr(),
                    inputs.len(),
                    std::ptr::null(),
                    &mut typed_id,
                    &mut typed_handle,
                )
            };
            let mut fixed_id = [0xEEu8; 32];
            let mut fixed_handle: Handle = 77;
            let fixed = unsafe {
                platform_wallet_register_identity_with_signer(
                    Handle::MAX,
                    0,
                    rows.as_ptr(),
                    rows.len(),
                    signer,
                    signer,
                    inputs.as_ptr(),
                    inputs.len(),
                    &fixed_output,
                    &mut fixed_id,
                    &mut fixed_handle,
                )
            };
            [
                (typed, typed_id, typed_handle),
                (fixed, fixed_id, fixed_handle),
            ]
        });
        for (result, id, handle) in results {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            let message = unsafe { CStr::from_ptr(result.message) }.to_string_lossy();
            assert!(
                message.contains("cannot block inside a Tokio runtime"),
                "{message}"
            );
            assert_eq!(id, [0xEE; 32]);
            assert_eq!(handle, 77);
        }
    }
}
