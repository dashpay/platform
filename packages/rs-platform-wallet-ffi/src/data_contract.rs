//! FFI bindings for data-contract create / update operations on
//! `IdentityWallet`, for previewing what an update changes, and for planning
//! how a host stores a contract it fetched.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::Identifier;
use platform_wallet::wallet::identity::network::{
    plan_contract_save, split_contract_update_source, ContractSavePlan, ContractSectionChanges,
    ContractUpdateSource, DataContractUpdatePreview, StoredContract,
};
use platform_wallet::Written;
use rs_sdk_ffi::{SignerHandle, VTableSigner};
use serde_json::json;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Create + broadcast a new data contract owned by `owner_identity_id`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_data_contract_with_signer(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_create_data_contract_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            create_data_contract(
                wallet_handle,
                owner_identity_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                signer_handle,
                out_contract_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_create_data_contract_with_signer`]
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
pub unsafe extern "C" fn platform_wallet_create_data_contract_with_signer_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_create_data_contract_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            create_data_contract(
                wallet_handle,
                owner_identity_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                signer_handle,
                out_contract_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_create_data_contract_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn create_data_contract(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(documents_schema_json);
    check_ptr!(out_contract_id);

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));

    let documents_str = unwrap_result_or_return!(CStr::from_ptr(documents_schema_json).to_str());

    let tokens_str = unwrap_result_or_return!(read_optional_str(tokens_schema_json));
    let groups_str = unwrap_result_or_return!(read_optional_str(groups_schema_json));
    let keywords_str = unwrap_result_or_return!(read_optional_str(keywords_json));
    let description_str = unwrap_result_or_return!(read_optional_str(description));
    let config_str = unwrap_result_or_return!(read_optional_str(config_json));

    let signer_addr = signer_handle as usize;
    let owner_id_for_async = owner_id;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<Written<Identifier>, _> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity_wallet
                .create_data_contract_with_signer(
                    &owner_id_for_async,
                    documents_str,
                    tokens_str,
                    groups_str,
                    keywords_str,
                    description_str,
                    config_str,
                    signer,
                )
                .await
                .map(|written| written.map(|contract| contract.id()))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let contract_id = keep(evidence, unwrap_result_or_return!(result));
    let bytes = contract_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_contract_id, 32);
    dst.copy_from_slice(&bytes);
    PlatformWalletFFIResult::ok()
}

/// Update + broadcast an existing data contract owned by
/// `owner_identity_id`. The wallet fetches the live contract, validates
/// the owner, and *merges* the supplied sections onto it at the next
/// contract version (it reads the current version from Platform and
/// bumps it). The JSON args are additive overlays: `documents_schema`
/// / `tokens_schema` / `groups_schema` entries are added or replaced
/// key-by-key (omitted keys keep their on-chain definition), and
/// `keywords` / `description` / `config` override only when supplied —
/// so a single-section update never wipes the rest of the contract.
///
/// `expected_current_version` is the contract version the caller reviewed
/// (the `currentVersion` of `platform_wallet_preview_data_contract_update`).
/// When the contract Platform now holds is at another version the update is
/// refused before any nonce is read, and the caller should review again.
/// `0` means no check: contract versions start at 1
/// (`INITIAL_DATA_CONTRACT_VERSION` in rs-dpp), so `0` is never a real
/// version.
///
/// A broadcast that may have reached Platform but whose result could not be
/// confirmed returns `ErrorTransactionBroadcastUnconfirmed`: the update may
/// have executed.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_update_data_contract_with_signer(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    expected_current_version: u32,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_update_data_contract_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            update_data_contract(
                wallet_handle,
                owner_identity_id,
                contract_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                expected_current_version,
                signer_handle,
                out_contract_id,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_update_data_contract_with_signer`]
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
pub unsafe extern "C" fn platform_wallet_update_data_contract_with_signer_with_wait_result(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    expected_current_version: u32,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_update_data_contract_with_signer",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            update_data_contract(
                wallet_handle,
                owner_identity_id,
                contract_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                expected_current_version,
                signer_handle,
                out_contract_id,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_update_data_contract_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn update_data_contract(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    expected_current_version: u32,
    signer_handle: *mut SignerHandle,
    out_contract_id: *mut u8,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(documents_schema_json);
    check_ptr!(out_contract_id);

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));

    let documents_str = unwrap_result_or_return!(CStr::from_ptr(documents_schema_json).to_str());

    let tokens_str = unwrap_result_or_return!(read_optional_str(tokens_schema_json));
    let groups_str = unwrap_result_or_return!(read_optional_str(groups_schema_json));
    let keywords_str = unwrap_result_or_return!(read_optional_str(keywords_json));
    let description_str = unwrap_result_or_return!(read_optional_str(description));
    let config_str = unwrap_result_or_return!(read_optional_str(config_json));
    let expected_version = (expected_current_version != 0).then_some(expected_current_version);

    let signer_addr = signer_handle as usize;
    let owner_id_for_async = owner_id;
    let contract_id_for_async = contract_id_value;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let result: Result<Written<Identifier>, _> = block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity_wallet
                .update_data_contract_with_signer(
                    &owner_id_for_async,
                    &contract_id_for_async,
                    documents_str,
                    tokens_str,
                    groups_str,
                    keywords_str,
                    description_str,
                    config_str,
                    expected_version,
                    signer,
                )
                .await
                .map(|written| written.map(|contract| contract.id()))
        });
        result
    });
    let result = unwrap_option_or_return!(option);
    let contract_id = keep(evidence, unwrap_result_or_return!(result));
    let bytes = contract_id.to_buffer();
    let dst = slice::from_raw_parts_mut(out_contract_id, 32);
    dst.copy_from_slice(&bytes);
    PlatformWalletFFIResult::ok()
}

