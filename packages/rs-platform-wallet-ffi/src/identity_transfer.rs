//! FFI bindings for identity → identity credit transfer + identity →
//! platform-address credit transfer driven by an external `SignerHandle`.
//!
//! Every identity-state-transition signature crosses the FFI through
//! the supplied `signer_handle` (typically the iOS-side `KeychainSigner`),
//! so the wallet's own seed never participates Rust-side. This unblocks
//! watch-only wallets and avoids the inner-lock deadlock the legacy path
//! hit when its derivation tried to `blocking_read` the wallet manager
//! from inside a Tokio worker.
//!
//! Entry points:
//! - [`platform_wallet_transfer_credits_with_signer`] — identity → identity
//!   transfer.
//! - [`platform_wallet_transfer_credits_to_addresses_with_signer`] —
//!   identity → platform addresses transfer (1+ recipients).

use std::collections::BTreeMap;
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::pending_operations::PENDING_OPERATION_PANIC_GUIDANCE;
use crate::platform_address_types::{
    parse_destination_credits, PlatformAddressDestinationCreditFFI,
};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::*;
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// One recipient of a credit transfer-to-addresses call.
///
/// Mirrors the platform-address-side `AddressBalanceEntryFFI` shape
/// but stripped down — only `address_type`, `hash`, and `credits` are
/// needed for the identity-side transfer (no nonce; the SDK fetches
/// it). `address_type` discriminates: `0 = P2PKH`, `1 = P2SH`.
#[repr(C)]
pub struct PlatformAddressCreditOutputFFI {
    pub address_type: u8,
    pub hash: [u8; 20],
    pub credits: u64,
}

/// Transfer `amount` credits from `from_identity_id`, an identity the
/// wallet manages, to `to_identity_id`, signing with `signer_handle`.
///
/// Wraps
/// [`PlatformWallet::transfer_identity_credits`](platform_wallet::PlatformWallet::transfer_identity_credits).
/// Success means the transfer executed. The sender's proved balance reaches
/// the host through `on_persist_identities_fn`, usually before this returns.
/// When reading or storing it fails, the operation stays open and does it
/// later.
///
/// The transfer is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are
/// kept before they are first sent, the same bytes are sent again after a
/// restart, and the host hears through `on_pending_operation_resolved_fn`
/// when its outcome is proved. So besides its own errors it answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier credit transfer of
///   this sender was sent and its outcome is not known yet, whoever it is
///   to. Nothing was signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier credit transfer of
///   this sender turns out to have executed. Nothing was signed; calling
///   again transfers again.
/// - `ErrorPendingOperationStore` (103): the operation could not be
///   recorded, so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier credit transfer of
///   this sender was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   transfers.
///
/// A panic in the call, where panics unwind, is reported as
/// `ErrorTransactionBroadcastUnconfirmed` (20), maybe sent. Check the
/// pending-operations list for a record and its outcome. A record that is
/// only dispatched does not establish whether the transfer was sent: it is
/// marked so before the first send, and a panic can come in between.
///
/// An error whose delivery class is "maybe sent" usually leaves the
/// operation open: the host must not transfer again on its own, and a
/// second call is refused with 101 until the first is resolved. The class
/// does not say whether the record is open; the pending-operations list
/// does.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `from_identity_id` / `to_identity_id` must each point at a 32-byte
///   buffer for the duration of the call.
/// - `signer_handle` must be a valid, non-destroyed handle produced by
///   `dash_sdk_signer_create_with_ctx` (typically `KeychainSigner.handle`).
///   Caller retains ownership; this function does NOT destroy it.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_with_signer(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_identity_id: *const u8,
    amount: u64,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_credits(
                wallet_handle,
                from_identity_id,
                to_identity_id,
                amount,
                signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_transfer_credits_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_with_signer_with_wait_result(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_identity_id: *const u8,
    amount: u64,
    signer_handle: *mut SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_credits(
                wallet_handle,
                from_identity_id,
                to_identity_id,
                amount,
                signer_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_transfer_credits_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn transfer_credits(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_identity_id: *const u8,
    amount: u64,
    signer_handle: *mut SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));
    let to_id = unwrap_result_or_return!(read_identifier(to_identity_id));

    // Round-trip the signer pointer through `usize` so the spawned
    // future has a `Send + 'static` capture (raw pointers are `!Send`,
    // but `usize` is). The `VTableSigner`'s `Inner::Callback { ctx,
    // vtable }` is `Send + Sync` (see the unsafe impls in
    // `rs-sdk-ffi/src/signer.rs`).
    let signer_addr = signer_handle as usize;

    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone()));
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        wallet
            .transfer_identity_credits(&from_id, &to_id, amount, signer, None)
            .await
    });
    keep(evidence, unwrap_result_or_return!(result));
    PlatformWalletFFIResult::ok()
}

