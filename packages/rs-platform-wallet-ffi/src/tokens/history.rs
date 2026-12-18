//! FFI bindings for a token's event history.
//!
//! Four read entry points, one per read of
//! `platform_wallet::wallet::tokens`: a kind of event by date, a kind of
//! event by an identity, the token's pauses or resumptions, and the updates
//! of one configuration item. Each returns one page, newest first, as a
//! UTF-8 JSON document allocated on the Rust side; callers free it with
//! `platform_wallet_free_string`.
//!
//! A read blocks the calling thread on this crate's runtime until the page
//! arrives. Called from a thread already inside a Tokio runtime (a callback
//! the wallet invokes runs on one), it returns `ErrorWalletOperation`
//! instead of blocking; the host moves the call to a thread of its own. The
//! wallet's handle is looked up and released before the request goes out, so
//! a slow read does not hold the handle registry.
//!
//! Which (kind, role) pairs the token history contract can serve is the
//! wallet's rule, not this file's: an unsupported pair comes back as the
//! wallet's error, and two more entry points hand a host the wallet's answer
//! to "is this kind read by date" and "by an identity in this role", so it
//! does not keep a copy of that table.
//!
//! JSON shape of a page:
//! ```json
//! {
//!   "entries": [
//!     {
//!       "documentId": "<base58 32-byte id>",
//!       "actorId": "<base58 identity id>",
//!       "createdAtMs": <u64>,
//!       "blockHeight": <u64>,
//!       "type": "mint" | "burn" | "transfer" | "claim" | "directPricing"
//!             | "directPurchase" | "freeze" | "unfreeze"
//!             | "destroyFrozenFunds" | "emergencyAction" | "configUpdate",
//!       "event": { ...per-type payload... }
//!     }
//!   ],
//!   "nextStartAfter": "<base58 document id>" | null
//! }
//! ```
//!
//! `type` is `TokenEvent::associated_document_type_name()`. Token amounts
//! and credits are JSON strings, as in `group_queries.rs`. Encrypted
//! transfer notes are hex of the stored ciphertext beside their key
//! indices; nothing here decrypts them. `nextStartAfter` is the
//! `start_after_document_id` of the next call, `null` after the last page.

use std::os::raw::c_char;

use dash_sdk::platform::documents::page::DocumentsPage;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionTypeWithResolvedRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionResolvedRecipient;
use dpp::prelude::Identifier;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::token_event::TokenEvent;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use platform_wallet::wallet::tokens::{
    token_config_update_history, token_emergency_action_history, token_history_by_date,
    token_history_by_identity, TokenHistoryEntry, TokenHistoryKind, TokenHistoryPage,
    TokenHistoryRole,
};
use serde_json::{json, Value};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::read_identifier;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// The kind a raw `u8` from the FFI caller names: its position in
/// [`TokenHistoryKind::ALL`].
fn decode_kind(kind: u8) -> Result<TokenHistoryKind, PlatformWalletFFIResult> {
    TokenHistoryKind::ALL
        .get(usize::from(kind))
        .copied()
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!(
                    "Invalid token history kind: {kind} (expected 0 to {})",
                    TokenHistoryKind::ALL.len() - 1
                ),
            )
        })
}

/// The role a raw `u8` from the FFI caller names.
fn decode_role(role: u8) -> Result<TokenHistoryRole, PlatformWalletFFIResult> {
    match role {
        0 => Ok(TokenHistoryRole::Actor),
        1 => Ok(TokenHistoryRole::Subject),
        other => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("Invalid token history role: {other} (expected 0 or 1)"),
        )),
    }
}

/// The emergency action a raw `u8` from the FFI caller names, the number a
/// history document holds for it.
fn decode_emergency_action(action: u8) -> Result<TokenEmergencyAction, PlatformWalletFFIResult> {
    match action {
        0 => Ok(TokenEmergencyAction::Pause),
        1 => Ok(TokenEmergencyAction::Resume),
        other => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("Invalid token emergency action: {other} (expected 0 or 1)"),
        )),
    }
}

/// The page the caller asks for: `limit` documents (0 is the platform's cap)
/// after `start_after_document_id`, which is NULL for the first page.
unsafe fn read_page(
    start_after_document_id: *const u8,
    limit: u32,
) -> Result<DocumentsPage, PlatformWalletFFIResult> {
    let start_after = if start_after_document_id.is_null() {
        None
    } else {
        Some(read_identifier(start_after_document_id).map_err(PlatformWalletFFIResult::from)?)
    };
    Ok(DocumentsPage {
        limit: Some(limit),
        start_after,
    })
}