/// Report what `platform_wallet_update_data_contract_with_signer`, called
/// with the same arguments, would change in the contract `contract_id`,
/// without signing or broadcasting anything.
///
/// Goes through `IdentityWallet::preview_data_contract_update`: the wallet
/// fetches the live contract, checks that `owner_identity_id` owns it,
/// merges the supplied sections onto it and builds the updated contract as
/// the update does, then compares the two. It consumes no nonce. A section
/// the update would refuse to build (JSON that does not parse, a schema the
/// contract parser rejects) is the same error here. The preview says what
/// changes, not whether Platform accepts the update: the network checks the
/// contract update rules when the update is broadcast.
///
/// On success `*out_preview_json` receives a JSON object; release it with
/// `platform_wallet_string_free`. On any error it is left null. The shape:
///
/// ```json
/// {"currentVersion":1,"newVersion":2,"hasChanges":true,
///  "documentTypes":{"added":["note"],"changed":[]},
///  "tokens":{"added":["0"],"changed":[]},
///  "groups":{"added":[],"changed":[]},
///  "keywordsChanged":false,"descriptionChanged":false,"configChanged":true,
///  "configChangedFields":["moderation"],
///  "moderatorsAdded":["<base58 id>"],"moderatorsRemoved":[]}
/// ```
///
/// Document types are keyed by name, tokens and groups by contract position
/// (decimal strings). `configChangedFields` names the configuration members
/// that differ; `moderatorsAdded` and `moderatorsRemoved` list the identities
/// the configuration newly names, or stops naming, as moderators. `hasChanges` is false when the update would change
/// nothing besides the version, which every update raises.
///
/// # Safety
/// - `owner_identity_id` and `contract_id` must each point to 32 readable
///   bytes.
/// - `documents_schema_json` must be a NUL-terminated UTF-8 string;
///   `tokens_schema_json`, `groups_schema_json`, `keywords_json`,
///   `description` and `config_json` must each be null or a NUL-terminated
///   UTF-8 string (an empty string counts as null).
/// - `out_preview_json` must be a valid, writable pointer.
///
/// Blocks the calling thread until the fetch finishes, so it must not be
/// called from inside an async runtime. A panic inside is reported as
/// `ErrorWalletOperation` where panics unwind; nothing is signed or
/// broadcast either way.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_preview_data_contract_update(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    out_preview_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_preview_data_contract_update",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was signed or broadcast; review the update again.",
        || unsafe {
            preview_data_contract_update(
                wallet_handle,
                owner_identity_id,
                contract_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                out_preview_json,
            )
        },
    )
}

