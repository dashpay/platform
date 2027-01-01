//! JNI bridge for decode-any-kind state transition parsing — a thin
//! marshaler over `platform_wallet_parse_state_transition` (single Rust FFI
//! entry point, per the `packages/kotlin-sdk/CLAUDE.md` boundary rule).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TransactionsNative
//! .parseStateTransition`, driven by
//! `org.dashfoundation.dashsdk.identity.StateTransitionParser` — the
//! Android analog of Swift's `ManagedPlatformWallet.parseStateTransition`.
//!
//! ## Result convention
//!
//! `ParsedStateTransitionFFI` is a pointer graph (owned C strings and
//! arrays per kind). Rather than exposing a native handle plus N accessors
//! across JNI, the whole result is copied ONCE into a packed big-endian
//! blob (the convention `tx_decode.rs` and `pubkey_rows.rs` use) and every
//! Rust allocation is released via `platform_wallet_parse_state_transition_free`
//! before the export returns. Errors throw `DashSDKException` through the
//! shared `take_pwffi_error` mapping.
//!
//! ## BLOB layout (big-endian; keep in sync with `StateTransitionParser.parseBlob`)
//!
//! ```text
//! u8     kind                 (PARSED_STATE_TRANSITION_KIND_*)
//! u32    kind_name_len, u8[kind_name_len] kind_name (UTF-8)
//! u8     has_owner_id;  if 1: u8[32] owner_id
//! u8     is_signed
//! u16    user_fee_increase   (percentage added to the processing fee)
//! u8     complete            (0 = render details / the rows' details before approval)
//! u32    serialized_len, u8[serialized_len] serialized (tagged DPP bytes)
//! u32    details_len, u8[details_len] details (UTF-8; the single-line Debug
//!        dump of the whole transition for kinds 4 / 5 / 255, empty otherwise)
//! kind 1 (IdentityUpdate):
//!   u8[32] identity_id
//!   u32    add_count; repeat add_count times (same field order as
//!          `IdentityPubkeyCodec`):
//!     u32 key_id, u8 key_type, u8 purpose, u8 security_level, u8 read_only,
//!     u8  contract_bounds_kind, u16 data_len, u8[data_len] data,
//!     if contract_bounds_kind != 0: u8[32] contract_bounds_id,
//!     if contract_bounds_kind == 2: u16 doc_type_len, u8[doc_type_len] doc_type,
//!     u8  limits_flags (bit 0: u64 total_budget follows, bit 1: u64 expires_at follows)
//!   u32    disable_count, u32[disable_count] disable_ids
//! kind 2 (Batch):
//!   u8[32] owner_id
//!   u32    count; repeat count times:
//!     u8  family (0 document, 1 token, 2 fee shares), u8[32] data_contract_id,
//!     u16 action_len, u8[action_len] action,
//!     family 0: u16 doc_type_len, u8[doc_type_len] doc_type, u8[32] document_id
//!     family 1: u16 token_contract_position, u8[32] token_id
//!     family 2: nothing (a contract has one set of fee shares)
//!     u8  has_amount;    if 1: u64 amount
//!     u8  has_recipient; if 1: u8[32] recipient_id
//!     u8  has_token_count; if 1: u64 token_count (DirectPurchase; the
//!                         number of shares of a fee share row)
//!     u8  complete       (0 = the typed fields do not cover every material
//!                         field; the row must not be approved without
//!                         rendering details)
//!     u32 details_len, u8[details_len] details (UTF-8; empty when complete)
//! kind 3 (IdentityCreditTransfer):
//!   u8[32] identity_id, u8[32] recipient_id, u64 amount
//! kind 4 / 5 (DataContractCreate / DataContractUpdate):
//!   u8[32] contract_id, u8[32] owner_id,
//!   u32    count; repeat count times: u16 len, u8[len] document_type_name
//! kind 255 (other): nothing further
//! ```

use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::jbyteArray;
use jni::JNIEnv;
use platform_wallet_ffi::identity_update::ParsedIdentityUpdatePublicKeyFFI;
use platform_wallet_ffi::parse_state_transition::{
    platform_wallet_parse_state_transition, platform_wallet_parse_state_transition_free,
    ParsedBatchedTransitionFFI, ParsedStateTransitionFFI,
    PARSED_BATCHED_TRANSITION_FAMILY_DOCUMENT, PARSED_BATCHED_TRANSITION_FAMILY_FEE_SHARES,
    PARSED_BATCHED_TRANSITION_FAMILY_TOKEN, PARSED_STATE_TRANSITION_KIND_BATCH,
    PARSED_STATE_TRANSITION_KIND_CREDIT_TRANSFER,
    PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_CREATE,
    PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_UPDATE,
    PARSED_STATE_TRANSITION_KIND_IDENTITY_UPDATE,
};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