fn base58(identifier: &Identifier) -> String {
    bs58::encode(identifier.as_bytes()).into_string()
}

fn render_price_schedule(schedule: &TokenPricingSchedule) -> Value {
    match schedule {
        TokenPricingSchedule::SinglePrice(price) => json!({
            "kind": "singlePrice",
            "price": price.to_string(),
        }),
        TokenPricingSchedule::SetPrices(tiers) => json!({
            "kind": "setPrices",
            "tiers": tiers
                .iter()
                .map(|(amount, price)| json!({
                    "amount": amount.to_string(),
                    "price": price.to_string(),
                }))
                .collect::<Vec<_>>(),
        }),
    }
}

/// The `event` object of an entry. The events of a token's shielded pool are
/// never recorded as history documents, so the wallet's reads do not return
/// them; one here is refused rather than rendered as something else.
fn render_event(event: &TokenEvent) -> Result<Value, PlatformWalletFFIResult> {
    let rendered = match event {
        TokenEvent::Mint(amount, recipient, note) => json!({
            "amount": amount.to_string(),
            "recipientId": base58(recipient),
            "note": note,
        }),
        TokenEvent::Burn(amount, burn_from, note) => json!({
            "amount": amount.to_string(),
            "burnFromId": base58(burn_from),
            "note": note,
        }),
        TokenEvent::Freeze(frozen, note) | TokenEvent::Unfreeze(frozen, note) => json!({
            "frozenIdentityId": base58(frozen),
            "note": note,
        }),
        TokenEvent::DestroyFrozenFunds(frozen, amount, note) => json!({
            "frozenIdentityId": base58(frozen),
            "amount": amount.to_string(),
            "note": note,
        }),
        TokenEvent::Transfer(recipient, public_note, shared_note, personal_note, amount) => json!({
            "amount": amount.to_string(),
            "recipientId": base58(recipient),
            "publicNote": public_note,
            "sharedEncryptedNote": shared_note.as_ref().map(|(sender, recipient, data)| json!({
                "senderKeyIndex": sender,
                "recipientKeyIndex": recipient,
                "data": hex::encode(data),
            })),
            "personalEncryptedNote": personal_note.as_ref().map(|(root, derivation, data)| json!({
                "rootEncryptionKeyIndex": root,
                "derivationEncryptionKeyIndex": derivation,
                "data": hex::encode(data),
            })),
        }),
        TokenEvent::Claim(recipient, amount, note) => {
            let (distribution, recipient_kind, recipient_id) = match recipient {
                TokenDistributionTypeWithResolvedRecipient::PreProgrammed(id) => {
                    ("preProgrammed", "identity", id)
                }
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::ContractOwnerIdentity(id),
                ) => ("perpetual", "contractOwner", id),
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Identity(id),
                ) => ("perpetual", "identity", id),
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Evonode(id),
                ) => ("perpetual", "evonode", id),
                TokenDistributionTypeWithResolvedRecipient::OncePerIdentity(id) => {
                    ("oncePerIdentity", "identity", id)
                }
            };
            json!({
                "amount": amount.to_string(),
                "recipientId": base58(recipient_id),
                "distribution": distribution,
                "recipientKind": recipient_kind,
                "note": note,
            })
        }
        TokenEvent::EmergencyAction(action, note) => json!({
            "action": match action {
                TokenEmergencyAction::Pause => "pause",
                TokenEmergencyAction::Resume => "resume",
            },
            "note": note,
        }),
        TokenEvent::ConfigUpdate(item, note) => json!({
            "changeItemType": item.u8_item_index(),
            "description": item.to_string(),
            "note": note,
        }),
        TokenEvent::ChangePriceForDirectPurchase(schedule, note) => json!({
            "priceSchedule": schedule.as_ref().map(render_price_schedule),
            "note": note,
        }),
        TokenEvent::DirectPurchase(amount, total_cost) => json!({
            "amount": amount.to_string(),
            "totalCost": total_cost.to_string(),
        }),
        TokenEvent::Shield(..)
        | TokenEvent::Unshield(..)
        | TokenEvent::ShieldedTransfer
        | TokenEvent::MintToPool(..)
        | TokenEvent::BurnFromPool(..)
        | TokenEvent::ClaimToPool(..)
        | TokenEvent::DirectPurchaseToPool(..) => {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorSerialization,
                format!(
                    "a {} event is not a token history entry",
                    event.associated_document_type_name()
                ),
            ))
        }
    };
    Ok(rendered)
}