/// The body of `platform_wallet_preview_data_contract_update`, run inside its
/// panic guard.
///
/// # Safety
/// As `platform_wallet_preview_data_contract_update`.
#[allow(clippy::too_many_arguments)]
unsafe fn preview_data_contract_update(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contract_id: *const u8,
    documents_schema_json: *const c_char,
    tokens_schema_json: *const c_char,
    groups_schema_json: *const c_char,
    keywords_json: *const c_char,
    description: *const c_char,
    config_json: *const c_char,
    out_preview_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_preview_json);
    *out_preview_json = ptr::null_mut();
    check_ptr!(documents_schema_json);

    let owner_id = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let contract_id_value = unwrap_result_or_return!(read_identifier(contract_id));

    let documents_str = unwrap_result_or_return!(CStr::from_ptr(documents_schema_json).to_str());

    let tokens_str = unwrap_result_or_return!(read_optional_str(tokens_schema_json));
    let groups_str = unwrap_result_or_return!(read_optional_str(groups_schema_json));
    let keywords_str = unwrap_result_or_return!(read_optional_str(keywords_json));
    let description_str = unwrap_result_or_return!(read_optional_str(description));
    let config_str = unwrap_result_or_return!(read_optional_str(config_json));

    // Clone the identity wallet under the registry guard and fetch outside
    // it, so a slow network read does not hold the registry lock.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        identity_wallet
            .preview_data_contract_update(
                &owner_id,
                &contract_id_value,
                documents_str,
                tokens_str,
                groups_str,
                keywords_str,
                description_str,
                config_str,
            )
            .await
    });
    let preview = unwrap_result_or_return!(result);

    // A NUL byte inside the JSON would be a serializer bug; refuse it rather
    // than panic across the FFI boundary.
    let json = preview_to_json(&preview).to_string();
    *out_preview_json = unwrap_result_or_return!(CString::new(json)).into_raw();
    PlatformWalletFFIResult::ok()
}

/// Split pasted or imported contract JSON into the sections a contract
/// update takes, each as JSON text in source order.
///
/// Goes through `split_contract_update_source`: `text` must be a JSON object;
/// `documents`/`documentSchemas`, `tokens`/`tokenSchemas`, `groups`,
/// `keywords`, `description` and `config` are read and every other member is
/// ignored, so an exported contract splits as is. An object whose members all
/// look like document schemas is a bare document schemas map. A host must
/// not re-serialize the sections: the order of a schema's members is part of
/// the contract.
///
/// On success `*out_sections_json` receives a JSON object; release it with
/// `platform_wallet_string_free`. On any error it is left null. The shape,
/// with `null` for a section the text does not supply:
///
/// ```json
/// {"documents":"{...}","tokens":null,"groups":null,"keywords":"[\"a\"]",
///  "description":"text","config":null,"carriesSharedDefinitions":false}
/// ```
///
/// `description` is the description itself; every other section is JSON
/// text. Text that is not a JSON object, or that supplies no section, is
/// refused with a message the host can show as is.
///
/// # Safety
/// - `text` must be a NUL-terminated UTF-8 string.
/// - `out_sections_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_split_contract_update_source(
    text: *const c_char,
    out_sections_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_split_contract_update_source",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; paste or import the contract again.",
        || unsafe { split_contract_update_source_inner(text, out_sections_json) },
    )
}

/// The body of `platform_wallet_split_contract_update_source`, run inside its
/// panic guard.
///
/// # Safety
/// As `platform_wallet_split_contract_update_source`.
unsafe fn split_contract_update_source_inner(
    text: *const c_char,
    out_sections_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_sections_json);
    *out_sections_json = ptr::null_mut();
    check_ptr!(text);
    let text = unwrap_result_or_return!(CStr::from_ptr(text).to_str());
    let sections = unwrap_result_or_return!(split_contract_update_source(text));
    let json = source_to_json(&sections).to_string();
    *out_sections_json = unwrap_result_or_return!(CString::new(json)).into_raw();
    PlatformWalletFFIResult::ok()
}

/// Decide how a host stores a data contract it fetched.
///
/// Goes through `plan_contract_save`. `contract_json` is the contract as
/// `dash_sdk_data_contract_fetch_with_serialization` returns it, fetched for
/// the 32-byte `contract_id`. `has_stored` says whether the host already has
/// a row under that id; if so, `stored_version` is its version (0 when it
/// records none) and `stored_on_this_network` whether it was stored for the
/// network the contract was fetched from. Both are ignored otherwise.
/// `minimum_version` is the version the host knows Platform holds, such as
/// that of an update just confirmed, or 0.
///
/// On success `*out_plan_json` receives a JSON object; release it with
/// `platform_wallet_string_free`. On any error it is left null and the host
/// writes nothing. The shape:
///
/// ```json
/// {"change":"added","version":3,"defaultName":"Coin Token Contract"}
/// ```
///
/// `change` is `added` (insert the row, named `defaultName` unless the user
/// gave a name), `updated` or `unchanged` (write the definition over the
/// stored row, which keeps its name), or `keptNewer` (leave the stored row as
/// it is: the node that answered is behind). `version` is the fetched one.
///
/// # Safety
/// - `contract_json` must be a NUL-terminated UTF-8 string.
/// - `contract_id` must point to 32 readable bytes.
/// - `out_plan_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_plan_contract_save(
    contract_json: *const c_char,
    contract_id: *const u8,
    has_stored: bool,
    stored_version: u32,
    stored_on_this_network: bool,
    minimum_version: u32,
    out_plan_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    let stored = has_stored.then_some(StoredContract {
        version: stored_version,
        on_this_network: stored_on_this_network,
    });
    catch_panic_to_code(
        "platform_wallet_plan_contract_save",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; fetch the contract again.",
        || unsafe {
            plan_contract_save_inner(
                contract_json,
                contract_id,
                stored,
                minimum_version,
                out_plan_json,
            )
        },
    )
}