/// Append `u16 len + bytes` for a required C string. A null pointer or an
/// over-long string is a bug in the producing FFI, so it is reported as an
/// error rather than silently encoded as empty.
///
/// # Safety
/// `ptr` must be null or a valid NUL-terminated C string.
unsafe fn push_cstr(blob: &mut Vec<u8>, ptr: *const c_char, what: &str) -> Result<(), String> {
    if ptr.is_null() {
        return Err(format!("{what} is null"));
    }
    let bytes = CStr::from_ptr(ptr).to_bytes();
    let len = u16::try_from(bytes.len()).map_err(|_| format!("{what} exceeds u16 length"))?;
    blob.extend_from_slice(&len.to_be_bytes());
    blob.extend_from_slice(bytes);
    Ok(())
}

/// Append `u32 len + bytes` for an optional C string; null encodes as
/// length 0 (`details` is null exactly when there is nothing to render).
///
/// # Safety
/// `ptr` must be null or a valid NUL-terminated C string.
unsafe fn push_cstr32_opt(
    blob: &mut Vec<u8>,
    ptr: *const c_char,
    what: &str,
) -> Result<(), String> {
    let bytes: &[u8] = if ptr.is_null() {
        &[]
    } else {
        CStr::from_ptr(ptr).to_bytes()
    };
    push_count(blob, bytes.len(), what)?;
    blob.extend_from_slice(bytes);
    Ok(())
}

/// Append `u32 len + bytes` for a required C string.
///
/// # Safety
/// `ptr` must be null or a valid NUL-terminated C string.
unsafe fn push_cstr32(blob: &mut Vec<u8>, ptr: *const c_char, what: &str) -> Result<(), String> {
    if ptr.is_null() {
        return Err(format!("{what} is null"));
    }
    push_cstr32_opt(blob, ptr, what)
}

/// The `len` elements at `ptr`; a null pointer with a non-zero length is a
/// bug in the producing FFI.
///
/// # Safety
/// `ptr` must be null or point to `len` initialized elements that outlive `'a`.
unsafe fn ffi_slice<'a, T>(ptr: *const T, len: usize, what: &str) -> Result<&'a [T], String> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(format!("{what} pointer is null"));
    }
    Ok(std::slice::from_raw_parts(ptr, len))
}

/// # Safety
/// `key` must be a row owned by a live `ParsedIdentityUpdateFFI`.
unsafe fn push_parsed_public_key(
    blob: &mut Vec<u8>,
    key: &ParsedIdentityUpdatePublicKeyFFI,
) -> Result<(), String> {
    blob.extend_from_slice(&key.key_id.to_be_bytes());
    blob.push(key.key_type);
    blob.push(key.purpose);
    blob.push(key.security_level);
    blob.push(u8::from(key.read_only));
    blob.push(key.contract_bounds_kind);
    let data_len = u16::try_from(key.data_len).map_err(|_| "key data exceeds u16 length")?;
    blob.extend_from_slice(&data_len.to_be_bytes());
    if key.data_len > 0 {
        if key.data_ptr.is_null() {
            return Err("key data pointer is null".to_string());
        }
        blob.extend_from_slice(std::slice::from_raw_parts(key.data_ptr, key.data_len));
    }
    if key.contract_bounds_kind != 0 {
        blob.extend_from_slice(&key.contract_bounds_id);
    }
    if key.contract_bounds_kind == 2 {
        push_cstr(
            blob,
            key.contract_bounds_document_type,
            "contract bounds document type",
        )?;
    }
    let flags = u8::from(key.has_total_budget) | (u8::from(key.has_expires_at) << 1);
    blob.push(flags);
    if key.has_total_budget {
        blob.extend_from_slice(&key.total_budget.to_be_bytes());
    }
    if key.has_expires_at {
        blob.extend_from_slice(&key.expires_at.to_be_bytes());
    }
    Ok(())
}

