//! FFI bindings for document create operations on `IdentityWallet`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use dash_sdk::drive::query::document_history_drive_query::DocumentHistoryState;
use dpp::document::{Document, DocumentV0Getters};
use dpp::prelude::Identifier;
use dpp::serialization::JsonConvertible;
use platform_wallet::wallet::identity::network::{
    DocumentEraseNotSubmittedReason, DocumentEraseOutcome, DocumentLifecycleObservation,
};
use platform_wallet::{PlatformWalletError, Written};
use rs_sdk_ffi::{
    convert_action_fee_agreement, DashSDKDocumentActionFeeAgreement, SignerHandle, VTableSigner,
};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Create + broadcast a new document on `contract_id`'s
/// `document_type_name`, owned by `owner_identity_id`, signed via the
/// external `signer_handle`.
///
/// Goes through `IdentityWallet::create_document_with_signer`, which
/// fetches the on-chain contract, builds a revision-1 document from the
/// supplied `properties_json`, selects an AUTHENTICATION + ECDSA key
/// from the in-process `IdentityManager` whose security level satisfies
/// the document type's requirement, broadcasts on the platform-wallet
/// 8 MB worker stack (required to avoid the GroveDB proof-verification
/// stack overflow), and waits for the confirmed document.
///
/// On success the confirmed document's 32-byte id is written to
/// `out_document_id`, and a NUL-terminated, owned UTF-8 JSON string of
/// the confirmed document is written to `*out_document_json`. The JSON
/// matches a document entry in `dash_sdk_document_search`. System IDs and
/// identifier properties are base58 strings, and other byte arrays are
/// base64 strings. `$formatVersion` is present and unset system fields are
/// `null`. Swift persists this body verbatim so the local cache matches a
/// later search result.
/// Ownership of the JSON transfers to the caller, who MUST release it
/// with `platform_wallet_string_free`. On any error `*out_document_json`
/// is left null.
///
/// The signature never crosses into Swift logic — it routes back
/// through the supplied `signer_handle` (typically
/// `KeychainSigner.handle`); the caller retains ownership of the
/// signer.
///
/// `properties_json` is a NUL-terminated UTF-8 JSON object keyed by
/// property name. Byte-array fields are passed as hex (or base64)
/// strings and identifier fields as base58 (or hex) strings; the
/// schema-driven sanitize step on the Rust side converts them to the
/// protocol's native types. Pass `"{}"` for a document type with no
/// required properties.
///
/// `contest_fund` is the most, in credits, a contested document pays
/// into the contest it joins (the fund to join doubles once a contest
/// holds 250 contenders and again for every 50 more). `0` states the
/// fund to join read just before the document is submitted. A document
/// that joins no contest ignores it.
///
/// `action_fee_agreement` is what the owner agrees to pay in action fees
/// (protocol version 14). Null agrees to nothing, and Platform then refuses
/// the write where the document type charges for the action; one on an
/// action that is not charged is ignored. When non-null it must be readable
/// for the duration of the call. Take it from
/// `dash_sdk_document_action_fee_quote` over the contract the user was
/// shown: this call fetches the contract again and builds no agreement from
/// it, so a fee that is not the one shown is refused instead of paid.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_document_with_signer(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    properties_json: *const c_char,
    contest_fund: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_create_document_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            create_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                properties_json,
                contest_fund,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_create_document_with_signer`]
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
pub unsafe extern "C" fn platform_wallet_create_document_with_signer_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    properties_json: *const c_char,
    contest_fund: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_create_document_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            create_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                properties_json,
                contest_fund,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_create_document_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn create_document(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    properties_json: *const c_char,
    contest_fund: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(properties_json);
    check_ptr!(out_document_id);
    check_ptr!(out_document_json);

    // Initialize the JSON out-param to null up front so every early
    // error return leaves it null without per-branch bookkeeping.
    *out_document_json = ptr::null_mut();

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();
    let properties_str = unwrap_result_or_return!(CStr::from_ptr(properties_json).to_str());
    let contest_fund = if contest_fund == 0 {
        None
    } else {
        Some(contest_fund)
    };

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;
    let owner_id_for_async = owner_id;
    let contract_id_for_async = contract_id_value;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<ConfirmedDocument, PlatformWalletError> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let confirmed = identity_wallet
                .create_document_with_signer(
                    &owner_id_for_async,
                    &contract_id_for_async,
                    &document_type_str,
                    properties_str,
                    contest_fund,
                    action_fee_agreement,
                    signer,
                )
                .await?;
            // Serialize the confirmed document to its canonical query-side
            // JSON — the same representation a DOC-01 list query returns —
            // so the persisted body matches what a later query yields.
            Ok(confirmed.map(id_and_json))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let (document_id, document_json) = keep(evidence, unwrap_result_or_return!(result));

    // Allocate the owned C string for the JSON body. A NUL byte inside
    // the JSON would be a serializer bug, but guard against it rather
    // than panicking across the FFI boundary.
    let document_json = unwrap_result_or_return!(paid_output(
        document_json,
        PlatformWalletFFIResultCode::ErrorSerialization,
        "the confirmed document could not be written as JSON"
    ));
    let json_cstring = unwrap_result_or_return!(paid_output_c_string(
        document_json,
        "the confirmed document JSON contained an interior NUL"
    ));

    let bytes = document_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    // Transfer ownership of the JSON to the caller (freed via
    // `platform_wallet_string_free`). Written last so the id out-param
    // and the JSON are populated together on the success path.
    *out_document_json = json_cstring;
    PlatformWalletFFIResult::ok()
}

/// A confirmed document as a write hands it to the host, its id and its JSON, with the
/// evidence of the write's wait.
type ConfirmedDocument = Written<(Identifier, Result<String, PlatformWalletError>)>;

/// The id of a confirmed document and its JSON ([`confirmed_document_to_json`]).
fn id_and_json(confirmed: Document) -> (Identifier, Result<String, PlatformWalletError>) {
    (confirmed.id(), confirmed_document_to_json(&confirmed))
}

/// Serialize a confirmed document in the same form as a `dash_sdk_document_search`
/// entry. DPP's human-readable JSON preserves base58 identifiers in system fields
/// and properties, including inside objects and arrays. Other byte arrays use base64.
pub(crate) fn confirmed_document_to_json(
    document: &Document,
) -> Result<String, PlatformWalletError> {
    let json_value = document.to_json().map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to convert confirmed document to JSON: {e}"
        ))
    })?;
    serde_json::to_string(&json_value).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to serialize confirmed document JSON: {e}"
        ))
    })
}

/// Replace + broadcast `document_id`'s properties on `contract_id`'s
/// `document_type_name`, owned by `owner_identity_id`, signed via the
/// external `signer_handle`.
///
/// Goes through `IdentityWallet::replace_document_with_signer`, which
/// fetches the current document, applies `properties_json` (schema-
/// sanitized), bumps the revision, selects the owner's AUTHENTICATION
/// key that the document type's security level allows and the signer
/// can sign with, broadcasts on the platform-wallet 8 MB worker stack,
/// and waits for the confirmed document.
///
/// On a document type with permissions (protocol version 16) `owner_identity_id` may be an
/// identity of the wallet the type's rules may grant the action on a document it does not
/// own: the write is then signed as that identity, and Platform judges the rules. On such a
/// type the returned document is the state the write was proved to leave, not proof that
/// this submission executed.
///
/// On success the confirmed document's 32-byte id is written to
/// `out_document_id`, and a NUL-terminated, owned canonical-document
/// JSON string is written to `*out_document_json` (release with
/// `platform_wallet_string_free`). On any error `*out_document_json`
/// is left null. `properties_json` is the full replacement property
/// object, same hex/base58 encoding rules as the create path.
///
/// `action_fee_agreement` is what the signing identity agrees to pay for the replace, as
/// [`platform_wallet_create_document_with_signer`] takes it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_replace(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_replace",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            replace_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                properties_json,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_replace`]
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
pub unsafe extern "C" fn platform_wallet_document_replace_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_replace",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            replace_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                properties_json,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_replace`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn replace_document(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(properties_json);
    check_ptr!(out_document_id);
    check_ptr!(out_document_json);
    *out_document_json = ptr::null_mut();

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();
    let properties_str = unwrap_result_or_return!(CStr::from_ptr(properties_json).to_str());

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<ConfirmedDocument, PlatformWalletError> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let confirmed = identity_wallet
                .replace_document_with_signer(
                    &owner_id,
                    &contract_id_value,
                    &document_type_str,
                    &document_id_value,
                    properties_str,
                    action_fee_agreement,
                    signer,
                )
                .await?;
            Ok(confirmed.map(id_and_json))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let (confirmed_id, document_json) = keep(evidence, unwrap_result_or_return!(result));

    let document_json = unwrap_result_or_return!(paid_output(
        document_json,
        PlatformWalletFFIResultCode::ErrorSerialization,
        "the confirmed document could not be written as JSON"
    ));
    let json_cstring = unwrap_result_or_return!(paid_output_c_string(
        document_json,
        "the confirmed document JSON contained an interior NUL"
    ));
    let bytes = confirmed_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    *out_document_json = json_cstring;
    PlatformWalletFFIResult::ok()
}

