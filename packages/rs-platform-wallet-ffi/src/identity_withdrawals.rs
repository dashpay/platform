//! FFI bindings for reading where an identity's credit withdrawals to Core
//! stand.
//!
//! [`platform_wallet_identity_withdrawals`] calls
//! `platform_wallet::IdentityWallet::identity_withdrawals`, which reads the
//! identity's `withdrawal` documents from the withdrawals system contract with
//! proofs, every page at one block height, and returns the whole list, each
//! withdrawal once, most recently updated first. Rust decides everything a client
//! shows: the status, its label, and whether the withdrawal is final. This
//! module only flattens the typed rows into C structs.

use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::identity_withdrawals::{
    IdentityWithdrawal, RegisteredPayoutOutput, WithdrawalPayout,
};

use crate::check_ptr;
use crate::dpns_marketplace::publish_array;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// One Core payout output inside a registered multi-output masternode
/// withdrawal ([`IdentityWithdrawalFFI::outputs`]).
///
/// `destination` and `output_script` are owned by the parent
/// [`IdentityWithdrawalFFI`] row and freed by
/// [`platform_wallet_identity_withdrawals_free`].
#[repr(C)]
pub struct IdentityWithdrawalOutputFFI {
    /// Core address on the wallet's network, NUL-terminated UTF-8; null for a
    /// script that is not an address.
    pub destination: *const c_char,
    /// Core output script bytes. Null when empty.
    pub output_script: *const u8,
    /// Length of `output_script` in bytes.
    pub output_script_len: usize,
    /// Net Core payout amount for this output, in duffs.
    pub amount_duffs: u64,
}

impl IdentityWithdrawalOutputFFI {
    fn from_output(output: &RegisteredPayoutOutput) -> Self {
        let script = output.output_script.as_bytes();
        let (output_script, output_script_len) = if script.is_empty() {
            (ptr::null(), 0)
        } else {
            let boxed: Box<[u8]> = script.to_vec().into_boxed_slice();
            let len = boxed.len();
            (Box::into_raw(boxed).cast::<u8>().cast_const(), len)
        };
        Self {
            destination: output
                .destination
                .as_ref()
                .map(|address| owned_c_string(address.to_string()))
                .unwrap_or(ptr::null()),
            output_script,
            output_script_len,
            amount_duffs: output.amount_duffs,
        }
    }

    unsafe fn release_owned(&mut self) {
        if !self.destination.is_null() {
            drop(unsafe { CString::from_raw(self.destination.cast_mut()) });
            self.destination = ptr::null();
        }
        if !self.output_script.is_null() {
            drop(unsafe {
                Box::from_raw(ptr::slice_from_raw_parts_mut(
                    self.output_script.cast_mut(),
                    self.output_script_len,
                ))
            });
            self.output_script = ptr::null();
            self.output_script_len = 0;
        }
    }
}