/// # Safety
/// `row` must be a row owned by a live `ParsedBatchFFI`.
unsafe fn push_batched_transition(
    blob: &mut Vec<u8>,
    row: &ParsedBatchedTransitionFFI,
) -> Result<(), String> {
    blob.push(row.family);
    blob.extend_from_slice(&row.data_contract_id);
    push_cstr(blob, row.action, "batched transition action")?;
    match row.family {
        PARSED_BATCHED_TRANSITION_FAMILY_DOCUMENT => {
            push_cstr(blob, row.document_type, "batched document type")?;
            blob.extend_from_slice(&row.document_id);
        }
        PARSED_BATCHED_TRANSITION_FAMILY_TOKEN => {
            blob.extend_from_slice(&row.token_contract_position.to_be_bytes());
            blob.extend_from_slice(&row.token_id);
        }
        // A fee share row has no target beyond its contract.
        PARSED_BATCHED_TRANSITION_FAMILY_FEE_SHARES => {}
        // A family this bridge has no layout for is reported, never written as another
        // one: Kotlin would read its fields as something they are not.
        other => return Err(format!("batched transition family {other} has no layout")),
    }
    blob.push(u8::from(row.has_amount));
    if row.has_amount {
        blob.extend_from_slice(&row.amount.to_be_bytes());
    }
    blob.push(u8::from(row.has_recipient));
    if row.has_recipient {
        blob.extend_from_slice(&row.recipient_id);
    }
    blob.push(u8::from(row.has_token_count));
    if row.has_token_count {
        blob.extend_from_slice(&row.token_count.to_be_bytes());
    }
    blob.push(u8::from(row.complete));
    push_cstr32_opt(blob, row.details, "batched transition details")?;
    Ok(())
}