/// Delete + broadcast `document_id` on `contract_id`'s
/// `document_type_name`, owned by `owner_identity_id`, signed via the
/// external `signer_handle` with the owner's AUTHENTICATION key that the
/// document type's security level allows and the signer can sign with.
///
/// Goes through `IdentityWallet::delete_document_with_signer`. On
/// success the deleted document's 32-byte id is written to
/// `out_document_id`. Delete returns no document body, so there is no
/// JSON out-param — Swift removes the local row by id.
///
/// `action_fee_agreement` is what the owner agrees to pay for the delete, as
/// [`platform_wallet_create_document_with_signer`] takes it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_delete(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_delete",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            delete_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_delete`]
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
pub unsafe extern "C" fn platform_wallet_document_delete_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_delete",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            delete_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_delete`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn delete_document(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(out_document_id);

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<Written<Identifier>, PlatformWalletError> =
            block_on_worker(async move {
                let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                identity_wallet
                    .delete_document_with_signer(
                        &owner_id,
                        &contract_id_value,
                        &document_type_str,
                        &document_id_value,
                        action_fee_agreement,
                        signer,
                    )
                    .await
            });
        result
    });
    let result = unwrap_option_or_return!(option);
    let deleted_id = keep(evidence, unwrap_result_or_return!(result));

    let bytes = deleted_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    PlatformWalletFFIResult::ok()
}