/// Transfer credits from `from_identity_id` to a set of
/// [`PlatformAddressCreditOutputFFI`] recipients using the supplied
/// `signer_handle`.
///
/// Wraps
/// [`PlatformWallet::transfer_identity_credits_to_addresses`](platform_wallet::PlatformWallet::transfer_identity_credits_to_addresses).
/// Success means the transfer executed. `out_new_balance` (when non-null)
/// receives the sender's balance after it, which reaches the host through
/// `on_persist_identities_fn` too. When the transfer is proved to have
/// executed and its balance could not be read or stored yet, both can still
/// show the one from before: the operation stays open and stores it later.
/// Recipients that belong to the wallet show their new balances at once
/// when the transfer's own result proved them, and after the next address
/// sync otherwise.
///
/// The transfer is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are
/// kept before they are first sent, the same bytes are sent again after a
/// restart, and the host hears through `on_pending_operation_resolved_fn`
/// when its outcome is proved. So besides its own errors it answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier credit transfer of
///   this sender to Platform addresses was sent and its outcome is not known
///   yet, whichever addresses it pays. Nothing was signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier credit transfer of
///   this sender to Platform addresses turns out to have executed. Nothing
///   was signed; calling again transfers again.
/// - `ErrorPendingOperationStore` (103): the operation could not be
///   recorded, so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier credit transfer of
///   this sender to Platform addresses was closed by this call with nothing
///   to show whether it executed. Nothing was signed. The refusal is made
///   once; calling again transfers.
///
/// A panic in the call and an error whose delivery class is "maybe sent" are
/// to be handled as for [`platform_wallet_transfer_credits_with_signer`].
///
/// ## Protocol version 16
///
/// `outputs` name P2PKH or P2SH addresses only (a 20-byte hash), and from
/// protocol version 16 neither may be credited, so this entry point then
/// pays to no accepted address. Use
/// [`platform_wallet_transfer_credits_to_addresses_with_signer_typed`],
/// whose recipients carry an address of any type.
///
/// # Safety
/// Same null/lifetime rules as
/// [`platform_wallet_transfer_credits_with_signer`]. Additionally
/// `outputs` must point at a valid `[PlatformAddressCreditOutputFFI;
/// outputs_count]` array for the duration of the call (caller retains
/// ownership of the underlying buffers).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressCreditOutputFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_to_addresses_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_credits_to_listed_addresses(
                wallet_handle,
                from_identity_id,
                outputs,
                outputs_count,
                signer_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_transfer_credits_to_addresses_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer_with_wait_result(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressCreditOutputFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_to_addresses_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_credits_to_listed_addresses(
                wallet_handle,
                from_identity_id,
                outputs,
                outputs_count,
                signer_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_transfer_credits_to_addresses_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn transfer_credits_to_listed_addresses(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressCreditOutputFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(outputs);
    if outputs_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`outputs_count` is zero",
        );
    }

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));

    let entries = slice::from_raw_parts(outputs, outputs_count);
    let mut output_map: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    for entry in entries {
        let address = match entry.address_type {
            0 => PlatformAddress::P2pkh(entry.hash),
            1 => PlatformAddress::P2sh(entry.hash),
            _ => {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    "invalid address_type (expected 0 or 1)",
                );
            }
        };
        output_map.insert(address, entry.credits);
    }

    transfer_credits_to_addresses(
        wallet_handle,
        from_id,
        output_map,
        signer_handle,
        out_new_balance,
        evidence,
    )
}