/// One withdrawal of an identity to Core, as
/// [`platform_wallet_identity_withdrawals`] reports it.
///
/// `status_label`, `destination`, `output_script`, and `outputs` are owned by
/// the array and are read-only for the caller: do not modify a row, its
/// strings, its script, or its outputs, and release the whole array, unchanged,
/// with [`platform_wallet_identity_withdrawals_free`]. Each optional value is a
/// `has_*` flag and the value, which is meaningful only when the flag is set.
///
/// For legacy single-output withdrawals (`is_registered_payout == false`),
/// `destination` (null when the script is not an address) and `output_script`
/// describe the single payout destination, and `outputs` is null (`outputs_len == 0`).
///
/// For registered multi-output masternode withdrawals (`is_registered_payout == true`),
/// `destination` and `output_script` are null (`output_script_len == 0`) so callers
/// never misrepresent the full gross `amount` as paid to a single script; the exact
/// per-recipient breakdown is in `policy_commitment`, `core_fee_duffs`, and
/// `outputs[0..outputs_len]`.
#[repr(C)]
pub struct IdentityWithdrawalFFI {
    /// The id of the withdrawal document.
    pub id: [u8; 32],
    /// The identity the credits were withdrawn from.
    pub owner_id: [u8; 32],
    /// The credits withdrawn, before the Core transaction fee.
    pub amount: u64,
    /// The Core fee rate the withdrawal offered, in duffs per byte.
    pub core_fee_per_byte: u32,
    /// The withdrawals contract status code: 0 queued, 1 pooled,
    /// 2 broadcasted (Platform built the asset unlock transaction and queued
    /// it for a quorum to sign and for broadcast to Core; this status does not
    /// show whether either has happened), 3 complete (Platform saw the transaction in a chain-locked Core
    /// block), 4 expired, 5 failed.
    pub status: u8,
    /// The status as Rust names it ("Queued", "Pooled", ...), NUL-terminated
    /// UTF-8. Null only if the label could not be encoded.
    pub status_label: *const c_char,
    /// Whether the withdrawal reached a status it never leaves (complete or
    /// failed). An expired withdrawal is not final: Platform signs it again.
    pub is_final: bool,
    /// For legacy single-output withdrawals, the Core address on the wallet's
    /// network, NUL-terminated UTF-8; null for a non-address script or for a
    /// registered multi-output withdrawal.
    pub destination: *const c_char,
    /// For legacy single-output withdrawals, the Core output script bytes.
    /// Null when empty or for a registered multi-output withdrawal.
    pub output_script: *const u8,
    /// The length of `output_script` in bytes.
    pub output_script_len: usize,
    /// Platform pooled the withdrawal into an asset unlock transaction.
    pub has_transaction_index: bool,
    /// The index of that asset unlock transaction.
    pub transaction_index: u64,
    /// Platform built the asset unlock transaction.
    pub has_transaction_sign_height: bool,
    /// The Core chain-locked height Platform built the asset unlock
    /// transaction at (its request height). Not proof that a quorum signed
    /// it or that Core accepted it.
    pub transaction_sign_height: u32,
    /// When the withdrawal was submitted, block time in milliseconds.
    pub created_at_ms: u64,
    /// When its status last changed, block time in milliseconds.
    pub updated_at_ms: u64,
    /// Whether this row is a registered multi-output masternode payout
    /// (`kind == 1`). When true, `policy_commitment`, `core_fee_duffs`, and
    /// `outputs[0..outputs_len]` carry the typed payout breakdown.
    pub is_registered_payout: bool,
    /// SHA256d commitment of the enrolled payout policy when
    /// `is_registered_payout` is true; all zeroes otherwise.
    pub policy_commitment: [u8; 32],
    /// Exact Core transaction fee in duffs when `is_registered_payout` is
    /// true; 0 otherwise.
    pub core_fee_duffs: u32,
    /// Ordered per-recipient Core outputs when `is_registered_payout` is true;
    /// null otherwise.
    pub outputs: *const IdentityWithdrawalOutputFFI,
    /// Number of elements in `outputs`.
    pub outputs_len: usize,
}

/// Heap-allocate `s` as an owned C string, or null if it holds an interior
/// NUL (which neither a status label nor a Base58 address can).
pub(crate) fn owned_c_string(s: String) -> *const c_char {
    CString::new(s)
        .map(|c| CString::into_raw(c).cast_const())
        .unwrap_or(ptr::null())
}