/// Delete + broadcast a document by its values: the delete an `indexOnly`
/// document type needs, which [`platform_wallet_document_delete`] (ids
/// only) cannot perform.
///
/// Goes through `IdentityWallet::delete_document_by_values_with_signer`.
/// `document_id` is the id the document was created under and
/// `properties_json` a NUL-terminated UTF-8 JSON object holding the
/// document's own properties as it was created with them, in the format
/// [`platform_wallet_create_document_with_signer`] takes, plus a
/// `"$createdAt"` number of milliseconds for a type whose entries commit to
/// it. A type that is not `indexOnly`, a property the type does not
/// declare and any other `$` field are refused before anything is signed.
/// The signing key is the owner's AUTHENTICATION key that the document
/// type's security level allows and the signer can sign with. On success
/// the deleted document's 32-byte id is written to `out_document_id`.
///
/// `action_fee_agreement` is what the owner agrees to pay for the delete, as
/// [`platform_wallet_create_document_with_signer`] takes it.
///
/// # Safety
/// `owner_identity_id`, `contract_id` and `document_id` must each point to
/// 32 readable bytes; `document_type_name` and `properties_json` must be
/// valid NUL-terminated strings; `action_fee_agreement` must be null or
/// readable; `signer_handle` must be a live signer; `out_document_id` must
/// point to 32 writable bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_delete_by_values(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_delete_by_values",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            delete_document_by_values(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                properties_json,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_delete_by_values`]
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
pub unsafe extern "C" fn platform_wallet_document_delete_by_values_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_delete_by_values",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            delete_document_by_values(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                properties_json,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_delete_by_values`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn delete_document_by_values(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    properties_json: *const c_char,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(properties_json);
    check_ptr!(out_document_id);

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();
    let properties_str =
        unwrap_result_or_return!(CStr::from_ptr(properties_json).to_str()).to_string();

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<Written<Identifier>, PlatformWalletError> =
            block_on_worker(async move {
                let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                identity_wallet
                    .delete_document_by_values_with_signer(
                        &owner_id,
                        &contract_id_value,
                        &document_type_str,
                        &document_id_value,
                        &properties_str,
                        action_fee_agreement,
                        signer,
                    )
                    .await
            });
        result
    });
    let result = unwrap_option_or_return!(option);
    let deleted_id = keep(evidence, unwrap_result_or_return!(result));

    let bytes = deleted_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    PlatformWalletFFIResult::ok()
}

/// The operation populated an outcome only after all Rust work succeeded.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocumentEraseOutcomeKindFFI {
    #[default]
    Unset = 0,
    NotSubmitted = 1,
    Submitted = 2,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocumentEraseNotSubmittedReasonFFI {
    #[default]
    None = 0,
    Active = 1,
    Absent = 2,
    NotNewestOwner = 3,
    PreflightUnavailable = 4,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocumentLifecycleObservationTagFFI {
    #[default]
    Unavailable = 0,
    Active = 1,
    Absent = 2,
    Deleted = 3,
    Erasing = 4,
}

/// Unavailable has no lifecycle fields; observed tags preserve every u64 exactly.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocumentLifecycleObservationFFI {
    pub state: DocumentLifecycleObservationTagFFI,
    pub remaining_revisions: u64,
    pub deleted_at_ms: u64,
    pub erasing_started_at_ms: u64,
    pub erasing_from_time_ms: u64,
    pub erasing_from_revision: u64,
}