/// The body of `platform_wallet_plan_contract_save`, run inside its panic
/// guard.
///
/// # Safety
/// As `platform_wallet_plan_contract_save`.
unsafe fn plan_contract_save_inner(
    contract_json: *const c_char,
    contract_id: *const u8,
    stored: Option<StoredContract>,
    minimum_version: u32,
    out_plan_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_plan_json);
    *out_plan_json = ptr::null_mut();
    check_ptr!(contract_json);
    let contract_json = unwrap_result_or_return!(CStr::from_ptr(contract_json).to_str());
    let contract_id = unwrap_result_or_return!(read_identifier(contract_id));
    let plan = unwrap_result_or_return!(plan_contract_save(
        contract_json,
        contract_id,
        stored,
        minimum_version,
    ));
    let json = save_plan_to_json(&plan).to_string();
    *out_plan_json = unwrap_result_or_return!(CString::new(json)).into_raw();
    PlatformWalletFFIResult::ok()
}

/// `plan` in the JSON shape `platform_wallet_plan_contract_save` documents.
fn save_plan_to_json(plan: &ContractSavePlan) -> serde_json::Value {
    json!({
        "change": plan.change.as_str(),
        "version": plan.version,
        "defaultName": plan.default_name,
    })
}

/// `sections` in the JSON shape `platform_wallet_split_contract_update_source`
/// documents.
fn source_to_json(sections: &ContractUpdateSource) -> serde_json::Value {
    json!({
        "documents": sections.documents,
        "tokens": sections.tokens,
        "groups": sections.groups,
        "keywords": sections.keywords,
        "description": sections.description,
        "config": sections.config,
        "carriesSharedDefinitions": sections.carries_shared_definitions,
    })
}

/// `preview` in the JSON shape `platform_wallet_preview_data_contract_update`
/// documents.
fn preview_to_json(preview: &DataContractUpdatePreview) -> serde_json::Value {
    json!({
        "currentVersion": preview.current_version,
        "newVersion": preview.new_version,
        "hasChanges": preview.has_changes(),
        "documentTypes": section_changes_to_json(&preview.document_types),
        "tokens": section_changes_to_json(&preview.tokens),
        "groups": section_changes_to_json(&preview.groups),
        "keywordsChanged": preview.keywords_changed,
        "descriptionChanged": preview.description_changed,
        "configChanged": preview.config_changed,
        "configChangedFields": preview.config_changed_fields,
        "moderatorsAdded": preview.moderators_added,
        "moderatorsRemoved": preview.moderators_removed,
    })
}

/// One section of a preview as `{"added":[...],"changed":[...]}`.
fn section_changes_to_json(changes: &ContractSectionChanges) -> serde_json::Value {
    json!({
        "added": changes.added,
        "changed": changes.changed,
    })
}