impl IdentityWithdrawalFFI {
    /// Flatten a typed withdrawal. Allocates the label, address, script, and
    /// registered payout outputs; [`Self::release_owned`] frees them.
    fn from_withdrawal(withdrawal: &IdentityWithdrawal) -> Self {
        let (
            destination,
            output_script,
            output_script_len,
            is_registered_payout,
            policy_commitment,
            core_fee_duffs,
            outputs,
            outputs_len,
        ) = match &withdrawal.payout {
            WithdrawalPayout::SingleOutput {
                output_script: script_buf,
                destination,
            } => {
                let script = script_buf.as_bytes();
                let (output_script, output_script_len) = if script.is_empty() {
                    (ptr::null(), 0)
                } else {
                    let boxed: Box<[u8]> = script.to_vec().into_boxed_slice();
                    let len = boxed.len();
                    (Box::into_raw(boxed).cast::<u8>().cast_const(), len)
                };
                let destination = destination
                    .as_ref()
                    .map(|address| owned_c_string(address.to_string()))
                    .unwrap_or(ptr::null());
                (
                    destination,
                    output_script,
                    output_script_len,
                    false,
                    [0u8; 32],
                    0,
                    ptr::null(),
                    0,
                )
            }
            WithdrawalPayout::RegisteredPayout(details) => {
                let flattened_outputs: Box<[IdentityWithdrawalOutputFFI]> = details
                    .outputs
                    .iter()
                    .map(IdentityWithdrawalOutputFFI::from_output)
                    .collect::<Vec<_>>()
                    .into_boxed_slice();
                let outputs_len = flattened_outputs.len();
                let outputs = if outputs_len == 0 {
                    ptr::null()
                } else {
                    Box::into_raw(flattened_outputs)
                        .cast::<IdentityWithdrawalOutputFFI>()
                        .cast_const()
                };
                (
                    ptr::null(),
                    ptr::null(),
                    0,
                    true,
                    details.policy_commitment,
                    details.core_fee_duffs,
                    outputs,
                    outputs_len,
                )
            }
        };
        Self {
            id: withdrawal.id.to_buffer(),
            owner_id: withdrawal.owner_id.to_buffer(),
            amount: withdrawal.amount,
            core_fee_per_byte: withdrawal.core_fee_per_byte,
            status: u8::from(withdrawal.status),
            status_label: owned_c_string(withdrawal.status.to_string()),
            is_final: withdrawal.is_final(),
            destination,
            output_script,
            output_script_len,
            has_transaction_index: withdrawal.transaction_index.is_some(),
            transaction_index: withdrawal.transaction_index.unwrap_or_default(),
            has_transaction_sign_height: withdrawal.transaction_sign_height.is_some(),
            transaction_sign_height: withdrawal.transaction_sign_height.unwrap_or_default(),
            created_at_ms: withdrawal.created_at,
            updated_at_ms: withdrawal.updated_at,
            is_registered_payout,
            policy_commitment,
            core_fee_duffs,
            outputs,
            outputs_len,
        }
    }

    /// Free the strings, script, and registered payout outputs this row owns
    /// and null their slots, so a second release is a no-op. The pointers are
    /// read-only for the caller; only here are they turned back into the owned
    /// allocations.
    ///
    /// # Safety
    /// Each pointer must be null or an allocation [`Self::from_withdrawal`]
    /// made, with matching lengths.
    unsafe fn release_owned(&mut self) {
        for slot in [&mut self.status_label, &mut self.destination] {
            if !slot.is_null() {
                drop(unsafe { CString::from_raw(slot.cast_mut()) });
                *slot = ptr::null();
            }
        }
        if !self.output_script.is_null() {
            drop(unsafe {
                Box::from_raw(ptr::slice_from_raw_parts_mut(
                    self.output_script.cast_mut(),
                    self.output_script_len,
                ))
            });
            self.output_script = ptr::null();
            self.output_script_len = 0;
        }
        if !self.outputs.is_null() {
            let slice_ptr =
                ptr::slice_from_raw_parts_mut(self.outputs.cast_mut(), self.outputs_len);
            let slice = unsafe { &mut *slice_ptr };
            for output in slice.iter_mut() {
                unsafe { output.release_owned() };
            }
            drop(unsafe { Box::from_raw(slice_ptr) });
            self.outputs = ptr::null();
            self.outputs_len = 0;
        }
    }
}