/// Transfer credits from `from_identity_id` to recipients of any address
/// type, using the supplied `signer_handle`.
///
/// Identical to
/// [`platform_wallet_transfer_credits_to_addresses_with_signer`] except for
/// `outputs`: each names its recipient as a
/// [`PlatformAddressDestinationFFI`](crate::platform_address_types::PlatformAddressDestinationFFI)
/// (the address's storage bytes, 21 or 33 bytes), so a P2PQKH or P2PQSH address can be paid. Rust decodes every
/// recipient and refuses a malformed one, or one named twice, with
/// `ErrorInvalidParameter` before anything is recorded or signed. Whether an address of
/// the decoded type may be credited is the protocol's decision: from
/// protocol version 16 a P2PKH or P2SH recipient is refused with consensus
/// error 10830.
///
/// How many recipients a transfer needs is not decided here either: an
/// empty list (`outputs_count == 0`, `outputs` then may be null) goes to the
/// payment API, which refuses it before anything is recorded or signed.
///
/// # Safety
/// Same null/lifetime rules as
/// [`platform_wallet_transfer_credits_with_signer`]. Additionally
/// `outputs` must point at `outputs_count` valid
/// [`PlatformAddressDestinationCreditFFI`] values (or be null when
/// `outputs_count` is 0), each destination's bytes readable for its length
/// for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer_typed(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_to_addresses_with_signer_typed",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_credits_to_typed_addresses(
                wallet_handle,
                from_identity_id,
                outputs,
                outputs_count,
                signer_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_transfer_credits_to_addresses_with_signer_typed`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer_typed_with_wait_result(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_transfer_credits_to_addresses_with_signer_typed",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_credits_to_typed_addresses(
                wallet_handle,
                from_identity_id,
                outputs,
                outputs_count,
                signer_handle,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_transfer_credits_to_addresses_with_signer_typed`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn transfer_credits_to_typed_addresses(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));
    let output_map = unwrap_result_or_return!(parse_destination_credits(outputs, outputs_count));

    transfer_credits_to_addresses(
        wallet_handle,
        from_id,
        output_map,
        signer_handle,
        out_new_balance,
        evidence,
    )
}