fn push_count(blob: &mut Vec<u8>, count: usize, what: &str) -> Result<(), String> {
    let count = u32::try_from(count).map_err(|_| format!("{what} count exceeds u32"))?;
    blob.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

/// Copy a `ParsedStateTransitionFFI` pointer graph into the packed blob.
///
/// # Safety
/// `parsed` must be a successful, not yet freed result of
/// `platform_wallet_parse_state_transition`.
pub(crate) unsafe fn encode_parsed_state_transition(
    parsed: &ParsedStateTransitionFFI,
) -> Result<Vec<u8>, String> {
    let mut blob = Vec::with_capacity(256 + parsed.serialized_len);
    blob.push(parsed.kind);
    // u32: a batch's name lists every transition in it.
    push_cstr32(&mut blob, parsed.kind_name, "kind name")?;
    blob.push(u8::from(parsed.has_owner_id));
    if parsed.has_owner_id {
        blob.extend_from_slice(&parsed.owner_id);
    }
    blob.push(u8::from(parsed.is_signed));
    blob.extend_from_slice(&parsed.user_fee_increase.to_be_bytes());
    blob.push(u8::from(parsed.complete));
    let serialized = ffi_slice(parsed.serialized, parsed.serialized_len, "serialized")?;
    push_count(&mut blob, serialized.len(), "serialized")?;
    blob.extend_from_slice(serialized);
    push_cstr32_opt(&mut blob, parsed.details, "details")?;

    match parsed.kind {
        PARSED_STATE_TRANSITION_KIND_IDENTITY_UPDATE => {
            let update = &parsed.identity_update;
            blob.extend_from_slice(&update.identity_id);
            let keys = ffi_slice(
                update.add_public_keys,
                update.add_public_keys_count,
                "added keys",
            )?;
            push_count(&mut blob, keys.len(), "added keys")?;
            for key in keys {
                push_parsed_public_key(&mut blob, key)?;
            }
            let disabled = ffi_slice(
                update.disable_public_key_ids,
                update.disable_public_key_ids_count,
                "disabled key ids",
            )?;
            push_count(&mut blob, disabled.len(), "disabled keys")?;
            for id in disabled {
                blob.extend_from_slice(&id.to_be_bytes());
            }
        }
        PARSED_STATE_TRANSITION_KIND_BATCH => {
            let batch = &parsed.batch;
            blob.extend_from_slice(&batch.owner_id);
            let rows = ffi_slice(
                batch.transitions,
                batch.transitions_count,
                "batched transitions",
            )?;
            push_count(&mut blob, rows.len(), "batched transitions")?;
            for row in rows {
                push_batched_transition(&mut blob, row)?;
            }
        }
        PARSED_STATE_TRANSITION_KIND_CREDIT_TRANSFER => {
            let transfer = &parsed.credit_transfer;
            blob.extend_from_slice(&transfer.identity_id);
            blob.extend_from_slice(&transfer.recipient_id);
            blob.extend_from_slice(&transfer.amount.to_be_bytes());
        }
        PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_CREATE
        | PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_UPDATE => {
            let contract = &parsed.data_contract;
            blob.extend_from_slice(&contract.contract_id);
            blob.extend_from_slice(&contract.owner_id);
            let names = ffi_slice(
                contract.document_type_names,
                contract.document_type_names_count,
                "document type names",
            )?;
            push_count(&mut blob, names.len(), "document type names")?;
            for name in names {
                push_cstr(&mut blob, *name, "document type name")?;
            }
        }
        _ => {}
    }
    Ok(blob)
}

/// Decode `bytes` as any DPP state transition and return the packed blob
/// described in the module doc. Throws `DashSDKException` on
/// undecodable bytes.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_parseStateTransition(
    mut env: JNIEnv,
    _class: JClass,
    transition_bytes: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let bytes = match env.convert_byte_array(&transition_bytes) {
            Ok(b) => b,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "transitionBytes byte[] was null/invalid");
                return ptr::null_mut();
            }
        };
        if bytes.is_empty() {
            throw_sdk_exception(env, 1, "transitionBytes must not be empty");
            return ptr::null_mut();
        }

        let mut out = ParsedStateTransitionFFI::default();
        let result = unsafe {
            platform_wallet_parse_state_transition(bytes.as_ptr(), bytes.len(), &mut out)
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_parse_state_transition_free(&mut out) };
            return ptr::null_mut();
        }

        let encoded = unsafe { encode_parsed_state_transition(&out) };
        unsafe { platform_wallet_parse_state_transition_free(&mut out) };

        match encoded {
            Ok(blob) => env
                .byte_array_from_slice(&blob)
                .map(|a| a.into_raw())
                .unwrap_or(ptr::null_mut()),
            Err(message) => {
                throw_sdk_exception(
                    env,
                    99,
                    &format!("parsed transition encode failed: {message}"),
                );
                ptr::null_mut()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::platform_value::platform_value;
    use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::DocumentTransferTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::{
        DocumentTransferTransition, DocumentTransition,
    };
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::token_direct_purchase_transition::v0::TokenDirectPurchaseTransitionV0;
    use dpp::state_transition::batch_transition::{
        DocumentCreateTransition, TokenDirectPurchaseTransition,
    };
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use std::collections::BTreeMap;
    use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
    use dpp::state_transition::batch_transition::batched_transition::{
        BatchedTransition, ShareTransition, TokenTransition,
    };
    use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
    use dpp::state_transition::batch_transition::{
        BatchTransition, BatchTransitionV1, TokenTransferTransition,
    };
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use dpp::state_transition::StateTransition;

    /// A DashPay Connect session-key registration: one HIGH auth key bound
    /// to a contract group with a budget and an expiry, one key disabled.
    /// The same fixture `StateTransitionParserTest` decodes on the Kotlin
    /// side from the pinned hex below.
    fn identity_update_bytes() -> Vec<u8> {
        StateTransition::IdentityUpdate(
            IdentityUpdateTransitionV0 {
                signature: BinaryData::new(vec![]),
                signature_public_key_id: 0,
                identity_id: Identifier::from([0x11; 32]),
                revision: 7,
                nonce: 9,
                add_public_keys: vec![
                    IdentityPublicKeyInCreationV1 {
                        id: 18,
                        key_type: KeyType::ECDSA_SECP256K1,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        read_only: false,
                        data: BinaryData::new(vec![0x03; 33]),
                        signature: BinaryData::new(vec![]),
                        contract_bounds: Some(ContractBounds::ContractGroup {
                            id: Identifier::from([0x66; 32]),
                        }),
                        total_budget: Some(10_000_000_000),
                        expires_at: Some(1_800_000_000_000),
                    }
                    .into(),
                    // A document-type-bound ENCRYPTION key: the bounds carry a
                    // variable-length document type name before the limits
                    // flags, so the field order after the string is pinned.
                    IdentityPublicKeyInCreationV0 {
                        id: 19,
                        key_type: KeyType::ECDSA_SECP256K1,
                        purpose: Purpose::ENCRYPTION,
                        security_level: SecurityLevel::MEDIUM,
                        read_only: true,
                        data: BinaryData::new(vec![0x02; 33]),
                        signature: BinaryData::new(vec![]),
                        contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                            id: Identifier::from([0x44; 32]),
                            document_type_name: "profile".to_string(),
                        }),
                    }
                    .into(),
                ],
                disable_public_keys: vec![4],
                user_fee_increase: 0,
            }
            .into(),
        )
        .serialize_to_bytes()
        .expect("fixture identity update serializes")
    }

    fn token_transfer_batch_bytes() -> Vec<u8> {
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([0x21; 32]),
            transitions: vec![BatchedTransition::Token(TokenTransition::Transfer(
                TokenTransferTransition::V0(TokenTransferTransitionV0 {
                    base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                        identity_contract_nonce: 4,
                        token_contract_position: 3,
                        data_contract_id: Identifier::from([0x42; 32]),
                        token_id: Identifier::from([0x77; 32]),
                        using_group_info: None,
                    }),
                    amount: 250,
                    recipient_id: Identifier::from([0x22; 32]),
                    public_note: None,
                    shared_encrypted_note: None,
                    private_encrypted_note: None,
                }),
            ))],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }))
        .serialize_to_bytes()
        .expect("fixture batch serializes")
    }

    fn parse_to_blob(bytes: &[u8]) -> Vec<u8> {
        let mut out = ParsedStateTransitionFFI::default();
        let result = unsafe {
            platform_wallet_parse_state_transition(bytes.as_ptr(), bytes.len(), &mut out)
        };
        assert_eq!(
            result.code,
            platform_wallet_ffi::error::PlatformWalletFFIResultCode::Success
        );
        let blob = unsafe { encode_parsed_state_transition(&out) }.expect("blob encodes");
        unsafe { platform_wallet_parse_state_transition_free(&mut out) };
        blob
    }

    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> &'a [u8] {
            let (head, tail) = self.0.split_at(n);
            self.0 = tail;
            head
        }
        fn u8(&mut self) -> u8 {
            self.take(1)[0]
        }
        fn u16(&mut self) -> u16 {
            u16::from_be_bytes(self.take(2).try_into().unwrap())
        }
        fn u32(&mut self) -> u32 {
            u32::from_be_bytes(self.take(4).try_into().unwrap())
        }
        fn u64(&mut self) -> u64 {
            u64::from_be_bytes(self.take(8).try_into().unwrap())
        }
        fn str32(&mut self) -> String {
            let len = self.u32() as usize;
            String::from_utf8(self.take(len).to_vec()).unwrap()
        }
        fn str16(&mut self) -> String {
            let len = self.u16() as usize;
            String::from_utf8(self.take(len).to_vec()).unwrap()
        }
    }

    #[test]
    fn identity_update_blob_round_trips_and_is_pinned_for_kotlin() {
        let bytes = identity_update_bytes();
        let blob = parse_to_blob(&bytes);

        let mut r = Reader(&blob);
        assert_eq!(r.u8(), PARSED_STATE_TRANSITION_KIND_IDENTITY_UPDATE);
        assert_eq!(r.str32(), "IdentityUpdate");
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x11; 32]);
        assert_eq!(r.u8(), 0, "unsigned");
        assert_eq!(r.u16(), 0, "user fee increase");
        assert_eq!(r.u8(), 1, "complete");
        let serialized_len = r.u32() as usize;
        assert_eq!(r.take(serialized_len), bytes.as_slice());
        assert_eq!(r.u32(), 0, "no details for a described kind");
        assert_eq!(r.take(32), &[0x11; 32]);
        assert_eq!(r.u32(), 2);
        assert_eq!(r.u32(), 18);
        assert_eq!(r.u8(), 0); // key type
        assert_eq!(r.u8(), 0); // purpose
        assert_eq!(r.u8(), 2); // HIGH
        assert_eq!(r.u8(), 0); // read only
        assert_eq!(r.u8(), 3); // ContractGroup
        assert_eq!(r.u16(), 33);
        assert_eq!(r.take(33), &[0x03; 33]);
        assert_eq!(r.take(32), &[0x66; 32]);
        assert_eq!(r.u8(), 0b11);
        assert_eq!(r.u64(), 10_000_000_000);
        assert_eq!(r.u64(), 1_800_000_000_000);
        // Second key: SingleContractDocumentType, whose document type name
        // sits between the bounds id and the limits flags.
        assert_eq!(r.u32(), 19);
        assert_eq!(r.u8(), 0); // key type
        assert_eq!(r.u8(), 1); // ENCRYPTION
        assert_eq!(r.u8(), 3); // MEDIUM
        assert_eq!(r.u8(), 1); // read only
        assert_eq!(r.u8(), 2); // SingleContractDocumentType
        assert_eq!(r.u16(), 33);
        assert_eq!(r.take(33), &[0x02; 33]);
        assert_eq!(r.take(32), &[0x44; 32]);
        assert_eq!(r.str16(), "profile");
        assert_eq!(r.u8(), 0, "no limits after the document type name");
        assert_eq!(r.u32(), 1);
        assert_eq!(r.u32(), 4);
        assert!(r.0.is_empty(), "trailing bytes");

        assert_eq!(
            blob, IDENTITY_UPDATE_GOLDEN,
            "identity-update blob drifted from the golden shared with StateTransitionParserTest"
        );
    }

    #[test]
    fn token_transfer_batch_blob_round_trips_and_is_pinned_for_kotlin() {
        let bytes = token_transfer_batch_bytes();
        let blob = parse_to_blob(&bytes);

        let mut r = Reader(&blob);
        assert_eq!(r.u8(), PARSED_STATE_TRANSITION_KIND_BATCH);
        assert_eq!(r.str32(), "DocumentsBatch([TokenTransfer])");
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u8(), 0);
        assert_eq!(r.u16(), 0, "user fee increase");
        assert_eq!(r.u8(), 1, "complete");
        let serialized_len = r.u32() as usize;
        assert_eq!(r.take(serialized_len), bytes.as_slice());
        assert_eq!(r.u32(), 0, "no details for a described kind");
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u32(), 1);
        assert_eq!(r.u8(), 1); // token family
        assert_eq!(r.take(32), &[0x42; 32]);
        assert_eq!(r.str16(), "Transfer");
        assert_eq!(r.u16(), 3);
        assert_eq!(r.take(32), &[0x77; 32]);
        assert_eq!(r.u8(), 1);
        assert_eq!(r.u64(), 250);
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x22; 32]);
        assert_eq!(r.u8(), 0, "no token count");
        assert_eq!(r.u8(), 1, "complete");
        assert_eq!(r.u32(), 0, "no details");
        assert!(r.0.is_empty(), "trailing bytes");

        assert_eq!(
            blob, TOKEN_TRANSFER_GOLDEN,
            "token-transfer blob drifted from the golden shared with StateTransitionParserTest"
        );
    }

    /// A document create (incomplete: its data renders in details), a
    /// document transfer and a token direct purchase, so the blob exercises
    /// both row families, the variable-length document type name and the
    /// details string before the fields that follow them.
    fn mixed_batch_bytes() -> Vec<u8> {
        let base = |document_type_name: &str| {
            DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: Identifier::from([0x0D; 32]),
                identity_contract_nonce: 1,
                document_type_name: document_type_name.to_string(),
                data_contract_id: Identifier::from([0x42; 32]),
            })
        };
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([0x21; 32]),
            transitions: vec![
                BatchedTransition::Document(DocumentTransition::Create(
                    DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                        base: base("post"),
                        entropy: [0xEE; 32],
                        data: BTreeMap::from([("message".to_string(), platform_value!("hi"))]),
                        prefunded_voting_balance: None,
                    }),
                )),
                BatchedTransition::Document(DocumentTransition::Transfer(
                    DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                        base: base("profile"),
                        revision: 2,
                        recipient_owner_id: Identifier::from([0x22; 32]),
                    }),
                )),
                BatchedTransition::Token(TokenTransition::DirectPurchase(
                    TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
                        base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                            identity_contract_nonce: 4,
                            token_contract_position: 3,
                            data_contract_id: Identifier::from([0x42; 32]),
                            token_id: Identifier::from([0x77; 32]),
                            using_group_info: None,
                        }),
                        token_count: 100,
                        total_agreed_price: 100_000_000,
                    }),
                )),
            ],
            user_fee_increase: 7,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }))
        .serialize_to_bytes()
        .expect("fixture mixed batch serializes")
    }

    #[test]
    fn mixed_batch_blob_round_trips_and_is_pinned_for_kotlin() {
        let bytes = mixed_batch_bytes();
        let blob = parse_to_blob(&bytes);

        let mut r = Reader(&blob);
        assert_eq!(r.u8(), PARSED_STATE_TRANSITION_KIND_BATCH);
        assert_eq!(
            r.str32(),
            "DocumentsBatch([Create, Transfer, TokenDirectPurchase])"
        );
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u8(), 0);
        assert_eq!(r.u16(), 7, "user fee increase");
        assert_eq!(r.u8(), 0, "incomplete: the create row renders its data");
        let serialized_len = r.u32() as usize;
        assert_eq!(r.take(serialized_len), bytes.as_slice());
        assert_eq!(r.u32(), 0, "no common details for a described kind");
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u32(), 3);

        // Document create: incomplete, data in details.
        assert_eq!(r.u8(), 0);
        assert_eq!(r.take(32), &[0x42; 32]);
        assert_eq!(r.str16(), "Create");
        assert_eq!(r.str16(), "post");
        assert_eq!(r.take(32), &[0x0D; 32]);
        assert_eq!(r.u8(), 0, "no amount");
        assert_eq!(r.u8(), 0, "no recipient");
        assert_eq!(r.u8(), 0, "no token count");
        assert_eq!(r.u8(), 0, "incomplete");
        let details_len = r.u32() as usize;
        let details = String::from_utf8(r.take(details_len).to_vec()).unwrap();
        assert!(details.contains("\"message\""), "{details}");

        // Document transfer: complete, recipient after the strings.
        assert_eq!(r.u8(), 0);
        assert_eq!(r.take(32), &[0x42; 32]);
        assert_eq!(r.str16(), "Transfer");
        assert_eq!(r.str16(), "profile");
        assert_eq!(r.take(32), &[0x0D; 32]);
        assert_eq!(r.u8(), 0, "no amount");
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x22; 32]);
        assert_eq!(r.u8(), 0, "no token count");
        assert_eq!(r.u8(), 1, "complete");
        assert_eq!(r.u32(), 0, "no details");

        // Direct purchase: amount, token count, complete.
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x42; 32]);
        assert_eq!(r.str16(), "DirectPurchase");
        assert_eq!(r.u16(), 3);
        assert_eq!(r.take(32), &[0x77; 32]);
        assert_eq!(r.u8(), 1);
        assert_eq!(r.u64(), 100_000_000);
        assert_eq!(r.u8(), 0, "no recipient");
        assert_eq!(r.u8(), 1);
        assert_eq!(r.u64(), 100);
        assert_eq!(r.u8(), 1, "complete");
        assert_eq!(r.u32(), 0, "no details");
        assert!(r.0.is_empty(), "trailing bytes");

        assert_eq!(
            blob, MIXED_BATCH_GOLDEN,
            "mixed-batch blob drifted from the golden shared with StateTransitionParserTest"
        );
    }

    /// A direct purchase whose agreed price ceiling is `u64::MAX`: the blob carries the full
    /// unsigned value, which the Kotlin reader must not see as a negative `Long`.
    #[test]
    fn max_price_purchase_blob_carries_the_unsigned_price() {
        let bytes = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([0x21; 32]),
            transitions: vec![BatchedTransition::Token(TokenTransition::DirectPurchase(
                TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
                    base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                        identity_contract_nonce: 4,
                        token_contract_position: 3,
                        data_contract_id: Identifier::from([0x42; 32]),
                        token_id: Identifier::from([0x77; 32]),
                        using_group_info: None,
                    }),
                    token_count: u64::MAX,
                    total_agreed_price: u64::MAX,
                }),
            ))],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }))
        .serialize_to_bytes()
        .expect("fixture batch serializes");
        let blob = parse_to_blob(&bytes);
        assert_eq!(
            blob, MAX_PRICE_PURCHASE_GOLDEN,
            "max-price blob drifted from the golden shared with StateTransitionParserTest"
        );
    }

    /// The four fee share items a batch can carry: a transfer, the setting of a price, the
    /// withdrawal of an offer and a purchase at the largest total 64 bits hold.
    fn fee_shares_batch_bytes() -> Vec<u8> {
        let contract = Identifier::from([0x42; 32]);
        let other = Identifier::from([0x22; 32]);
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([0x21; 32]),
            transitions: vec![
                BatchedTransition::Share(ShareTransition::new_transfer(
                    contract, 14, other, 100_000,
                )),
                BatchedTransition::Share(ShareTransition::new_set_price(
                    contract,
                    15,
                    Some(ContractFeeShareOffer {
                        shares: 200_000,
                        price_per_share: 1_000,
                    }),
                )),
                BatchedTransition::Share(ShareTransition::new_set_price(contract, 16, None)),
                BatchedTransition::Share(ShareTransition::new_purchase(
                    contract,
                    17,
                    other,
                    50_000,
                    u64::MAX,
                )),
            ],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }))
        .serialize_to_bytes()
        .expect("fixture batch serializes")
    }

    /// A fee share row is family 2 and has nothing between its action and its three optional
    /// values: the shares travel as the token count, the price as the amount and the other
    /// identity as the recipient.
    #[test]
    fn should_write_fee_share_rows_as_their_own_family_pinned_for_kotlin() {
        let bytes = fee_shares_batch_bytes();
        let blob = parse_to_blob(&bytes);

        let mut r = Reader(&blob);
        assert_eq!(r.u8(), PARSED_STATE_TRANSITION_KIND_BATCH);
        let _kind_name = r.str32();
        assert_eq!(r.u8(), 1);
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u8(), 0);
        assert_eq!(r.u16(), 0, "user fee increase");
        assert_eq!(r.u8(), 1, "complete");
        let serialized_len = r.u32() as usize;
        assert_eq!(r.take(serialized_len), bytes.as_slice());
        assert_eq!(r.u32(), 0, "no details for a described kind");
        assert_eq!(r.take(32), &[0x21; 32]);
        assert_eq!(r.u32(), 4);

        // (action, amount, recipient, shares)
        let rows: [(&str, Option<u64>, bool, Option<u64>); 4] = [
            ("Transfer", None, true, Some(100_000)),
            ("SetPrice", Some(1_000), false, Some(200_000)),
            ("WithdrawOffer", None, false, None),
            ("Purchase", Some(u64::MAX), true, Some(50_000)),
        ];
        for (action, amount, has_recipient, shares) in rows {
            assert_eq!(r.u8(), PARSED_BATCHED_TRANSITION_FAMILY_FEE_SHARES);
            assert_eq!(r.take(32), &[0x42; 32]);
            assert_eq!(r.str16(), action);
            assert_eq!(r.u8(), u8::from(amount.is_some()), "{action} amount");
            if let Some(amount) = amount {
                assert_eq!(r.u64(), amount);
            }
            assert_eq!(r.u8(), u8::from(has_recipient), "{action} recipient");
            if has_recipient {
                assert_eq!(r.take(32), &[0x22; 32]);
            }
            assert_eq!(r.u8(), u8::from(shares.is_some()), "{action} shares");
            if let Some(shares) = shares {
                assert_eq!(r.u64(), shares);
            }
            assert_eq!(r.u8(), 1, "complete");
            assert_eq!(r.u32(), 0, "no details");
        }
        assert!(r.0.is_empty(), "trailing bytes");

        assert_eq!(
            blob, FEE_SHARES_BATCH_GOLDEN,
            "fee-shares blob drifted from the golden shared with StateTransitionParserTest"
        );
    }

    /// A family this bridge has no layout for is an error, never written with another
    /// family's fields.
    #[test]
    fn should_refuse_a_row_of_a_family_without_a_layout() {
        let row = ParsedBatchedTransitionFFI {
            family: 3,
            action: c"Mystery".as_ptr().cast_mut(),
            ..ParsedBatchedTransitionFFI::default()
        };
        let mut blob = Vec::new();
        let refused = unsafe { push_batched_transition(&mut blob, &row) };
        assert_eq!(
            refused,
            Err("batched transition family 3 has no layout".to_string())
        );
    }

    /// The checked-in golden blobs, shared byte-for-byte with the Kotlin
    /// decoder test (`StateTransitionParserTest`). Referenced from the single
    /// canonical copy in the Kotlin SDK's test resources so the two cannot
    /// drift, the way `pubkey_rows.rs` anchors its registration golden.
    const IDENTITY_UPDATE_GOLDEN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/parsed_identity_update_v1.bin"
    ));
    const TOKEN_TRANSFER_GOLDEN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/parsed_token_transfer_batch_v1.bin"
    ));
    const MIXED_BATCH_GOLDEN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/parsed_mixed_batch_v1.bin"
    ));
    const MAX_PRICE_PURCHASE_GOLDEN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/parsed_max_price_purchase_v1.bin"
    ));
    const FEE_SHARES_BATCH_GOLDEN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/parsed_fee_shares_batch_v1.bin"
    ));
}