/// Caller-owned output, with no allocations to free. `owner` is present only
/// for NotNewestOwner. `after` is an observation only for Submitted.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocumentEraseOutcomeFFI {
    pub kind: DocumentEraseOutcomeKindFFI,
    pub reason: DocumentEraseNotSubmittedReasonFFI,
    pub owner: [u8; 32],
    pub before: DocumentLifecycleObservationFFI,
    pub after: DocumentLifecycleObservationFFI,
}

impl From<DocumentLifecycleObservation> for DocumentLifecycleObservationFFI {
    fn from(value: DocumentLifecycleObservation) -> Self {
        let DocumentLifecycleObservation::Observed(lifecycle) = value else {
            return Self::default();
        };
        let state = match lifecycle.state {
            DocumentHistoryState::Active => DocumentLifecycleObservationTagFFI::Active,
            DocumentHistoryState::Absent => DocumentLifecycleObservationTagFFI::Absent,
            DocumentHistoryState::Deleted => DocumentLifecycleObservationTagFFI::Deleted,
            DocumentHistoryState::Erasing => DocumentLifecycleObservationTagFFI::Erasing,
        };
        Self {
            state,
            remaining_revisions: lifecycle.remaining_revisions,
            deleted_at_ms: lifecycle.times.deleted_at_ms,
            erasing_started_at_ms: lifecycle.times.erasing_started_at_ms,
            erasing_from_time_ms: lifecycle.times.erasing_from_time_ms,
            erasing_from_revision: lifecycle.times.erasing_from_revision,
        }
    }
}

impl From<DocumentEraseOutcome> for DocumentEraseOutcomeFFI {
    fn from(value: DocumentEraseOutcome) -> Self {
        match value {
            DocumentEraseOutcome::NotSubmitted { reason, before } => {
                let (reason, owner) = match reason {
                    DocumentEraseNotSubmittedReason::Active => {
                        (DocumentEraseNotSubmittedReasonFFI::Active, [0; 32])
                    }
                    DocumentEraseNotSubmittedReason::Absent => {
                        (DocumentEraseNotSubmittedReasonFFI::Absent, [0; 32])
                    }
                    DocumentEraseNotSubmittedReason::PreflightUnavailable => (
                        DocumentEraseNotSubmittedReasonFFI::PreflightUnavailable,
                        [0; 32],
                    ),
                    DocumentEraseNotSubmittedReason::NotNewestOwner { owner } => (
                        DocumentEraseNotSubmittedReasonFFI::NotNewestOwner,
                        owner.to_buffer(),
                    ),
                };
                Self {
                    kind: DocumentEraseOutcomeKindFFI::NotSubmitted,
                    reason,
                    owner,
                    before: before.into(),
                    ..Default::default()
                }
            }
            DocumentEraseOutcome::Submitted { before, after } => Self {
                kind: DocumentEraseOutcomeKindFFI::Submitted,
                before: before.into(),
                after: after.into(),
                ..Default::default()
            },
        }
    }
}

/// Run one Rust-owned preflight/select/submit/observe operation. An unreadable
/// preflight does not submit. An unavailable closing read stays Submitted.
/// Submission errors (including code 20, whose outcome is unknown) leave
/// `out` at Default; callers must read history before considering a retry.
/// The caller retains the signer and output for the duration of this call.
///
/// # Safety
/// Identifier pointers address 32 readable bytes and the type is a readable
/// NUL-terminated UTF-8 string. The signer and its callbacks remain live for
/// this blocking call. `out` is aligned, writable, and does not overlap an
/// input. Inputs and output are not concurrently mutated.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_erase_and_observe(
    wallet_handle: Handle,
    submitting_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    signer_handle: *mut SignerHandle,
    out: *mut DocumentEraseOutcomeFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_erase_and_observe",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            erase_document_and_observe(
                wallet_handle,
                submitting_identity_id,
                contract_id,
                document_type_name,
                document_id,
                signer_handle,
                out,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_erase_and_observe`]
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
pub unsafe extern "C" fn platform_wallet_document_erase_and_observe_with_wait_result(
    wallet_handle: Handle,
    submitting_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    signer_handle: *mut SignerHandle,
    out: *mut DocumentEraseOutcomeFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_erase_and_observe",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            erase_document_and_observe(
                wallet_handle,
                submitting_identity_id,
                contract_id,
                document_type_name,
                document_id,
                signer_handle,
                out,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_erase_and_observe`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn erase_document_and_observe(
    wallet_handle: Handle,
    submitting_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    signer_handle: *mut SignerHandle,
    out: *mut DocumentEraseOutcomeFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    *out = DocumentEraseOutcomeFFI::default();
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    let submitter = unwrap_result_or_return!(read_identifier(submitting_identity_id));
    let contract = unwrap_result_or_return!(read_identifier(contract_id));
    let document = unwrap_result_or_return!(read_identifier(document_id));
    let document_type =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_owned();
    let identity_wallet = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone())
    );
    let signer_addr = signer_handle as usize;
    let result = block_on_worker(async move {
        let signer = &*(signer_addr as *const VTableSigner);
        identity_wallet
            .erase_document_and_observe_with_signer(
                &submitter,
                &contract,
                &document_type,
                &document,
                signer,
            )
            .await
    });
    *out = keep(evidence, unwrap_result_or_return!(result)).into();
    PlatformWalletFFIResult::ok()
}