/// Body of the transfer-to-addresses exports, from the decoded recipients
/// on.
///
/// # Safety
/// `signer_handle` and `out_new_balance` as on
/// [`platform_wallet_transfer_credits_to_addresses_with_signer`].
unsafe fn transfer_credits_to_addresses(
    wallet_handle: Handle,
    from_id: Identifier,
    output_map: BTreeMap<PlatformAddress, Credits>,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // Blocking on the runtime panics inside a Tokio context (a wallet
    // callback runs on it), and the panic cannot unwind through `extern "C"`:
    // refused before anything is signed.
    if let Err(result) = ensure_not_on_runtime("identity credit transfer to addresses") {
        return result;
    }

    let signer_addr = signer_handle as usize;

    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone()));
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        wallet
            .transfer_identity_credits_to_addresses(&from_id, output_map, signer, None)
            .await
    });
    let new_balance = keep(evidence, unwrap_result_or_return!(result));
    if !out_new_balance.is_null() {
        *out_new_balance = new_balance;
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_address_types::PlatformAddressDestinationFFI;
    use std::ffi::CStr;

    fn output(bytes: &[u8]) -> PlatformAddressDestinationCreditFFI {
        PlatformAddressDestinationCreditFFI {
            destination: PlatformAddressDestinationFFI {
                bytes: bytes.as_ptr(),
                len: bytes.len(),
            },
            credits: 1_000,
        }
    }

    fn transfer(outputs: &[PlatformAddressDestinationCreditFFI]) -> PlatformWalletFFIResult {
        let from = [7u8; 32];
        let signer = crate::test_fixtures::refusing_signer();
        let mut new_balance = 0u64;
        let result = unsafe {
            platform_wallet_transfer_credits_to_addresses_with_signer_typed(
                // No wallet is registered under this handle.
                Handle::MAX,
                from.as_ptr(),
                outputs.as_ptr(),
                outputs.len(),
                signer,
                &mut new_balance,
            )
        };
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        result
    }

    fn message(result: &PlatformWalletFFIResult) -> String {
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }

    /// Recipients of both storage lengths pass the typed export's
    /// marshalling and the call goes on to the wallet lookup (an unknown
    /// handle here, so `NotFound`). A malformed recipient, or one named
    /// twice, is refused at the boundary with `ErrorInvalidParameter`.
    #[test]
    fn should_decode_typed_recipients_and_refuse_malformed_or_repeated_ones() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let result = transfer(&[output(&p2pqkh), output(&p2pkh)]);
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);

        let result = transfer(&[output(&p2pkh), output(&p2pqkh[..32])]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(
            message(&result).starts_with("output 1: invalid platform address"),
            "{}",
            message(&result)
        );

        let result = transfer(&[output(&p2pqkh), output(&p2pqkh)]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(message(&result), "Duplicate output address");
    }

    /// A host signer that answers every `can_sign_with` with `true` and
    /// fails every signature: enough for a call to pick a signing key and
    /// stop before anything is signed.
    fn key_holding_signer() -> *mut SignerHandle {
        unsafe extern "C" fn sign(
            _signer: *const std::ffi::c_void,
            _pubkey: *const u8,
            _pubkey_len: usize,
            _key_type: u8,
            _data: *const u8,
            _data_len: usize,
            completion_ctx: *mut std::ffi::c_void,
            completion: rs_sdk_ffi::SignCompletionCallback,
        ) {
            completion(completion_ctx, std::ptr::null(), 0, 1, std::ptr::null());
        }
        unsafe extern "C" fn can_sign(
            _signer: *const std::ffi::c_void,
            _pubkey: *const u8,
            _pubkey_len: usize,
            _key_type: u8,
        ) -> bool {
            true
        }
        unsafe { rs_sdk_ffi::dash_sdk_signer_create(sign, can_sign, None) }
    }

    /// How many recipients a transfer needs is the payment API's rule, not
    /// the binding's: an empty list, passed as `(NULL, 0)`, passes the typed
    /// export and the wallet's lookups (a wallet holding the sender, with a
    /// TRANSFER key the signer holds) and is refused by the rule every node
    /// runs, before a nonce is fetched or anything is recorded or signed.
    #[test]
    fn should_hand_an_empty_recipient_list_to_the_payment_api() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
        use dpp::platform_value::BinaryData;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let manager = crate::test_fixtures::mock_manager();
        let wallet = crate::runtime::runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[9; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let identity_id = Identifier::from([0xB3; 32]);
        let key = secp256k1::PublicKey::from_secret_key(
            &secp256k1::SecretKey::from_secret_bytes([4; 32]).expect("a secret key"),
        );
        let identity = Identity::V0(IdentityV0 {
            id: identity_id,
            public_keys: [(
                0,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_SECP256K1,
                    read_only: false,
                    data: BinaryData::new(key.serialize().to_vec()),
                    disabled_at: None,
                }),
            )]
            .into_iter()
            .collect(),
            balance: 1_000_000,
            revision: 0,
        });
        crate::runtime::runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
        });
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
        let signer = key_holding_signer();
        let mut new_balance = 0xAAu64;

        let result = unsafe {
            platform_wallet_transfer_credits_to_addresses_with_signer_typed(
                handle,
                identity_id.to_buffer().as_ptr(),
                std::ptr::null(),
                0,
                signer,
                &mut new_balance,
            )
        };
        PLATFORM_WALLET_STORAGE.remove(handle);
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };

        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_ne!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(
            message(&result).contains("State transition must have at least one output"),
            "{}",
            message(&result)
        );
        assert_eq!(result.consensus_code, 10_804);
        assert_eq!(new_balance, 0xAA, "a refused transfer reports no balance");
    }

    /// Called from inside the runtime the transfer blocks on, both exports
    /// refuse with `ErrorWalletOperation` instead of panicking there (the
    /// panic could not unwind through `extern "C"`).
    #[test]
    fn should_refuse_a_transfer_called_from_inside_the_runtime() {
        let from = [7u8; 32];
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        let typed_outputs = [output(&p2pqkh)];
        let fixed_outputs = [PlatformAddressCreditOutputFFI {
            address_type: 0,
            hash: [0x11; 20],
            credits: 1_000,
        }];
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let (typed, fixed) = crate::runtime::runtime().block_on(async {
            let typed = unsafe {
                platform_wallet_transfer_credits_to_addresses_with_signer_typed(
                    Handle::MAX,
                    from.as_ptr(),
                    typed_outputs.as_ptr(),
                    typed_outputs.len(),
                    signer,
                    std::ptr::null_mut(),
                )
            };
            let fixed = unsafe {
                platform_wallet_transfer_credits_to_addresses_with_signer(
                    Handle::MAX,
                    from.as_ptr(),
                    fixed_outputs.as_ptr(),
                    fixed_outputs.len(),
                    signer,
                    std::ptr::null_mut(),
                )
            };
            (typed, fixed)
        });
        for result in [typed, fixed] {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert!(
                message(&result).contains("cannot block inside a Tokio runtime"),
                "{}",
                message(&result)
            );
        }
    }
}