/// Every withdrawal of `identity_id` to Core, each listed once, most
/// recently updated first, read with proofs from the withdrawals system
/// contract (protocol version 14 and later). Rust reads every page at one
/// block height; when no walk stays at one height in a few attempts the call
/// fails with an error the caller can retry by reading again. Any identity
/// can be asked for, not only the wallet's. Withdrawals from Platform
/// addresses and from the shielded pool are not found: the withdrawals
/// contract stores them under its own owner.
///
/// On success `*out_rows` / `*out_count` hold the rows (null and 0 when
/// there are none); release them with
/// [`platform_wallet_identity_withdrawals_free`]. Every supplied out slot is
/// reset before anything is checked, so an error, including a refused null
/// slot or a caught panic, leaves nothing to free.
///
/// # Safety
/// - `out_rows` and `out_count`, when not null, must be valid and writable.
///   A null one is refused with `ErrorNullPointer`.
/// - `identity_id`, when not null, must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_identity_withdrawals(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_rows: *mut *mut IdentityWithdrawalFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    // Reset the supplied slots before the guard, so even a refused call or a
    // caught panic leaves them empty.
    unsafe {
        if !out_rows.is_null() {
            *out_rows = ptr::null_mut();
        }
        if !out_count.is_null() {
            *out_count = 0;
        }
    }
    catch_panic_to_code(
        "platform_wallet_identity_withdrawals",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; read the withdrawals again.",
        || unsafe { identity_withdrawals_inner(wallet_handle, identity_id, out_rows, out_count) },
    )
}

/// The body of [`platform_wallet_identity_withdrawals`], run inside its panic
/// guard after the out slots were reset.
///
/// # Safety
/// As [`platform_wallet_identity_withdrawals`].
unsafe fn identity_withdrawals_inner(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_rows: *mut *mut IdentityWithdrawalFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_rows);
    check_ptr!(out_count);

    let id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });

    // Clone the identity wallet under the registry guard and run the network
    // read outside it, so the read does not hold the registry while it waits.
    let identity_wallet = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone())
    );
    let result = block_on_worker(async move { identity_wallet.identity_withdrawals(&id).await });
    let withdrawals = unwrap_result_or_return!(result);

    let rows: Vec<IdentityWithdrawalFFI> = withdrawals
        .iter()
        .map(IdentityWithdrawalFFI::from_withdrawal)
        .collect();
    unsafe { publish_array(rows, out_rows, out_count) };
    PlatformWalletFFIResult::ok()
}