fn render_entry(entry: &TokenHistoryEntry) -> Result<Value, PlatformWalletFFIResult> {
    Ok(json!({
        "documentId": base58(&entry.document_id),
        "actorId": base58(&entry.actor_id),
        "createdAtMs": entry.created_at_ms,
        "blockHeight": entry.block_height,
        "type": entry.event.associated_document_type_name(),
        "event": render_event(&entry.event)?,
    }))
}

fn render_page(page: &TokenHistoryPage) -> Result<Value, PlatformWalletFFIResult> {
    let entries = page
        .entries
        .iter()
        .map(render_entry)
        .collect::<Result<Vec<_>, _>>()?;
    let next_start_after = page
        .next
        .and_then(|next| next.start_after)
        .map(|id| base58(&id));
    Ok(json!({
        "entries": entries,
        "nextStartAfter": next_start_after,
    }))
}

/// Write `page` to `out_json` as a NUL-terminated C string. The caller frees
/// it with `platform_wallet_free_string`.
unsafe fn emit_page(
    page: &TokenHistoryPage,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    let value = unwrap_result_or_return!(render_page(page));
    let serialized = unwrap_result_or_return!(serde_json::to_string(&value));
    let cstring = unwrap_result_or_return!(std::ffi::CString::new(serialized));
    *out_json = cstring.into_raw();
    PlatformWalletFFIResult::ok()
}

/// One page of the `kind` events of the token `token_id`, newest first.
/// Writes the page's JSON (see the module docs) to `out_json`.
///
/// `kind` is the position of the kind in `TokenHistoryKind::ALL`: 0 mint,
/// 1 burn, 2 transfer, 3 claim, 4 directPricing, 5 directPurchase, 6 freeze,
/// 7 unfreeze, 8 destroyFrozenFunds, 9 emergencyAction, 10 configUpdate. The
/// wallet refuses the kinds the contract does not index by date alone.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `token_id` must point at exactly 32 readable bytes.
/// - `start_after_document_id` may be NULL (the first page); when non-NULL
///   it must point at exactly 32 readable bytes.
/// - `out_json` must be a writable `*mut *mut c_char`. On success the
///   caller owns the string and must free it via
///   `platform_wallet_free_string`.
/// - Call it from a thread outside any Tokio runtime; inside one (a wallet
///   callback) it returns `ErrorWalletOperation`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_token_history_by_date(
    wallet_handle: Handle,
    token_id: *const u8,
    kind: u8,
    start_after_document_id: *const u8,
    limit: u32,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = std::ptr::null_mut();
    if let Err(result) = ensure_not_on_runtime("token history by date") {
        return result;
    }

    let token_id = unwrap_result_or_return!(read_identifier(token_id));
    let kind = unwrap_result_or_return!(decode_kind(kind));
    let page = unwrap_result_or_return!(read_page(start_after_document_id, limit));

    // Only the lookup runs under the registry's lock: the request and its
    // retries must not hold up another wallet's handle.
    let sdk = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.sdk_arc())
    );
    let result =
        block_on_worker(
            async move { token_history_by_date(sdk.as_ref(), token_id, kind, page).await },
        );
    let page = unwrap_result_or_return!(result);
    emit_page(&page, out_json)
}