/// Transfer + broadcast `document_id` on `contract_id`'s
/// `document_type_name`, from `owner_identity_id` to `recipient_id`,
/// signed via the external `signer_handle` with the owner's
/// AUTHENTICATION key that the document type's security level allows and
/// the signer can sign with.
///
/// On a document type with permissions (protocol version 16) `owner_identity_id` may be an
/// identity of the wallet the type's rules may grant the action on a document it does not
/// own: the write is then signed as that identity, and Platform judges the rules. On such a
/// type the returned document is the state the write was proved to leave, not proof that
/// this submission executed.
///
/// Goes through `IdentityWallet::transfer_document_with_signer`. On
/// success the confirmed document's 32-byte id is written to
/// `out_document_id` and its canonical JSON (now reflecting the new
/// owner) to `*out_document_json` (release with
/// `platform_wallet_string_free`). On any error `*out_document_json`
/// is left null.
///
/// `action_fee_agreement` is what the signing identity agrees to pay for the transfer, as
/// [`platform_wallet_create_document_with_signer`] takes it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_transfer(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    recipient_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_transfer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                recipient_id,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_transfer`]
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
pub unsafe extern "C" fn platform_wallet_document_transfer_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    recipient_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_transfer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_document(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                recipient_id,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_transfer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn transfer_document(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    recipient_id: *const u8,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(out_document_id);
    check_ptr!(out_document_json);
    *out_document_json = ptr::null_mut();

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));
    let recipient_id_value = unwrap_result_or_return!(read_identifier(recipient_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<ConfirmedDocument, PlatformWalletError> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let confirmed = identity_wallet
                .transfer_document_with_signer(
                    &owner_id,
                    &contract_id_value,
                    &document_type_str,
                    &document_id_value,
                    &recipient_id_value,
                    action_fee_agreement,
                    signer,
                )
                .await?;
            Ok(confirmed.map(id_and_json))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let (confirmed_id, document_json) = keep(evidence, unwrap_result_or_return!(result));

    let document_json = unwrap_result_or_return!(paid_output(
        document_json,
        PlatformWalletFFIResultCode::ErrorSerialization,
        "the confirmed document could not be written as JSON"
    ));
    let json_cstring = unwrap_result_or_return!(paid_output_c_string(
        document_json,
        "the confirmed document JSON contained an interior NUL"
    ));
    let bytes = confirmed_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    *out_document_json = json_cstring;
    PlatformWalletFFIResult::ok()
}

/// Set (update) the trade price of `document_id` on `contract_id`'s
/// `document_type_name`, owned by `owner_identity_id`, to `price`
/// credits — signed via the external `signer_handle` with the owner's
/// AUTHENTICATION key that the document type's security level allows and
/// the signer can sign with.
///
/// On a document type with permissions (protocol version 16) `owner_identity_id` may be an
/// identity of the wallet the type's rules may grant the action on a document it does not
/// own: the write is then signed as that identity, and Platform judges the rules. On such a
/// type the returned document is the state the write was proved to leave, not proof that
/// this submission executed.
///
/// Goes through `IdentityWallet::set_document_price_with_signer`. On
/// success the confirmed document's 32-byte id is written to
/// `out_document_id` and its canonical JSON (now carrying `$price`) to
/// `*out_document_json` (release with `platform_wallet_string_free`).
/// On any error `*out_document_json` is left null.
///
/// `action_fee_agreement` is what the signing identity agrees to pay for the price update, as
/// [`platform_wallet_create_document_with_signer`] takes it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_set_price(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_set_price",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            set_document_price(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                price,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_set_price`]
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
pub unsafe extern "C" fn platform_wallet_document_set_price_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_set_price",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            set_document_price(
                wallet_handle,
                owner_identity_id,
                contract_id,
                document_type_name,
                document_id,
                price,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_set_price`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn set_document_price(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(out_document_id);
    check_ptr!(out_document_json);
    *out_document_json = ptr::null_mut();

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<ConfirmedDocument, PlatformWalletError> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let confirmed = identity_wallet
                .set_document_price_with_signer(
                    &owner_id,
                    &contract_id_value,
                    &document_type_str,
                    &document_id_value,
                    price,
                    action_fee_agreement,
                    signer,
                )
                .await?;
            Ok(confirmed.map(id_and_json))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let (confirmed_id, document_json) = keep(evidence, unwrap_result_or_return!(result));

    let document_json = unwrap_result_or_return!(paid_output(
        document_json,
        PlatformWalletFFIResultCode::ErrorSerialization,
        "the confirmed document could not be written as JSON"
    ));
    let json_cstring = unwrap_result_or_return!(paid_output_c_string(
        document_json,
        "the confirmed document JSON contained an interior NUL"
    ));
    let bytes = confirmed_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    *out_document_json = json_cstring;
    PlatformWalletFFIResult::ok()
}

/// Purchase + broadcast for-sale `document_id` on `contract_id`'s
/// `document_type_name` for `price` credits, with `purchaser_id` as
/// the buyer (and new owner) — signed via the external `signer_handle`
/// with the purchaser's AUTHENTICATION key that the document type's
/// security level allows and the signer can sign with.
///
/// Goes through `IdentityWallet::purchase_document_with_signer`. On
/// success the confirmed document's 32-byte id is written to
/// `out_document_id` and its canonical JSON (now owned by the
/// purchaser) to `*out_document_json` (release with
/// `platform_wallet_string_free`). On any error `*out_document_json`
/// is left null. The buyer must differ from the current owner — the
/// caller gates against the self-buy consensus rejection.
///
/// `action_fee_agreement` is what the purchaser agrees to pay for the purchase, as
/// [`platform_wallet_create_document_with_signer`] takes it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_document_purchase(
    wallet_handle: Handle,
    purchaser_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_purchase",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            purchase_document(
                wallet_handle,
                purchaser_id,
                contract_id,
                document_type_name,
                document_id,
                price,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_document_purchase`]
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
pub unsafe extern "C" fn platform_wallet_document_purchase_with_wait_result(
    wallet_handle: Handle,
    purchaser_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_document_purchase",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            purchase_document(
                wallet_handle,
                purchaser_id,
                contract_id,
                document_type_name,
                document_id,
                price,
                action_fee_agreement,
                signer_handle,
                out_document_id,
                out_document_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_document_purchase`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn purchase_document(
    wallet_handle: Handle,
    purchaser_id: *const u8,
    contract_id: *const u8,
    document_type_name: *const c_char,
    document_id: *const u8,
    price: u64,
    action_fee_agreement: *const DashSDKDocumentActionFeeAgreement,
    signer_handle: *mut SignerHandle,
    out_document_id: *mut u8,
    out_document_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(document_type_name);
    check_ptr!(out_document_id);
    check_ptr!(out_document_json);
    *out_document_json = ptr::null_mut();

    let purchaser_id_value = unwrap_result_or_return!(read_identifier(purchaser_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));
    let document_id_value = unwrap_result_or_return!(read_identifier(document_id));

    let document_type_str =
        unwrap_result_or_return!(CStr::from_ptr(document_type_name).to_str()).to_string();

    let action_fee_agreement = convert_action_fee_agreement(action_fee_agreement);
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<ConfirmedDocument, PlatformWalletError> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let confirmed = identity_wallet
                .purchase_document_with_signer(
                    &purchaser_id_value,
                    &contract_id_value,
                    &document_type_str,
                    &document_id_value,
                    price,
                    action_fee_agreement,
                    signer,
                )
                .await?;
            Ok(confirmed.map(id_and_json))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let (confirmed_id, document_json) = keep(evidence, unwrap_result_or_return!(result));

    let document_json = unwrap_result_or_return!(paid_output(
        document_json,
        PlatformWalletFFIResultCode::ErrorSerialization,
        "the confirmed document could not be written as JSON"
    ));
    let json_cstring = unwrap_result_or_return!(paid_output_c_string(
        document_json,
        "the confirmed document JSON contained an interior NUL"
    ));
    let bytes = confirmed_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_document_id, 32);
    dst.copy_from_slice(&bytes);
    *out_document_json = json_cstring;
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_wallet_ffi_result_free;
    use dpp::document::DocumentV0;
    use dpp::platform_value::string_encoding::{encode, Encoding};
    use dpp::platform_value::Value;
    use std::collections::BTreeMap;
    use std::ffi::CString;

    // The confirmed-document JSON handed to Swift must be the same canonical
    // shape the DOC-01 list query (`dash_sdk_document_search`) returns:
    // `$formatVersion` present, identifiers as base58 strings, and binary
    // properties as base64 strings (not u8-arrays). Guards against reverting to
    // the legacy `to_json_with_identifiers_using_bytes` representation.
    #[test]
    fn confirmed_document_json_matches_canonical_query_shape() {
        let contract_id = [0x33; 32];
        let member_id = [0xa1; 32];
        let mut properties = BTreeMap::new();
        properties.insert(
            "blob".to_string(),
            Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        );
        properties.insert("contractId".to_string(), Value::Identifier(contract_id));
        properties.insert("hash".to_string(), Value::Bytes32(contract_id));
        properties.insert(
            "members".to_string(),
            Value::Array(vec![Value::Identifier(member_id)]),
        );
        properties.insert(
            "owner".to_string(),
            Value::Map(vec![(
                Value::Text("identity".to_string()),
                Value::Identifier(member_id),
            )]),
        );

        let document = Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::from([1u8; 32]),
            owner_id: Identifier::from([2u8; 32]),
            properties,
            revision: Some(1),
            created_at: None,
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: Some(Identifier::from([3u8; 32])),
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        });

        let json: serde_json::Value =
            serde_json::from_str(&confirmed_document_to_json(&document).unwrap()).unwrap();

        // `$formatVersion` present (the legacy shape omitted it).
        assert_eq!(json["$formatVersion"], serde_json::json!("0"));
        assert_eq!(json["$id"], encode(&[1; 32], Encoding::Base58));
        assert_eq!(json["$ownerId"], encode(&[2; 32], Encoding::Base58));
        assert_eq!(json["$creatorId"], encode(&[3; 32], Encoding::Base58));
        assert_eq!(json["blob"], serde_json::json!("3q2+7w=="));
        assert_eq!(json["hash"], encode(&contract_id, Encoding::Base64));
        assert_eq!(json["contractId"], encode(&contract_id, Encoding::Base58));
        assert_eq!(json["members"][0], encode(&member_id, Encoding::Base58));
        assert_eq!(
            json["owner"]["identity"],
            encode(&member_id, Encoding::Base58)
        );
        // Unset system fields are present as null (the legacy shape omitted them).
        assert!(
            json.get("$createdAt")
                .is_some_and(serde_json::Value::is_null),
            "unset $createdAt must be present and null, got {:?}",
            json.get("$createdAt")
        );
    }

    #[test]
    fn should_refuse_null_pointers_for_delete_by_values() {
        let id = [0u8; 32];
        let mut out = [0u8; 32];
        let name = CString::new("loginKeyResponse").unwrap();
        let properties = CString::new("{}").unwrap();
        // A dangling but non-null signer: every call below returns at a
        // pointer check before the signer is read.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();

        let call = |type_name: *const c_char,
                    properties_json: *const c_char,
                    signer_handle: *mut SignerHandle,
                    out_document_id: *mut u8| unsafe {
            platform_wallet_document_delete_by_values(
                0,
                id.as_ptr(),
                id.as_ptr(),
                type_name,
                id.as_ptr(),
                properties_json,
                ptr::null(),
                signer_handle,
                out_document_id,
            )
        };

        for result in [
            call(ptr::null(), properties.as_ptr(), signer, out.as_mut_ptr()),
            call(name.as_ptr(), ptr::null(), signer, out.as_mut_ptr()),
            call(
                name.as_ptr(),
                properties.as_ptr(),
                ptr::null_mut(),
                out.as_mut_ptr(),
            ),
            call(name.as_ptr(), properties.as_ptr(), signer, ptr::null_mut()),
        ] {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }
    #[test]
    fn should_initialize_erase_outcome_before_rejecting_invalid_inputs() {
        let id = [1; 32];
        let name = CString::new("note").unwrap();
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        for (owner, contract, doc, type_name, signer, expected) in [
            (
                ptr::null(),
                id.as_ptr(),
                id.as_ptr(),
                name.as_ptr(),
                signer,
                10,
            ),
            (
                id.as_ptr(),
                ptr::null(),
                id.as_ptr(),
                name.as_ptr(),
                signer,
                10,
            ),
            (
                id.as_ptr(),
                id.as_ptr(),
                ptr::null(),
                name.as_ptr(),
                signer,
                10,
            ),
            (
                id.as_ptr(),
                id.as_ptr(),
                id.as_ptr(),
                ptr::null(),
                signer,
                3,
            ),
            (
                id.as_ptr(),
                id.as_ptr(),
                id.as_ptr(),
                name.as_ptr(),
                ptr::null_mut(),
                3,
            ),
            (
                id.as_ptr(),
                id.as_ptr(),
                id.as_ptr(),
                name.as_ptr(),
                signer,
                98,
            ),
        ] {
            let mut out = DocumentEraseOutcomeFFI {
                kind: DocumentEraseOutcomeKindFFI::Submitted,
                ..Default::default()
            };
            let mut result = unsafe {
                platform_wallet_document_erase_and_observe(
                    0, owner, contract, type_name, doc, signer, &mut out,
                )
            };
            assert_eq!(result.code as u32, expected);
            assert_eq!(out.kind, DocumentEraseOutcomeKindFFI::Unset);
            assert_eq!(
                out.before.state,
                DocumentLifecycleObservationTagFFI::Unavailable
            );
            unsafe {
                platform_wallet_ffi_result_free(&mut result);
            }
        }
        let mut result = unsafe {
            platform_wallet_document_erase_and_observe(
                0,
                id.as_ptr(),
                id.as_ptr(),
                name.as_ptr(),
                id.as_ptr(),
                signer,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code as u32, 3);
        unsafe {
            platform_wallet_ffi_result_free(&mut result);
        }
    }
    #[test]
    fn should_marshal_every_erase_outcome_without_losing_observation_fields() {
        use dash_sdk::drive::query::document_history_drive_query::{
            DocumentHistoryLifecycle, DocumentHistoryLifecycleTimes, DocumentHistoryState,
        };
        use platform_wallet::wallet::identity::network::{
            DocumentEraseNotSubmittedReason, DocumentEraseOutcome, DocumentLifecycleObservation,
        };
        assert_eq!(std::mem::size_of::<DocumentEraseOutcomeFFI>(), 136);
        assert_eq!(std::mem::align_of::<DocumentEraseOutcomeFFI>(), 8);
        for (state, tag) in [
            (DocumentHistoryState::Active, 1),
            (DocumentHistoryState::Absent, 2),
            (DocumentHistoryState::Deleted, 3),
            (DocumentHistoryState::Erasing, 4),
        ] {
            let lifecycle = DocumentLifecycleObservation::Observed(DocumentHistoryLifecycle {
                state,
                remaining_revisions: u64::MAX,
                times: DocumentHistoryLifecycleTimes {
                    deleted_at_ms: 1,
                    erasing_started_at_ms: 2,
                    erasing_from_time_ms: 3,
                    erasing_from_revision: u64::MAX,
                },
            });
            let out = DocumentEraseOutcomeFFI::from(DocumentEraseOutcome::Submitted {
                before: DocumentLifecycleObservation::Unavailable,
                after: lifecycle,
            });
            assert_eq!(out.kind, DocumentEraseOutcomeKindFFI::Submitted);
            assert_eq!(
                out.before.state,
                DocumentLifecycleObservationTagFFI::Unavailable
            );
            assert_eq!(out.after.state as u8, tag);
            assert_eq!(out.after.remaining_revisions, u64::MAX);
            assert_eq!(out.after.erasing_from_revision, u64::MAX);
            assert_eq!(
                (
                    out.after.deleted_at_ms,
                    out.after.erasing_started_at_ms,
                    out.after.erasing_from_time_ms
                ),
                (1, 2, 3)
            );
        }
        for (reason, tag, owner) in [
            (DocumentEraseNotSubmittedReason::Active, 1, [0; 32]),
            (DocumentEraseNotSubmittedReason::Absent, 2, [0; 32]),
            (
                DocumentEraseNotSubmittedReason::NotNewestOwner {
                    owner: Identifier::from([7; 32]),
                },
                3,
                [7; 32],
            ),
            (
                DocumentEraseNotSubmittedReason::PreflightUnavailable,
                4,
                [0; 32],
            ),
        ] {
            let out = DocumentEraseOutcomeFFI::from(DocumentEraseOutcome::NotSubmitted {
                reason,
                before: DocumentLifecycleObservation::Unavailable,
            });
            assert_eq!(out.kind, DocumentEraseOutcomeKindFFI::NotSubmitted);
            assert_eq!(out.reason as u8, tag);
            assert_eq!(out.owner, owner);
            assert_eq!(
                out.after.state,
                DocumentLifecycleObservationTagFFI::Unavailable
            );
        }
        assert_eq!(
            PlatformWalletFFIResult::from(PlatformWalletError::DocumentEraseBusy).code as u32,
            6
        );
    }
}

#[cfg(test)]
mod action_fee_tests;

#[cfg(test)]
mod erase_tests;