/// Release an array [`platform_wallet_identity_withdrawals`] returned: every
/// row's label, address and script, then the array. No-op on null or
/// `count == 0`.
///
/// # Safety
/// `rows` must be null or an array this module returned with exactly
/// `count` elements, not previously freed, whose rows, strings and scripts
/// the caller did not modify.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_identity_withdrawals_free(
    rows: *mut IdentityWithdrawalFFI,
    count: usize,
) {
    if rows.is_null() || count == 0 {
        return;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(rows, count) };
    for row in slice.iter_mut() {
        unsafe { row.release_owned() };
    }
    drop(unsafe { Box::from_raw(slice as *mut [IdentityWithdrawalFFI]) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::platform::identity_withdrawals::RegisteredPayoutDetails;
    use dpp::dashcore::{Address, Network, PubkeyHash, ScriptBuf, ScriptHash};
    use dpp::prelude::Identifier;
    use dpp::system_data_contracts::withdrawals_contract::WithdrawalStatus;
    use std::ffi::CStr;

    fn withdrawal(status: WithdrawalStatus, output_script: ScriptBuf) -> IdentityWithdrawal {
        let destination = Address::from_script(&output_script, Network::Testnet).ok();
        IdentityWithdrawal {
            id: Identifier::from([1; 32]),
            owner_id: Identifier::from([2; 32]),
            amount: 150_000,
            core_fee_per_byte: 1,
            payout: WithdrawalPayout::SingleOutput {
                output_script,
                destination,
            },
            status,
            transaction_index: None,
            transaction_sign_height: None,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_600_000,
        }
    }

    fn p2pkh_script() -> ScriptBuf {
        ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([7; 20]))
    }

    fn read_c_string(ptr: *const c_char) -> Option<String> {
        (!ptr.is_null()).then(|| {
            unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .expect("UTF-8")
                .to_owned()
        })
    }

    /// Publish `rows` the way the entry point does and release them through
    /// the public destructor, so the tests use the real allocation shape.
    fn publish_and_free(rows: Vec<IdentityWithdrawalFFI>) {
        let mut out: *mut IdentityWithdrawalFFI = ptr::null_mut();
        let mut count = 0usize;
        unsafe {
            publish_array(rows, &mut out, &mut count);
            platform_wallet_identity_withdrawals_free(out, count);
        }
    }

    #[test]
    fn should_accept_null_and_empty_arrays_in_the_free_function() {
        unsafe {
            platform_wallet_identity_withdrawals_free(ptr::null_mut(), 0);
            platform_wallet_identity_withdrawals_free(ptr::null_mut(), 3);
        }
        publish_and_free(Vec::new());
    }

    #[test]
    fn should_flatten_a_queued_withdrawal_with_its_destination_and_no_core_transaction() {
        let script = p2pkh_script();
        let typed = withdrawal(WithdrawalStatus::QUEUED, script.clone());
        let row = IdentityWithdrawalFFI::from_withdrawal(&typed);

        assert_eq!(row.id, [1; 32]);
        assert_eq!(row.owner_id, [2; 32]);
        assert_eq!(row.amount, 150_000);
        assert_eq!(row.core_fee_per_byte, 1);
        assert_eq!(row.status, 0);
        assert_eq!(read_c_string(row.status_label).as_deref(), Some("Queued"));
        assert!(!row.is_final);
        assert_eq!(
            read_c_string(row.destination),
            typed.single_destination().map(ToString::to_string)
        );
        let bytes = unsafe { std::slice::from_raw_parts(row.output_script, row.output_script_len) };
        assert_eq!(bytes, script.as_bytes());
        assert!(!row.is_registered_payout);
        assert_eq!(row.policy_commitment, [0u8; 32]);
        assert_eq!(row.core_fee_duffs, 0);
        assert!(row.outputs.is_null());
        assert_eq!(row.outputs_len, 0);
        assert!(!row.has_transaction_index);
        assert_eq!(row.transaction_index, 0);
        assert!(!row.has_transaction_sign_height);
        assert_eq!(row.transaction_sign_height, 0);
        assert_eq!(row.created_at_ms, 1_700_000_000_000);
        assert_eq!(row.updated_at_ms, 1_700_000_600_000);

        publish_and_free(vec![row]);
    }

    #[test]
    fn should_carry_the_core_transaction_and_rust_finality_for_each_status() {
        let cases = [
            (WithdrawalStatus::POOLED, 1u8, "Pooled", false),
            (WithdrawalStatus::BROADCASTED, 2, "Broadcasted", false),
            (WithdrawalStatus::COMPLETE, 3, "Complete", true),
            (WithdrawalStatus::EXPIRED, 4, "Expired", false),
            (WithdrawalStatus::FAILED, 5, "Failed", true),
        ];
        let rows = cases
            .iter()
            .map(|&(status, code, label, is_final)| {
                let mut typed = withdrawal(status, p2pkh_script());
                typed.transaction_index = Some(42);
                typed.transaction_sign_height = Some(1_234_567);
                let row = IdentityWithdrawalFFI::from_withdrawal(&typed);
                assert_eq!(row.status, code);
                assert_eq!(read_c_string(row.status_label).as_deref(), Some(label));
                assert_eq!(row.is_final, is_final, "{label}");
                assert!(row.has_transaction_index);
                assert_eq!(row.transaction_index, 42);
                assert!(row.has_transaction_sign_height);
                assert_eq!(row.transaction_sign_height, 1_234_567);
                row
            })
            .collect();

        publish_and_free(rows);
    }

    #[test]
    fn should_leave_the_destination_null_for_a_script_that_is_not_an_address() {
        let row = IdentityWithdrawalFFI::from_withdrawal(&withdrawal(
            WithdrawalStatus::QUEUED,
            ScriptBuf::from_bytes(vec![0x6a; 23]),
        ));
        assert!(row.destination.is_null());
        assert_eq!(row.output_script_len, 23);

        publish_and_free(vec![row]);
    }

    #[test]
    fn should_reset_the_supplied_count_when_the_rows_slot_is_null() {
        let identity_id = [1u8; 32];
        let mut count = 7usize;

        let result = unsafe {
            platform_wallet_identity_withdrawals(
                Handle::MAX,
                identity_id.as_ptr(),
                ptr::null_mut(),
                &mut count,
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(count, 0);
    }

    #[test]
    fn should_reset_the_supplied_rows_when_the_count_slot_is_null() {
        let identity_id = [1u8; 32];
        // A non-null value the call must overwrite; never dereferenced.
        let mut rows: *mut IdentityWithdrawalFFI = ptr::NonNull::dangling().as_ptr();

        let result = unsafe {
            platform_wallet_identity_withdrawals(
                Handle::MAX,
                identity_id.as_ptr(),
                &mut rows,
                ptr::null_mut(),
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(rows.is_null());
    }

    #[test]
    fn should_flatten_registered_payout_withdrawal_without_misrepresenting_single_destination() {
        let script_a = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x11; 20]));
        let script_b = ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0x22; 20]));
        let addr_a = Address::from_script(&script_a, Network::Testnet).expect("p2pkh addr");
        let addr_b = Address::from_script(&script_b, Network::Testnet).expect("p2sh addr");
        let commitment = [0xab; 32];
        let typed = IdentityWithdrawal {
            id: Identifier::from([9; 32]),
            owner_id: Identifier::from([8; 32]),
            amount: 100_000_000,
            core_fee_per_byte: 2,
            payout: WithdrawalPayout::RegisteredPayout(RegisteredPayoutDetails {
                policy_commitment: commitment,
                core_fee_duffs: 444,
                outputs: vec![
                    RegisteredPayoutOutput {
                        output_script: script_a.clone(),
                        destination: Some(addr_a.clone()),
                        amount_duffs: 59_733,
                    },
                    RegisteredPayoutOutput {
                        output_script: script_b.clone(),
                        destination: Some(addr_b.clone()),
                        amount_duffs: 39_823,
                    },
                ],
            }),
            status: WithdrawalStatus::POOLED,
            transaction_index: Some(12),
            transaction_sign_height: Some(500),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_001_000,
        };

        let row = IdentityWithdrawalFFI::from_withdrawal(&typed);
        // Single-output slots must stay null/empty so legacy readers never show
        // full gross amount paid to the first script.
        assert!(row.destination.is_null());
        assert!(row.output_script.is_null());
        assert_eq!(row.output_script_len, 0);
        assert!(row.is_registered_payout);
        assert_eq!(row.policy_commitment, commitment);
        assert_eq!(row.core_fee_duffs, 444);
        assert!(!row.outputs.is_null());
        assert_eq!(row.outputs_len, 2);

        let outputs = unsafe { std::slice::from_raw_parts(row.outputs, row.outputs_len) };
        assert_eq!(
            read_c_string(outputs[0].destination),
            Some(addr_a.to_string())
        );
        assert_eq!(
            unsafe {
                std::slice::from_raw_parts(outputs[0].output_script, outputs[0].output_script_len)
            },
            script_a.as_bytes()
        );
        assert_eq!(outputs[0].amount_duffs, 59_733);

        assert_eq!(
            read_c_string(outputs[1].destination),
            Some(addr_b.to_string())
        );
        assert_eq!(
            unsafe {
                std::slice::from_raw_parts(outputs[1].output_script, outputs[1].output_script_len)
            },
            script_b.as_bytes()
        );
        assert_eq!(outputs[1].amount_duffs, 39_823);

        publish_and_free(vec![row]);
    }

    #[test]
    fn should_answer_an_unknown_wallet_as_not_found_with_empty_outputs() {
        let identity_id = [1u8; 32];
        let mut rows: *mut IdentityWithdrawalFFI = ptr::NonNull::dangling().as_ptr();
        let mut count = 7usize;

        let result = unsafe {
            platform_wallet_identity_withdrawals(
                Handle::MAX,
                identity_id.as_ptr(),
                &mut rows,
                &mut count,
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(rows.is_null());
        assert_eq!(count, 0);
    }
}