/// One page of the `kind` events of the token `token_id` that the identity
/// `identity_id` caused (`role` 0, the actor) or that name it (`role` 1, the
/// subject: the recipient, the identity burned from or frozen), newest
/// first. Writes the page's JSON (see the module docs) to `out_json`.
///
/// `kind` is as in [`platform_wallet_token_history_by_date`]. The wallet
/// refuses the (kind, role) pairs the contract has no index for.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `token_id` and `identity_id` must each point at exactly 32 readable
///   bytes.
/// - `start_after_document_id` may be NULL (the first page); when non-NULL
///   it must point at exactly 32 readable bytes.
/// - `out_json` must be a writable `*mut *mut c_char`. On success the
///   caller owns the string and must free it via
///   `platform_wallet_free_string`.
/// - Call it from a thread outside any Tokio runtime; inside one (a wallet
///   callback) it returns `ErrorWalletOperation`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_history_by_identity(
    wallet_handle: Handle,
    token_id: *const u8,
    kind: u8,
    role: u8,
    identity_id: *const u8,
    start_after_document_id: *const u8,
    limit: u32,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = std::ptr::null_mut();
    if let Err(result) = ensure_not_on_runtime("token history by identity") {
        return result;
    }

    let token_id = unwrap_result_or_return!(read_identifier(token_id));
    let kind = unwrap_result_or_return!(decode_kind(kind));
    let role = unwrap_result_or_return!(decode_role(role));
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let page = unwrap_result_or_return!(read_page(start_after_document_id, limit));

    // Only the lookup runs under the registry's lock: the request and its
    // retries must not hold up another wallet's handle.
    let sdk = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.sdk_arc())
    );
    let result = block_on_worker(async move {
        token_history_by_identity(sdk.as_ref(), token_id, kind, role, identity_id, page).await
    });
    let page = unwrap_result_or_return!(result);
    emit_page(&page, out_json)
}

/// One page of the pauses (`action` 0) or of the resumptions (`action` 1) of
/// the token `token_id`, newest first. Writes the page's JSON (see the
/// module docs) to `out_json`.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `token_id` must point at exactly 32 readable bytes.
/// - `start_after_document_id` may be NULL (the first page); when non-NULL
///   it must point at exactly 32 readable bytes.
/// - `out_json` must be a writable `*mut *mut c_char`. On success the
///   caller owns the string and must free it via
///   `platform_wallet_free_string`.
/// - Call it from a thread outside any Tokio runtime; inside one (a wallet
///   callback) it returns `ErrorWalletOperation`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_token_emergency_action_history(
    wallet_handle: Handle,
    token_id: *const u8,
    action: u8,
    start_after_document_id: *const u8,
    limit: u32,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = std::ptr::null_mut();
    if let Err(result) = ensure_not_on_runtime("token emergency action history") {
        return result;
    }

    let token_id = unwrap_result_or_return!(read_identifier(token_id));
    let action = unwrap_result_or_return!(decode_emergency_action(action));
    let page = unwrap_result_or_return!(read_page(start_after_document_id, limit));

    // Only the lookup runs under the registry's lock: the request and its
    // retries must not hold up another wallet's handle.
    let sdk = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.sdk_arc())
    );
    let result = block_on_worker(async move {
        token_emergency_action_history(sdk.as_ref(), token_id, action, page).await
    });
    let page = unwrap_result_or_return!(result);
    emit_page(&page, out_json)
}

/// One page of the updates of one configuration item of the token
/// `token_id`, newest first. `change_item_type` is the item's number,
/// rs-dpp's `TokenConfigurationChangeItem::u8_item_index`; a number no update
/// has reads as an empty page. Writes the page's JSON (see the module docs)
/// to `out_json`.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `token_id` must point at exactly 32 readable bytes.
/// - `start_after_document_id` may be NULL (the first page); when non-NULL
///   it must point at exactly 32 readable bytes.
/// - `out_json` must be a writable `*mut *mut c_char`. On success the
///   caller owns the string and must free it via
///   `platform_wallet_free_string`.
/// - Call it from a thread outside any Tokio runtime; inside one (a wallet
///   callback) it returns `ErrorWalletOperation`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_token_config_update_history(
    wallet_handle: Handle,
    token_id: *const u8,
    change_item_type: u8,
    start_after_document_id: *const u8,
    limit: u32,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = std::ptr::null_mut();
    if let Err(result) = ensure_not_on_runtime("token config update history") {
        return result;
    }

    let token_id = unwrap_result_or_return!(read_identifier(token_id));
    let page = unwrap_result_or_return!(read_page(start_after_document_id, limit));

    // Only the lookup runs under the registry's lock: the request and its
    // retries must not hold up another wallet's handle.
    let sdk = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.sdk_arc())
    );
    let result = block_on_worker(async move {
        token_config_update_history(sdk.as_ref(), token_id, change_item_type, page).await
    });
    let page = unwrap_result_or_return!(result);
    emit_page(&page, out_json)
}