/// Decode an optional NUL-terminated UTF-8 C string.
unsafe fn read_optional_str<'a>(
    ptr: *const c_char,
) -> Result<Option<&'a str>, PlatformWalletFFIResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr).to_str()?;
    Ok(if s.is_empty() { None } else { Some(s) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(added: &[&str], changed: &[&str]) -> ContractSectionChanges {
        ContractSectionChanges {
            added: added.iter().map(|key| key.to_string()).collect(),
            changed: changed.iter().map(|key| key.to_string()).collect(),
        }
    }

    #[test]
    fn should_write_every_preview_field_in_the_documented_shape() {
        let preview = DataContractUpdatePreview {
            current_version: 1,
            new_version: 2,
            document_types: section(&["comment"], &["note"]),
            tokens: section(&["2", "10"], &[]),
            groups: section(&[], &["0"]),
            keywords_changed: true,
            description_changed: false,
            config_changed: true,
            config_changed_fields: vec!["moderation".to_string()],
            moderators_added: vec!["Added".to_string()],
            moderators_removed: vec!["Removed".to_string()],
        };

        assert_eq!(
            preview_to_json(&preview),
            json!({
                "currentVersion": 1,
                "newVersion": 2,
                "hasChanges": true,
                "documentTypes": { "added": ["comment"], "changed": ["note"] },
                "tokens": { "added": ["2", "10"], "changed": [] },
                "groups": { "added": [], "changed": ["0"] },
                "keywordsChanged": true,
                "descriptionChanged": false,
                "configChanged": true,
                "configChangedFields": ["moderation"],
                "moderatorsAdded": ["Added"],
                "moderatorsRemoved": ["Removed"],
            })
        );
    }

    #[test]
    fn should_take_has_changes_from_the_wallet_preview() {
        let preview = DataContractUpdatePreview {
            current_version: 4,
            new_version: 5,
            document_types: ContractSectionChanges::default(),
            tokens: ContractSectionChanges::default(),
            groups: ContractSectionChanges::default(),
            keywords_changed: false,
            description_changed: false,
            config_changed: false,
            config_changed_fields: Vec::new(),
            moderators_added: Vec::new(),
            moderators_removed: Vec::new(),
        };

        let json = preview_to_json(&preview);

        assert_eq!(json["hasChanges"], json!(preview.has_changes()));
        assert_eq!(json["hasChanges"], json!(false));
        assert_eq!(json["documentTypes"], json!({ "added": [], "changed": [] }));
    }

    #[test]
    fn should_return_the_split_sections_in_source_order() {
        let text = CString::new(
            r#"{"id":"x","documentSchemas":{"note":{"type":"object","properties":{"z":{"type":"string","position":0},"a":{"type":"string","position":1}}}},"description":null}"#,
        )
        .unwrap();
        let mut out: *mut c_char = ptr::null_mut();

        let result =
            unsafe { platform_wallet_split_contract_update_source(text.as_ptr(), &mut out) };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let json = unsafe { CString::from_raw(out) }.into_string().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            value["documents"],
            json!(
                r#"{"note":{"type":"object","properties":{"z":{"type":"string","position":0},"a":{"type":"string","position":1}}}}"#
            )
        );
        assert_eq!(value["description"], serde_json::Value::Null);
        assert_eq!(value["tokens"], serde_json::Value::Null);
        assert_eq!(value["carriesSharedDefinitions"], json!(false));
    }

    #[test]
    fn should_refuse_text_that_is_not_a_contract_and_leave_the_output_null() {
        let text = CString::new("[1, 2]").unwrap();
        let mut sentinel: c_char = 0;
        let mut out: *mut c_char = &mut sentinel;

        let result =
            unsafe { platform_wallet_split_contract_update_source(text.as_ptr(), &mut out) };

        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(out.is_null());
    }

    /// Plans the save of a version 2 contract over a stored row of `stored_version`.
    fn plan_over(
        stored_version: Option<u32>,
        minimum_version: u32,
        out: &mut *mut c_char,
    ) -> PlatformWalletFFIResult {
        let id = [7u8; 32];
        let base58 =
            Identifier::from(id).to_string(dpp::platform_value::string_encoding::Encoding::Base58);
        let contract =
            CString::new(json!({ "id": base58, "version": 2, "tokens": { "0": {} } }).to_string())
                .unwrap();
        unsafe {
            platform_wallet_plan_contract_save(
                contract.as_ptr(),
                id.as_ptr(),
                stored_version.is_some(),
                stored_version.unwrap_or_default(),
                true,
                minimum_version,
                out,
            )
        }
    }

    #[test]
    fn should_hand_over_the_plan_for_storing_a_fetched_contract() {
        for (stored_version, change) in [
            (None, "added"),
            (Some(1), "updated"),
            (Some(2), "unchanged"),
            (Some(3), "keptNewer"),
        ] {
            let mut out: *mut c_char = ptr::null_mut();
            let result = plan_over(stored_version, 0, &mut out);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            let json = unsafe { CString::from_raw(out) }.into_string().unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&json).unwrap(),
                json!({ "change": change, "version": 2, "defaultName": "Token Contract" })
            );
        }
    }

    #[test]
    fn should_leave_the_plan_null_when_the_contract_is_refused() {
        let mut sentinel: c_char = 0;
        let mut out: *mut c_char = &mut sentinel;
        let result = plan_over(None, 3, &mut out);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(out.is_null());
    }

    /// The export clears a caller's output slot before it refuses a null
    /// documents argument, so a reused slot never holds a stale pointer.
    #[test]
    fn should_clear_the_preview_output_before_refusing_null_documents() {
        let owner = [1u8; 32];
        let contract = [2u8; 32];
        let mut sentinel: c_char = 0;
        let mut out: *mut c_char = &mut sentinel;

        let result = unsafe {
            platform_wallet_preview_data_contract_update(
                0,
                owner.as_ptr(),
                contract.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                &mut out,
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(out.is_null());
    }
}