/// Whether [`platform_wallet_token_history_by_date`] reads the `kind` events:
/// the wallet's `TokenHistoryKind::is_indexed_by_date`, written to
/// `out_indexed`. `kind` is as in that read. No wallet and no network.
///
/// # Safety
/// - `out_indexed` must be a writable `*mut bool`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_token_history_kind_is_indexed_by_date(
    kind: u8,
    out_indexed: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_indexed);
    *out_indexed = false;

    let kind = unwrap_result_or_return!(decode_kind(kind));
    *out_indexed = kind.is_indexed_by_date();
    PlatformWalletFFIResult::ok()
}

/// Whether [`platform_wallet_token_history_by_identity`] reads the `kind`
/// events by the identity in `role`: the wallet's
/// `TokenHistoryKind::is_indexed_by_identity`, written to `out_indexed`.
/// `kind` and `role` are as in that read. No wallet and no network.
///
/// # Safety
/// - `out_indexed` must be a writable `*mut bool`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_token_history_kind_is_indexed_by_identity(
    kind: u8,
    role: u8,
    out_indexed: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_indexed);
    *out_indexed = false;

    let kind = unwrap_result_or_return!(decode_kind(kind));
    let role = unwrap_result_or_return!(decode_role(role));
    *out_indexed = kind.is_indexed_by_identity(role);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::ffi::CStr;
    use std::ptr;

    use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;

    // The payloads below are the ones the Swift SDK's
    // `TokenHistoryDecodingTests` decodes, character for character.

    /// 32 bytes of 1, of 2 and of 3 in base58.
    const ID_1: &str = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi";
    const ID_2: &str = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR";
    const ID_3: &str = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8";

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn entry(event: TokenEvent) -> TokenHistoryEntry {
        TokenHistoryEntry {
            document_id: id(3),
            actor_id: id(1),
            created_at_ms: 1_765_000_000_000,
            block_height: 774_044,
            event,
        }
    }

    fn parsed(json: &str) -> Value {
        serde_json::from_str(json).expect("the expected payload is JSON")
    }

    /// The entry `event` renders to, compared with the envelope around
    /// `type` and `event`.
    fn assert_renders(event: TokenEvent, kind: &str, expected_event: &str) {
        let rendered = render_entry(&entry(event)).expect("a history event renders");
        let expected = parsed(&format!(
            r#"{{"documentId":"{ID_3}","actorId":"{ID_1}","createdAtMs":1765000000000,"blockHeight":774044,"type":"{kind}","event":{expected_event}}}"#
        ));
        assert_eq!(rendered, expected);
    }

    #[test]
    fn should_render_the_three_fixture_ids_as_the_base58_the_payloads_hold() {
        assert_eq!(base58(&id(1)), ID_1);
        assert_eq!(base58(&id(2)), ID_2);
        assert_eq!(base58(&id(3)), ID_3);
    }

    #[test]
    fn should_render_a_mint_and_a_burn_with_string_amounts() {
        assert_renders(
            TokenEvent::Mint(u64::MAX, id(2), Some("first".to_string())),
            "mint",
            &format!(
                r#"{{"amount":"18446744073709551615","recipientId":"{ID_2}","note":"first"}}"#
            ),
        );
        assert_renders(
            TokenEvent::Burn(100_000_000, id(2), None),
            "burn",
            &format!(r#"{{"amount":"100000000","burnFromId":"{ID_2}","note":null}}"#),
        );
    }

    #[test]
    fn should_render_a_transfer_with_its_encrypted_notes_as_stored() {
        assert_renders(
            TokenEvent::Transfer(
                id(2),
                Some("rent".to_string()),
                Some((1, 2, vec![0xde, 0xad])),
                Some((3, 4, vec![0xbe, 0xef])),
                50_000_000,
            ),
            "transfer",
            &format!(
                r#"{{"amount":"50000000","recipientId":"{ID_2}","publicNote":"rent","sharedEncryptedNote":{{"senderKeyIndex":1,"recipientKeyIndex":2,"data":"dead"}},"personalEncryptedNote":{{"rootEncryptionKeyIndex":3,"derivationEncryptionKeyIndex":4,"data":"beef"}}}}"#
            ),
        );
        assert_renders(
            TokenEvent::Transfer(id(2), None, None, None, 1),
            "transfer",
            &format!(
                r#"{{"amount":"1","recipientId":"{ID_2}","publicNote":null,"sharedEncryptedNote":null,"personalEncryptedNote":null}}"#
            ),
        );
    }

    #[test]
    fn should_render_a_claim_with_its_distribution_and_the_kind_of_recipient() {
        let cases = [
            (
                TokenDistributionTypeWithResolvedRecipient::PreProgrammed(id(2)),
                "preProgrammed",
                "identity",
            ),
            (
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::ContractOwnerIdentity(id(2)),
                ),
                "perpetual",
                "contractOwner",
            ),
            (
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Identity(id(2)),
                ),
                "perpetual",
                "identity",
            ),
            (
                TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Evonode(id(2)),
                ),
                "perpetual",
                "evonode",
            ),
            (
                TokenDistributionTypeWithResolvedRecipient::OncePerIdentity(id(2)),
                "oncePerIdentity",
                "identity",
            ),
        ];
        for (recipient, distribution, recipient_kind) in cases {
            assert_renders(
                TokenEvent::Claim(recipient, 7, None),
                "claim",
                &format!(
                    r#"{{"amount":"7","recipientId":"{ID_2}","distribution":"{distribution}","recipientKind":"{recipient_kind}","note":null}}"#
                ),
            );
        }
    }

    #[test]
    fn should_render_a_price_change_as_no_price_a_single_price_or_tiers() {
        assert_renders(
            TokenEvent::ChangePriceForDirectPurchase(None, None),
            "directPricing",
            r#"{"priceSchedule":null,"note":null}"#,
        );
        assert_renders(
            TokenEvent::ChangePriceForDirectPurchase(
                Some(TokenPricingSchedule::SinglePrice(1000)),
                Some("sale".to_string()),
            ),
            "directPricing",
            r#"{"priceSchedule":{"kind":"singlePrice","price":"1000"},"note":"sale"}"#,
        );
        assert_renders(
            TokenEvent::ChangePriceForDirectPurchase(
                Some(TokenPricingSchedule::SetPrices(BTreeMap::from([
                    (10, 90),
                    (1, 100),
                ]))),
                None,
            ),
            "directPricing",
            r#"{"priceSchedule":{"kind":"setPrices","tiers":[{"amount":"1","price":"100"},{"amount":"10","price":"90"}]},"note":null}"#,
        );
    }

    #[test]
    fn should_render_a_direct_purchase_with_its_cost() {
        assert_renders(
            TokenEvent::DirectPurchase(5, 5000),
            "directPurchase",
            r#"{"amount":"5","totalCost":"5000"}"#,
        );
    }

    #[test]
    fn should_render_the_freeze_family_with_the_frozen_identity() {
        let frozen = format!(r#"{{"frozenIdentityId":"{ID_2}","note":"why"}}"#);
        assert_renders(
            TokenEvent::Freeze(id(2), Some("why".to_string())),
            "freeze",
            &frozen,
        );
        assert_renders(
            TokenEvent::Unfreeze(id(2), Some("why".to_string())),
            "unfreeze",
            &frozen,
        );
        assert_renders(
            TokenEvent::DestroyFrozenFunds(id(2), 42, None),
            "destroyFrozenFunds",
            &format!(r#"{{"frozenIdentityId":"{ID_2}","amount":"42","note":null}}"#),
        );
    }

    #[test]
    fn should_render_an_emergency_action_by_name() {
        assert_renders(
            TokenEvent::EmergencyAction(TokenEmergencyAction::Pause, Some("halt".to_string())),
            "emergencyAction",
            r#"{"action":"pause","note":"halt"}"#,
        );
        assert_renders(
            TokenEvent::EmergencyAction(TokenEmergencyAction::Resume, None),
            "emergencyAction",
            r#"{"action":"resume","note":null}"#,
        );
    }

    #[test]
    fn should_render_a_config_update_with_the_item_number_and_rs_dpps_description() {
        assert_renders(
            TokenEvent::ConfigUpdate(TokenConfigurationChangeItem::MaxSupply(Some(500)), None),
            "configUpdate",
            r#"{"changeItemType":4,"description":"Max Supply: 500","note":null}"#,
        );
    }

    #[test]
    fn should_refuse_a_shielded_pool_event() {
        let result = render_entry(&entry(TokenEvent::Shield(1))).expect_err("not a history event");
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorSerialization);
    }

    #[test]
    fn should_render_a_page_with_the_cursor_of_the_next_one() {
        let page = TokenHistoryPage {
            entries: vec![entry(TokenEvent::DirectPurchase(5, 5000))],
            next: Some(DocumentsPage {
                limit: Some(1),
                start_after: Some(id(3)),
            }),
        };
        let expected = parsed(&format!(
            r#"{{"entries":[{{"documentId":"{ID_3}","actorId":"{ID_1}","createdAtMs":1765000000000,"blockHeight":774044,"type":"directPurchase","event":{{"amount":"5","totalCost":"5000"}}}}],"nextStartAfter":"{ID_3}"}}"#
        ));
        assert_eq!(render_page(&page).expect("the page renders"), expected);
    }

    #[test]
    fn should_render_the_last_page_without_a_cursor() {
        let page = TokenHistoryPage {
            entries: Vec::new(),
            next: None,
        };
        assert_eq!(
            render_page(&page).expect("the page renders"),
            parsed(r#"{"entries":[],"nextStartAfter":null}"#)
        );
    }

    #[test]
    fn should_write_a_page_as_a_c_string_the_caller_frees() {
        let page = TokenHistoryPage {
            entries: Vec::new(),
            next: None,
        };
        let mut out: *mut c_char = ptr::null_mut();
        let result = unsafe { emit_page(&page, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!out.is_null());
        let json = unsafe { CStr::from_ptr(out) }
            .to_str()
            .expect("the page is UTF-8")
            .to_string();
        unsafe { drop(std::ffi::CString::from_raw(out)) };
        assert_eq!(
            parsed(&json),
            parsed(r#"{"entries":[],"nextStartAfter":null}"#)
        );
    }

    #[test]
    fn should_decode_a_kind_as_its_position_in_the_wallets_list() {
        for (position, kind) in TokenHistoryKind::ALL.into_iter().enumerate() {
            let raw = u8::try_from(position).expect("eleven kinds");
            assert_eq!(decode_kind(raw).expect("a listed kind"), kind);
        }
        // The numbers the Swift SDK's `TokenHistoryKind` sends.
        let names: Vec<_> = TokenHistoryKind::ALL
            .iter()
            .map(|kind| kind.document_type_name())
            .collect();
        assert_eq!(
            names,
            [
                "mint",
                "burn",
                "transfer",
                "claim",
                "directPricing",
                "directPurchase",
                "freeze",
                "unfreeze",
                "destroyFrozenFunds",
                "emergencyAction",
                "configUpdate",
            ]
        );
        let refused = decode_kind(11).expect_err("no twelfth kind");
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn should_decode_roles_and_emergency_actions_and_refuse_other_numbers() {
        assert_eq!(decode_role(0).expect("actor"), TokenHistoryRole::Actor);
        assert_eq!(decode_role(1).expect("subject"), TokenHistoryRole::Subject);
        assert_eq!(
            decode_role(2).expect_err("no third role").code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(
            decode_emergency_action(0).expect("pause"),
            TokenEmergencyAction::Pause
        );
        assert_eq!(
            decode_emergency_action(1).expect("resume"),
            TokenEmergencyAction::Resume
        );
        assert_eq!(
            decode_emergency_action(2)
                .expect_err("no third action")
                .code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn should_read_the_page_the_caller_asks_for() {
        let first = unsafe { read_page(ptr::null(), 0) }.expect("the first page");
        assert_eq!(
            first,
            DocumentsPage {
                limit: Some(0),
                start_after: None,
            }
        );
        let cursor = [3u8; 32];
        let later = unsafe { read_page(cursor.as_ptr(), 25) }.expect("a later page");
        assert_eq!(
            later,
            DocumentsPage {
                limit: Some(25),
                start_after: Some(id(3)),
            }
        );
    }

    #[test]
    fn should_refuse_a_null_out_pointer_before_reading_anything_else() {
        let result = unsafe {
            platform_wallet_token_history_by_date(
                NULL_HANDLE,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn should_refuse_an_unknown_kind_and_leave_the_out_pointer_null() {
        let token = [2u8; 32];
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let result = unsafe {
            platform_wallet_token_history_by_date(
                NULL_HANDLE,
                token.as_ptr(),
                200,
                ptr::null(),
                0,
                &mut out,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(out.is_null());
    }

    #[test]
    fn should_report_an_unknown_wallet_handle_from_every_read() {
        let token = [2u8; 32];
        let identity = [1u8; 32];
        let mut out: *mut c_char = ptr::null_mut();
        let results = unsafe {
            [
                platform_wallet_token_history_by_date(
                    NULL_HANDLE,
                    token.as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    &mut out,
                ),
                platform_wallet_token_history_by_identity(
                    NULL_HANDLE,
                    token.as_ptr(),
                    0,
                    0,
                    identity.as_ptr(),
                    ptr::null(),
                    0,
                    &mut out,
                ),
                platform_wallet_token_emergency_action_history(
                    NULL_HANDLE,
                    token.as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    &mut out,
                ),
                platform_wallet_token_config_update_history(
                    NULL_HANDLE,
                    token.as_ptr(),
                    4,
                    ptr::null(),
                    0,
                    &mut out,
                ),
            ]
        };
        for result in results {
            assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        }
        assert!(out.is_null());
    }

    /// A wallet callback runs on this crate's runtime, where blocking on it
    /// again panics; every read refuses there before it looks anything up.
    #[test]
    fn should_refuse_every_read_called_from_inside_a_tokio_runtime() {
        let codes = crate::runtime::runtime().block_on(async {
            tokio::task::spawn_blocking(|| {
                let token = [2u8; 32];
                let identity = [1u8; 32];
                let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
                let results = unsafe {
                    [
                        platform_wallet_token_history_by_date(
                            NULL_HANDLE,
                            token.as_ptr(),
                            0,
                            ptr::null(),
                            0,
                            &mut out,
                        ),
                        platform_wallet_token_history_by_identity(
                            NULL_HANDLE,
                            token.as_ptr(),
                            0,
                            0,
                            identity.as_ptr(),
                            ptr::null(),
                            0,
                            &mut out,
                        ),
                        platform_wallet_token_emergency_action_history(
                            NULL_HANDLE,
                            token.as_ptr(),
                            0,
                            ptr::null(),
                            0,
                            &mut out,
                        ),
                        platform_wallet_token_config_update_history(
                            NULL_HANDLE,
                            token.as_ptr(),
                            4,
                            ptr::null(),
                            0,
                            &mut out,
                        ),
                    ]
                };
                assert!(out.is_null());
                results.map(|result| result.code)
            })
            .await
            .expect("blocking task")
        });
        for code in codes {
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorWalletOperation);
        }
    }

    #[test]
    fn should_report_which_reads_the_wallet_has_for_each_kind() {
        for (position, kind) in TokenHistoryKind::ALL.into_iter().enumerate() {
            let raw = u8::try_from(position).expect("eleven kinds");
            let mut by_date = !kind.is_indexed_by_date();
            let result =
                unsafe { platform_wallet_token_history_kind_is_indexed_by_date(raw, &mut by_date) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(by_date, kind.is_indexed_by_date());
            for (raw_role, role) in [(0, TokenHistoryRole::Actor), (1, TokenHistoryRole::Subject)] {
                let mut by_identity = !kind.is_indexed_by_identity(role);
                let result = unsafe {
                    platform_wallet_token_history_kind_is_indexed_by_identity(
                        raw,
                        raw_role,
                        &mut by_identity,
                    )
                };
                assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
                assert_eq!(by_identity, kind.is_indexed_by_identity(role));
            }
        }
        // The answers the Swift SDK's `TokenHistoryDecodingTests` expects.
        let mut indexed = false;
        unsafe { platform_wallet_token_history_kind_is_indexed_by_date(0, &mut indexed) };
        assert!(indexed, "mints are read by date");
        unsafe { platform_wallet_token_history_kind_is_indexed_by_date(6, &mut indexed) };
        assert!(!indexed, "freezes are not read by date");
        unsafe { platform_wallet_token_history_kind_is_indexed_by_identity(6, 1, &mut indexed) };
        assert!(indexed, "freezes are read by the frozen identity");
        unsafe { platform_wallet_token_history_kind_is_indexed_by_identity(3, 0, &mut indexed) };
        assert!(!indexed, "claims are not read by their actor");
    }

    #[test]
    fn should_refuse_to_say_which_reads_an_unknown_kind_or_role_has() {
        let mut indexed = true;
        let result =
            unsafe { platform_wallet_token_history_kind_is_indexed_by_date(11, &mut indexed) };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(!indexed);
        indexed = true;
        let result = unsafe {
            platform_wallet_token_history_kind_is_indexed_by_identity(0, 2, &mut indexed)
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(!indexed);
        let result =
            unsafe { platform_wallet_token_history_kind_is_indexed_by_date(0, ptr::null_mut()) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
}
